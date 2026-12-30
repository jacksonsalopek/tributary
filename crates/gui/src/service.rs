//! The process has one configuration writer, one audio status watcher and one
//! ordered mixer command stream. Windows share immutable snapshots. Only their
//! selection, open dialogs and other presentation details are window-local.
mod command;
mod watch;
use super::View;
use async_channel::Sender;
pub(crate) use command::{Command, Playback};
use gpui::{App, AppContext, Global, WeakEntity};
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tributary_sdk::{Snapshot, Status, model::Config};
pub(super) use watch::levels;

#[derive(Clone)]
pub(super) struct Document {
    pub revision: u64,
    pub config: Arc<Config>,
}

impl From<Snapshot> for Document {
    fn from(snapshot: Snapshot) -> Self {
        Self {
            revision: snapshot.revision,
            config: Arc::new(snapshot.config),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct State {
    pub snapshot: Option<Document>,
    pub status: Arc<Status>,
    // IDs for picker, cable and undo guards must change even for edits that
    // coalesce into the same daemon revision.
    pub generation: u64,
    pub saving: bool,
    /// Keep technical failures out of short-lived control notices.
    pub last_failure: Option<Arc<str>>,
    pub reconnecting: bool,
}

impl State {
    pub fn idle_applications(&self) -> &[String] {
        self.status
            .mixer
            .as_ref()
            .map_or(&[], |m| &m.idle_applications)
    }

    pub fn show_input_picker(&self) -> bool {
        self.status.mixer.as_ref().is_some_and(|m| {
            !m.capture_links.is_empty()
                || !m.inputs.is_empty()
                || (m.can_select_input
                    && self
                        .status
                        .endpoints
                        .iter()
                        .any(|e| e.kind == tributary_sdk::EndpointKind::Input))
        })
    }

    pub fn volume_preferences(&self) -> tributary_sdk::model::VolumePreferences {
        self.snapshot
            .as_ref()
            .map(|d| d.config.playback_volume)
            .unwrap_or_default()
    }

    pub fn endpoint_name<'a>(&'a self, key: &str, hardware: &'a str) -> &'a str {
        self.snapshot
            .as_ref()
            .map_or(hardware, |d| d.config.endpoint_name(key, hardware))
    }
    pub fn hidden(&self, key: &str) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|d| d.config.endpoint_hidden(key))
    }

    pub fn applying(&self) -> bool {
        self.saving
            || self.snapshot.as_ref().is_some_and(|s| {
                self.status
                    .config_revision
                    .is_some_and(|revision| revision != s.revision)
            })
    }
}

struct Session {
    writes: Sender<Document>,
    commands: Sender<Command>,
}

enum Update {
    Connected(Session, Snapshot),
    Configuration(Snapshot),
    Saved(u64),
    Rejected(String, Snapshot),
    Status(Status),
    CommandFinished(Option<String>),
    Disconnected(Option<String>),
    Refresh,
}

// The command reply can precede the corresponding PipeWire observation.
// Use this only as a base for the next edit, never as confirmed status.
struct AcceptedGain {
    control: Playback,
    gain: f32,
    expires: Instant,
}

impl AcceptedGain {
    fn waiting(&self, before: &Status, after: &Status) -> bool {
        if Instant::now() >= self.expires {
            return false;
        }
        let (Some(old), Some(new)) = (self.control.gain(before), self.control.gain(after)) else {
            return false;
        };
        // A burst can report intermediate levels. A change away from or
        // beyond the request takes precedence, as does reaching the target.
        (old <= new && new < self.gain) || (old >= new && new > self.gain)
    }
}

#[derive(Default)]
struct Store {
    state: State,
    session: Option<Session>,
    writing: Option<u64>,
    commands: VecDeque<Command>,
    accepted_gain: Option<AcceptedGain>,
}

impl Store {
    fn pending_gain(&self, control: &Playback) -> Option<f32> {
        self.commands
            .iter()
            .rev()
            .find_map(|cmd| match cmd {
                Command::Gain(key, gain) if key == control => Some(*gain),
                _ => None,
            })
            .or_else(|| {
                let last = self.accepted_gain.as_ref()?;
                (&last.control == control && Instant::now() < last.expires).then_some(last.gain)
            })
    }

    fn replace(&mut self, generation: u64, config: Arc<Config>) -> Result<State, &'static str> {
        let state = &mut self.state;
        if state.generation != generation {
            return Err("Configuration changed. Try the edit again.");
        }
        let revision = state
            .snapshot
            .as_ref()
            .ok_or("Service unavailable")?
            .revision;
        let document = Document { revision, config };
        let next = state.generation + 1;
        if self.writing.is_none() {
            self.session
                .as_ref()
                .ok_or("Service unavailable")?
                .writes
                .try_send(document.clone())
                .map_err(|_| "Could not queue the configuration change")?;
            self.writing = Some(next);
        }
        state.saving = true;
        state.generation = next;
        state.snapshot = Some(document);
        Ok(state.clone())
    }

    fn load(&mut self, snapshot: Snapshot) {
        self.state.generation += 1;
        self.state.snapshot = Some(snapshot.into());
        self.state.saving = false;
        self.writing = None;
    }

    fn command(&mut self, command: Command) -> Result<(), &'static str> {
        // Keep the in-flight command and never reorder different controls.
        if self.commands.len() > 1 {
            match (self.commands.back_mut(), &command) {
                (Some(Command::Gain(key, old)), Command::Gain(target, value))
                | (Some(Command::Balance(key, old)), Command::Balance(target, value))
                    if key == target =>
                {
                    *old = *value;
                    return Ok(());
                }
                _ => {}
            }
        }
        if self.commands.len() >= 32 {
            return Err("The mixer is busy. Try again.");
        }
        if self.commands.is_empty() {
            self.session
                .as_ref()
                .ok_or("Service unavailable")?
                .commands
                .try_send(command.clone())
                .map_err(|_| "Could not queue the mixer command")?;
        }
        self.commands.push_back(command);
        Ok(())
    }

    fn receive(&mut self, update: Update) -> Option<String> {
        match update {
            Update::Connected(session, snapshot) => {
                self.state.reconnecting = false;
                self.session = Some(session);
                self.load(snapshot);
            }
            Update::Configuration(snapshot) => {
                // A competing change during a write will fail its revision
                // check. Rejected carries a fresh read from that same session.
                if self.writing.is_none()
                    && self
                        .state
                        .snapshot
                        .as_ref()
                        .is_none_or(|s| snapshot.revision > s.revision)
                {
                    self.load(snapshot);
                }
            }
            Update::Saved(revision) => {
                let state = &mut self.state;
                let document = state.snapshot.as_mut()?;
                document.revision = revision;
                if self.writing.take() != Some(state.generation) {
                    // At most one additional document, containing all edits
                    // made during the write. Use the actual CAS reply.
                    self.session
                        .as_ref()?
                        .writes
                        .try_send(document.clone())
                        .ok()?;
                    self.writing = Some(state.generation);
                } else {
                    state.saving = false;
                }
            }
            Update::Rejected(error, current) => {
                self.load(current);
                let message =
                    if error.to_lowercase().contains("revision") || error.contains("conflict") {
                        "Settings changed elsewhere. Check the restored values and try again."
                    } else {
                        "Settings weren’t saved. Check Diagnostics and try again."
                    };
                self.state.last_failure = Some(error.into());
                return Some(message.into());
            }
            Update::Status(status) => {
                if let Some(revision) = status.config_revision
                    && self
                        .state
                        .snapshot
                        .as_ref()
                        .is_none_or(|s| revision != s.revision)
                {
                    return None;
                }
                if *self.state.status != status {
                    self.accepted_gain
                        .take_if(|last| !last.waiting(&self.state.status, &status));
                    self.state.status = Arc::new(status);
                }
            }
            Update::CommandFinished(error) => {
                let completed = self.commands.pop_front();
                self.accepted_gain = None;
                if let Some(next) = self.commands.front() {
                    self.session
                        .as_ref()?
                        .commands
                        .try_send(next.clone())
                        .ok()?;
                }
                if let Some(error) = error {
                    let message = completed
                        .as_ref()
                        .map_or("Playback change failed. Check Diagnostics.", |command| {
                            command.recovery(&error)
                        });
                    self.state.last_failure = Some(error.into());
                    return Some(message.into());
                }
                if let Some(Command::Gain(control, gain)) = completed
                    && control
                        .gain(&self.state.status)
                        .is_some_and(|current| current != gain)
                {
                    // Bound the wait if hardware rounds the request or never replies.
                    self.accepted_gain = Some(AcceptedGain {
                        control,
                        gain,
                        expires: Instant::now() + Duration::from_millis(100),
                    });
                }
            }
            Update::Disconnected(error) => {
                let interrupted = self.state.saving || !self.commands.is_empty();
                let generation = self.state.generation + 1;
                let failure = error
                    .map(Arc::from)
                    .or_else(|| self.state.last_failure.take());
                *self = Self::default();
                self.state.generation = generation;
                self.state.last_failure = failure;
                self.state.reconnecting = true;
                if interrupted {
                    return Some(
                        "Audio service disconnected during an edit. Check the restored settings."
                            .into(),
                    );
                }
            }
            Update::Refresh => {}
        }
        None
    }
}

// Every surface subscribes to the same store. The callback owns only a weak
// handle so closing a popover releases its resources immediately.
type Listener = Box<dyn Fn(&State, Option<&str>, &mut gpui::AsyncApp) -> bool>;

#[derive(Clone)]
pub(super) struct Model {
    store: Rc<RefCell<Store>>,
    views: Rc<RefCell<Vec<Listener>>>,
    updates: Sender<Update>,
}

impl Global for Model {}

impl Model {
    pub fn attach<V: 'static>(
        &self,
        view: WeakEntity<V>,
        receive: fn(&mut V, State, Option<&str>, &mut gpui::Context<V>),
    ) -> State {
        self.views
            .borrow_mut()
            .push(Box::new(move |state, error, cx| {
                view.update(cx, |view, cx| receive(view, state.clone(), error, cx))
                    .is_ok()
            }));
        self.store.borrow().state.clone()
    }

    pub fn replace(&self, generation: u64, config: Arc<Config>) -> Result<State, &'static str> {
        let state = self.store.borrow_mut().replace(generation, config)?;
        // Any queued event also republishes the newest state to both views.
        let _ = self.updates.try_send(Update::Refresh);
        Ok(state)
    }

    pub fn command(&self, command: Command) -> Result<(), &'static str> {
        self.store.borrow_mut().command(command)
    }

    pub fn pending_gain(&self, control: &Playback) -> Option<f32> {
        self.store.borrow().pending_gain(control)
    }

    pub fn pending(&self) -> bool {
        let store = self.store.borrow();
        store.state.saving || !store.commands.is_empty()
    }
}

impl View {
    pub(super) fn receive(
        &mut self,
        state: State,
        error: Option<&str>,
        cx: &mut gpui::Context<Self>,
    ) {
        let changed = self.apply_state(state, cx);
        let expired = self
            .notice
            .as_ref()
            .is_some_and(|n| Instant::now() >= n.expires);
        if expired {
            self.notice = None;
        }
        if let Some(error) = error {
            self.notice(error, None);
        }
        if changed || expired || error.is_some() {
            cx.notify();
        }
    }
}

pub(super) fn start(cx: &mut App) {
    let (updates, receiver) = async_channel::bounded(8);
    let model = Model {
        store: Default::default(),
        views: Default::default(),
        updates: updates.clone(),
    };
    cx.set_global(model.clone());
    let worker = cx.background_spawn(watch::run(updates));
    cx.spawn(async move |cx| {
        let _worker = worker;
        while let Ok(event) = receiver.recv().await {
            let error = model.store.borrow_mut().receive(event);
            let state = model.store.borrow().state.clone();
            model
                .views
                .borrow_mut()
                .retain(|receive| receive(&state, error.as_deref(), cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_channel::Receiver;

    fn snapshot(revision: u64) -> Snapshot {
        Snapshot {
            revision,
            config: Config::default(),
        }
    }

    fn connect(store: &mut Store, revision: u64) -> (Receiver<Document>, Receiver<Command>) {
        let (writes, edits) = async_channel::bounded(1);
        let (commands, mixer) = async_channel::bounded(1);
        store.receive(Update::Connected(
            Session { writes, commands },
            snapshot(revision),
        ));
        (edits, mixer)
    }

    #[test]
    fn technical_failures_are_separate_from_actionable_feedback_and_retry_state() {
        let mut store = Store::default();
        let (_writes, _mixer) = connect(&mut store, 4);
        store
            .command(Command::Select {
                key: "desk".into(),
                input: false,
            })
            .unwrap();
        let raw = "org.freedesktop.DBus.Error.Failed: output unavailable";
        let feedback = store
            .receive(Update::CommandFinished(Some(raw.into())))
            .unwrap();
        assert!(feedback.contains("output") && !feedback.contains("freedesktop"));
        assert_eq!(store.state.last_failure.as_deref(), Some(raw));
        assert!(!store.state.reconnecting);
        store.receive(Update::Disconnected(Some("Service vanished".into())));
        assert!(store.state.reconnecting);
        let _ = connect(&mut store, 5);
        assert!(!store.state.reconnecting);
        assert_eq!(
            store.state.last_failure.as_deref(),
            Some("Service vanished")
        );
    }

    #[test]
    fn two_windows_share_a_draft_and_coalesce_while_storage_is_slow() {
        let mut store = Store::default();
        let (edits, _mixer) = connect(&mut store, 17);
        let router = store.state.clone();
        let mut config = Config::default();
        config
            .devices
            .push(tributary_sdk::model::Device::new("Mix", 2));
        let mixer = store.replace(router.generation, Arc::new(config)).unwrap();
        assert!(
            store
                .replace(router.generation, Default::default())
                .is_err()
        );
        let first = edits.try_recv().unwrap();
        assert_eq!(first.revision, 17);
        assert!(Arc::ptr_eq(&first.config, &mixer.snapshot.unwrap().config));
        for n in 0..200 {
            let mut config = (*store.state.snapshot.as_ref().unwrap().config).clone();
            config.bypass_output_processing = n % 2 != 0;
            store
                .replace(store.state.generation, Arc::new(config))
                .unwrap();
        }
        assert!(edits.is_empty());
        store.receive(Update::Saved(18));
        let last = edits.try_recv().unwrap();
        assert_eq!(last.revision, 18);
        assert_eq!(last.config.devices[0].name, "Mix");
        assert!(last.config.bypass_output_processing);
        assert!(store.state.saving);
        store.receive(Update::Saved(19));
        assert!(!store.state.saving);
        assert!(edits.is_empty());
        store.receive(Update::Configuration(snapshot(18)));
        assert_eq!(store.state.snapshot.unwrap().revision, 19);
    }

    #[test]
    fn conflict_rolls_back_dependent_changes_and_drops_stale_graph_status() {
        let mut store = Store::default();
        let (edits, _mixer) = connect(&mut store, 5);
        let draft = Arc::new(Config {
            bypass_output_processing: true,
            ..Default::default()
        });
        store
            .replace(store.state.generation, draft.clone())
            .unwrap();
        edits.try_recv().unwrap();
        store.replace(store.state.generation, draft).unwrap();
        assert!(
            store
                .receive(Update::Rejected("conflict".into(), snapshot(6)))
                .is_some()
        );
        assert!(edits.is_empty());
        assert!(!store.state.saving);
        assert!(
            !store
                .state
                .snapshot
                .as_ref()
                .unwrap()
                .config
                .bypass_output_processing
        );
        for revision in [6, 5, 7] {
            store.receive(Update::Status(Status {
                connected: true,
                config_revision: Some(revision),
                ..Default::default()
            }));
            assert_eq!(store.state.status.config_revision, Some(6));
        }
        store.receive(Update::Configuration(snapshot(7)));
        assert!(store.state.applying());
        store.receive(Update::Status(Status {
            connected: true,
            config_revision: Some(7),
            ..Default::default()
        }));
        assert!(!store.state.applying());
    }

    #[test]
    fn rapid_gain_steps_use_accepted_commands_until_the_observation_catches_up() {
        use tributary_sdk::mixer::{CaptureInput, MixerState};

        let level = |gain| {
            Update::Status(Status {
                mixer: Some(MixerState {
                    inputs: vec![CaptureInput {
                        key: "mic".into(),
                        unavailable: false,
                        gain,
                        muted: Some(false),
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            })
        };
        let mut store = Store::default();
        let (_, mixer) = connect(&mut store, 1);
        let mic = Playback::Input("mic".into());
        let submit = |store: &mut Store, gain| {
            store.command(Command::Gain(mic.clone(), gain)).unwrap();
            mixer.try_recv().unwrap();
            assert_eq!(store.pending_gain(&mic), Some(gain));
        };
        store.receive(level(Some(1.)));
        for gain in [0.9, 0.8] {
            submit(&mut store, gain);
            store.receive(Update::CommandFinished(None));
            assert_eq!(store.pending_gain(&mic), Some(gain));
            assert_eq!(mic.gain(&store.state.status), Some(1.));
        }
        store.receive(level(Some(0.9)));
        assert_eq!(store.pending_gain(&mic), Some(0.8));
        assert_eq!(store.pending_gain(&Playback::Input("other".into())), None);
        store.receive(level(Some(0.8)));
        assert_eq!(store.pending_gain(&mic), None);

        for external in [Some(0.3), None] {
            store.receive(level(Some(0.8)));
            submit(&mut store, 0.9);
            store.receive(Update::CommandFinished(None));
            store.receive(level(external));
            assert_eq!(store.pending_gain(&mic), None);
        }
        store.receive(level(Some(0.8)));
        submit(&mut store, 0.9);
        store.receive(Update::CommandFinished(None));
        store.accepted_gain.as_mut().unwrap().expires = Instant::now();
        assert_eq!(store.pending_gain(&mic), None);
        submit(&mut store, 0.7);
        store.receive(Update::CommandFinished(Some("denied".into())));
        assert_eq!(store.pending_gain(&mic), None);
    }

    #[test]
    fn consecutive_balance_updates_preserve_different_targets_and_gain_order() {
        let mut store = Store::default();
        let (_, mixer) = connect(&mut store, 1);
        let output = Playback::Output("phones".into());
        let stream = Playback::Stream("player".into());
        store.command(Command::Gain(output.clone(), 0.5)).unwrap();
        for i in 0..=100 {
            store
                .command(Command::Balance(output.clone(), i as f32 / 100.))
                .unwrap();
        }
        store
            .command(Command::Balance(stream.clone(), -1.))
            .unwrap();
        store.command(Command::Gain(stream.clone(), 0.3)).unwrap();
        assert_eq!(store.commands.len(), 4);
        assert!(matches!(mixer.try_recv(), Ok(Command::Gain(_, 0.5))));
        store.receive(Update::CommandFinished(None));
        assert!(matches!(mixer.try_recv(), Ok(Command::Balance(key, 1.)) if key == output));
        store.receive(Update::CommandFinished(None));
        assert!(matches!(mixer.try_recv(), Ok(Command::Balance(key, -1.)) if key == stream));
    }

    #[test]
    fn mixer_burst_preserves_mute_order_and_discards_pending_work_on_restart() {
        let mut store = Store::default();
        let (_edits, mixer) = connect(&mut store, 100);
        let target = Playback::Stream("stream".into());
        for i in 0..100 {
            store
                .command(Command::Gain(target.clone(), i as f32 / 100.))
                .unwrap();
        }
        store.command(Command::Mute(target.clone(), true)).unwrap();
        store.command(Command::Gain(target, 0.1)).unwrap();
        assert_eq!(store.commands.len(), 4);
        assert!(matches!(mixer.try_recv(), Ok(Command::Gain(_, 0.))));
        store.receive(Update::CommandFinished(None));
        assert!(matches!(mixer.try_recv(), Ok(Command::Gain(_, 0.99))));
        store.receive(Update::CommandFinished(None));
        assert!(matches!(mixer.try_recv(), Ok(Command::Mute(_, true))));
        assert!(store.receive(Update::Disconnected(None)).is_some());
        assert!(store.state.snapshot.is_none());
        let (_, next) = connect(&mut store, 1);
        assert!(next.is_empty() && store.commands.is_empty());
        assert_eq!(store.state.snapshot.unwrap().revision, 1);
    }
}
