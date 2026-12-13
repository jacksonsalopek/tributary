//! User-assignable actions for virtual audio devices.
use crate::model::Config;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutAction<'a> {
    ToggleDevice(&'a str),
    ToggleSourceMute { device: &'a str, source: &'a str },
}

impl<'a> ShortcutAction<'a> {
    /// Stable portal identifier, independent of display names.
    pub fn id(self) -> String {
        match self {
            Self::ToggleDevice(id) => format!("device-{id}"),
            Self::ToggleSourceMute { device, source } => format!("source-{device}/{source}"),
        }
    }

    pub fn from_id(id: &'a str) -> Option<Self> {
        if let Some(device) = id.strip_prefix("device-") {
            Some(Self::ToggleDevice(device))
        } else {
            let (device, source) = id.strip_prefix("source-")?.split_once('/')?;
            Some(Self::ToggleSourceMute { device, source })
        }
    }

    /// Arguments for a desktop custom shortcut using `tributaryctl`.
    pub fn command_args(self) -> Vec<&'a str> {
        match self {
            Self::ToggleDevice(id) => vec!["toggle", id],
            Self::ToggleSourceMute { device, source } => {
                vec!["control", device, source, "toggle-mute"]
            }
        }
    }

    /// Apply an activation. A stale binding for a deleted route is a no-op.
    pub fn activate(self, config: &mut Config) -> bool {
        match self {
            Self::ToggleDevice(id) => {
                let Some(d) = config.devices.iter_mut().find(|d| d.id == id) else {
                    return false;
                };
                d.enabled = !d.enabled;
            }
            Self::ToggleSourceMute { device, source } => {
                let Some(s) = config
                    .devices
                    .iter_mut()
                    .find(|d| d.id == device)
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
    config.devices.iter().flat_map(|device| {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Device;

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
