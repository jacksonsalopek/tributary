//! Explicit, panel-scoped microphone test. PCM stays on a worker thread.
//! Close capture before enabling playback so a test cannot feed back.
use super::{column, controls, heading, palette, row, subdued};
use crate::service::State;
use crate::volume::Volume;
use anyhow::{Result, ensure};
use gpui::{
    Context, Div, Entity, FocusHandle, Render, Task, Window, div, prelude::*, px, relative, rgb,
};
use std::time::{Duration, Instant};
use tributary_monitor::{Mode, Monitor};
use tributary_sdk::EndpointKind;

pub(super) struct Session {
    key: String,
    positions: Vec<String>,
    output: Option<String>,
    meter: Entity<Meter>,
    stop: async_channel::Sender<Action>,
}

// GPUI may retain the last painted child for another frame. End the
// capture with the menu, independent of the child's paint lifetime.
impl Drop for Session {
    fn drop(&mut self) {
        self.stop.close();
    }
}

impl Session {
    pub(super) fn current(&self, state: &State) -> bool {
        let status = &state.status;
        status.connected
            && status.mixer.as_ref().is_some_and(|m| {
                m.selected_input.as_ref() == Some(&self.key) && m.selected_output == self.output
            })
            && status
                .endpoint(EndpointKind::Input, &self.key)
                .is_some_and(|ep| {
                    ep.channels == self.positions.len() && ep.channel_positions == self.positions
                })
    }
}

pub(super) fn panel<V: Volume>(view: &V, input: &str, cx: &Context<V>) -> Div {
    let panel = column().gap_1();
    if let Some(session) = view.popup().and_then(|p| p.test.as_ref()) {
        return panel.child(session.meter.clone()).child(
            controls::button("end-test", "End test and discard", cx, |v, w, _| {
                if let Some(popup) = v.popup_mut() {
                    popup.test = None;
                    w.focus(&popup.focus);
                }
            })
            .text_center(),
        );
    }
    let state = view.playback_state();
    let Some(ep) = state.status.endpoint(EndpointKind::Input, input) else {
        return div();
    };
    if !(1..=8).contains(&ep.channels) || ep.channels != ep.channel_positions.len() {
        return panel.child(super::menu::title("Test available for 1–8 named channels"));
    }
    let label = if tributary_sdk::mixer::virtual_input_id(input).is_some() {
        "Test mix"
    } else {
        "Test microphone"
    };
    let key = input.to_owned();
    panel.child(
        super::menu::detail("test-input", label, cx, move |v, w, cx| {
            let state = v.playback_state();
            let Some(mixer) = &state.status.mixer else {
                return;
            };
            if mixer.selected_input.as_ref() != Some(&key) || !state.status.connected {
                return;
            }
            let Some(ep) = state.status.endpoint(EndpointKind::Input, &key) else {
                return;
            };
            let output = mixer.selected_output.clone();
            let target = mixer
                .outputs
                .iter()
                .find(|o| Some(&o.key) == output.as_ref())
                .map(|o| {
                    (
                        o.key.clone(),
                        state.endpoint_name(&o.key, &o.name).to_owned(),
                    )
                });
            let positions = ep.channel_positions.clone();
            if let Some(popup) = v.popup_mut() {
                w.focus(&popup.focus);
                let meter = cx.new(|cx| {
                    Meter::start(
                        key.clone(),
                        positions.clone(),
                        target,
                        popup.focus.clone(),
                        cx,
                    )
                });
                popup.test = Some(Session {
                    key: key.clone(),
                    positions,
                    output,
                    stop: meter.read(cx).commands.clone(),
                    meter,
                });
            }
        })
        .when(view.volume_drag().is_none(), |b| {
            b.tooltip(controls::hint(
                "Check the selected input level or record a local clip",
            ))
        }),
    )
}

enum Reading {
    Opening,
    Live {
        peak: f32,
        clipped: bool,
        remaining: Option<u32>,
    },
    Ready {
        clipped: bool,
        gap: bool,
    },
    Playing,
    Failed(String),
}

enum Action {
    Record,
    Play,
}

struct Meter {
    focus: FocusHandle,
    reading: Reading,
    output: Option<String>,
    channels: usize,
    commands: async_channel::Sender<Action>,
    _task: Task<()>,
}

impl Meter {
    fn start(
        key: String,
        positions: Vec<String>,
        target: Option<(String, String)>,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let (commands, requests) = async_channel::bounded(1);
        let (updates, recv) = async_channel::bounded(1);
        let (output, name) = target.unzip();
        let channels = positions.len();
        let worker = std::thread::Builder::new()
            .name("tributary-mic-test".into())
            .spawn(move || {
                if let Err(error) = run(&key, &positions, output.as_deref(), &requests, &updates) {
                    let _ = updates.force_send(Reading::Failed(error.to_string()));
                }
            });
        let task = cx.spawn(async move |meter, cx| {
            while let Ok(reading) = recv.recv().await {
                if meter
                    .update(cx, |meter, cx| {
                        meter.reading = reading;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            focus,
            reading: if worker.is_ok() {
                Reading::Opening
            } else {
                Reading::Failed("Could not start the input test.".into())
            },
            output: name,
            channels,
            commands,
            _task: task,
        }
    }
}

fn sample(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1., 1.) } else { 0. }
}

fn append(samples: &[f32], width: usize, stereo: &mut Vec<f32>, frames: usize) {
    for frame in samples
        .chunks_exact(width)
        .take(frames.saturating_sub(stereo.len() / 2))
    {
        stereo.extend([sample(frame[0]), sample(frame[1.min(width - 1)])]);
    }
}

fn run(
    key: &str,
    positions: &[String],
    output: Option<&str>,
    requests: &async_channel::Receiver<Action>,
    updates: &async_channel::Sender<Reading>,
) -> Result<()> {
    let mut mic = Monitor::open(key, positions, Mode::Microphone)?;
    let mut last = Instant::now();
    let mut next = last;
    let mut peak = 0f32;
    let mut clipped = false;
    let mut recording = None;
    let mut gap = false;
    let mut clip = Vec::new();
    let rate = loop {
        if updates.is_closed() || requests.is_closed() {
            return Ok(());
        }
        let Some(block) = mic.read()? else {
            ensure!(
                last.elapsed() < Duration::from_secs(2),
                "No signal received. Check the input."
            );
            std::thread::sleep(Duration::from_millis(4));
            continue;
        };
        let now = Instant::now();
        last = now;
        if let Ok(Action::Record) = requests.try_recv()
            && recording.is_none()
            && output.is_some()
        {
            recording = Some((block.epoch, block.rate, now));
            clipped = false;
            peak = 0.;
        }
        for &s in block.samples() {
            if s.is_finite() {
                peak = peak.max(s.abs());
            }
        }
        clipped |= peak >= 1.;
        let mut remaining = None;
        if let Some((epoch, rate, started)) = recording {
            ensure!(
                rate == block.rate && started.elapsed() < Duration::from_secs(5),
                "Audio was interrupted. Start the test again."
            );
            // This is a listening test. Keep usable samples across short
            // gaps, but report the interruption before playing the clip.
            gap |= epoch != block.epoch;
            let frames = rate as usize * 3;
            append(block.samples(), positions.len(), &mut clip, frames);
            if clip.len() == frames * 2 {
                break rate;
            }
            remaining = Some(3 - (clip.len() / 2) as u32 / rate);
        }
        if now >= next {
            let _ = updates.force_send(Reading::Live {
                peak,
                clipped,
                remaining,
            });
            next = now + Duration::from_millis(50);
            peak = 0.;
        }
    };
    drop(mic);
    let Some(output) = output else { return Ok(()) };
    loop {
        if updates.force_send(Reading::Ready { clipped, gap }).is_err() {
            break;
        }
        match requests.recv_blocking() {
            Ok(Action::Play) => {
                let _ = updates.force_send(Reading::Playing);
                tributary_monitor::play_stereo(output, &clip, rate, || requests.is_closed())?;
            }
            Ok(Action::Record) => continue,
            Err(_) => break,
        }
    }
    Ok(())
}

impl Render for Meter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = column().gap_1();
        let output = self.output.as_deref();
        match &self.reading {
            Reading::Opening => panel.child(subdued("Opening input…").px_2()),
            Reading::Failed(message) => panel.child(subdued(message.clone()).text_xs().px_2()),
            Reading::Playing => panel.child(heading("Playing test…").px_2()),
            Reading::Ready { clipped, gap } => panel
                .child(
                    row()
                        .px_2()
                        .text_xs()
                        .child(
                            subdued(if *clipped && *gap {
                                "Clipped with gaps"
                            } else if *gap {
                                "Audio had gaps"
                            } else if *clipped {
                                "Clipped"
                            } else {
                                "Recorded · 3 s"
                            })
                            .flex_shrink_0(),
                        )
                        .child(
                            subdued(format!("Through {}", output.unwrap_or_default()))
                                .flex_1()
                                .min_w_0()
                                .text_right()
                                .line_clamp(1)
                                .text_ellipsis(),
                        ),
                )
                .child(
                    controls::button("play-test", "Play recording", cx, |v, w, _| {
                        w.focus(&v.focus);
                        let _ = v.commands.try_send(Action::Play);
                    })
                    .text_center(),
                ),
            Reading::Live {
                peak,
                clipped,
                remaining,
            } => {
                let db = 20. * peak.log10();
                let label = if db < -99. {
                    "−∞ dBFS".to_owned()
                } else {
                    format!("{db:.1} dBFS")
                };
                let color = if *clipped {
                    palette().meter_clip
                } else {
                    palette().meter_fill
                };
                panel = panel
                    .child(
                        row()
                            .px_2()
                            .justify_between()
                            .child(
                                heading(if *clipped { "Clipped" } else { "Input peak" })
                                    .text_color(rgb(color)),
                            )
                            .child(label),
                    )
                    .child(
                        div()
                            .h(px(5.))
                            .rounded_full()
                            .bg(rgb(palette().control))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(rgb(color))
                                    .w(relative(((db + 60.) / 60.).clamp(0., 1.))),
                            ),
                    );
                if let Some(seconds) = remaining {
                    panel.child(heading(format!("Recording · {seconds} s")).px_2())
                } else if output.is_some() {
                    panel.child(
                        controls::button("record-test", "Record 3 seconds", cx, |v, w, _| {
                            w.focus(&v.focus);
                            let _ = v.commands.try_send(Action::Record);
                        })
                        .text_center()
                        .tooltip(controls::tooltip(
                            if self.channels > 2 {
                                "Record channels 1 and 2 locally"
                            } else {
                                "Record locally"
                            },
                            Some("The clip is discarded when the test ends"),
                        )),
                    )
                } else {
                    panel.child(
                        subdued("Choose an output to record a test.")
                            .text_xs()
                            .px_2(),
                    )
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clip_respects_duration_and_channel_order_and_handles_invalid_pcm() {
        let mut clip = Vec::new();
        append(&[0.5, 2., f32::NAN, -0.75], 1, &mut clip, 3);
        assert_eq!(clip, [0.5, 0.5, 1., 1., 0., 0.]);
        append(&[-1., 0.1, 0.2, 0.3, 0.4, 0.6], 3, &mut clip, 4);
        assert_eq!(clip[6..], [-1., 0.1]);
    }
}
