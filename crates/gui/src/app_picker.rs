//! Join active PipeWire streams with the installed application list.
use super::{
    Choice, Dialog, Sections, View, app_icons, mixer::running::Desktop, service::State,
    source_choice,
};
use gio::prelude::*;
use gpui::{Context, Entity, Subscription};
use std::collections::{HashMap, HashSet};
use tributary_sdk::{
    Endpoint, EndpointKind,
    model::{AppProperty, SourceKind},
};

#[derive(Clone)]
struct Candidate {
    name: String,
    display_name: String,
    desktop_id: Option<String>,
    icon: Option<String>,
    property: AppProperty,
    value: String,
    channels: usize,
}

impl Candidate {
    fn running(endpoint: &Endpoint) -> Option<Self> {
        if endpoint.kind != EndpointKind::Application {
            return None;
        }
        Some(Self {
            name: endpoint.name.clone(),
            display_name: endpoint.name.clone(),
            desktop_id: endpoint.application_id.clone(),
            icon: endpoint.icon_name.clone(),
            property: endpoint.property?,
            value: endpoint.value.clone()?,
            channels: endpoint.channels,
        })
    }

    fn installed(app: gio::AppInfo) -> Option<Self> {
        if !app.should_show() {
            return None;
        }
        let desktop = app.downcast_ref::<gio::DesktopAppInfo>()?;
        let name = desktop.locale_string("Name")?.to_string();
        let display_name = desktop
            .locale_string("X-GNOME-FullName")
            .map_or_else(|| name.clone(), Into::into);
        let (property, value) = if let Some(id) = desktop.string("X-Flatpak") {
            (AppProperty::Flatpak, id.to_string())
        } else if let Some(binary) = app_icons::desktop_binary(desktop) {
            (AppProperty::Binary, binary)
        } else {
            (AppProperty::Name, name.clone())
        };
        Some(Self {
            name,
            display_name,
            desktop_id: app.id().map(Into::into),
            icon: None,
            property,
            value,
            channels: 2,
        })
    }

    fn matching_desktop(&self, installed: &[Self]) -> Option<usize> {
        let unique = |matches: &dyn Fn(&Self) -> bool| {
            let mut candidates = installed
                .iter()
                .enumerate()
                .filter(|(_, candidate)| matches(candidate));
            let (first, _) = candidates.next()?;
            candidates.next().is_none().then_some(first)
        };
        let desktop_id = self
            .desktop_id
            .as_deref()
            .or_else(|| (self.property == AppProperty::Flatpak).then_some(self.value.as_str()));
        if let Some(id) = desktop_id {
            let id = id.trim_end_matches(".desktop");
            return unique(&|candidate| {
                candidate.desktop_id.as_deref().is_some_and(|other| {
                    other.trim_end_matches(".desktop").eq_ignore_ascii_case(id)
                }) || (candidate.property == AppProperty::Flatpak && candidate.value == id)
            });
        }
        if self.property != AppProperty::Name
            && let Some(index) = unique(&|candidate| {
                self.property == candidate.property && self.value == candidate.value
            })
        {
            return Some(index);
        }
        unique(&|candidate| {
            self.name.eq_ignore_ascii_case(&candidate.name)
                || self.name.eq_ignore_ascii_case(&candidate.display_name)
        })
    }
}

fn reconcile(
    mut running: Vec<Candidate>,
    installed: &[Candidate],
) -> (Vec<Candidate>, Vec<Candidate>) {
    // One live source captures all matching streams. Keep its actual rule and widest channel bank.
    running.sort_by_key(|app| std::cmp::Reverse(app.channels));
    let mut claimed = HashSet::new();
    let mut streams = HashSet::new();
    let mut rows = Vec::new();
    for mut app in running {
        if let Some(i) = app.matching_desktop(installed) {
            if !claimed.insert(i) {
                continue;
            }
            app.desktop_id.clone_from(&installed[i].desktop_id);
            app.display_name.clone_from(&installed[i].display_name);
        } else if !streams.insert((
            app.property.key(),
            app.value.clone(),
            app.desktop_id.clone(),
        )) {
            continue;
        }
        rows.push(app);
    }
    let remaining = installed
        .iter()
        .enumerate()
        .filter(|(i, _)| !claimed.contains(i))
        .map(|(_, app)| app.clone())
        .collect();
    (rows, remaining)
}

pub(super) struct Application {
    pub id: gpui::SharedString,
    pub identity: app_icons::Identity,
    pub idle: bool,
}

pub(super) struct Applications {
    device: String,
    catalog: Vec<Candidate>,
    desktop: Entity<Desktop>,
    _watch: Subscription,
    pub running: Vec<Choice>,
    pub installed: Vec<Choice>,
}

impl Applications {
    pub fn new(device: &str, state: &State, cx: &mut Context<View>) -> Self {
        let desktop = Desktop::shared(cx);
        let watch = cx.observe(&desktop, |view, _, cx| {
            if let Some(Dialog::Picker {
                sections: Sections::Sources { apps, .. },
                ..
            }) = &mut view.dialog
            {
                apps.refresh(&view.state, cx);
                cx.notify();
            }
        });
        // Enumerate and sort desktop files only once while this picker is open.
        let mut catalog: Vec<_> = gio::AppInfo::all()
            .into_iter()
            .filter_map(Candidate::installed)
            .collect();
        catalog.sort_by_cached_key(|app| (app.display_name.to_lowercase(), app.desktop_id.clone()));
        let mut apps = Self {
            device: device.into(),
            catalog,
            desktop,
            _watch: watch,
            running: Vec::new(),
            installed: Vec::new(),
        };
        apps.refresh(state, cx);
        apps
    }

    pub fn refresh(&mut self, state: &State, cx: &gpui::App) {
        let open = self
            .desktop
            .read(cx)
            .apps
            .iter()
            .map(|app| app.id.as_str())
            .collect();
        (self.running, self.installed) = choices(&self.device, state, &self.catalog, &open);
    }
}

fn choices(
    device: &str,
    state: &State,
    catalog: &[Candidate],
    open: &HashSet<&str>,
) -> (Vec<Choice>, Vec<Choice>) {
    let idle = state.idle_applications();
    let running = state
        .status
        .endpoints
        .iter()
        .filter_map(Candidate::running)
        .chain(idle.iter().map(|name| Candidate {
            name: name.clone(),
            display_name: name.clone(),
            desktop_id: None,
            icon: None,
            property: AppProperty::Name,
            value: name.clone(),
            channels: 2,
        }))
        .collect();
    let (running, installed) = reconcile(running, catalog);
    let mut counts = HashMap::new();
    for app in running.iter().chain(&installed) {
        *counts.entry(app.display_name.to_lowercase()).or_insert(0) += 1;
    }
    let choice = |app: Candidate, idle: bool| {
        let duplicate = counts[&app.display_name.to_lowercase()] > 1;
        let label = duplicate.then(|| {
            let detail = match app.desktop_id.as_deref() {
                Some(id) => id.trim_end_matches(".desktop"),
                None if app.property == AppProperty::Name => "Active stream",
                None => &app.value,
            };
            format!("{} · {detail}", app.display_name)
        });
        // Keep focus and pending clicks on the same rule when the list reorders.
        let id = format!("{:?}", (app.property, &app.value, &app.desktop_id));
        let kind = SourceKind::Application {
            property: app.property,
            value: app.value,
            mute_when_capturing: true,
        };
        let mut identity = app_icons::Identity::source(&kind, &app.display_name).unwrap();
        identity.set_hints(app.desktop_id, app.icon);
        let mut choice = source_choice(device, app.display_name, kind, app.channels);
        choice.app = Some(Application {
            id: id.into(),
            identity,
            idle,
        });
        if let Some(label) = label {
            choice.name = label;
        }
        choice
    };
    let mut running: Vec<_> = running
        .into_iter()
        .map(|app| {
            let is_idle = idle.contains(&app.name);
            choice(app, is_idle)
        })
        .collect();
    // Window IDs can move an existing desktop rule into the running group.
    // Only PipeWire supplies new capture rules or replaces a desktop rule.
    let mut remaining = Vec::new();
    for app in installed {
        if app
            .desktop_id
            .as_deref()
            .is_some_and(|id| open.contains(id.trim_end_matches(".desktop")))
        {
            running.push(choice(app, true));
        } else {
            remaining.push(choice(app, false));
        }
    }
    running.sort_by_cached_key(|row| row.name.to_lowercase());
    (running, remaining)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop(id: &str, name: &str, binary: &str) -> Candidate {
        Candidate {
            desktop_id: Some(id.into()),
            name: name.into(),
            display_name: name.into(),
            property: AppProperty::Binary,
            value: binary.into(),
            channels: 2,
            icon: None,
        }
    }

    fn stream(name: &str, channels: usize) -> Candidate {
        Candidate {
            name: name.into(),
            display_name: name.into(),
            property: AppProperty::Name,
            value: name.into(),
            desktop_id: None,
            icon: None,
            channels,
        }
    }

    #[test]
    fn installed_app_and_live_name_stream_share_one_source_using_the_live_capture_rule() {
        let (rows, installed) = reconcile(
            vec![stream("Waterfox", 1), stream("Waterfox", 6)],
            &[desktop("waterfox.desktop", "Waterfox", "waterfox-g")],
        );
        assert!(installed.is_empty());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].desktop_id.as_deref(), Some("waterfox.desktop"));
        assert_eq!(rows[0].channels, 6);
        assert_eq!(rows[0].property, AppProperty::Name);
        assert_eq!(rows[0].value, "Waterfox");
    }

    #[test]
    fn open_windows_and_idle_games_move_between_groups_without_duplicate_rules() {
        use std::sync::Arc;
        use tributary_sdk::mixer::MixerState;

        let catalog = [
            desktop("editor.desktop", "Editor", "editor"),
            desktop("game.desktop", "MOUSE.exe", "mouse"),
            desktop("player.desktop", "Player", "player"),
        ];
        let mut state = State::default();
        Arc::make_mut(&mut state.status).mixer = Some(MixerState {
            idle_applications: vec!["MOUSE.exe".into(), "Another.exe".into()],
            ..Default::default()
        });
        let open = HashSet::from(["editor", "game", "unknown"]);
        let (running, installed) = choices("mix", &state, &catalog, &open);
        let names = |rows: &[Choice]| rows.iter().map(|row| row.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&running), ["Another.exe", "Editor", "MOUSE.exe"]);
        assert!(running.iter().all(|row| row.app.as_ref().unwrap().idle));
        assert_eq!(names(&installed), ["Player"]);

        let (closed, restored) = choices("mix", &State::default(), &catalog, &HashSet::new());
        assert!(closed.is_empty());
        assert_eq!(names(&restored), ["Editor", "MOUSE.exe", "Player"]);
        assert!(restored.iter().all(|row| !row.app.as_ref().unwrap().idle));
        assert_eq!(
            running[1].app.as_ref().unwrap().id,
            restored[0].app.as_ref().unwrap().id
        );
    }

    #[test]
    fn same_name_apps_stay_distinct_and_only_the_exact_running_desktop_is_replaced() {
        let catalog = [
            desktop("org.example.one.desktop", "Recorder", "one"),
            desktop("org.example.two.desktop", "Recorder", "two"),
        ];
        let mut active = stream("Recorder", 4);
        active.desktop_id = Some("org.example.two".into());
        let (running, installed) = reconcile(vec![active], &catalog);
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].value, "one");
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].property, AppProperty::Name);
        assert_eq!(running[0].channels, 4);
        let (running, installed) = reconcile(vec![stream("Recorder", 4)], &catalog);
        assert_eq!(
            (running.len(), installed.len()),
            (1, 2),
            "an ambiguous stream cannot identify either installed app"
        );
        let mut unknown = stream("Recorder", 2);
        unknown.desktop_id = Some("org.example.three".into());
        let (running, installed) = reconcile(vec![unknown], &catalog);
        assert_eq!((running.len(), installed.len()), (1, 2));
        let mut flatpak = stream("Recorder", 2);
        flatpak.property = AppProperty::Flatpak;
        flatpak.value = "org.example.third".into();
        let (running, installed) = reconcile(vec![flatpak], &catalog[..1]);
        assert_eq!((running.len(), installed.len()), (1, 1));
    }

    #[test]
    fn a_dbus_activatable_entry_without_exec_matches_its_running_stream() {
        let keyfile = gio::glib::KeyFile::new();
        keyfile
            .load_from_data(
                "[Desktop Entry]\nType=Application\nName=Desk Recorder\nDBusActivatable=true\n",
                gio::glib::KeyFileFlags::NONE,
            )
            .unwrap();
        let entry = gio::DesktopAppInfo::from_keyfile(&keyfile).unwrap();
        let candidate = Candidate::installed(entry.upcast()).unwrap();
        assert_eq!(candidate.property, AppProperty::Name);
        let (running, installed) = reconcile(vec![stream("Desk Recorder", 2)], &[candidate]);
        assert_eq!((running.len(), installed.len()), (1, 0));
    }
}
