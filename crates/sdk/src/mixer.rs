//! Desktop playback controls. Keys are opaque and come from the current mixer state.
mod equalizer;
pub mod matching;
pub use equalizer::*;

use serde::{Deserialize, Serialize};

/// Native playback commands use linear amplitude up to +12.04 dB.
pub const MAX_PLAYBACK_GAIN: f32 = 4.;

/// WirePlumber desktop percentage for nonnegative linear amplitude. Do not
/// round here: numeric displays, pointer input and keyboard steps differ.
pub fn desktop_percent(gain: f32) -> f32 {
    100. * gain.cbrt()
}

/// Convert a desktop percentage back to linear amplitude. The caller owns
/// validation and limits. Saved route levels are already linear.
pub fn desktop_gain(percent: f32) -> f32 {
    // Keep the same rounding for constant and runtime inputs, even at 99%.
    let ratio = percent / 100.;
    ratio * ratio * ratio
}

/// Measurements of one complete post-EQ, post-limiter block before native device gain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, zbus::zvariant::Type)]
pub struct OutputLevels {
    pub sample_rate: u32,
    pub frames: u32,
    pub peaks: Vec<f64>,
    pub rms: Vec<f64>,
    /// Maximum attenuation applied by the limiter in this block.
    pub limiter_reduction_db: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MixerState {
    pub outputs: Vec<PlaybackOutput>,
    /// Physical inputs, including those with read-only controls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<CaptureInput>,
    /// Direct sources linked to running capture streams visible to this daemon.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capture_links: Vec<CaptureLink>,
    /// The active desktop output, including policy fallback after an unplug.
    pub selected_output: Option<String>,
    /// Present only for a confirmed selection requested by Tributary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_reason: Option<SelectionReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_reason: Option<SelectionReason>,
    /// WirePlumber's current default capture source. Physical choices are in Status::endpoints.
    #[serde(default)]
    pub selected_input: Option<String>,
    #[serde(default)]
    pub can_select_input: bool,
    /// Current WirePlumber session policy. Absent when unsupported or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_on_unplug: Option<bool>,
    #[serde(default)]
    pub can_set_pause_on_unplug: bool,
    pub applications: Vec<PlaybackApp>,
    /// Connected audio clients identifiable by application.name with no
    /// playback stream. These names have no live controls or ports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle_applications: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    Connected,
    Fallback,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureLink {
    /// Name advertised by the application. May be unknown or unverified.
    pub application: Option<String>,
    /// Source node name, followed by its display label.
    pub source: String,
    pub name: String,
    pub kind: CaptureKind,
}

/// A link does not establish what a client does with the audio it receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureKind {
    Input,
    Virtual,
    System,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureInput {
    /// PipeWire node name. A virtual mix has separate controls in Routing.
    pub key: String,
    /// Native linear amplitude. Absent if the gain is unavailable.
    pub gain: Option<f32>,
    /// The native mute of this source alone. Absent for read-only sources.
    pub muted: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaybackOutput {
    /// Dynamic gain in dB on the last processed block, keyed by zero-based EQ band index.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub dynamic_gain_db: std::collections::BTreeMap<usize, f32>,
    /// The negotiated front-left/front-right layout supports channel-targeted EQ.
    #[serde(default)]
    pub stereo_eq: bool,
    #[serde(default)]
    pub eq_sample_rate: Option<u32>,
    pub key: String,
    pub name: String,
    /// Native device gain and mute. Only present for writable controls.
    #[serde(default)]
    pub gain: Option<f32>,
    #[serde(default)]
    pub muted: Option<bool>,
    /// Native FL/FR amplitude balance, -1 full left to +1 full right, when measurable.
    #[serde(default)]
    pub balance: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaybackApp {
    pub key: String,
    pub name: String,
    /// Highest channel gain across this application's controllable streams.
    pub gain: f32,
    /// Currently controllable streams, in PipeWire registry order.
    #[serde(default)]
    pub streams: Vec<PlaybackStream>,
}

impl PlaybackApp {
    /// Native mute is available for the group when every stream provides it.
    pub fn muted(&self) -> Option<bool> {
        if self.streams.is_empty() || self.streams.iter().any(|s| s.muted.is_none()) {
            return None;
        }
        Some(self.streams.iter().all(|s| s.muted == Some(true)))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaybackStream {
    /// Opaque lifetime-scoped handle. Discard it when the stream disappears.
    pub key: String,
    pub name: String,
    /// Highest native channel gain, linear amplitude.
    pub gain: f32,
    /// Native mute is independent of gain. None indicates no writable mute property.
    pub muted: Option<bool>,
    /// Absent at zero gain and for unsupported or unknown channel maps.
    #[serde(default)]
    pub balance: Option<f32>,
    pub channels: usize,
    /// Outputs actually linked to this stream (including an output behind a Tributary EQ).
    #[serde(default)]
    pub outputs: Vec<String>,
    /// Observed links to a virtual device sink (device ID) or an application
    /// capture route (device ID/source ID). A link alone does not imply recording.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub virtual_links: Vec<String>,
    /// This stream is linked to the silent sink used by capture mute.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub capture_muted: bool,
    #[serde(default)]
    pub can_route: bool,
    /// Active manual destination set through this service.
    #[serde(default)]
    pub output_override: Option<String>,
}

/// Stable identity of the opt-in notification and event playback group.
pub const SYSTEM_SOUNDS: &str = "media.role:Notification";

pub fn persistent_app_key(key: &str) -> bool {
    if key == SYSTEM_SOUNDS {
        return true;
    }
    key.split_once(':').is_some_and(|(kind, id)| {
        matches!(
            kind,
            "application.flatpak.id"
                | "application.id"
                | "application.process.binary"
                | "application.name"
        ) && !id.trim().is_empty()
            && !id.contains('\0')
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqPreset {
    #[default]
    Flat,
    Warm,
    Voice,
    Bright,
}

impl EqPreset {
    pub const ALL: [Self; 4] = [Self::Flat, Self::Warm, Self::Voice, Self::Bright];

    pub fn name(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Warm => "Warm",
            Self::Voice => "Voice",
            Self::Bright => "Bright",
        }
    }

    /// Low and high shelf gains in dB. Attenuation keeps headroom for full-scale playback.
    pub fn shelves(self) -> (f32, f32) {
        match self {
            Self::Flat => (0., 0.),
            Self::Warm => (0., -6.),
            Self::Voice => (-6., -4.),
            Self::Bright => (-6., 0.),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_volume_scale_is_reversible_without_integer_rounding() {
        for (percent, gain) in [
            (0., 0.),
            (25., 0.015625),
            (50., 0.125),
            (75., 0.421875),
            (100., 1.),
            (150., 3.375),
        ] {
            assert_eq!(desktop_gain(percent), gain);
            assert!((desktop_percent(gain) - percent).abs() < 0.0001);
        }
        for gain in [0.00001, 0.314159, 1.01, MAX_PLAYBACK_GAIN] {
            assert!((desktop_gain(desktop_percent(gain)) - gain).abs() < 1e-6);
        }
    }

    #[test]
    fn idle_application_names_are_optional_and_separate_from_playback() {
        let mut mixer: MixerState =
            serde_json::from_str(r#"{"outputs":[],"applications":[]}"#).unwrap();
        assert!(mixer.idle_applications.is_empty());
        mixer.idle_applications.push("Game.exe".into());
        let mut json = serde_json::to_value(&mixer).unwrap();
        assert_eq!(
            serde_json::from_value::<MixerState>(json.clone()).unwrap(),
            mixer
        );
        json["idle_applications"] = serde_json::json!([42]);
        assert!(serde_json::from_value::<MixerState>(json).is_err());
    }

    #[test]
    fn capture_controls_are_optional_and_keep_unknown_distinct_from_silent() {
        let mut mixer: MixerState =
            serde_json::from_str(r#"{"outputs":[],"applications":[]}"#).unwrap();
        assert!(mixer.inputs.is_empty() && mixer.capture_links.is_empty());
        assert_eq!(mixer.pause_on_unplug, None);
        assert!(!mixer.can_set_pause_on_unplug);
        mixer.pause_on_unplug = Some(false);
        mixer.can_set_pause_on_unplug = true;
        mixer.capture_links.push(CaptureLink {
            application: None,
            source: "mic".into(),
            name: "Desk".into(),
            kind: CaptureKind::Input,
        });
        mixer.inputs.push(CaptureInput {
            key: "mic".into(),
            gain: Some(0.),
            muted: None,
        });
        assert_eq!(
            serde_json::from_value::<MixerState>(serde_json::to_value(&mixer).unwrap()).unwrap(),
            mixer
        );
    }

    #[test]
    fn virtual_links_are_optional_and_round_trip_separately_from_physical_outputs() {
        let mut stream: PlaybackStream =
            serde_json::from_str(r#"{"key":"s","name":"S","gain":1,"channels":2}"#).unwrap();
        assert!(stream.virtual_links.is_empty() && !stream.capture_muted);
        stream.virtual_links = vec!["mix/route".into()];
        stream.capture_muted = true;
        let restored: PlaybackStream =
            serde_json::from_value(serde_json::to_value(&stream).unwrap()).unwrap();
        assert_eq!(stream, restored);
        assert!(restored.outputs.is_empty());
    }

    #[test]
    fn older_daemons_supply_group_volume_without_native_mute_or_stream_controls() {
        let group: PlaybackApp =
            serde_json::from_str(r#"{"key":"app:player","name":"Player","gain":0.5}"#).unwrap();
        assert_eq!(group.gain, 0.5);
        assert!(group.streams.is_empty());
        assert_eq!(group.muted(), None);
    }
}
