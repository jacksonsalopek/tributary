mod device;
pub(super) mod routing;
use super::{Graph, Metadata, Properties, prop};
use anyhow::{Context, Result, ensure};
pub(super) use device::MixerDevice;
use futures_channel::oneshot;
use pipewire as pw;
use pw::spa::{
    param::ParamType,
    pod::{
        Pod, PodObject, PodPropFlags, Property, Value, ValueArray, object, serialize::PodSerializer,
    },
    sys,
    utils::{Id, SpaTypes},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io::Cursor,
    os::unix::net::UnixDatagram,
    rc::Rc,
    sync::{Arc, Mutex},
};
use tributary_sdk::mixer::{self, MixerState, PlaybackApp, PlaybackOutput};

pub(super) fn input_node(class: &str, name: &str, has_device: bool) -> bool {
    match class {
        "Audio/Source" => has_device && !name.is_empty() && !name.starts_with("tributary."),
        "Audio/Source/Virtual" => mixer::virtual_input_id(name).is_some(),
        _ => false,
    }
}

pub(super) fn output_node(class: &str, name: &str) -> bool {
    class == "Audio/Sink"
        && !name.is_empty()
        && (!name.starts_with("tributary.") || mixer::virtual_output_id(name).is_some())
}

#[derive(Clone, Copy)]
pub(crate) enum Setting {
    Volume(f32),
    Mute(bool),
    Balance(f32),
}

pub(crate) enum Command {
    Audition {
        output: String,
        owner: String,
        expected: Option<(usize, mixer::EqBand)>,
    },
    Route(String, String),
    Application(String, Setting),
    Stream(String, Setting),
    Output(String),
    Input(String),
    MuteAllInputs,
    PauseOnUnplug(bool),
    OutputControl(String, Setting),
    InputControl(String, Setting),
}
enum Message {
    Command(Command, oneshot::Sender<Result<Option<u32>>>),
    Refresh,
}

#[derive(Clone, Default)]
pub(crate) struct MixerControl(Arc<Mutex<Option<Queue>>>);

// The standard PipeWire channel holds its send mutex throughout each
// callback. Only hold our queue lock while transferring a bounded batch.
// No D-Bus thread has to wait on link creation to enqueue a command.
struct Queue {
    wake: UnixDatagram,
    pending: Vec<Message>,
}

impl Queue {
    fn send(&mut self, message: Message) -> Result<()> {
        if matches!(message, Message::Refresh) {
            if self.pending.iter().any(|m| matches!(m, Message::Refresh)) {
                return Ok(());
            }
        } else {
            ensure!(
                self.pending.len() < 128,
                "Too many outstanding mixer commands"
            );
        }
        if self.pending.is_empty() {
            self.wake.send(&[1])?;
        }
        self.pending.push(message);
        Ok(())
    }
}

pub(super) struct ControlChanges {
    wake: MixerControl,
    dirty: Cell<bool>,
}

impl ControlChanges {
    pub(super) fn new(wake: MixerControl) -> Self {
        Self {
            wake,
            dirty: Cell::new(false),
        }
    }

    pub(super) fn mark(&self) {
        if !self.dirty.replace(true) {
            self.wake.refresh();
        }
    }

    pub(super) fn take(&self) -> bool {
        self.dirty.take()
    }

    pub(super) fn pending(&self) -> bool {
        self.dirty.get()
    }
}

impl MixerControl {
    pub(crate) async fn request(&self, command: Command) -> Result<()> {
        self.request_with_player(command).await.map(|_| ())
    }

    pub(crate) async fn request_with_player(&self, command: Command) -> Result<Option<u32>> {
        let (tx, rx) = oneshot::channel();
        self.0
            .lock()
            .unwrap()
            .as_mut()
            .context("Audio service disconnected")?
            .send(Message::Command(command, tx))?;
        rx.await.context("Audio service disconnected")?
    }

    pub(crate) fn refresh(&self) {
        if let Some(queue) = self.0.lock().unwrap().as_mut() {
            let _ = queue.send(Message::Refresh);
        }
    }

    pub(super) fn listen<'a>(
        &self,
        mainloop: &'a pw::loop_::Loop,
        router: Rc<RefCell<super::Router>>,
        graph: Rc<RefCell<Graph>>,
        metadata: Rc<RefCell<Option<(u32, Metadata)>>>,
        reconcile: impl Fn() + 'static,
    ) -> Result<pw::loop_::IoSource<'a, UnixDatagram>> {
        let (wake, receiver) = UnixDatagram::pair()?;
        wake.set_nonblocking(true)?;
        receiver.set_nonblocking(true)?;
        let handle = move |message: Message| {
            let Message::Command(command, reply) = message else {
                reconcile();
                return;
            };
            let graph = graph.borrow();
            let player = graph.volume_player(&command);
            let result = match command {
                Command::Audition {
                    output,
                    owner,
                    expected,
                } => router
                    .borrow_mut()
                    .equalizers
                    .audition(&output, owner, expected),
                Command::Route(key, output) => metadata
                    .borrow()
                    .as_ref()
                    .context("Stream routing is unavailable")
                    .and_then(|(_, m)| m.route_stream(&graph, &key, &output)),
                Command::Application(key, setting) => graph.set_application(&key, setting),
                Command::Stream(key, setting) => graph
                    .streams
                    .values()
                    .find(|s| s.key == key)
                    .context("This playback stream has ended")
                    .and_then(|stream| stream.apply(setting)),
                Command::MuteAllInputs => graph.mute_all_inputs(),
                Command::PauseOnUnplug(enabled) => graph
                    .session
                    .as_ref()
                    .context("WirePlumber settings are unavailable")
                    .and_then(|settings| settings.set_pause(enabled)),
                Command::InputControl(key, setting) => graph
                    .node(&key)
                    .and_then(|id| graph.input_control(id))
                    .context("Input controls are unavailable")
                    .and_then(|control| control.apply(setting)),
                Command::OutputControl(key, setting) => graph
                    .node(&key)
                    .and_then(|id| graph.output_control(id))
                    .context("Output controls are unavailable")
                    .and_then(|control| control.apply(setting)),
                Command::Input(key) => metadata
                    .borrow()
                    .as_ref()
                    .context("Input selection is unavailable")
                    .and_then(|(_, m)| graph.select_default(m, &key, true)),
                Command::Output(key) => metadata
                    .borrow()
                    .as_ref()
                    .context("Output selection is unavailable")
                    .and_then(|(_, m)| graph.select_default(m, &key, false)),
            };
            let _ = reply.send(result.map(|()| player));
        };
        let control = self.clone();
        let listener = mainloop.add_io(
            receiver,
            pw::spa::support::system::IoFlags::IN,
            move |socket| {
                if socket.recv(&mut [0]).is_err() {
                    return;
                }
                let batch = {
                    let mut queue = control.0.lock().unwrap();
                    let Some(queue) = queue.as_mut() else { return };
                    std::mem::take(&mut queue.pending)
                };
                batch.into_iter().for_each(&handle);
            },
        );
        *self.0.lock().unwrap() = Some(Queue {
            wake,
            pending: Vec::new(),
        });
        Ok(listener)
    }

    pub(super) fn disconnect(&self) {
        self.0.lock().unwrap().take();
    }
}

pub(super) struct MixerNode {
    alert_started: Cell<bool>,
    routing: Rc<Cell<Option<routing::Capabilities>>>,
    route_device: Rc<Cell<Option<(u32, i32)>>>,
    key: String,
    _listener: pw::node::NodeListener,
    node: pw::node::Node,
    controls: Rc<RefCell<StreamControls>>,
}

#[derive(Default)]
struct StreamControls {
    volumes: Vec<f32>,
    last_audible: Vec<f32>,
    muted: Option<bool>,
    // Index of FL in a confirmed, two-channel FL/FR volume map.
    left_index: Option<usize>,
}

impl StreamControls {
    fn properties(&self, setting: Setting) -> Result<Value> {
        let property = match setting {
            Setting::Volume(gain) => {
                ensure!(!self.volumes.is_empty(), "Volume is unavailable");
                Property::new(
                    sys::SPA_PROP_channelVolumes,
                    Value::ValueArray(ValueArray::Float(self.scaled(gain))),
                )
            }
            Setting::Mute(muted) => {
                ensure!(self.muted.is_some(), "Native mute is unavailable");
                Property::new(sys::SPA_PROP_mute, Value::Bool(muted))
            }
            Setting::Balance(position) => Property::new(
                sys::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(self.balanced(position)?)),
            ),
        };
        Ok(Value::Object(object!(
            SpaTypes::ObjectParamProps,
            ParamType::Props,
            property
        )))
    }

    fn observe(&mut self, obj: &PodObject) -> bool {
        let mut changed = false;
        if let Some(prop) = obj.find_prop(Id(sys::SPA_PROP_channelMap)) {
            // Three slots distinguish stereo from a longer map truncated by SPA.
            let mut map = [0u32; 3];
            let count = unsafe {
                sys::spa_pod_copy_array_full(
                    prop.value().as_raw_ptr(),
                    sys::SPA_TYPE_Id,
                    size_of::<u32>() as u32,
                    map.as_mut_ptr().cast(),
                    map.len() as u32,
                )
            };
            let left = match &map[..count as usize] {
                [sys::SPA_AUDIO_CHANNEL_FL, sys::SPA_AUDIO_CHANNEL_FR] => Some(0),
                [sys::SPA_AUDIO_CHANNEL_FR, sys::SPA_AUDIO_CHANNEL_FL] => Some(1),
                _ => None,
            };
            if self.left_index != left {
                self.left_index = left;
                changed = true;
            }
        }
        if let Some(property) = obj.find_prop(Id(sys::SPA_PROP_mute)) {
            let muted = (!property.flags().contains(PodPropFlags::READONLY))
                .then(|| property.value().get_bool().ok())
                .flatten();
            if self.muted != muted {
                self.muted = muted;
                changed = true;
            }
        }
        let Some(property) = obj.find_prop(Id(sys::SPA_PROP_channelVolumes)) else {
            return changed;
        };
        if property.flags().contains(PodPropFlags::READONLY) {
            if !self.volumes.is_empty() {
                self.set_volumes(&[]);
                changed = true;
            }
            return changed;
        }
        // SPA copies only matching Float elements and bounds the write by the
        // buffer length. Mono and other odd-sized arrays have trailing pod padding.
        let mut channels = [0f32; 64];
        let count = unsafe {
            sys::spa_pod_copy_array_full(
                property.value().as_raw_ptr(),
                sys::SPA_TYPE_Float,
                size_of::<f32>() as u32,
                channels.as_mut_ptr().cast(),
                channels.len() as u32,
            )
        };
        let channels = &channels[..count as usize];
        if channels.iter().all(|v| v.is_finite() && *v >= 0.) && self.volumes != channels {
            self.set_volumes(channels);
            changed = true;
        }
        changed
    }

    fn status(&self) -> (Option<f32>, Option<bool>, Option<f32>) {
        (
            self.volumes.iter().copied().reduce(f32::max),
            self.muted,
            self.balance(),
        )
    }

    fn stereo(&self) -> Option<(usize, f32)> {
        let [a, b] = self.volumes.as_slice() else {
            return None;
        };
        let peak = a.max(*b);
        (peak > 0.).then_some((self.left_index?, peak))
    }

    fn balance(&self) -> Option<f32> {
        let (left, peak) = self.stereo()?;
        Some((self.volumes[1 - left] - self.volumes[left]) / peak)
    }

    fn balanced(&self, position: f32) -> Result<Vec<f32>> {
        let (left, peak) = self
            .stereo()
            .context("Balance requires writable FL/FR channel gains above silence")?;
        let mut gains = vec![peak; 2];
        gains[left] *= 1. - position.max(0.);
        gains[1 - left] *= 1. + position.min(0.);
        Ok(gains)
    }

    fn set_volumes(&mut self, channels: &[f32]) {
        if channels.len() != self.volumes.len() {
            self.last_audible.clear();
        }
        if channels.iter().any(|v| *v > 0.) {
            self.last_audible = channels.to_vec();
        }
        self.volumes = channels.to_vec();
    }

    fn scaled(&self, gain: f32) -> Vec<f32> {
        let peak = self.last_audible.iter().copied().fold(0., f32::max);
        if peak > 0. {
            self.last_audible.iter().map(|v| v / peak * gain).collect()
        } else {
            vec![gain; self.volumes.len()]
        }
    }
}

impl MixerNode {
    pub(super) fn new(
        node: pw::node::Node,
        id: u32,
        graph: std::rc::Weak<RefCell<Graph>>,
        info_dirty: Rc<Cell<bool>>,
        dirty: Rc<ControlChanges>,
    ) -> Self {
        let controls = Rc::new(RefCell::new(StreamControls::default()));
        let observed = controls.clone();
        let route_device = Rc::new(Cell::new(None));
        let route = route_device.clone();
        let routing = Rc::new(Cell::new(None));
        let route_caps = routing.clone();
        let listener = node
            .add_listener_local()
            .info(move |info| {
                // State and port updates may carry an empty dictionary. They
                // must not clear an explicit target or a hardware route.
                if !info.change_mask().contains(pw::node::NodeChangeMask::PROPS) {
                    return;
                }
                if let Some(props) = info.props() {
                    // The registry advertises only a subset of node properties.
                    // Use the bound proxy for app IDs and live media titles.
                    if let Some(graph) = graph.upgrade() {
                        let mut graph = graph.borrow_mut();
                        let Some(node) = graph.nodes.get_mut(&id) else {
                            return;
                        };
                        let mut changed = false;
                        for key in [
                            "application.id",
                            "application.flatpak.id",
                            "application.process.binary",
                            "application.process.id",
                            "application.name",
                            "media.name",
                        ] {
                            if let Some(value) = props.get(key)
                                && node.get(key).is_none_or(|old| old != value)
                            {
                                node.insert(key.to_owned(), value.to_owned());
                                changed = true;
                            }
                        }
                        for key in ["target.object", "node.target", "media.role"] {
                            if props.get(key) != node.get(key).map(String::as_str) {
                                if let Some(value) = props.get(key) {
                                    node.insert(key.into(), value.into());
                                } else {
                                    node.remove(key);
                                }
                                changed = true;
                            }
                        }
                        if changed {
                            graph.index.take();
                            info_dirty.set(true);
                        }
                    }
                    let capabilities = routing::Capabilities::from_props(props);
                    if route_caps.replace(Some(capabilities)) != Some(capabilities) {
                        info_dirty.set(true);
                    }
                    let binding = props.get("device.id").and_then(|id| id.parse().ok()).zip(
                        props
                            .get("card.profile.device")
                            .and_then(|v| v.parse().ok()),
                    );
                    if route.replace(binding) != binding {
                        info_dirty.set(true);
                    }
                }
            })
            .param(move |_, _, _, _, pod| {
                let Some(obj) = pod.and_then(|p| p.as_object().ok()) else {
                    return;
                };
                let mut controls = observed.borrow_mut();
                if controls.observe(obj) {
                    dirty.mark();
                }
            })
            .register();
        node.subscribe_params(&[ParamType::Props]);
        Self {
            // PipeWire can reuse a global ID, and a new server can reuse object serials.
            // Bind the control handle to this exact proxy lifetime.
            key: tributary_sdk::new_id(),
            alert_started: Cell::new(false),
            routing,
            route_device,
            _listener: listener,
            node,
            controls,
        }
    }

    fn apply(&self, setting: Setting) -> Result<()> {
        let props = self.controls.borrow().properties(setting)?;
        let (bytes, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &props)?;
        self.node.set_param(
            ParamType::Props,
            0,
            Pod::from_bytes(bytes.get_ref()).context("Invalid stream control parameter")?,
        );
        Ok(())
    }
}

impl Graph {
    pub(super) fn is_alert(&self, props: &Properties) -> bool {
        matches!(prop(props, "media.role"), "Notification" | "Event")
    }

    pub(super) fn preserve_running_alerts(&self) {
        for stream in self.streams.values() {
            stream.alert_started.set(true);
        }
    }

    pub(super) fn start_alerts(&self, prefs: tributary_sdk::model::SystemSounds) {
        for (&id, stream) in &self.streams {
            if stream.alert_started.get() || !self.is_alert(&self.nodes[&id]) {
                continue;
            }
            let (gain, muted, _) = stream.controls.borrow().status();
            if gain.is_none() {
                continue;
            }
            // One initialization per bound stream. Never replay policy on an
            // external level update, another device arriving or a reused ID.
            stream.alert_started.set(true);
            if prefs.mute_new && muted == Some(false) {
                let _ = stream.apply(Setting::Mute(true));
            }
            if let Some(percent) = prefs.starting_percent {
                let _ = stream.apply(Setting::Volume(mixer::desktop_gain(f32::from(percent))));
            }
        }
    }

    fn app_key(&self, props: &Properties) -> String {
        if self.group_alerts.get() && self.is_alert(props) {
            return mixer::SYSTEM_SOUNDS.into();
        }
        if let Some(name) = self.hosted_app_name(props) {
            return format!("application.name:{name}");
        }
        for key in [
            "application.flatpak.id",
            "application.id",
            "application.process.binary",
            "application.name",
            "node.name",
        ] {
            let value = self.app_property(props, key);
            if !value.is_empty() {
                return format!("{key}:{value}");
            }
        }
        String::new()
    }

    pub(super) fn mixer_output(&self, id: u32) -> bool {
        self.nodes.get(&id).is_some_and(|props| {
            output_node(prop(props, "media.class"), prop(props, "node.name"))
                && !props.contains_key("node.link-group")
        })
    }

    fn mixer_inputs(&self) -> impl Iterator<Item = (u32, &str)> {
        self.nodes.iter().filter_map(|(&id, p)| {
            let key = prop(p, "node.name");
            input_node(prop(p, "media.class"), key, p.contains_key("device.id"))
                .then_some((id, key))
        })
    }

    // Resolve the whole set on the control loop, including hidden inputs.
    // A missing control must not prevent other devices from being muted.
    fn mute_all_inputs(&self) -> Result<()> {
        let mut unavailable = Vec::new();
        let mut found = false;
        for (id, key) in self
            .mixer_inputs()
            .filter(|(_, key)| mixer::virtual_input_id(key).is_none())
        {
            found = true;
            // An earlier unmute may still be awaiting readback. Always
            // submit this explicit mute in queue order.
            if self
                .input_control(id)
                .is_none_or(|c| c.apply(Setting::Mute(true)).is_err())
            {
                unavailable.push(key);
            }
        }
        ensure!(found, "No physical inputs connected");
        ensure!(
            unavailable.is_empty(),
            "Unable to mute these inputs: {}",
            unavailable.join(", ")
        );
        Ok(())
    }

    pub(super) fn mixer_state(
        &self,
        metadata: &Metadata,
        filters: &super::equalizer::Equalizers,
    ) -> MixerState {
        let mut inputs: Vec<_> = self
            .mixer_inputs()
            .map(|(id, key)| {
                let (gain, muted, _) = self
                    .input_control(id)
                    .map(|c| c.status())
                    .unwrap_or_default();
                mixer::CaptureInput {
                    key: key.into(),
                    unavailable: self.input_unavailable(id),
                    gain,
                    muted,
                }
            })
            .collect();
        inputs.sort_by(|a, b| a.key.cmp(&b.key));
        let mut outputs: Vec<_> = self
            .nodes
            .iter()
            .filter(|(id, _)| self.mixer_output(**id))
            .map(|(id, p)| {
                let (gain, muted, balance) = self
                    .output_control(*id)
                    .map(|c| c.status())
                    .unwrap_or_default();
                PlaybackOutput {
                    dynamic_gain_db: filters.activity(prop(p, "node.name")),
                    stereo_eq: super::equalizer::is_stereo(
                        self.ports(*id, "in")
                            .iter()
                            .map(|port| prop(&self.ports[port], "audio.channel")),
                    ),
                    gain,
                    muted,
                    balance,
                    eq_sample_rate: filters.sample_rate(prop(p, "node.name")),
                    key: prop(p, "node.name").into(),
                    name: display_name(p, prop(p, "node.name")).into(),
                }
            })
            .collect();
        outputs.sort_by(|a, b| {
            a.key
                .starts_with("tributary.")
                .cmp(&b.key.starts_with("tributary."))
                .then_with(|| (&a.name, &a.key).cmp(&(&b.name, &b.key)))
        });
        let mut apps = BTreeMap::<String, PlaybackApp>::new();
        let mut destinations = self.stream_outputs();
        for (id, stream) in &self.streams {
            let Some(p) = self.nodes.get(id) else {
                continue;
            };
            let controls = stream.controls.borrow();
            let Some(gain) = controls.volumes.iter().copied().reduce(f32::max) else {
                continue;
            };
            let key = self.app_key(p);
            let app_name = self.app_property(p, "application.name");
            let name = if key == mixer::SYSTEM_SOUNDS {
                "System Sounds"
            } else if app_name.is_empty() {
                display_name(p, "Application")
            } else {
                app_name
            };
            let app = apps.entry(key.clone()).or_insert_with(|| PlaybackApp {
                key,
                name: name.into(),
                gain,
                streams: Vec::new(),
            });
            app.gain = app.gain.max(gain);
            let media = prop(p, "media.name");
            let path = destinations.remove(id).unwrap_or_default();
            app.streams.push(mixer::PlaybackStream {
                outputs: path.outputs.into_iter().collect(),
                virtual_links: path.virtual_links.into_iter().collect(),
                capture_muted: path.capture_muted,
                can_route: metadata.can_route(*id, stream),
                output_override: metadata.manual_output(*id, self),
                key: stream.key.clone(),
                name: if media.is_empty() {
                    display_name(p, "Playback")
                } else {
                    media
                }
                .into(),
                gain,
                muted: controls.muted,
                balance: controls.balance(),
                channels: controls.volumes.len(),
            });
        }
        let mut applications: Vec<_> = apps.into_values().collect();
        applications.sort_by(|a, b| a.name.cmp(&b.name));
        MixerState {
            pause_on_unplug: self.session.as_ref().and_then(|s| s.pause_on_unplug()),
            can_set_pause_on_unplug: self.session.as_ref().is_some_and(|s| s.can_set_pause()),
            capture_links: self.capture_links(),
            inputs,
            output_reason: metadata
                .output_priority
                .borrow()
                .reason(metadata.state.borrow().default_output.as_deref()),
            input_reason: metadata
                .input_priority
                .borrow()
                .reason(metadata.state.borrow().default_input.as_deref()),
            selected_output: metadata.state.borrow().default_output.clone(),
            selected_input: metadata.state.borrow().default_input.clone(),
            can_select_input: metadata.writable,
            outputs,
            applications,
            idle_applications: self.index().idle_applications.clone(),
        }
    }

    // Waterfox publishes its active media element under a Firefox bus name.
    // Match it by process, never by the tab title or the global default player.
    fn volume_player(&self, command: &Command) -> Option<u32> {
        let (key, single, gain) = match command {
            Command::Application(key, _) if key == mixer::SYSTEM_SOUNDS => return None,
            Command::Application(key, Setting::Volume(gain)) => (key, false, gain),
            Command::Stream(key, Setting::Volume(gain)) => (key, true, gain),
            _ => return None,
        };
        // Zero volume causes Waterfox to tear the stream down, leaving no
        // fader to turn back up. Boost also belongs to PipeWire alone.
        if *gain == 0. || *gain > 1. {
            return None;
        }
        let mut player = None;
        for (id, stream) in &self.streams {
            let Some(props) = self.nodes.get(id) else {
                continue;
            };
            let targeted = if single {
                stream.key == *key
            } else {
                self.app_key(props) == *key
            };
            if !targeted {
                continue;
            }
            if self.group_alerts.get() && self.is_alert(props) {
                return None;
            }
            if !matches!(
                self.app_property(props, "application.process.binary"),
                "waterfox" | "waterfox-bin"
            ) {
                return None;
            }
            let pid = self
                .app_property(props, "application.process.id")
                .parse::<u32>()
                .ok()?;
            if player.is_some_and(|previous| previous != pid) {
                return None;
            }
            player = Some(pid);
        }
        let pid = player?;
        // MPRIS selects a player, not a particular tab. Don't let a per-stream
        // adjustment change another stream from the same browser.
        if single
            && self.streams.iter().any(|(id, s)| {
                s.key != *key
                    && self.nodes.get(id).is_some_and(|p| {
                        self.app_property(p, "application.process.id").parse() == Ok(pid)
                    })
            })
        {
            return None;
        }
        Some(pid)
    }

    fn set_application(&self, key: &str, setting: Setting) -> Result<()> {
        let mut streams: Vec<_> = self
            .streams
            .iter()
            .filter(|(id, stream)| {
                self.nodes.get(id).is_some_and(|p| self.app_key(p) == key)
                    && !stream.controls.borrow().volumes.is_empty()
            })
            .map(|(_, stream)| stream)
            .collect();
        ensure!(!streams.is_empty(), "Application playback has ended");
        if matches!(setting, Setting::Balance(_)) {
            streams.retain(|s| s.controls.borrow().stereo().is_some());
            ensure!(
                !streams.is_empty(),
                "No controllable FL/FR playback streams above silence"
            );
        }
        if matches!(setting, Setting::Mute(_)) {
            ensure!(
                streams.iter().all(|s| s.controls.borrow().muted.is_some()),
                "Native mute is unavailable for one or more playback streams"
            );
        }
        for stream in streams {
            stream.apply(setting)?;
        }
        Ok(())
    }

    pub(super) fn set_starting_volume(&self, key: &str, gain: f32) -> Result<()> {
        self.node(key)
            .and_then(|id| self.output_control(id))
            .context("The output switched, but its starting volume is unavailable")?
            .apply(Setting::Volume(gain))
    }

    pub(super) fn select_default(&self, metadata: &Metadata, key: &str, input: bool) -> Result<()> {
        ensure!(
            metadata.writable,
            "The audio session does not allow changing its default device"
        );
        let id = self
            .node(key)
            .context("This device is no longer available")?;
        let property = if input {
            let props = &self.nodes[&id];
            ensure!(
                input_node(
                    prop(props, "media.class"),
                    key,
                    props.contains_key("device.id")
                ),
                "This device is not a capture input"
            );
            ensure!(!self.input_unavailable(id), "Input port is unavailable");
            if let Some(request) = &mut metadata.state.borrow_mut().output_request {
                request.keep_input = true;
            }
            "default.configured.audio.source"
        } else {
            ensure!(
                self.mixer_output(id),
                "This device is not a playback output"
            );
            metadata.request_output(self, key);
            "default.configured.audio.sink"
        };
        let value = serde_json::json!({"name": key}).to_string();
        metadata
            .proxy
            .set_property(0, property, Some("Spa:String:JSON"), Some(&value));
        Ok(())
    }
}

pub(super) fn display_name<'a>(props: &'a Properties, fallback: &'a str) -> &'a str {
    ["node.description", "node.nick", "media.name"]
        .iter()
        .map(|key| prop(props, key))
        .find(|v| !v.is_empty())
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tributary_sdk::model::AppProperty;

    #[test]
    fn games_use_their_own_names_for_mixing_and_capture() {
        let mut graph = Graph::default();
        graph.clients.insert(
            7,
            Properties::from([(
                "application.process.binary".into(),
                "wine64-preloader".into(),
            )]),
        );
        for (id, name) in [(10, "MOUSE.exe"), (11, "Other.exe"), (12, "MOUSE.exe")] {
            graph.nodes.insert(
                id,
                Properties::from([
                    ("media.class".into(), "Stream/Output/Audio".into()),
                    ("node.name".into(), name.into()),
                    ("application.name".into(), name.into()),
                    ("client.id".into(), "7".into()),
                ]),
            );
        }
        assert_eq!(
            graph.app_key(&graph.nodes[&10]),
            "application.name:MOUSE.exe"
        );
        assert_ne!(
            graph.app_key(&graph.nodes[&10]),
            graph.app_key(&graph.nodes[&11])
        );
        let endpoint = &graph.endpoints()[0];
        assert_eq!(endpoint.property, Some(AppProperty::Name));
        assert_eq!(endpoint.value.as_deref(), Some("MOUSE.exe"));
        assert_eq!(
            graph.matching_streams(AppProperty::Name, "MOUSE.exe"),
            &[10, 12]
        );
        assert_eq!(
            graph.matching_streams(AppProperty::Binary, "wine64-preloader"),
            &[10, 11, 12]
        );

        let client = graph.clients.get_mut(&7).unwrap();
        client.insert(
            "application.flatpak.id".into(),
            "com.valvesoftware.Steam".into(),
        );
        client.insert("application.id".into(), "org.valvesoftware.steam".into());
        assert_eq!(
            graph.app_key(&graph.nodes[&10]),
            "application.name:MOUSE.exe"
        );
        assert_eq!(graph.endpoints()[0].application_id, None);
        let mut steam = graph.nodes[&10].clone();
        steam.insert("application.name".into(), "Steam".into());
        assert_eq!(
            graph.app_key(&steam),
            "application.flatpak.id:com.valvesoftware.Steam"
        );
    }

    #[test]
    fn app_identity_changes_only_for_explicit_opted_in_alert_roles() {
        let graph = Graph::default();
        let mut node = Properties::from([
            ("application.name".into(), "Player".into()),
            ("media.role".into(), "Notification".into()),
        ]);
        assert_eq!(graph.app_key(&node), "application.name:Player");
        graph.group_alerts.set(true);
        for role in ["Notification", "Event"] {
            node.insert("media.role".into(), role.into());
            assert_eq!(graph.app_key(&node), mixer::SYSTEM_SOUNDS);
        }
        for role in ["", "Music", "Communication", "Alarm"] {
            node.insert("media.role".into(), role.into());
            assert_eq!(graph.app_key(&node), "application.name:Player");
        }
    }

    #[test]
    fn mute_all_reports_only_unavailable_physical_inputs() {
        let mut graph = Graph::default();
        assert!(graph.mute_all_inputs().is_err());
        for (id, key, class) in [
            (1, "speakers", "Audio/Sink"),
            (2, "mix", "Audio/Source/Virtual"),
            (3, "readonly", "Audio/Source"),
            (4, "locked", "Audio/Source"),
        ] {
            graph.nodes.insert(
                id,
                Properties::from([
                    ("node.name".into(), key.into()),
                    ("device.id".into(), "50".into()),
                    ("media.class".into(), class.into()),
                ]),
            );
        }
        let error = graph.mute_all_inputs().unwrap_err().to_string();
        assert!(error.contains("readonly, locked"));
        assert!(!error.contains("speakers") && !error.contains("mix"));
    }

    #[test]
    fn queue_coalesces_wakeups_and_reserves_a_refresh_under_load() {
        let (wake, reader) = UnixDatagram::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut queue = Queue {
            wake,
            pending: Vec::new(),
        };
        let command = || Message::Command(Command::Input("mic".into()), oneshot::channel().0);
        for _ in 0..128 {
            queue.send(command()).unwrap();
        }
        assert!(queue.send(command()).is_err());
        queue.send(Message::Refresh).unwrap();
        queue.send(Message::Refresh).unwrap();
        assert_eq!(queue.pending.len(), 129);
        assert_eq!(reader.recv(&mut [0]).unwrap(), 1);
        assert_eq!(
            reader.recv(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        queue.pending.clear();
        queue.send(Message::Refresh).unwrap();
        assert_eq!(reader.recv(&mut [0]).unwrap(), 1);
    }

    #[test]
    fn preserves_channel_balance_through_zero_and_discards_it_after_a_layout_change() {
        let mut controls = StreamControls::default();
        controls.set_volumes(&[0.2, 0.8]);
        assert_eq!(controls.scaled(0.4), [0.1, 0.4]);
        controls.set_volumes(&[0., 0.]);
        assert_eq!(controls.scaled(1.), [0.25, 1.]);
        controls.set_volumes(&[0.]);
        assert_eq!(controls.scaled(0.5), [0.5]);
    }

    #[test]
    fn balance_requires_an_identified_stereo_map_and_nonzero_gain() {
        let mut controls = StreamControls::default();
        controls.set_volumes(&[0.25, 1.]);
        assert!(controls.balanced(-1.).is_err());
        controls.left_index = Some(0);
        assert_eq!(controls.balance(), Some(0.75));
        controls.set_volumes(&[0., 0.]);
        assert_eq!(controls.balance(), None);
        assert!(controls.balanced(1.).is_err());
        assert_eq!(controls.scaled(0.5), [0.125, 0.5]);
        controls.set_volumes(&[0.25, 1., 0.5, 0.75]);
        assert!(controls.balanced(1.).is_err());
    }
}
