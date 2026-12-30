pub mod channels;
pub mod metering;
pub mod mixer;
pub mod model;
pub mod routing;
pub mod shortcuts;
pub mod spectrum;

use anyhow::Result;
use model::Config;
use serde::{Deserialize, Serialize};

pub type Peaks = std::collections::BTreeMap<String, Vec<f32>>;

pub const SERVICE: &str = "audio.fluid.Tributary.Daemon";
pub const PATH: &str = "/audio/fluid/Tributary";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub connected: bool,
    /// Configuration used for this reconciliation pass. Absent on older
    /// daemons and when PipeWire is disconnected. Check live_routes and error
    /// separately because creating links is asynchronous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<u64>,
    #[serde(default)]
    pub mixer: Option<mixer::MixerState>,
    pub endpoints: Vec<Endpoint>,
    pub error: Option<String>,
    #[serde(default)]
    pub live_routes: std::collections::BTreeSet<String>,
    /// Duration of the last completed audio block per metered device or route.
    /// Older daemons and taps awaiting their first block omit this information.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub meter_block_ns: std::collections::BTreeMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    pub node: String,
    pub name: String,
    pub kind: EndpointKind,
    pub channels: usize,
    /// PipeWire channel positions in wire-index order. Older daemons omit this field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_positions: Vec<String>,
    /// Optional port aliases in the same zero-based order as channel_positions.
    /// An empty string denotes a port without a descriptive alias.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_names: Vec<String>,
    /// Desktop application ID and themed icon advertised by the stream or its client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_name: Option<String>,
    pub property: Option<model::AppProperty>,
    pub value: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointKind {
    Input,
    Output,
    Application,
}

impl Status {
    pub fn endpoint(&self, kind: EndpointKind, node: &str) -> Option<&Endpoint> {
        self.endpoints
            .iter()
            .find(|entry| entry.kind == kind && entry.node == node)
    }

    /// An application may expose several playback streams. Use the widest
    /// matching stream to describe the channel bank for the application.
    /// Saved name rules can also match a stream reporting a binary or Flatpak identifier.
    pub fn application_endpoint(
        &self,
        property: model::AppProperty,
        value: &str,
    ) -> Option<&Endpoint> {
        let exact = |entry: &Endpoint| {
            entry.property == Some(property) && entry.value.as_deref() == Some(value)
        };
        self.endpoints
            .iter()
            .filter(|entry| entry.kind == EndpointKind::Application)
            .filter(|entry| {
                exact(entry) || (property == model::AppProperty::Name && entry.name == value)
            })
            .max_by_key(|entry| (exact(entry), entry.channels))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub revision: u64,
    pub config: Config,
}

#[zbus::proxy(
    interface = "audio.fluid.Tributary1",
    default_service = "audio.fluid.Tributary.Daemon",
    default_path = "/audio/fluid/Tributary",
    async_name = "AsyncRouterProxy",
    blocking_name = "RouterProxy"
)]
pub trait Router {
    fn configuration(&self) -> zbus::Result<String>;
    fn replace_configuration(&self, revision: u64, configuration: &str) -> zbus::Result<u64>;
    fn audio_status(&self) -> zbus::Result<String>;
    /// Coalesced invalidation. Fetch audio_status after subscribing.
    #[zbus(signal)]
    fn audio_status_changed(&self) -> zbus::Result<()>;
    fn select_output(&self, key: &str) -> zbus::Result<()>;
    fn select_input(&self, key: &str) -> zbus::Result<()>;
    fn set_pause_on_unplug(&self, enabled: bool) -> zbus::Result<()>;
    fn set_input_volume(&self, key: &str, gain: f64) -> zbus::Result<()>;
    fn set_input_mute(&self, key: &str, muted: bool) -> zbus::Result<()>;
    fn mute_all_inputs(&self) -> zbus::Result<()>;
    fn set_output_volume(&self, key: &str, gain: f64) -> zbus::Result<()>;
    fn set_output_balance(&self, key: &str, position: f64) -> zbus::Result<()>;
    fn set_output_mute(&self, key: &str, muted: bool) -> zbus::Result<()>;
    fn set_app_volume(&self, key: &str, gain: f64) -> zbus::Result<()>;
    fn set_app_balance(&self, key: &str, position: f64) -> zbus::Result<()>;
    fn set_app_mute(&self, key: &str, muted: bool) -> zbus::Result<()>;
    fn set_stream_volume(&self, key: &str, gain: f64) -> zbus::Result<()>;
    fn set_stream_balance(&self, key: &str, position: f64) -> zbus::Result<()>;
    fn set_stream_mute(&self, key: &str, muted: bool) -> zbus::Result<()>;
    fn route_stream(&self, key: &str, output: &str) -> zbus::Result<()>;
    fn peaks(&self) -> zbus::Result<String>;
    fn spectrum(&self, key: &str, channel: u32) -> zbus::Result<spectrum::SpectrumFrame>;
    /// Renew an output audition for 500 ms, or release this caller's lease with -1.
    fn audition_band(&self, key: &str, band: i32, revision: u64) -> zbus::Result<()>;
    fn output_levels(&self, key: &str) -> zbus::Result<mixer::OutputLevels>;
    fn output_spectrum(
        &self,
        key: &str,
        channel: u32,
    ) -> zbus::Result<(spectrum::SpectrumFrame, spectrum::SpectrumFrame)>;
    fn analyze_output(
        &self,
        key: &str,
        channel: u32,
        size: u32,
        window: &str,
    ) -> zbus::Result<(spectrum::SpectrumFrame, spectrum::SpectrumFrame)>;
    fn vu_levels(&self) -> zbus::Result<String>;
    fn fast_levels(&self, key: &str) -> zbus::Result<(u64, Vec<f64>, Vec<f64>)>;
    fn subscribe_vu(&self, rate: u8) -> zbus::Result<()>;
    #[zbus(signal)]
    fn vu_changed(&self, rate: u8, frame: &str) -> zbus::Result<()>;
    fn configure_shortcuts(&self) -> zbus::Result<()>;
    fn shortcut_settings(&self) -> zbus::Result<String>;
    fn assign_shortcuts(&self) -> zbus::Result<()>;
    fn set_shortcut(&self, action: &str, chord: &str) -> zbus::Result<()>;
    fn subscribe_peaks(&self, rate: u8) -> zbus::Result<()>;
    #[zbus(signal)]
    fn peaks_changed(&self, rate: u8, frame: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn changed(&self, revision: u64) -> zbus::Result<()>;
}

pub async fn connect_router() -> zbus::Result<AsyncRouterProxy<'static>> {
    AsyncRouterProxy::new(&zbus::Connection::session().await?).await
}

/// Returns false when talking to a daemon predating per-channel VU metering.
pub async fn subscribe_vu_if_supported(
    proxy: &AsyncRouterProxy<'_>,
    rate: u8,
) -> zbus::Result<bool> {
    match proxy.subscribe_vu(rate).await {
        Ok(()) => Ok(true),
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Subscribe at the fastest supported VU rate. Returns zero for older services
/// without per-channel metering and 25 Hz for the original VU protocol.
pub async fn subscribe_fast_vu(proxy: &AsyncRouterProxy<'_>) -> zbus::Result<u8> {
    use metering::{MAX_METER_RATE, MAX_VU_RATE};
    match subscribe_vu_if_supported(proxy, MAX_VU_RATE).await {
        Ok(true) => Ok(MAX_VU_RATE),
        Ok(false) => Ok(0),
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.InvalidArgs" =>
        {
            proxy.subscribe_vu(MAX_METER_RATE).await?;
            Ok(MAX_METER_RATE)
        }
        Err(error) => Err(error),
    }
}

pub struct Client {
    connection: zbus::blocking::Connection,
}

impl Client {
    pub fn connect() -> Result<Self> {
        Ok(Self {
            connection: zbus::blocking::Connection::session()?,
        })
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        Ok(serde_json::from_str(
            &RouterProxy::new(&self.connection)?.configuration()?,
        )?)
    }

    pub fn replace(&self, revision: u64, config: &Config) -> Result<u64> {
        Ok(RouterProxy::new(&self.connection)?
            .replace_configuration(revision, &serde_json::to_string(config)?)?)
    }

    pub fn shortcut_settings(&self) -> Result<shortcuts::ShortcutSettings> {
        Ok(serde_json::from_str(
            &RouterProxy::new(&self.connection)?.shortcut_settings()?,
        )?)
    }

    /// Fill unassigned actions with available shortcuts after an explicit user request.
    pub fn assign_shortcuts(&self) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.assign_shortcuts()?)
    }

    /// Assign a desktop shortcut, or pass an empty chord to remove the assignment.
    pub fn set_shortcut(&self, action: &str, chord: &str) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_shortcut(action, chord)?)
    }

    pub fn configure_shortcuts(&self) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.configure_shortcuts()?)
    }

    pub fn watch_peaks(&self, rate: u8) -> Result<PeakSubscription<'_>> {
        self.watch_meters(metering::MeterKind::Peak, rate)
    }

    /// Streams device and patch-jack channel vectors in the selected measurement.
    pub fn watch_meters(
        &self,
        kind: metering::MeterKind,
        rate: u8,
    ) -> Result<MeterSubscription<'_>> {
        anyhow::ensure!(
            (1..=kind.max_rate()).contains(&rate),
            "Meter subscription rate must be 1 to {} Hz",
            kind.max_rate()
        );
        let proxy = RouterProxy::new(&self.connection)?;
        let signals = proxy.inner().receive_signal(kind.signal_name())?;
        subscribe(&proxy, kind, rate)?;
        Ok(MeterSubscription {
            proxy,
            signals,
            kind,
            rate,
        })
    }

    /// Capture a fresh 1,024-sample spectrum. Use a device or route meter key and a
    /// zero-based channel. An idle tap without complete PCM returns an error.
    pub fn spectrum(&self, key: &str, channel: u32) -> Result<spectrum::SpectrumFrame> {
        Ok(RouterProxy::new(&self.connection)?.spectrum(key, channel)?)
    }

    pub fn output_levels(&self, key: &str) -> Result<mixer::OutputLevels> {
        Ok(RouterProxy::new(&self.connection)?.output_levels(key)?)
    }

    /// Aligned input and output amplitude spectra of one negotiated output EQ channel.
    pub fn output_spectrum(
        &self,
        key: &str,
        channel: u32,
    ) -> Result<(spectrum::SpectrumFrame, spectrum::SpectrumFrame)> {
        Ok(RouterProxy::new(&self.connection)?.output_spectrum(key, channel)?)
    }

    pub fn analyze_output(
        &self,
        key: &str,
        channel: u32,
        size: u32,
        window: spectrum::WindowFunction,
    ) -> Result<(spectrum::SpectrumFrame, spectrum::SpectrumFrame)> {
        Ok(
            RouterProxy::new(&self.connection)?.analyze_output(
                key,
                channel,
                size,
                window.name(),
            )?,
        )
    }

    pub fn peaks(&self) -> Result<Peaks> {
        Ok(serde_json::from_str(
            &RouterProxy::new(&self.connection)?.peaks()?,
        )?)
    }

    /// Open a reusable reader for a device ID or `metering::route_key`.
    /// Each read is one typed IPC call directly to the latest processed block.
    pub fn fast_meter(&self, key: impl Into<String>) -> Result<FastMeter<'_>> {
        Ok(FastMeter {
            proxy: RouterProxy::new(&self.connection)?,
            key: key.into(),
        })
    }

    pub fn vu_levels(&self) -> Result<metering::VuLevels> {
        Ok(serde_json::from_str(
            &RouterProxy::new(&self.connection)?.vu_levels()?,
        )?)
    }

    pub fn select_output(&self, key: &str) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.select_output(key)?)
    }

    /// Request a WirePlumber default input from Status::endpoints, including virtual mixes.
    pub fn select_input(&self, key: &str) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.select_input(key)?)
    }

    /// Request a session-wide WirePlumber policy change. Read mixer status for
    /// confirmation. A player may ignore pause requests or lack MPRIS support.
    pub fn set_pause_on_unplug(&self, enabled: bool) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_pause_on_unplug(enabled)?)
    }

    /// Attenuate the opposite native FL/FR channel at constant peak gain.
    /// Position ranges from -1 (left) to +1 (right).
    pub fn set_output_balance(&self, key: &str, position: f32) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_output_balance(key, position.into())?)
    }

    /// Adjust a single input, preserving channel ratios. Linear amplitude 0–4.
    pub fn set_input_volume(&self, key: &str, gain: f32) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_input_volume(key, gain.into())?)
    }

    /// Request mute on every currently connected physical input, including hidden ones.
    /// Failures identify inaccessible devices. Check live input status for readback.
    pub fn mute_all_inputs(&self) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.mute_all_inputs()?)
    }

    /// Mute or unmute one input. Other inputs stay independent.
    pub fn set_input_mute(&self, key: &str, muted: bool) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_input_mute(key, muted)?)
    }

    /// Set native output gain in linear amplitude (0–8, or 0–200% desktop volume).
    pub fn set_output_volume(&self, key: &str, gain: f32) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_output_volume(key, gain.into())?)
    }

    pub fn set_output_mute(&self, key: &str, muted: bool) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_output_mute(key, muted)?)
    }

    /// Set the same position on each current stereo stream with writable nonzero gain.
    /// Other layouts and zero-volume streams retain all their channel gains.
    pub fn set_app_balance(&self, key: &str, position: f32) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_app_balance(key, position.into())?)
    }

    /// Set application playback gain in linear amplitude (0–8).
    pub fn set_app_volume(&self, key: &str, gain: f32) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_app_volume(key, gain.into())?)
    }

    /// Set native mute for the application's currently controllable streams.
    pub fn set_app_mute(&self, key: &str, muted: bool) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_app_mute(key, muted)?)
    }

    /// Change a live stereo stream's balance without altering its peak gain or mute.
    pub fn set_stream_balance(&self, key: &str, position: f32) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_stream_balance(key, position.into())?)
    }

    /// Set a live playback stream's gain in linear amplitude (0–8).
    pub fn set_stream_volume(&self, key: &str, gain: f32) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_stream_volume(key, gain.into())?)
    }

    pub fn set_stream_mute(&self, key: &str, muted: bool) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.set_stream_mute(key, muted)?)
    }

    /// Move one live stream. Passing None releases its Tributary override.
    pub fn route_stream(&self, key: &str, output: Option<&str>) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.route_stream(key, output.unwrap_or_default())?)
    }

    pub fn status(&self) -> Result<Status> {
        Ok(serde_json::from_str(
            &RouterProxy::new(&self.connection)?.audio_status()?,
        )?)
    }
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub type PeakSubscription<'a> = MeterSubscription<'a>;

pub struct MeterSubscription<'a> {
    proxy: RouterProxy<'a>,
    signals: zbus::blocking::proxy::SignalIterator<'static>,
    kind: metering::MeterKind,
    rate: u8,
}

fn subscribe(proxy: &RouterProxy<'_>, kind: metering::MeterKind, rate: u8) -> zbus::Result<()> {
    match kind {
        metering::MeterKind::Peak => proxy.subscribe_peaks(rate),
        metering::MeterKind::Vu => proxy.subscribe_vu(rate),
    }
}

impl Iterator for MeterSubscription<'_> {
    type Item = Result<Peaks>;

    fn next(&mut self) -> Option<Self::Item> {
        for signal in self.signals.by_ref() {
            let body = signal.body();
            match body.deserialize::<(u8, &str)>() {
                Ok((rate, frame)) if rate == self.rate => {
                    return Some(serde_json::from_str(frame).map_err(Into::into));
                }
                Err(error) => return Some(Err(error.into())),
                _ => {}
            }
        }
        None
    }
}

impl Drop for MeterSubscription<'_> {
    fn drop(&mut self) {
        let _ = subscribe(&self.proxy, self.kind, 0);
    }
}

pub struct FastMeter<'a> {
    proxy: RouterProxy<'a>,
    key: String,
}

impl FastMeter<'_> {
    /// Reads immediately, independently of subscriptions and spectrum windows.
    /// Returns an error if the requested tap is disconnected or unavailable.
    pub fn read(&self) -> Result<metering::BlockLevels> {
        let (sequence, peaks, vu) = self.proxy.fast_levels(&self.key)?;
        Ok(metering::BlockLevels {
            sequence,
            peaks,
            vu,
        })
    }
}
