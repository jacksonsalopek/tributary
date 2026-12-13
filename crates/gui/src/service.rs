use anyhow::{Context, Result};
use async_channel::Sender;
use futures::{FutureExt, StreamExt, select};
use gpui::Timer;
use std::time::Duration;
use tributary_sdk::{AsyncRouterProxy, Snapshot, Status, connect_router, metering::VuLevels};

pub enum Update {
    Configuration(Snapshot),
    Status(Status),
    Levels(VuLevels, Duration),
    Disconnected,
}

use tributary_sdk::metering::METER_INTERVAL;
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
    metering: &mut Option<u8>,
) -> Result<u64> {
    let snapshot: Snapshot = serde_json::from_str(&proxy.configuration().await?)?;
    let enabled = snapshot.config.devices.iter().any(|device| device.enabled);
    let revision = snapshot.revision;
    sender.send(Update::Configuration(snapshot)).await?;
    if enabled && metering.is_none() {
        let rate = tributary_sdk::subscribe_fast_vu(proxy).await?;
        *metering = Some(rate);
    } else if !enabled && let Some(rate) = metering.take() {
        if rate > 0 {
            proxy.subscribe_vu(0).await?;
        }
        sender
            .send(Update::Levels(VuLevels::new(), METER_INTERVAL))
            .await?;
    }
    Ok(revision)
}

async fn session(sender: &Sender<Update>) -> Result<()> {
    let proxy = connect_router().await?;
    let mut owners = proxy.inner().receive_owner_changed().await?;
    let mut changes = proxy.receive_changed().await?;
    let mut frames = proxy.receive_vu_changed().await?;
    let mut last_frame = String::new();
    let mut metering = None;
    let mut revision = configuration(&proxy, sender, &mut metering).await?;
    let mut status_timer = FutureExt::fuse(Timer::after(Duration::ZERO));
    loop {
        select! {
            _ = owners.next().fuse() => return Ok(()),
            signal = changes.next().fuse() => {
                let signal = signal.context("Configuration signal stream closed")?;
                if *signal.args()?.revision() != revision {
                    revision = configuration(&proxy, sender, &mut metering).await?;
                    if metering.is_none() { last_frame.clear(); }
                }
            },
            signal = frames.next().fuse() => {
                let signal = signal.context("VU signal stream closed")?;
                let args = signal.args()?;
                let frame: &str = args.frame();
                let rate = *args.rate();
                if rate > 0 && metering == Some(rate) && frame != last_frame {
                    let levels = serde_json::from_str(frame)?;
                    last_frame.clear();
                    last_frame.push_str(frame);
                    sender.send(Update::Levels(levels, Duration::from_secs_f64(1. / f64::from(rate)))).await?;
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
