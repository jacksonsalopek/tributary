use super::OLED;
use gio::glib;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSource {
    Hyprland,
    Omarchy,
    Gtk,
    #[default]
    #[serde(other)]
    Auto,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    Light,
    Dark,
    #[default]
    #[serde(other)]
    Match,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Preferences {
    pub system: bool,
    pub source: ThemeSource,
    pub mode: ColorMode,
    pub primary: u32,
    pub minimal: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            system: true,
            source: ThemeSource::Auto,
            mode: ColorMode::Match,
            primary: OLED.accent,
            minimal: false,
        }
    }
}

impl Preferences {
    pub(super) fn load(path: &Path) -> Self {
        let mut prefs: Self = fs::read(path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        if prefs.primary > 0xffffff {
            prefs.primary = OLED.accent;
        }
        prefs
    }

    pub(super) fn save(&self, path: &Path) -> anyhow::Result<()> {
        if self.primary > 0xffffff {
            anyhow::bail!("Choose a six-digit RGB color.");
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        glib::file_set_contents(path, &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_partial_and_full_preferences_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tributary/appearance.json");
        assert_eq!(Preferences::load(&path), Preferences::default());
        let prefs = Preferences {
            system: false,
            source: ThemeSource::Omarchy,
            mode: ColorMode::Light,
            primary: 0x449922,
            minimal: true,
        };
        prefs.save(&path).unwrap();
        assert_eq!(Preferences::load(&path), prefs);
        assert!(
            Preferences {
                primary: u32::MAX,
                ..prefs
            }
            .save(&path)
            .is_err()
        );
        assert_eq!(Preferences::load(&path), prefs);
        fs::write(
            &path,
            r#"{"minimal":true,"source":"future","primary":16777216}"#,
        )
        .unwrap();
        assert_eq!(
            Preferences::load(&path),
            Preferences {
                minimal: true,
                ..Preferences::default()
            }
        );
        fs::write(&path, "{").unwrap();
        assert_eq!(Preferences::load(&path), Preferences::default());
    }
}
