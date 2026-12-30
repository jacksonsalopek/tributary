use crate::mixer::MAX_PLAYBACK_PERCENT;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass_output_processing: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub output_presets: std::collections::BTreeMap<String, crate::mixer::EqPreset>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub output_equalizers: std::collections::BTreeMap<String, crate::mixer::Equalizer>,
    /// Sample-peak ceiling in dBFS. An absent key leaves output protection disabled.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub output_limiters: std::collections::BTreeMap<String, f32>,
    /// Preferred playback output by stable application key. Stream exceptions live on the graph.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub application_outputs: std::collections::BTreeMap<String, String>,
    /// Persistent app identities shown first when playing in Quick Mixer.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub pinned_applications: std::collections::BTreeSet<String>,
    /// Display preferences by PipeWire node name. Names and shortcuts never
    /// replace the key used by routing and saved EQ.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub endpoint_preferences: std::collections::BTreeMap<String, EndpointPreferences>,
    #[serde(default, skip_serializing_if = "VolumePreferences::is_default")]
    pub playback_volume: VolumePreferences,
    #[serde(default)]
    pub system_sounds: SystemSounds,
    pub devices: Vec<Device>,
    pub preferences: Preferences,
}

/// Streams identified as notifications or events are grouped unless disabled.
/// These defaults apply to a new stream once. Live controls remain independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemSounds {
    pub grouped: bool,
    pub exclude_from_app_sources: bool,
    pub mute_new: bool,
    /// Desktop percent from 0 to 100. None retains the stream's initial level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starting_percent: Option<u8>,
}

impl Default for SystemSounds {
    fn default() -> Self {
        Self {
            grouped: true,
            exclude_from_app_sources: false,
            mute_new: false,
            starting_percent: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointIcon {
    #[default]
    Automatic,
    Headphones,
    Speaker,
    Microphone,
    Interface,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointPreferences {
    pub alias: String,
    pub icon: EndpointIcon,
    /// Omit from new destinations and cycling. Existing routes remain active.
    pub hidden: bool,
    /// Opt into automatic default switching. 1 is highest. Inputs and
    /// outputs are ranked separately. None leaves switching to the desktop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u8>,
    /// Optional microphone node to select with this output in Tributary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_input: Option<String>,
    /// New listening level on an explicit output switch, in desktop points (0–100).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_percent: Option<u8>,
    /// Cap on Tributary's desktop output adjustments (1–200%).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum_percent: Option<u8>,
}

impl Config {
    pub fn endpoint_name<'a>(&'a self, key: &str, hardware: &'a str) -> &'a str {
        self.endpoint_preferences
            .get(key)
            .map(|p| p.alias.as_str())
            .filter(|alias| !alias.is_empty())
            .unwrap_or(hardware)
    }

    pub fn output_volume(&self, key: &str) -> VolumePreferences {
        let mut result = self.playback_volume;
        if let Some(maximum) = self
            .endpoint_preferences
            .get(key)
            .and_then(|p| p.maximum_percent)
        {
            result.maximum_percent = result.maximum_percent.min(maximum);
        }
        result
    }

    pub fn endpoint_hidden(&self, key: &str) -> bool {
        self.endpoint_preferences.get(key).is_some_and(|p| p.hidden)
    }
}

/// UI settings only. Loading preferences must never write live levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VolumePreferences {
    /// Desktop percent, 100–200 globally. Individual outputs may lower it to 1.
    pub maximum_percent: u8,
    pub decibels: bool,
}

impl Default for VolumePreferences {
    fn default() -> Self {
        Self {
            maximum_percent: MAX_PLAYBACK_PERCENT,
            decibels: false,
        }
    }
}

impl VolumePreferences {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn maximum_gain(self) -> f32 {
        // Older explicit 159% limits represented exactly 4×, rounded for display.
        if self.maximum_percent == 159 {
            return 4.;
        }
        crate::mixer::desktop_gain(self.maximum_percent as f32).min(crate::mixer::MAX_PLAYBACK_GAIN)
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            bypass_output_processing: false,
            output_presets: Default::default(),
            output_equalizers: Default::default(),
            output_limiters: Default::default(),
            application_outputs: Default::default(),
            pinned_applications: Default::default(),
            endpoint_preferences: Default::default(),
            playback_volume: Default::default(),
            system_sounds: Default::default(),
            devices: Vec::new(),
            preferences: Preferences::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preferences {
    pub default_channels: u8,
    pub start_at_login: bool,
    pub show_tray: bool,
    #[serde(default)]
    pub inline_faders: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            default_channels: 2,
            start_at_login: false,
            show_tray: true,
            inline_faders: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub channels: Vec<String>,
    pub sources: Vec<Source>,
    pub monitors: Vec<Monitor>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    pub controls: Controls,
    pub wires: Vec<Wire>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceKind {
    PassThru,
    Hardware {
        node: String,
    },
    Application {
        property: AppProperty,
        value: String,
        /// Suppress normal app playback while this enabled source feeds an enabled device.
        /// Monitoring and recording are independent of this setting.
        mute_when_capturing: bool,
    },
    Device {
        device: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppProperty {
    Name,
    Binary,
    Flatpak,
}

impl AppProperty {
    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "application.name",
            Self::Binary => "application.process.binary",
            Self::Flatpak => "application.flatpak.id",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Monitor {
    pub id: String,
    pub name: String,
    pub node: String,
    pub controls: Controls,
    pub wires: Vec<Wire>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Controls {
    pub enabled: bool,
    pub gain: f32,
    pub mute: bool,
}

impl Controls {
    /// Routing source and monitor levels are linear, with 1.0 at unity.
    pub const MAX_GAIN: f32 = 4.;
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            enabled: true,
            gain: 1.0,
            mute: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct Wire {
    pub from: u8,
    pub to: u8,
}

pub fn identity(count: usize) -> Vec<Wire> {
    (0..count.min(64))
        .map(|channel| Wire {
            from: channel as u8,
            to: channel as u8,
        })
        .collect()
}

impl Source {
    /// Build the initial mapping for a newly added source. A single-channel
    /// microphone feeds both sides of the first stereo pair.
    pub fn new(
        name: impl Into<String>,
        kind: SourceKind,
        input_channels: usize,
        output_channels: usize,
    ) -> Self {
        let inputs = if input_channels == 0 {
            2
        } else {
            input_channels
        };
        let mut wires = identity(inputs.min(output_channels));
        if inputs == 1 && output_channels >= 2 && matches!(kind, SourceKind::Hardware { .. }) {
            wires.push(Wire { from: 0, to: 1 });
        }
        Self {
            id: crate::new_id(),
            name: name.into(),
            kind,
            controls: Controls::default(),
            wires,
        }
    }
}

impl Monitor {
    /// Map available device channels one-to-one to the monitor outputs.
    /// A missing channel count uses a stereo fallback until the output is online.
    pub fn new(
        name: impl Into<String>,
        node: impl Into<String>,
        device_channels: usize,
        output_channels: usize,
    ) -> Self {
        let outputs = if output_channels == 0 {
            2
        } else {
            output_channels
        };
        Self {
            id: crate::new_id(),
            name: name.into(),
            node: node.into(),
            controls: Controls::default(),
            wires: identity(device_channels.min(outputs)),
        }
    }
}

impl Config {
    pub fn output_equalizer(&self, key: &str) -> crate::mixer::Equalizer {
        self.output_equalizers.get(key).cloned().unwrap_or_else(|| {
            self.output_presets
                .get(key)
                .copied()
                .map(crate::mixer::Equalizer::from)
                .unwrap_or_default()
        })
    }

    pub fn effective_output_equalizer(&self, key: &str) -> crate::mixer::Equalizer {
        let mut eq = self.output_equalizer(key);
        eq.enabled &= !self.bypass_output_processing;
        eq
    }

    pub fn limiter_ceiling(&self, key: &str) -> Option<f32> {
        self.output_limiters
            .get(key)
            .copied()
            .filter(|_| !self.bypass_output_processing)
    }

    pub fn set_output_equalizer(&mut self, key: &str, eq: crate::mixer::Equalizer) {
        self.output_presets.remove(key);
        self.output_equalizers.insert(key.to_owned(), eq);
    }

    pub fn set_output_preset(&mut self, key: &str, preset: crate::mixer::EqPreset) {
        self.output_equalizers.remove(key);
        if preset == crate::mixer::EqPreset::Flat {
            self.output_presets.remove(key);
        } else {
            self.output_presets.insert(key.to_owned(), preset);
        }
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == id)
    }

    pub fn device_mut(&mut self, id: &str) -> Option<&mut Device> {
        self.devices.iter_mut().find(|device| device.id == id)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "Unsupported configuration version");
        ensure!(
            (100..=MAX_PLAYBACK_PERCENT).contains(&self.playback_volume.maximum_percent),
            "Playback maximum must be 100–{MAX_PLAYBACK_PERCENT}%"
        );
        ensure!(
            self.system_sounds.starting_percent.is_none_or(|n| n <= 100),
            "System sound level must be 0–100%"
        );
        for (node, prefs) in &self.endpoint_preferences {
            validate_label(node, "Audio endpoint")?;
            if let Some(input) = &prefs.paired_input {
                validate_label(input, "Paired input")?;
                ensure!(input != node, "Choose a separate microphone");
            }
            ensure!(
                prefs.preferred_percent.is_none_or(|p| p <= 100),
                "Preferred volume must be 0–100%"
            );
            ensure!(
                prefs
                    .maximum_percent
                    .is_none_or(|p| (1..=MAX_PLAYBACK_PERCENT).contains(&p)),
                "Maximum volume must be 1–{MAX_PLAYBACK_PERCENT}%"
            );
            ensure!(
                prefs.priority.is_none_or(|p| (1..=9).contains(&p)),
                "Priority must be 1–9 or unset"
            );
            ensure!(
                prefs.alias == prefs.alias.trim()
                    && prefs.alias.chars().count() <= 80
                    && !prefs.alias.chars().any(char::is_control),
                "Use a device alias of up to 80 characters without line breaks"
            );
        }
        for (key, dbfs) in &self.output_limiters {
            ensure!(
                !key.is_empty() && (-24.0..=0.0).contains(dbfs),
                "Output limiter ceiling must be −24 to 0 dBFS on a named output"
            );
        }
        ensure!(
            self.pinned_applications
                .iter()
                .all(|app| crate::mixer::persistent_app_key(app)),
            "Only persistent applications can be pinned"
        );
        for (app, output) in &self.application_outputs {
            ensure!(
                crate::mixer::persistent_app_key(app),
                "Invalid persistent application key"
            );
            validate_label(output, "Playback output")?;
            ensure!(
                !output.starts_with("tributary.")
                    || crate::mixer::virtual_output_id(output).is_some(),
                "Choose a playback device or a virtual mix"
            );
        }
        for eq in self.output_equalizers.values() {
            eq.validate()?;
        }
        let valid_channels = |count: usize| (2..=64).contains(&count) && count.is_multiple_of(2);
        ensure!(
            valid_channels(self.preferences.default_channels.into()),
            "Default channel count must be even and between 2 and 64"
        );
        let mut devices = HashMap::new();
        for device in &self.devices {
            validate_id(&device.id)?;
            ensure!(
                devices.insert(device.id.as_str(), device).is_none(),
                "Duplicate device ID"
            );
            validate_label(&device.name, "Device name")?;
            ensure!(
                valid_channels(device.channels.len()),
                "Device channel count must be even and between 2 and 64"
            );
            for label in &device.channels {
                validate_label(label, "Channel name")?;
            }
        }
        let mut complete = HashSet::new();
        for device in &self.devices {
            let mut routes = HashSet::new();
            for source in &device.sources {
                validate_id(&source.id)?;
                validate_label(&source.name, "Source name")?;
                ensure!(routes.insert(&source.id), "Duplicate route ID");
                let count = match &source.kind {
                    SourceKind::PassThru => device.channels.len(),
                    SourceKind::Device { device } => devices
                        .get(device.as_str())
                        .ok_or_else(|| anyhow::anyhow!("Unknown source device {device}"))?
                        .channels
                        .len(),
                    SourceKind::Hardware { node } => {
                        ensure!(!node.is_empty(), "Hardware node is required");
                        64
                    }
                    SourceKind::Application { value, .. } => {
                        ensure!(!value.is_empty(), "Application match is required");
                        64
                    }
                };
                validate_route(
                    &source.controls,
                    &source.wires,
                    count,
                    device.channels.len(),
                )?;
            }
            for monitor in &device.monitors {
                validate_id(&monitor.id)?;
                validate_label(&monitor.name, "Monitor name")?;
                ensure!(routes.insert(&monitor.id), "Duplicate route ID");
                ensure!(!monitor.node.is_empty(), "Monitor node is required");
                validate_route(&monitor.controls, &monitor.wires, device.channels.len(), 64)?;
            }
            visit(device, &devices, &mut HashSet::new(), &mut complete)?;
        }
        Ok(())
    }
}

fn visit<'a>(
    device: &'a Device,
    devices: &HashMap<&str, &'a Device>,
    visiting: &mut HashSet<&'a str>,
    complete: &mut HashSet<&'a str>,
) -> Result<()> {
    if complete.contains(device.id.as_str()) {
        return Ok(());
    }
    ensure!(
        visiting.insert(&device.id),
        "Feedback loop involving {}",
        device.name
    );
    for source in &device.sources {
        if let SourceKind::Device { device } = &source.kind {
            let upstream = devices
                .get(device.as_str())
                .ok_or_else(|| anyhow::anyhow!("Unknown source device {device}"))?;
            visit(upstream, devices, visiting, complete)?;
        }
    }
    visiting.remove(device.id.as_str());
    complete.insert(&device.id);
    Ok(())
}

fn validate_label(label: &str, field: &str) -> Result<()> {
    ensure!(
        !label.trim().is_empty() && !label.contains('\0'),
        "{field} must be nonempty text"
    );
    Ok(())
}

pub(crate) fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 80
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Invalid ID {id}"
    );
    Ok(())
}

fn validate_route(
    controls: &Controls,
    wires: &[Wire],
    inputs: usize,
    outputs: usize,
) -> Result<()> {
    ensure!(
        (0.0..=Controls::MAX_GAIN).contains(&controls.gain),
        "Gain must be between 0 and 4"
    );
    let mut seen = HashSet::new();
    for wire in wires {
        ensure!(
            usize::from(wire.from) < inputs && usize::from(wire.to) < outputs,
            "Wire references a missing channel"
        );
        ensure!(seen.insert(wire), "Duplicate wire");
    }
    Ok(())
}

impl Device {
    pub fn new(name: impl Into<String>, count: usize) -> Self {
        Self {
            id: crate::new_id(),
            name: name.into(),
            enabled: true,
            channels: (0..count).map(default_channel_name).collect(),
            sources: vec![Source::new("Pass-Thru", SourceKind::PassThru, count, count)],
            monitors: Vec::new(),
        }
    }

    /// Remove a source or monitor by its stable route ID.
    pub fn remove_route(&mut self, id: &str) -> bool {
        if let Some(index) = self.sources.iter().position(|source| source.id == id) {
            self.sources.remove(index);
            return true;
        }
        if let Some(index) = self.monitors.iter().position(|monitor| monitor.id == id) {
            self.monitors.remove(index);
            return true;
        }
        false
    }

    pub fn route_mut(&mut self, id: &str) -> Option<(&mut Controls, &mut Vec<Wire>)> {
        if let Some(source) = self.sources.iter_mut().find(|source| source.id == id) {
            return Some((&mut source.controls, &mut source.wires));
        }
        self.monitors
            .iter_mut()
            .find(|monitor| monitor.id == id)
            .map(|monitor| (&mut monitor.controls, &mut monitor.wires))
    }
}

pub fn default_channel_name(index: usize) -> String {
    match index {
        0 => "L".into(),
        1 => "R".into(),
        _ => format!("Channel {}", index + 1),
    }
}

impl Config {
    pub fn remove_device(&mut self, id: &str) {
        self.devices.retain(|device| device.id != id);
        for device in &mut self.devices {
            device.sources.retain(
                |source| !matches!(&source.kind, SourceKind::Device { device } if device == id),
            );
        }
    }

    pub fn set_channels(&mut self, id: &str, labels: Vec<String>) {
        let count = labels.len();
        let Some(device) = self.device_mut(id) else {
            return;
        };
        let previous = device.channels.len();
        device.channels = labels;
        for source in &mut device.sources {
            let pass_thru = matches!(source.kind, SourceKind::PassThru);
            source.wires.retain(|wire| {
                usize::from(wire.to) < count && (!pass_thru || usize::from(wire.from) < count)
            });
            if pass_thru && count > previous {
                source
                    .wires
                    .extend(identity(count).into_iter().skip(previous));
            }
        }
        for monitor in &mut device.monitors {
            monitor.wires.retain(|wire| usize::from(wire.from) < count);
        }
        for device in &mut self.devices {
            for source in &mut device.sources {
                if matches!(&source.kind, SourceKind::Device { device } if device == id) {
                    source.wires.retain(|wire| usize::from(wire.from) < count);
                }
            }
        }
    }
}

impl Config {
    pub fn remove_pair(&mut self, id: &str, pair: usize) {
        let Some(device) = self.device_mut(id) else {
            return;
        };
        if device.channels.len() <= 2 || pair >= device.channels.len() / 2 {
            return;
        }
        let start = pair * 2;
        device.channels.drain(start..start + 2);
        let reindex = |channel: &mut u8| {
            let index = usize::from(*channel);
            if (start..start + 2).contains(&index) {
                return false;
            }
            if index >= start + 2 {
                *channel -= 2;
            }
            true
        };
        for source in &mut device.sources {
            let pass = matches!(source.kind, SourceKind::PassThru);
            source
                .wires
                .retain_mut(|wire| reindex(&mut wire.to) && (!pass || reindex(&mut wire.from)));
        }
        for monitor in &mut device.monitors {
            monitor.wires.retain_mut(|wire| reindex(&mut wire.from));
        }
        for device in &mut self.devices {
            for source in &mut device.sources {
                if matches!(&source.kind, SourceKind::Device { device } if device == id) {
                    source.wires.retain_mut(|wire| reindex(&mut wire.from));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_defaults_and_route_edits_work_for_both_route_types() {
        let mut config = Config::default();
        let mut device = Device::new("Main Mix", 4);
        let source_id = device.sources[0].id.clone();
        let offline = Monitor::new("Headphones", "usb-output", 4, 0);
        assert_eq!(offline.wires, identity(2));
        assert_eq!(Monitor::new("Booth", "booth", 2, 8).wires, identity(2));
        assert_eq!(Monitor::new("Cue", "cue", 4, 1).wires, identity(1));
        let monitor_id = offline.id.clone();
        let device_id = device.id.clone();
        device.monitors.push(offline);
        config.devices.push(device);

        let device = config.device_mut(&device_id).unwrap();
        device.route_mut(&monitor_id).unwrap().0.mute = true;
        device.route_mut(&source_id).unwrap().0.gain = 0.5;
        assert!(device.monitors[0].controls.mute);
        assert_eq!(device.sources[0].controls.gain, 0.5);
        assert!(device.remove_route(&source_id));
        assert!(!device.remove_route(&source_id));
        assert!(device.remove_route(&monitor_id));
        config.remove_pair(&device_id, usize::MAX);
        assert_eq!(config.device(&device_id).unwrap().channels.len(), 4);
        assert!(config.device("missing").is_none());
        config.validate().unwrap();
    }

    #[test]
    fn initial_microphone_wiring() {
        let mic = |inputs, outputs| {
            Source::new(
                "Microphone",
                SourceKind::Hardware { node: "mic".into() },
                inputs,
                outputs,
            )
            .wires
        };

        assert_eq!(
            mic(1, 8),
            vec![Wire { from: 0, to: 0 }, Wire { from: 0, to: 1 }]
        );
        assert_eq!(mic(0, 8), identity(2));
        assert_eq!(mic(2, 8), identity(2));
        assert_eq!(mic(6, 4), identity(4));
    }
}

#[cfg(test)]
mod desktop_tests {
    #[test]
    fn saved_playback_limits_round_trip_without_raising_the_old_ceiling() {
        let mut saved = serde_json::to_value(Config::default()).unwrap();
        saved["playback_volume"] = serde_json::json!({"maximum_percent": 159, "decibels": true});
        let mut cfg: Config = serde_json::from_value(saved).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.playback_volume.maximum_gain(), 4.);
        cfg.playback_volume.maximum_percent = 200;
        cfg.endpoint_preferences
            .entry("desk".into())
            .or_default()
            .maximum_percent = Some(175);
        let cfg: Config = serde_json::from_value(serde_json::to_value(cfg).unwrap()).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.output_volume("desk").maximum_gain(), 1.75_f32.powi(3));
        assert_eq!(cfg.output_volume("other").maximum_gain(), 8.);
    }

    #[test]
    fn playback_limits_preserve_default_range_and_reject_unsupported_values() {
        let mut cfg = Config::default();
        assert_eq!(cfg.playback_volume.maximum_gain(), 8.);
        assert!(
            !serde_json::to_string(&cfg)
                .unwrap()
                .contains("playback_volume")
        );
        cfg.playback_volume.maximum_percent = 125;
        assert_eq!(cfg.playback_volume.maximum_gain(), 1.25_f32.powi(3));
        for value in [99, 201] {
            cfg.playback_volume.maximum_percent = value;
            assert!(cfg.validate().is_err());
        }
    }

    #[test]
    fn system_sounds_default_to_grouped_and_preserve_explicit_opt_out() {
        let mut payload = serde_json::to_value(Config::default()).unwrap();
        assert_eq!(payload["system_sounds"]["grouped"], true);
        payload.as_object_mut().unwrap().remove("system_sounds");
        let mut cfg: Config = serde_json::from_value(payload).unwrap();
        assert!(cfg.system_sounds.grouped);
        assert!(!cfg.system_sounds.mute_new && !cfg.system_sounds.exclude_from_app_sources);
        assert_eq!(cfg.system_sounds.starting_percent, None);
        cfg.system_sounds.grouped = false;
        let saved = serde_json::to_value(&cfg).unwrap();
        assert_eq!(saved["system_sounds"]["grouped"], false);
        assert_eq!(
            serde_json::from_value::<Config>(saved)
                .unwrap()
                .system_sounds,
            cfg.system_sounds
        );
    }

    #[test]
    fn alerts_only_accept_a_destination_for_the_reserved_role() {
        let mut cfg = Config::default();
        cfg.system_sounds.starting_percent = Some(50);
        cfg.application_outputs
            .insert(crate::mixer::SYSTEM_SOUNDS.into(), "desk".into());
        cfg.validate().unwrap();
        let mut cfg: Config = serde_json::from_value(serde_json::to_value(cfg).unwrap()).unwrap();
        assert_eq!(cfg.system_sounds.starting_percent, Some(50));
        cfg.system_sounds.starting_percent = Some(101);
        assert!(cfg.validate().is_err());
        assert!(!crate::mixer::persistent_app_key("media.role:Music"));
    }

    #[test]
    fn device_limits_can_only_lower_the_global_maximum() {
        let mut cfg = Config::default();
        cfg.playback_volume.maximum_percent = 125;
        cfg.endpoint_preferences.insert(
            "studio".into(),
            EndpointPreferences {
                maximum_percent: Some(150),
                paired_input: Some("mic".into()),
                preferred_percent: Some(75),
                ..Default::default()
            },
        );
        cfg.validate().unwrap();
        assert_eq!(cfg.output_volume("studio").maximum_percent, 125);
        cfg.endpoint_preferences
            .get_mut("studio")
            .unwrap()
            .maximum_percent = Some(50);
        assert_eq!(cfg.output_volume("studio").maximum_gain(), 0.125_f32);
        assert_eq!(cfg.output_volume("other").maximum_percent, 125);
        let encoded = serde_json::to_value(&cfg).unwrap();
        let mut cfg: Config = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            cfg.endpoint_preferences["studio"].paired_input.as_deref(),
            Some("mic")
        );
        for invalid in [0, 201] {
            cfg.endpoint_preferences
                .get_mut("studio")
                .unwrap()
                .maximum_percent = Some(invalid);
            assert!(cfg.validate().is_err());
        }
        cfg.endpoint_preferences
            .get_mut("studio")
            .unwrap()
            .maximum_percent = None;
        cfg.endpoint_preferences
            .get_mut("studio")
            .unwrap()
            .preferred_percent = Some(101);
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn display_preferences_leave_device_identity_and_audio_settings_intact() {
        let mut cfg = Config::default();
        let node = "alsa_output.usb-Studio";
        cfg.output_limiters.insert(node.into(), -3.);
        cfg.application_outputs
            .insert("application.id:Music".into(), node.into());
        cfg.endpoint_preferences.insert(
            node.into(),
            EndpointPreferences {
                alias: "Desk".into(),
                icon: EndpointIcon::Headphones,
                hidden: true,
                ..Default::default()
            },
        );
        cfg.validate().unwrap();
        let mut cfg: Config = serde_json::from_value(serde_json::to_value(cfg).unwrap()).unwrap();
        assert_eq!(cfg.endpoint_name(node, "Studio"), "Desk");
        assert_eq!(cfg.endpoint_name("other", "Studio"), "Studio");
        assert!(cfg.endpoint_hidden(node));
        assert_eq!(cfg.output_limiters[node], -3.);
        assert_eq!(cfg.application_outputs["application.id:Music"], node);
        cfg.endpoint_preferences.get_mut(node).unwrap().alias = "bad\nname".into();
        assert!(cfg.validate().is_err());
    }

    use super::*;

    #[test]
    fn old_documents_have_no_pins_and_stream_handles_cannot_be_saved() {
        let old = serde_json::to_string(&Config::default()).unwrap();
        assert!(!old.contains("pinned_applications"));
        let mut cfg: Config = serde_json::from_str(&old).unwrap();
        assert!(cfg.pinned_applications.is_empty());
        cfg.pinned_applications
            .insert("application.id:Music".into());
        cfg.validate().unwrap();
        let copy: Config = serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        assert_eq!(cfg.pinned_applications, copy.pinned_applications);
        cfg.pinned_applications.insert("stream:91".into());
        assert!(cfg.validate().is_err());
    }
}
