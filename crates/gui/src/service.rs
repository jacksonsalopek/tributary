use anyhow::{Context, Result};
use async_channel::Sender;
use futures::{FutureExt, StreamExt, select};
use gpui::Timer;
use std::time::Duration;
use tributary_sdk::{AsyncRouterProxy, Snapshot, Status, connect_router, metering::VuLevels};

pub enum Update {
    Configuration(Snapshot),
    Status(Status),
    Levels(VuLevels),
    Disconnected,
}

use tributary_sdk::metering::MAX_METER_RATE as METER_RATE;
pub(super) use tributary_sdk::metering::METER_INTERVAL;
const STATUS_INTERVAL: Duration = Duration::from_millis(550);

pub async fn watch(sender: Sender<Update>) {
    while !sender.is_closed() {
        // A new connection also releases subscriptions from the previous daemon.
        let _ = session(&sender).await;
        if sender.send(Update::Disconnected).await.is_err() {
            break;
        }
        Timer::after(STATUS_INTERVAL).await;
    }
}

async fn configuration(
    proxy: &AsyncRouterProxy<'_>,
    sender: &Sender<Update>,
    metering: &mut bool,
) -> Result<u64> {
    let snapshot: Snapshot = serde_json::from_str(&proxy.configuration().await?)?;
    let enabled = snapshot.config.devices.iter().any(|device| device.enabled);
    let revision = snapshot.revision;
    sender.send(Update::Configuration(snapshot)).await?;
    if enabled != *metering {
        tributary_sdk::subscribe_vu_if_supported(proxy, if enabled { METER_RATE } else { 0 })
            .await?;
        *metering = enabled;
        if !enabled {
            sender.send(Update::Levels(VuLevels::new())).await?;
        }
    }
    Ok(revision)
}

async fn session(sender: &Sender<Update>) -> Result<()> {
    let proxy = connect_router().await?;
    let mut owners = proxy.inner().receive_owner_changed().await?;
    let mut changes = proxy.receive_changed().await?;
    let mut frames = proxy.receive_vu_changed().await?;
    let mut last_frame = String::new();
    let mut metering = false;
    let mut revision = configuration(&proxy, sender, &mut metering).await?;
    let mut status_timer = FutureExt::fuse(Timer::after(Duration::ZERO));
    loop {
        select! {
            _ = owners.next().fuse() => return Ok(()),
            signal = changes.next().fuse() => {
                let signal = signal.context("Configuration signal stream closed")?;
                if *signal.args()?.revision() != revision {
                    revision = configuration(&proxy, sender, &mut metering).await?;
                    if !metering { last_frame.clear(); }
                }
            },
            signal = frames.next().fuse() => {
                let signal = signal.context("VU signal stream closed")?;
                let args = signal.args()?;
                let frame: &str = args.frame();
                if metering && *args.rate() == METER_RATE && frame != last_frame {
                    let levels = serde_json::from_str(frame)?;
                    last_frame.clear();
                    last_frame.push_str(frame);
                    sender.send(Update::Levels(levels)).await?;
                }
            },
            _ = status_timer => {
                let status = serde_json::from_str(&proxy.audio_status().await?)?;
                sender.send(Update::Status(status)).await?;
                status_timer = FutureExt::fuse(Timer::after(STATUS_INTERVAL));
            },
        }
    }
}
