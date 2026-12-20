//! A short, cancellable listen uses a private bus connection. Dropping the
//! editor, switching output, or losing window activation stops its heartbeat.
use super::View;
use gpui::{Context, Timer};
use std::time::{Duration, Instant};

pub(super) struct Listen {
    stop: async_channel::Sender<()>,
    pub active: bool,
}

impl Drop for Listen {
    fn drop(&mut self) {
        self.stop.close();
    }
}

impl View {
    pub(super) fn toggle_audition(&mut self, cx: &mut Context<Self>) {
        if self.pane.eq_mut().audition.take().is_some()
            || self.pane.eq().dragging()
            || self.pane.eq().drawing.is_some()
        {
            return;
        }
        let Some(snapshot) = &self.state.snapshot else {
            return;
        };
        let Some(mixer) = &self.state.status.mixer else {
            return;
        };
        let Some(output) = mixer
            .outputs
            .iter()
            .find(|o| Some(&o.key) == mixer.selected_output.as_ref())
        else {
            return;
        };
        let key = output.key.clone();
        let selection = self.pane.eq().selection(&key);
        let eq = snapshot.config.effective_output_equalizer(&key);
        if output.eq_sample_rate.is_none()
            || !eq.enabled
            || selection.members.len() != 1
            || selection.primary >= eq.bands.len()
        {
            return;
        }
        self.pane.eq_mut().session(&key).history.selection.visible = true;
        let index = selection.primary as i32;
        let revision = snapshot.revision;
        let (stop, stopped) = async_channel::bounded(1);
        self.pane.eq_mut().audition = Some(Listen {
            stop: stop.clone(),
            active: false,
        });
        cx.spawn(async move |view, cx| {
            let result: anyhow::Result<()> = async {
                let proxy = tributary_sdk::connect_router().await?;
                let until = Instant::now() + Duration::from_secs(3);
                let mut first = true;
                while !stopped.is_closed() && Instant::now() < until {
                    proxy.audition_band(&key, index, revision).await?;
                    if first {
                        first = false;
                        let _ = view.update(cx, |v, cx| {
                            if let Some(listen) = &mut v.pane.eq_mut().audition
                                && listen.stop.same_channel(&stop)
                            {
                                listen.active = true;
                                cx.notify();
                            }
                        });
                    }
                    let delay = Duration::from_millis(150)
                        .min(until.saturating_duration_since(Instant::now()));
                    futures::future::select(
                        Box::pin(stopped.recv()),
                        Box::pin(Timer::after(delay)),
                    )
                    .await;
                }
                if !first {
                    proxy.audition_band(&key, -1, revision).await?;
                }
                Ok(())
            }
            .await;
            let _ = view.update(cx, |v, cx| {
                if v.pane
                    .eq()
                    .audition
                    .as_ref()
                    .is_some_and(|l| l.stop.same_channel(&stop))
                {
                    v.pane.eq_mut().audition = None;
                    if let Err(error) = result {
                        v.notice(format!("Could not audition this band. {error}"), None);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
