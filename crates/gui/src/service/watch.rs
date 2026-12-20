use super::{Document, Session, Update};
use anyhow::{Context, Result};
use async_channel::Sender;
use futures::{FutureExt, StreamExt, select};
use gpui::Timer;
use std::time::Duration;
use tributary_sdk::{AsyncRouterProxy, Snapshot, Status, connect_router, metering::VuLevels};

const RETRY: Duration = Duration::from_millis(550);
const REPAIR: Duration = Duration::from_secs(2);

pub(super) async fn run(sender: Sender<Update>) {
    while !sender.is_closed() {
        let failure = session(&sender).await.err().map(|error| error.to_string());
        if sender.send(Update::Disconnected(failure)).await.is_err() {
            break;
        }
        Timer::after(RETRY).await;
    }
}

async fn configuration(proxy: &AsyncRouterProxy<'_>) -> Result<Snapshot> {
    Ok(serde_json::from_str(&proxy.configuration().await?)?)
}

async fn write(proxy: &AsyncRouterProxy<'_>, document: Document) -> Result<u64> {
    let payload = serde_json::to_string(&*document.config)?;
    Ok(proxy
        .replace_configuration(document.revision, &payload)
        .await?)
}

async fn session(sender: &Sender<Update>) -> Result<()> {
    let proxy = connect_router().await?;
    let mut owners = proxy.inner().receive_owner_changed().await?;
    let mut changes = proxy.receive_changed().await?;
    let mut audio = proxy.receive_audio_status_changed().await?;
    let (commands, mixer) = async_channel::bounded(1);
    let (writes, edits) = async_channel::bounded(1);
    let initial = configuration(&proxy).await?;
    let mut revision = initial.revision;
    sender
        .send(Update::Connected(Session { commands, writes }, initial))
        .await?;

    // A slow media player must not block observing the graph or saving edits.
    let controls = async {
        while let Ok(command) = mixer.recv().await {
            let error = command.apply(&proxy).await.err().map(|e| e.to_string());
            sender.send(Update::CommandFinished(error)).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let state = async {
        let mut timer = FutureExt::fuse(Timer::after(Duration::ZERO));
        loop {
            let repair = select! {
                _ = owners.next().fuse() => return Ok::<_, anyhow::Error>(()),
                edit = edits.recv().fuse() => {
                    match write(&proxy, edit?).await {
                        Ok(saved) => {
                            revision = saved;
                            sender.send(Update::Saved(saved)).await?;
                        }
                        Err(error) => {
                            let current = configuration(&proxy).await?;
                            revision = current.revision;
                            sender.send(Update::Rejected(error.to_string(), current)).await?;
                        }
                    }
                    continue;
                }
                signal = changes.next().fuse() => {
                    let signal = signal.context("Configuration signal stream closed")?;
                    if *signal.args()?.revision() > revision {
                        let current = configuration(&proxy).await?;
                        revision = current.revision;
                        sender.send(Update::Configuration(current)).await?;
                    }
                    continue;
                },
                signal = audio.next().fuse() => {
                    signal.context("Audio status signal stream closed")?;
                    false
                },
                _ = timer => true,
            };
            let status: Status = serde_json::from_str(&proxy.audio_status().await?)?;
            // Either invalidation may arrive first. Recover even if Changed
            // is lost or the graph is temporarily disconnected.
            if status.config_revision.is_some_and(|r| r > revision)
                || (repair && status.config_revision.is_none())
            {
                let current = configuration(&proxy).await?;
                if current.revision != revision {
                    revision = current.revision;
                    sender.send(Update::Configuration(current)).await?;
                }
            }
            let fallback = status.config_revision.is_none();
            sender.send(Update::Status(status)).await?;
            if repair {
                timer = FutureExt::fuse(Timer::after(if fallback { RETRY } else { REPAIR }));
            }
        }
    };
    futures::pin_mut!(controls, state);
    match futures::future::select(controls, state).await {
        futures::future::Either::Left((result, _))
        | futures::future::Either::Right((result, _)) => result,
    }
}

// The routing window owns the high-rate subscription. Replacing an unread
// frame is preferable to blocking the control stream behind stale meter data.
pub(crate) async fn levels(sender: Sender<(VuLevels, Duration)>) {
    while !sender.is_closed() {
        let _ = meter_session(&sender).await;
        if sender.force_send((VuLevels::new(), RETRY)).is_err() {
            break;
        }
        Timer::after(RETRY).await;
    }
}

async fn meter_session(sender: &Sender<(VuLevels, Duration)>) -> Result<()> {
    let proxy = connect_router().await?;
    let mut owners = proxy.inner().receive_owner_changed().await?;
    let mut frames = proxy.receive_vu_changed().await?;
    let rate = tributary_sdk::subscribe_fast_vu(&proxy).await?;
    let mut last_frame = String::new();
    loop {
        select! {
            _ = owners.next().fuse() => return Ok(()),
            signal = frames.next().fuse() => {
                let signal = signal.context("VU signal stream closed")?;
                let args = signal.args()?;
                let frame: &str = args.frame();
                if rate > 0 && rate == *args.rate() && frame != last_frame {
                    let levels = serde_json::from_str(frame)?;
                    last_frame.clear();
                    last_frame.push_str(frame);
                    sender.force_send((levels, Duration::from_secs_f64(1. / f64::from(rate))))?;
                }
            }
        }
    }
}
