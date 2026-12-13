pub mod channels;
pub mod metering;
pub mod model;
pub mod routing;
pub mod shortcuts;

use anyhow::Result;
use model::Config;
use serde::{Deserialize, Serialize};

pub type Peaks = std::collections::BTreeMap<String, Vec<f32>>;

pub const SERVICE: &str = "audio.fluid.Tributary.Daemon";
pub const PATH: &str = "/audio/fluid/Tributary";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub connected: bool,
    pub endpoints: Vec<Endpoint>,
    pub error: Option<String>,
    #[serde(default)]
    pub live_routes: std::collections::BTreeSet<String>,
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
    pub fn application_endpoint(
        &self,
        property: model::AppProperty,
        value: &str,
    ) -> Option<&Endpoint> {
        self.endpoints
            .iter()
            .filter(|entry| {
                entry.kind == EndpointKind::Application
                    && entry.property == Some(property)
                    && entry.value.as_deref() == Some(value)
            })
            .max_by_key(|entry| entry.channels)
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
    fn peaks(&self) -> zbus::Result<String>;
    fn vu_levels(&self) -> zbus::Result<String>;
    fn subscribe_vu(&self, rate: u8) -> zbus::Result<()>;
    #[zbus(signal)]
    fn vu_changed(&self, rate: u8, frame: &str) -> zbus::Result<()>;
    fn configure_shortcuts(&self) -> zbus::Result<()>;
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

    pub fn configure_shortcuts(&self) -> Result<()> {
        Ok(RouterProxy::new(&self.connection)?.configure_shortcuts()?)
    }

    pub fn watch_peaks(&self, rate: u8) -> Result<PeakSubscription<'_>> {
        anyhow::ensure!(
            (1..=25).contains(&rate),
            "Peak subscription rate must be 1 to 25 Hz"
        );
        let proxy = RouterProxy::new(&self.connection)?;
        let signals = proxy.receive_peaks_changed()?;
        proxy.subscribe_peaks(rate)?;
        Ok(PeakSubscription {
            proxy,
            signals,
            rate,
        })
    }

    pub fn peaks(&self) -> Result<Peaks> {
        Ok(serde_json::from_str(
            &RouterProxy::new(&self.connection)?.peaks()?,
        )?)
    }

    pub fn vu_levels(&self) -> Result<metering::VuLevels> {
        Ok(serde_json::from_str(
            &RouterProxy::new(&self.connection)?.vu_levels()?,
        )?)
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

pub struct PeakSubscription<'a> {
    proxy: RouterProxy<'a>,
    signals: PeaksChangedIterator,
    rate: u8,
}

impl Iterator for PeakSubscription<'_> {
    type Item = Result<Peaks>;

    fn next(&mut self) -> Option<Self::Item> {
        for signal in self.signals.by_ref() {
            match signal.args() {
                Ok(args) if *args.rate() == self.rate => {
                    return Some(serde_json::from_str(args.frame()).map_err(Into::into));
                }
                Err(error) => return Some(Err(error.into())),
                _ => {}
            }
        }
        None
    }
}

impl Drop for PeakSubscription<'_> {
    fn drop(&mut self) {
        let _ = self.proxy.subscribe_peaks(0);
    }
}
