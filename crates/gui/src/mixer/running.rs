//! Desktop window identities complement playback streams. No titles or
//! process lists are needed, and a desktop entry alone never creates a strip.
use crate::{APP_ID, app_icons};
use async_channel::Sender;
use gio::prelude::*;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::Duration,
};
use tributary_sdk::{Endpoint, EndpointKind, mixer::PlaybackApp};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct App {
    pub id: String,
    pub name: String,
    aliases: Vec<String>,
}

fn normalize(id: &str) -> String {
    id.trim().trim_end_matches(".desktop").to_lowercase()
}

// Build this once per bank, instead of normalizing every pair of desktop
// windows and audio streams during each fader redraw.
#[derive(Default)]
pub(super) struct Playing(HashSet<String>);

impl Playing {
    fn insert(&mut self, name: &str) {
        let id = normalize(name);
        if !id.is_empty() {
            self.0.insert(id);
        }
    }

    pub(super) fn application(&mut self, app: &PlaybackApp) {
        self.insert(&app.name);
        if let Some((_, id)) = app.key.split_once(':') {
            self.insert(id);
        }
    }

    pub(super) fn endpoint(&mut self, e: &Endpoint) {
        if e.kind == EndpointKind::Application {
            self.insert(&e.name);
            for id in [&e.application_id, &e.value].into_iter().flatten() {
                self.insert(id);
            }
        }
    }

    pub(super) fn contains(&self, app: &App) -> bool {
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
                let label = id.rsplit('.').next().unwrap_or(&id);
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

pub(crate) async fn watch(sender: Sender<Vec<App>>, wayland: bool) {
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
