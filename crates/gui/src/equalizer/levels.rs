//! Physical-output DSP measurements. Polling runs independently of FFT requests.
use super::spectrum::{Target, poll_output};
use crate::{column, heading, palette, row, subdued};
use gpui::{Context, Entity, Render, Task, Window, canvas, div, prelude::*, px, rgb};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tributary_sdk::mixer::OutputLevels;

#[derive(Default)]
pub(crate) struct LevelPanel {
    target: Option<Target>,
    task: Option<Task<()>>,
    levels: Option<OutputLevels>,
    limiter: bool,
    visible: Arc<AtomicBool>,
}

impl LevelPanel {
    pub(crate) fn follow(&mut self, target: Option<Target>, limiter: bool, cx: &mut Context<Self>) {
        if self.limiter != limiter {
            self.limiter = limiter;
            cx.notify();
        }
        // FFT size and window changes do not affect block measurements.
        if self.target.as_ref().map(|t| (&t.output, t.rate, t.channel))
            == target.as_ref().map(|t| (&t.output, t.rate, t.channel))
        {
            return;
        }
        self.target = target.clone();
        self.task = None;
        self.levels = None;
        self.visible.store(false, Ordering::Relaxed);
        cx.notify();
        let Some(target) = target else { return };
        let visible = self.visible.clone();
        let (sender, receiver) = async_channel::bounded(1);
        let worker = cx.background_spawn(async move {
            poll_output(visible, sender, Duration::from_millis(100), |proxy| {
                let target = target.clone();
                async move {
                    let values = proxy.output_levels(&target.output).await.ok()?;
                    (values.frames > 0
                        && Some(values.sample_rate) == target.rate
                        && !values.peaks.is_empty()
                        && values.peaks.len() == values.rms.len())
                    .then_some(values)
                }
            })
            .await;
        });
        self.task = Some(cx.spawn(async move |panel, cx| {
            let _worker = worker;
            while let Ok(levels) = receiver.recv().await {
                if panel
                    .update(cx, |panel, cx| {
                        if panel.levels != levels {
                            panel.levels = levels;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}

fn dbfs(value: f64) -> String {
    if value == 0. {
        return "−∞".into();
    }
    if !value.is_finite() || value < 0. {
        return "—".into();
    }
    format!("{:+.1}", 20. * value.log10())
}

impl Render for LevelPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let visible = self.visible.clone();
        let peak = self
            .levels
            .as_ref()
            .map(|l| l.peaks.iter().copied().fold(0., f64::max));
        let over = peak.is_some_and(|p| p > 1.);
        row()
            .id("output-peak")
            .tooltip(crate::controls::hint("Output peak in dBFS"))
            .relative()
            .text_xs()
            .flex_shrink_0()
            .child(
                canvas(
                    move |bounds, window, _| {
                        visible.store(
                            !bounds.intersect(&window.content_mask().bounds).is_empty(),
                            Ordering::Relaxed,
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .w(px(44.))
                    .text_right()
                    .text_color(rgb(if over {
                        palette().meter_clip
                    } else {
                        palette().muted
                    }))
                    .child(peak.map_or_else(|| "—".into(), dbfs)),
            )
    }
}

// The popover follows the same measurements without polling a second time
// or invalidating the whole EQ on each meter update.
pub(crate) struct LevelDetails(Entity<LevelPanel>);

impl LevelDetails {
    pub(crate) fn new(panel: Entity<LevelPanel>, cx: &mut Context<Self>) -> Self {
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        Self(panel)
    }
}

impl Render for LevelDetails {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.0.read(cx);
        let container = div().id("output-levels");
        let Some(levels) = &panel.levels else {
            return container;
        };
        let mut details = column()
            .gap_1()
            .pt_2()
            .border_t_1()
            .border_color(rgb(palette().border))
            .text_xs();
        for (ch, (&peak, &rms)) in levels.peaks.iter().zip(&levels.rms).enumerate() {
            if levels.peaks.len() <= 2
                || panel
                    .target
                    .as_ref()
                    .is_some_and(|t| t.channel as usize == ch)
            {
                details = details.child(
                    row()
                        .justify_between()
                        .child(subdued(format!("Ch {}", ch + 1)))
                        .child(heading(format!("Peak {}", dbfs(peak))))
                        .child(heading(format!("RMS {}", dbfs(rms)))),
                );
            }
        }
        if let Some(ch) = levels.peaks.iter().position(|peak| *peak > 1.) {
            details = details.child(
                heading(format!("OVER · ch {}", ch + 1)).text_color(rgb(palette().meter_clip)),
            );
        }
        // Keep the controls still as audio crosses the ceiling.
        let reduction = levels.limiter_reduction_db.abs();
        container
            .tooltip(crate::controls::hint("Peak and RMS levels in dBFS"))
            .child(details.when(panel.limiter, |d| {
                d.child(subdued(format!("Limiter reduction {reduction:.1} dB")))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::dbfs;

    #[test]
    fn output_level_units_include_silence_and_overs() {
        assert_eq!(dbfs(0.), "−∞");
        assert_eq!(dbfs(0.5), "-6.0");
        assert_eq!(dbfs(2.), "+6.0");
        assert_eq!(dbfs(f64::NAN), "—");
    }
}
