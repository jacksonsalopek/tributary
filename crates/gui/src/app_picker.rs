//! Join active PipeWire streams with the installed application list.
use super::{Choice, app_icons, source_choice};
use gio::prelude::*;
use std::collections::{HashMap, HashSet};
use tributary_sdk::{
    Endpoint, EndpointKind,
    model::{AppProperty, SourceKind},
};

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

fn reconcile(mut running: Vec<Candidate>, installed: Vec<Candidate>) -> Vec<Candidate> {
    // One live source captures all matching streams. Keep its actual rule and widest channel bank.
    running.sort_by_key(|app| std::cmp::Reverse(app.channels));
    let mut claimed = HashSet::new();
    let mut streams = HashSet::new();
    let mut rows = Vec::new();
    for mut app in running {
        if let Some(i) = app.matching_desktop(&installed) {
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
    rows.extend(
        installed
            .into_iter()
            .enumerate()
            .filter_map(|(i, app)| (!claimed.contains(&i)).then_some(app)),
    );
    rows.sort_by_cached_key(|app| (app.display_name.to_lowercase(), app.desktop_id.clone()));
    rows
}

pub fn choices(device: &str, endpoints: &[Endpoint]) -> Vec<Choice> {
    let installed = gio::AppInfo::all()
        .into_iter()
        .filter_map(Candidate::installed)
        .collect();
    let running = endpoints.iter().filter_map(Candidate::running).collect();
    let apps = reconcile(running, installed);
    let mut counts = HashMap::new();
    for app in &apps {
        *counts.entry(app.display_name.to_lowercase()).or_insert(0) += 1;
    }
    apps.into_iter()
        .map(|app| {
            let duplicate = counts[&app.display_name.to_lowercase()] > 1;
            let label = duplicate.then(|| {
                let detail = match app.desktop_id.as_deref() {
                    Some(id) => id.trim_end_matches(".desktop"),
                    None if app.property == AppProperty::Name => "Active stream",
                    None => &app.value,
                };
                format!("{} · {detail}", app.display_name)
            });
            let mut choice = source_choice(
                device,
                app.display_name,
                SourceKind::Application {
                    property: app.property,
                    value: app.value,
                    mute_when_capturing: true,
                },
                app.channels,
            );
            if let Some(identity) = &mut choice.app {
                identity.set_hints(app.desktop_id, app.icon);
            }
            if let Some(label) = label {
                choice.name = label;
            }
            choice
        })
        .collect()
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
        let rows = reconcile(
            vec![stream("Waterfox", 1), stream("Waterfox", 6)],
            vec![desktop("waterfox.desktop", "Waterfox", "waterfox-g")],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].desktop_id.as_deref(), Some("waterfox.desktop"));
        assert_eq!(rows[0].channels, 6);
        assert_eq!(rows[0].property, AppProperty::Name);
        assert_eq!(rows[0].value, "Waterfox");
    }

    #[test]
    fn same_name_apps_stay_distinct_and_only_the_exact_running_desktop_is_replaced() {
        let installed = || {
            vec![
                desktop("org.example.one.desktop", "Recorder", "one"),
                desktop("org.example.two.desktop", "Recorder", "two"),
            ]
        };
        let mut active = stream("Recorder", 4);
        active.desktop_id = Some("org.example.two".into());
        let rows = reconcile(vec![active], installed());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].value, "one");
        assert_eq!(rows[1].property, AppProperty::Name);
        assert_eq!(rows[1].channels, 4);
        let rows = reconcile(vec![stream("Recorder", 4)], installed());
        assert_eq!(
            rows.len(),
            3,
            "an ambiguous stream cannot identify either installed app"
        );
        let mut unknown = stream("Recorder", 2);
        unknown.desktop_id = Some("org.example.three".into());
        assert_eq!(reconcile(vec![unknown], installed()).len(), 3);
        let mut flatpak = stream("Recorder", 2);
        flatpak.property = AppProperty::Flatpak;
        flatpak.value = "org.example.third".into();
        assert_eq!(
            reconcile(
                vec![flatpak],
                vec![desktop("one.desktop", "Recorder", "one")]
            )
            .len(),
            2
        );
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
        assert_eq!(
            reconcile(vec![stream("Desk Recorder", 2)], vec![candidate]).len(),
            1
        );
    }
}
