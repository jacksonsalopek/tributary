//! Desktop window identities complement playback streams. No titles or
//! process lists are needed, and a desktop entry alone never creates a strip.
use crate::{APP_ID, app_icons};
use async_channel::Sender;
use gio::prelude::*;
use gpui::{AppContext, Context, Entity, Global, Task, WeakEntity};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::Duration,
};
use tributary_sdk::{
    Endpoint, EndpointKind,
    mixer::{MixerState, PlaybackApp, PlaybackStream},
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct App {
    pub id: String,
    pub name: String,
    aliases: Vec<String>,
}

// Share one desktop subscription across both mixers and Add Source.
struct SharedDesktop(WeakEntity<Desktop>);
impl Global for SharedDesktop {}

pub(crate) struct Desktop {
    pub apps: Vec<App>,
    _watch: Task<()>,
}

impl Desktop {
    pub fn shared<V: 'static>(cx: &mut Context<V>) -> Entity<Self> {
        cx.try_global::<SharedDesktop>()
            .and_then(|shared| shared.0.upgrade())
            .unwrap_or_else(|| {
                let desktop = cx.new(Self::new);
                cx.set_global(SharedDesktop(desktop.downgrade()));
                desktop
            })
    }

    pub fn subscribe<V: 'static>(cx: &mut Context<V>) -> Entity<Self> {
        let desktop = Self::shared(cx);
        cx.observe(&desktop, |_, _, cx| cx.notify()).detach();
        desktop
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let (sender, receiver) = async_channel::bounded(1);
        let running = cx.background_spawn(watch(sender, cx.compositor_name() == "Wayland"));
        let task = cx.spawn(async move |desktop, cx| {
            let _running = running;
            while let Ok(apps) = receiver.recv().await {
                if desktop
                    .update(cx, |this, cx| {
                        this.apps = apps;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            apps: Vec::new(),
            _watch: task,
        }
    }
}

pub(crate) enum Channel<'a> {
    App(&'a PlaybackApp, Option<&'a Endpoint>),
    Stream(usize, &'a PlaybackStream),
    ReadOnly(&'a Endpoint),
    Idle { id: &'a str, name: &'a str },
}

impl Channel<'_> {
    pub fn id(&self) -> String {
        match self {
            Self::App(app, _) => app.key.clone(),
            Self::Stream(_, stream) => stream.key.clone(),
            Self::ReadOnly(endpoint) => format!("endpoint-{}", endpoint.node),
            Self::Idle { id, .. } => format!("idle-{id}"),
        }
    }
}

/// Both mixers use the same membership and precedence. Pinning in Quick
/// Mixer and expanding a stream group only affect that window's ordering.
pub(crate) fn channels<'a>(
    mixer: &'a MixerState,
    endpoints: &'a [Endpoint],
    desktop: &'a [App],
    games: Option<&crate::steam::Games>,
    expanded: Option<&str>,
    pinned: Option<&BTreeSet<String>>,
) -> Vec<Channel<'a>> {
    let mut playing = Playing::default();
    let mut represented = HashSet::new();
    let mut by_name = HashMap::new();
    for e in endpoints
        .iter()
        .filter(|e| e.kind == EndpointKind::Application)
    {
        by_name.entry(e.name.as_str()).or_insert(e);
        playing.endpoint(e);
        if let Some(game) = games.and_then(|g| g.find(&e.name)) {
            playing.insert(&game.class);
        }
    }
    let mut apps: Vec<_> = mixer.applications.iter().collect();
    if let Some(pinned) = pinned.filter(|keys| !keys.is_empty()) {
        apps.sort_by_key(|app| !pinned.contains(&app.key));
    }
    let mut channels = Vec::new();
    for app in apps {
        represented.insert(app.name.to_lowercase());
        playing.application(app);
        channels.push(Channel::App(app, by_name.get(app.name.as_str()).copied()));
        if expanded == Some(&app.key) {
            channels.extend(
                app.streams
                    .iter()
                    .enumerate()
                    .map(|(i, s)| Channel::Stream(i, s)),
            );
        }
    }
    for e in endpoints {
        if e.kind == EndpointKind::Application && represented.insert(e.name.to_lowercase()) {
            channels.push(Channel::ReadOnly(e));
        }
    }
    for name in &mixer.idle_applications {
        if represented.insert(name.to_lowercase()) {
            playing.insert(name);
            if let Some(game) = games.and_then(|g| g.find(name)) {
                playing.insert(&game.class);
            }
            channels.push(Channel::Idle { id: name, name });
        }
    }
    for app in desktop {
        if !playing.contains(app) {
            channels.push(Channel::Idle {
                id: &app.id,
                name: &app.name,
            });
        }
    }
    channels
}

fn normalize(id: &str) -> String {
    id.trim().trim_end_matches(".desktop").to_lowercase()
}

// Build this once per bank, instead of normalizing every pair of desktop
// windows and audio streams during each fader redraw.
#[derive(Default)]
struct Playing(HashSet<String>);

impl Playing {
    fn insert(&mut self, name: &str) {
        let id = normalize(name);
        if !id.is_empty() {
            self.0.insert(id);
        }
    }

    fn application(&mut self, app: &PlaybackApp) {
        self.insert(&app.name);
        if let Some((_, id)) = app.key.split_once(':') {
            self.insert(id);
        }
    }

    fn endpoint(&mut self, e: &Endpoint) {
        self.insert(&e.name);
        for id in [&e.application_id, &e.value].into_iter().flatten() {
            self.insert(id);
        }
    }

    fn contains(&self, app: &App) -> bool {
        self.0.contains(&normalize(&app.id))
            || self.0.contains(&normalize(&app.name))
            || app.aliases.iter().any(|id| self.0.contains(id))
    }
}

#[derive(Default)]
struct Catalog(HashMap<String, App>);

impl Catalog {
    fn load() -> Self {
        let mut catalog = Self::default();
        for info in gio::AppInfo::all().into_iter().filter(|a| a.should_show()) {
            let Some(desktop) = info.downcast_ref::<gio::DesktopAppInfo>() else {
                continue;
            };
            let Some(id) = info.id() else { continue };
            let id = id.trim_end_matches(".desktop").to_owned();
            let name = info.name().to_string();
            let aliases = [
                Some(id.clone()),
                Some(name.clone()),
                desktop.startup_wm_class().map(Into::into),
                desktop.string("X-Flatpak").map(Into::into),
                app_icons::desktop_binary(desktop),
            ]
            .into_iter()
            .flatten()
            .map(|key| normalize(&key))
            .filter(|id| !id.is_empty())
            .collect::<Vec<_>>();
            let app = App { id, name, aliases };
            for key in &app.aliases {
                if *key == normalize(&app.id) {
                    catalog.0.insert(key.clone(), app.clone());
                } else {
                    catalog.0.entry(key.clone()).or_insert_with(|| app.clone());
                }
            }
        }
        catalog
    }

    fn resolve(&self, ids: impl IntoIterator<Item = String>) -> Vec<App> {
        let mut apps = BTreeMap::new();
        for id in ids {
            let key = normalize(&id);
            if key.is_empty() || key == normalize(APP_ID) || key == "tributary" {
                continue;
            }
            let app = self.0.get(&key).cloned().unwrap_or_else(|| {
                let label = if crate::steam::is_executable(&id) {
                    &id
                } else {
                    id.rsplit('.').next().unwrap_or(&id)
                };
                App {
                    name: label.to_owned(),
                    id,
                    aliases: Vec::new(),
                }
            });
            if !app.id.eq_ignore_ascii_case(APP_ID) {
                apps.insert(normalize(&app.id), app);
            }
        }
        let mut apps: Vec<_> = apps.into_values().collect();
        apps.sort_by_cached_key(|a| a.name.to_lowercase());
        apps
    }
}

async fn watch(sender: Sender<Vec<App>>, wayland: bool) {
    let catalog = Catalog::load();
    // Some compositors do not expose other windows. Live PipeWire streams
    // remain independently available through the audio service.
    if wayland {
        let _ = wayland::watch(&catalog, &sender).await;
    } else {
        let _ = x11(&catalog, &sender).await;
    }
}

async fn x11(catalog: &Catalog, sender: &Sender<Vec<App>>) -> anyhow::Result<()> {
    use x11rb::{
        connection::Connection,
        properties::WmClass,
        protocol::xproto::{AtomEnum, ConnectionExt, MapState},
    };
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let atom = conn.intern_atom(false, b"_NET_CLIENT_LIST")?.reply()?.atom;
    let mut previous = BTreeSet::new();
    loop {
        let clients = conn
            .get_property(false, root, atom, AtomEnum::WINDOW, 0, u32::MAX)?
            .reply()?;
        let managed = clients.value32().is_some();
        let windows: Vec<_> = match clients.value32() {
            Some(ids) => ids.collect(),
            None => conn.query_tree(root)?.reply()?.children,
        };
        let mut ids = BTreeSet::new();
        for window in windows {
            if !managed
                && !conn
                    .get_window_attributes(window)?
                    .reply()
                    .is_ok_and(|a| !a.override_redirect && a.map_state == MapState::VIEWABLE)
            {
                continue;
            }
            if let Ok(Some(class)) = WmClass::get(&conn, window)?.reply() {
                ids.insert(String::from_utf8_lossy(class.class()).into_owned());
            }
        }
        if ids != previous {
            sender.send(catalog.resolve(ids.iter().cloned())).await?;
            previous = ids;
        }
        gpui::Timer::after(Duration::from_secs(1)).await;
    }
}

mod wayland {
    use super::*;
    use wayland_client::{
        Connection, Dispatch, Proxy, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::wl_registry,
    };
    use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1::{self as handle, ExtForeignToplevelHandleV1 as Handle},
        ext_foreign_toplevel_list_v1::{self as list, ExtForeignToplevelListV1 as List},
    };

    #[derive(Default)]
    struct Windows {
        ids: HashMap<wayland_client::backend::ObjectId, String>,
        finished: bool,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Windows {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<List, ()> for Windows {
        fn event(
            state: &mut Self,
            _: &List,
            event: list::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let list::Event::Finished = event {
                state.finished = true;
            }
        }
        wayland_client::event_created_child!(Windows, List, [list::EVT_TOPLEVEL_OPCODE => (Handle, ())]);
    }
    impl Dispatch<Handle, ()> for Windows {
        fn event(
            state: &mut Self,
            handle: &Handle,
            event: handle::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                handle::Event::AppId { app_id } => {
                    state.ids.insert(handle.id(), app_id);
                }
                handle::Event::Closed => {
                    state.ids.remove(&handle.id());
                    handle.destroy();
                }
                _ => {}
            }
        }
    }

    pub(super) async fn watch(catalog: &Catalog, sender: &Sender<Vec<App>>) -> anyhow::Result<()> {
        let conn = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<Windows>(&conn)?;
        let _list: List = globals.bind(&queue.handle(), 1..=1, ())?;
        let socket = async_io::Async::new(conn.clone())?;
        let mut windows = Windows::default();
        let mut previous = Vec::new();
        loop {
            queue.dispatch_pending(&mut windows)?;
            if windows.finished {
                break;
            }
            let apps = catalog.resolve(windows.ids.values().cloned());
            if apps != previous {
                sender.send(apps.clone()).await?;
                previous = apps;
            }
            queue.flush()?;
            if let Some(read) = queue.prepare_read() {
                socket.readable().await?;
                read.read()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unregistered_windows_keep_the_executable_name_until_playback_starts() {
        let windows = Catalog::default().resolve(["Other.exe".into(), "MOUSE.exe".into()]);
        assert_eq!(windows[0].name, "MOUSE.exe");
        assert_eq!(windows[1].name, "Other.exe");
        let idle = MixerState {
            idle_applications: vec!["MOUSE.exe".into()],
            ..Default::default()
        };
        assert_eq!(channels(&idle, &[], &[], None, None, None).len(), 1);
        assert_eq!(channels(&idle, &[], &windows, None, None, None).len(), 2);
        let mixer = MixerState {
            applications: vec![PlaybackApp {
                key: "application.name:MOUSE.exe".into(),
                name: "MOUSE.exe".into(),
                gain: 1.,
                streams: vec![],
            }],
            ..Default::default()
        };
        let rows = channels(&mixer, &[], &windows, None, None, None);
        assert!(matches!(
            &rows[..],
            [
                Channel::App(..),
                Channel::Idle {
                    name: "Other.exe",
                    ..
                }
            ]
        ));
    }

    #[test]
    fn both_mixers_include_each_playing_read_only_and_idle_app_once() {
        let app = |name: &str| PlaybackApp {
            key: format!("application.id:{name}"),
            name: name.into(),
            gain: 1.,
            streams: vec![],
        };
        let mixer = MixerState {
            applications: vec![app("Browser"), app("Music")],
            ..Default::default()
        };
        let endpoint = |name: &str, id: &str| Endpoint {
            name: name.into(),
            node: format!("{id}-node"),
            application_id: Some(id.into()),
            kind: EndpointKind::Application,
            channels: 2,
            channel_positions: vec![],
            channel_names: vec![],
            icon_name: None,
            property: None,
            value: None,
        };
        let endpoints = [
            endpoint("Music", "org.example.Player"),
            endpoint("Podcast", "org.example.Radio"),
            endpoint("PODCAST", "org.example.Radio2"),
            Endpoint {
                kind: EndpointKind::Output,
                ..endpoint("Speakers", "sink")
            },
        ];
        let desktop = Catalog::default().resolve([
            "Browser.desktop".into(),
            "org.example.Player".into(),
            "org.example.Radio".into(),
            "org.example.Radio2".into(),
            "Notebook".into(),
        ]);
        let pins = BTreeSet::from([
            mixer.applications[1].key.clone(),
            "application.id:Closed".into(),
        ]);
        let full = channels(&mixer, &endpoints, &desktop, None, None, None);
        let quick = channels(&mixer, &endpoints, &desktop, None, None, Some(&pins));
        for (rows, music) in [(&full, 1), (&quick, 0)] {
            assert_eq!(rows.len(), 4);
            assert!(
                matches!(rows[music], Channel::App(a, Some(e)) if a.name == "Music" && e == &endpoints[0])
            );
            assert!(matches!(rows[1 - music], Channel::App(a, None) if a.name == "Browser"));
            assert!(matches!(rows[2], Channel::ReadOnly(e) if e == &endpoints[1]));
            assert!(matches!(
                rows[3],
                Channel::Idle {
                    name: "Notebook",
                    ..
                }
            ));
        }
        let silent = MixerState::default();
        let idle = channels(&silent, &[], &desktop, None, None, None);
        assert_eq!(idle.len(), desktop.len());
        assert!(idle.iter().all(|row| matches!(row, Channel::Idle { .. })));
    }

    #[test]
    fn only_open_apps_are_included_and_duplicate_windows_merge() {
        let app = App {
            id: "org.example.Music".into(),
            name: "Player".into(),
            aliases: vec!["music-player".into()],
        };
        let catalog = Catalog(HashMap::from([
            ("music-player".into(), app.clone()),
            ("org.example.music".into(), app.clone()),
        ]));
        assert!(catalog.resolve([]).is_empty());
        assert_eq!(
            catalog.resolve([
                APP_ID.into(),
                "music-player".into(),
                "org.example.Music.desktop".into(),
                "".into()
            ]),
            std::slice::from_ref(&app)
        );
        let mut playing = Playing::default();
        playing.application(&PlaybackApp {
            name: "Music stream".into(),
            key: "application.process.binary:music-player".into(),
            gain: 1.,
            streams: vec![],
        });
        assert!(playing.contains(&app));
    }
}
