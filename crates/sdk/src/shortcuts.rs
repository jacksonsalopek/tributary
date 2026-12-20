//! User-assignable desktop and virtual audio actions.
mod playback;
use crate::model::Config;
use anyhow::{Result, bail, ensure};
pub use playback::PlaybackAction;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, str::FromStr};
use xkbcommon::xkb;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutBackend {
    Hyprland,
    Portal,
    Unavailable,
}

/// Labels are keyed by stable action ID. A desktop portal supplies its own localized labels.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ShortcutSettings {
    pub backend: ShortcutBackend,
    pub bindings: BTreeMap<String, String>,
    #[serde(default)]
    pub issues: BTreeMap<String, String>,
}

impl ShortcutSettings {
    pub fn new(backend: ShortcutBackend) -> Self {
        Self {
            backend,
            bindings: BTreeMap::new(),
            issues: BTreeMap::new(),
        }
    }
}

/// A recorded combination using a canonical XKB keysym. Display and parsing round-trip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShortcutChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub key: String,
}

impl ShortcutChord {
    pub fn new(ctrl: bool, alt: bool, shift: bool, super_key: bool, key: &str) -> Result<Self> {
        ensure!(
            !key.is_empty() && key.len() <= 64 && !key.contains('\0'),
            "Choose a valid key."
        );
        let sym = match key.to_ascii_lowercase().as_str() {
            "enter" => xkb::Keysym::Return,
            "pageup" => xkb::Keysym::Prior,
            "pagedown" => xkb::Keysym::Next,
            _ if key.chars().count() == 1 => {
                let c = key.chars().next().unwrap().to_ascii_lowercase();
                xkb::utf32_to_keysym(c.into())
            }
            _ => xkb::keysym_from_name(key, xkb::KEYSYM_CASE_INSENSITIVE),
        };
        let key = xkb::keysym_get_name(sym);
        ensure!(
            sym != xkb::Keysym::NoSymbol
                && !sym.is_modifier_key()
                && !key.is_empty()
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "Press a key such as M or F9 with your modifiers."
        );
        ensure!(
            ctrl || alt || super_key || sym.is_function_key() || key.starts_with("XF86"),
            "Include Ctrl, Alt or Super, or choose a function key."
        );
        Ok(Self {
            ctrl,
            alt,
            shift,
            super_key,
            key,
        })
    }
}

/// Candidate keys for an explicit automatic assignment. The desktop backend checks each
/// combination against the live compositor before registering it.
pub fn suggested_chords() -> impl Iterator<Item = ShortcutChord> {
    [false, true].into_iter().flat_map(|with_ctrl| {
        (1..=12)
            .map(|n| format!("F{n}"))
            .chain(('a'..='z').map(|key| key.to_string()))
            .chain(('0'..='9').map(|key| key.to_string()))
            .map(move |key| ShortcutChord {
                ctrl: with_ctrl,
                alt: true,
                shift: false,
                super_key: true,
                key,
            })
    })
}

impl ShortcutChord {
    /// XDG shortcuts use the XKB modifier names and the case-sensitive keysym.
    pub fn portal_trigger(&self) -> String {
        let mut keys = Vec::with_capacity(5);
        for (set, modifier) in [
            (self.ctrl, "CTRL"),
            (self.alt, "ALT"),
            (self.shift, "SHIFT"),
            (self.super_key, "LOGO"),
        ] {
            if set {
                keys.push(modifier);
            }
        }
        keys.push(&self.key);
        keys.join("+")
    }
}

impl FromStr for ShortcutChord {
    type Err = anyhow::Error;

    fn from_str(chord: &str) -> Result<Self> {
        let mut parts = chord.rsplit('+');
        let key = parts.next().unwrap_or_default();
        let (mut ctrl, mut alt, mut shift, mut super_key) = (false, false, false, false);
        for modifier in parts {
            let flag = match modifier.to_ascii_lowercase().as_str() {
                "ctrl" => &mut ctrl,
                "alt" => &mut alt,
                "shift" => &mut shift,
                "super" => &mut super_key,
                _ => bail!("Choose a valid shortcut combination."),
            };
            ensure!(!*flag, "Choose each modifier only once.");
            *flag = true;
        }
        Self::new(ctrl, alt, shift, super_key, key)
    }
}

impl fmt::Display for ShortcutChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (set, label) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.super_key, "Super"),
        ] {
            if set {
                write!(f, "{label}+")?;
            }
        }
        if self.key.len() == 1 {
            f.write_str(&self.key.to_ascii_uppercase())
        } else {
            f.write_str(&self.key)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutAction<'a> {
    QuickMixer,
    Playback(PlaybackAction),
    ToggleDevice(&'a str),
    ToggleSourceMute { device: &'a str, source: &'a str },
}

impl<'a> ShortcutAction<'a> {
    /// Stable portal identifier, independent of display names.
    pub fn id(self) -> String {
        match self {
            Self::QuickMixer => "quick-mixer".into(),
            Self::Playback(action) => action.id().into(),
            Self::ToggleDevice(id) => format!("device-{id}"),
            Self::ToggleSourceMute { device, source } => format!("source-{device}/{source}"),
        }
    }

    pub fn from_id(id: &'a str) -> Option<Self> {
        if id == "quick-mixer" {
            Some(Self::QuickMixer)
        } else if let Some(action) = PlaybackAction::from_id(id) {
            Some(Self::Playback(action))
        } else if let Some(device) = id.strip_prefix("device-") {
            Some(Self::ToggleDevice(device))
        } else {
            let (device, source) = id.strip_prefix("source-")?.split_once('/')?;
            Some(Self::ToggleSourceMute { device, source })
        }
    }

    /// Arguments for a desktop custom shortcut using `tributaryctl`.
    pub fn command_args(self) -> Vec<&'a str> {
        match self {
            Self::QuickMixer => vec!["quick-mixer"],
            Self::Playback(action) => vec![action.id()],
            Self::ToggleDevice(id) => vec!["toggle", id],
            Self::ToggleSourceMute { device, source } => {
                vec!["control", device, source, "toggle-mute"]
            }
        }
    }

    /// Apply a configuration action. Desktop actions are dispatched by the host. A stale binding for a deleted route is a no-op.
    pub fn activate(self, config: &mut Config) -> bool {
        match self {
            Self::QuickMixer | Self::Playback(_) => return false,
            Self::ToggleDevice(id) => {
                let Some(d) = config.device_mut(id) else {
                    return false;
                };
                d.enabled = !d.enabled;
            }
            Self::ToggleSourceMute { device, source } => {
                let Some(s) = config
                    .device_mut(device)
                    .and_then(|d| d.sources.iter_mut().find(|s| s.id == source))
                else {
                    return false;
                };
                s.controls.mute = !s.controls.mute;
            }
        }
        true
    }
}

pub fn actions(config: &Config) -> impl Iterator<Item = (ShortcutAction<'_>, String)> {
    config
        .devices
        .iter()
        .flat_map(|device| {
            std::iter::once((
                ShortcutAction::ToggleDevice(device.id.as_str()),
                format!("Toggle {}", device.name),
            ))
            .chain(device.sources.iter().map(move |source| {
                (
                    ShortcutAction::ToggleSourceMute {
                        device: &device.id,
                        source: &source.id,
                    },
                    format!("Mute or unmute {} in {}", source.name, device.name),
                )
            }))
        })
        .chain(std::iter::once((
            ShortcutAction::QuickMixer,
            "Open Quick Mixer".into(),
        )))
        .chain(
            PlaybackAction::ALL
                .into_iter()
                .map(|a| (ShortcutAction::Playback(a), a.label().into())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Device;

    #[test]
    fn opening_the_panel_needs_no_virtual_devices_or_config_changes() {
        let mut config = Config::default();
        config.devices.clear();
        let original = serde_json::to_value(&config).unwrap();
        for (action, _) in actions(&config) {
            assert_eq!(ShortcutAction::from_id(&action.id()), Some(action));
            assert_eq!(action.command_args(), [action.id()]);
        }
        let (action, _) = actions(&config).next().unwrap();
        assert_eq!(
            ShortcutAction::from_id(&action.id()),
            Some(ShortcutAction::QuickMixer)
        );
        assert_eq!(action.command_args(), ["quick-mixer"]);
        assert!(!ShortcutAction::QuickMixer.activate(&mut config));
        assert_eq!(serde_json::to_value(config).unwrap(), original);
    }

    #[test]
    fn shortcut_chords_round_trip_key_events_and_reject_incomplete_combinations() {
        for (input, display, keysym) in [
            ("alt+ctrl+m", "Ctrl+Alt+M", "m"),
            ("Shift+F9", "Shift+F9", "F9"),
            ("F12", "F12", "F12"),
            ("Super+enter", "Super+Return", "Return"),
            ("Ctrl+,", "Ctrl+comma", "comma"),
            ("Ctrl+plus", "Ctrl+plus", "plus"),
        ] {
            let chord: ShortcutChord = input.parse().unwrap();
            assert_eq!(chord.to_string(), display);
            assert_eq!(chord.key, keysym);
            assert_eq!(display.parse::<ShortcutChord>().unwrap(), chord);
        }
        for key in [
            "",
            "x",
            "Shift+x",
            "Alt+",
            "Ctrl+Ctrl+q",
            "Alt+Super_L",
            "Alt+not a key",
            "Ctrl+a\0",
        ] {
            assert!(key.parse::<ShortcutChord>().is_err(), "{key}");
        }
    }

    #[test]
    fn automatic_candidates_are_unique_and_have_portal_triggers() {
        let chords: Vec<_> = suggested_chords().collect();
        let mut allocated = std::collections::BTreeSet::new();
        for chord in &chords {
            assert!(allocated.insert(chord.to_string()));
            assert_eq!(&chord.to_string().parse::<ShortcutChord>().unwrap(), chord);
        }
        assert_eq!(chords[0].portal_trigger(), "ALT+LOGO+F1");
        assert_eq!(chords[12].portal_trigger(), "ALT+LOGO+a");
    }

    #[test]
    fn portal_and_command_bindings_identify_the_same_actions_after_rename() {
        let mut config = Config {
            devices: vec![Device::new("Mix", 2)],
            ..Config::default()
        };
        let original: Vec<_> = actions(&config).map(|(action, _)| action.id()).collect();
        config.devices[0].name = "Main mix".into();
        let renamed: Vec<_> = actions(&config).map(|(action, _)| action.id()).collect();
        assert_eq!(original, renamed);
        let toggle = ShortcutAction::from_id(&original[0]).unwrap();
        let mute = ShortcutAction::from_id(&original[1]).unwrap();
        let d = &config.devices[0];
        assert_eq!(toggle.command_args(), ["toggle", &d.id]);
        assert_eq!(
            mute.command_args(),
            ["control", &d.id, &d.sources[0].id, "toggle-mute"]
        );
        assert!(toggle.activate(&mut config) && mute.activate(&mut config));
        assert!(!config.devices[0].enabled && config.devices[0].sources[0].controls.mute);
        config.devices[0].sources.clear();
        assert!(!mute.activate(&mut config));
    }
}
