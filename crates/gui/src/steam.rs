//! Steam's game shortcuts describe windows and artwork, never audio policy.
//! A title match may improve a label but must not choose a capture target.
use gio::glib;
use std::{collections::HashMap, path::PathBuf};

pub fn flatpak_data() -> PathBuf {
    glib::home_dir().join(".var/app/com.valvesoftware.Steam/data")
}

pub struct Game {
    pub title: String,
    pub icon: String,
    pub class: String,
}

#[derive(Default)]
pub struct Games {
    windows: HashMap<String, Game>,
    executables: HashMap<String, Option<String>>,
}

impl gpui::Global for Games {}

impl Games {
    pub fn load() -> Self {
        let mut games = Self::default();
        for root in [glib::user_data_dir(), flatpak_data()] {
            let Ok(files) = std::fs::read_dir(root.join("applications")) else {
                continue;
            };
            for entry in files.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|ext| ext != "desktop") || !path.is_file() {
                    continue;
                }
                // The Steam Flatpak writes shortcuts under its own data
                // directory. Their Exec command needn't exist on the host.
                let file = glib::KeyFile::new();
                if file.load_from_file(path, glib::KeyFileFlags::NONE).is_ok()
                    && let Ok(icon) = file.string("Desktop Entry", "Icon")
                    && let Ok(title) = file.locale_string("Desktop Entry", "Name", None)
                {
                    games.insert(&title, &icon);
                }
            }
        }
        games
    }

    fn insert(&mut self, title: &str, icon: &str) {
        let Some(id) = icon
            .strip_prefix("steam_icon_")
            .and_then(|s| s.parse::<u32>().ok())
        else {
            return;
        };
        let class = format!("steam_app_{id}");
        // Proton often reports just the executable, without a subtitle.
        // Only accept a unique, case-insensitive match to the full stem.
        let stem = title.split(':').next().unwrap_or_default().trim();
        if stem.is_empty() {
            return;
        }
        self.executables
            .entry(format!("{}.exe", stem.to_lowercase()))
            .and_modify(|old| {
                if old.as_ref() != Some(&class) {
                    *old = None;
                }
            })
            .or_insert_with(|| Some(class.clone()));
        self.windows.insert(
            class.clone(),
            Game {
                title: title.into(),
                icon: icon.into(),
                class,
            },
        );
    }

    pub fn find(&self, name: &str) -> Option<&Game> {
        self.windows.get(name).or_else(|| {
            if !is_executable(name) {
                return None;
            }
            self.windows
                .get(self.executables.get(&name.to_lowercase())?.as_ref()?)
        })
    }
}

pub fn is_executable(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
}

pub fn title<'a>(name: &'a str, cx: &'a gpui::App) -> &'a str {
    cx.try_global::<Games>()
        .and_then(|games| games.find(name))
        .map_or(name, |game| &game.title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_links_a_window_and_unique_executable_but_never_guesses_between_games() {
        let mut games = Games::default();
        games.insert("MOUSE: P.I. For Hire", "steam_icon_2416450");
        games.insert("MOUSE: P.I. For Hire", "steam_icon_2416450");
        assert_eq!(games.find("mouse.EXE").unwrap().class, "steam_app_2416450");
        assert!(games.find("MouseHelper.exe").is_none());
        games.insert("MOUSE: Another game", "steam_icon_123");
        assert!(games.find("MOUSE.exe").is_none());
        assert_eq!(
            games.find("steam_app_2416450").unwrap().title,
            "MOUSE: P.I. For Hire"
        );
    }
}
