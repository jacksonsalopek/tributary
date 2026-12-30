//! One set of playback actions for the tray, portal and custom keybindings.
use crate::{
    Client, EndpointKind,
    mixer::{MAX_PLAYBACK_GAIN, desktop_gain, desktop_percent},
};
use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackAction {
    Louder,
    Quieter,
    FineLouder,
    FineQuieter,
    ToggleMute,
    ToggleInputMute,
    MuteAllInputs,
    NextOutput,
    NextInput,
}

impl PlaybackAction {
    pub const ALL: [Self; 9] = [
        Self::Louder,
        Self::Quieter,
        Self::FineLouder,
        Self::FineQuieter,
        Self::ToggleMute,
        Self::ToggleInputMute,
        Self::MuteAllInputs,
        Self::NextOutput,
        Self::NextInput,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Louder => "volume-up",
            Self::Quieter => "volume-down",
            Self::FineLouder => "volume-up-fine",
            Self::FineQuieter => "volume-down-fine",
            Self::ToggleMute => "toggle-output-mute",
            Self::ToggleInputMute => "toggle-input-mute",
            Self::MuteAllInputs => "mute-all-inputs",
            Self::NextOutput => "next-output",
            Self::NextInput => "next-input",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Louder => "Raise volume",
            Self::Quieter => "Lower volume",
            Self::FineLouder => "Raise volume by 1%",
            Self::FineQuieter => "Lower volume by 1%",
            Self::ToggleMute => "Mute or unmute output",
            Self::ToggleInputMute => "Mute or unmute selected input",
            Self::MuteAllInputs => "Mute all physical inputs",
            Self::NextOutput => "Cycle outputs",
            Self::NextInput => "Cycle inputs",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }

    /// Resolve the current target once. A disconnected device must never
    /// redirect an in-flight adjustment to the next default.
    pub fn apply(self, client: &Client) -> Result<()> {
        let status = client.status()?;
        ensure!(status.connected, "Audio service disconnected");
        let mixer = status.mixer.context("Desktop controls unavailable")?;
        let selected = mixer.selected_output.as_deref();
        let delta = match self {
            Self::MuteAllInputs => return client.mute_all_inputs(),
            Self::ToggleInputMute => {
                let input = mixer
                    .inputs
                    .iter()
                    .find(|i| Some(&i.key) == mixer.selected_input.as_ref())
                    .context("Choose an input first")?;
                return client
                    .set_input_mute(&input.key, !input.muted.context("Input mute unavailable")?);
            }
            Self::NextInput => {
                ensure!(mixer.can_select_input, "Input selection unavailable");
                let cfg = client.snapshot()?.config;
                let inputs = status
                    .endpoints
                    .iter()
                    .filter(|e| e.kind == EndpointKind::Input && !cfg.endpoint_hidden(&e.node))
                    .filter(|e| {
                        !mixer
                            .inputs
                            .iter()
                            .any(|i| i.key == e.node && i.unavailable)
                    })
                    .map(|e| e.node.as_str());
                let next = successor(inputs, mixer.selected_input.as_deref())
                    .context("No input available")?;
                return client.select_input(next);
            }
            Self::NextOutput => {
                let cfg = client.snapshot()?.config;
                let outputs = mixer
                    .outputs
                    .iter()
                    .filter(|o| !cfg.endpoint_hidden(&o.key))
                    .map(|o| o.key.as_str());
                return client
                    .select_output(successor(outputs, selected).context("No output available")?);
            }
            Self::ToggleMute => None,
            Self::Louder => Some(5.),
            Self::Quieter => Some(-5.),
            Self::FineLouder => Some(1.),
            Self::FineQuieter => Some(-1.),
        };
        let out = mixer
            .outputs
            .iter()
            .find(|o| Some(o.key.as_str()) == selected)
            .context("Choose an output first")?;
        if let Some(delta) = delta {
            let current = out.gain.context("Output volume unavailable")?;
            let max = client
                .snapshot()?
                .config
                .output_volume(&out.key)
                .maximum_gain();
            // Raising an externally boosted device must not pull it down.
            if current >= max && delta > 0. {
                return Ok(());
            }
            let gain = stepped_gain(current, delta).min(max);
            if gain != current {
                client.set_output_volume(&out.key, gain)?;
            }
        } else {
            client.set_output_mute(&out.key, !out.muted.context("Output mute unavailable")?)?;
        }
        Ok(())
    }
}

fn successor<'a>(keys: impl Iterator<Item = &'a str>, current: Option<&str>) -> Option<&'a str> {
    let mut first = None;
    let mut found = false;
    for key in keys {
        first.get_or_insert(key);
        if found {
            return Some(key);
        }
        found = Some(key) == current;
    }
    first
}

fn stepped_gain(gain: f32, delta: f32) -> f32 {
    // Stop at unity before entering boost, including from a fractional level.
    let p = desktop_percent(gain);
    let next = if p < 100. && p + delta > 100. {
        100.
    } else {
        p + delta
    };
    desktop_gain(next.max(0.)).min(MAX_PLAYBACK_GAIN)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cycle_follows_available_keys_and_wraps_after_unplug() {
        let keys = ["a", "b", "c"];
        for (current, expected) in [
            (Some("b"), "c"),
            (Some("c"), "a"),
            (None, "a"),
            (Some("d"), "a"),
        ] {
            assert_eq!(successor(keys.into_iter(), current), Some(expected));
        }
        assert_eq!(successor(std::iter::empty(), None), None);
    }

    #[test]
    fn steps_respect_percentages_unity_and_limits() {
        assert_eq!(stepped_gain(0., -1.), 0.);
        assert_eq!(stepped_gain(MAX_PLAYBACK_GAIN, 5.), MAX_PLAYBACK_GAIN);
        assert_eq!(stepped_gain(desktop_gain(98.), 5.), 1.);
        assert!((stepped_gain(0.125, -5.) - desktop_gain(45.)).abs() < 1e-6);
        assert!((stepped_gain(0.125, 1.) - desktop_gain(51.)).abs() < 1e-6);
    }
}
