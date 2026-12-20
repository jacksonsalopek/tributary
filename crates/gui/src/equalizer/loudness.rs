//! Only an open loudness panel owns a measurement. The consumer and PipeWire
//! monitor retire when the panel, selected output or channel layout changes.
use crate::{View, column, controls, heading, palette, row, subdued};
use gpui::{Context, Div, Entity, Render, Task, Window, prelude::*, px, rgb};
use tributary_monitor::loudness::{self, Reading};
use tributary_sdk::EndpointKind;

pub(super) struct Session {
    output: String,
    positions: Vec<String>,
    panel: Entity<Panel>,
}

impl View {
    pub(crate) fn reconcile_loudness(&mut self, visible: bool) {
        let Some(session) = self.pane.eq().loudness.as_ref() else {
            return;
        };
        let status = &self.state.status;
        if !visible
            || !status.connected
            || status
                .mixer
                .as_ref()
                .and_then(|m| m.selected_output.as_ref())
                != Some(&session.output)
            || status
                .endpoint(EndpointKind::Output, &session.output)
                .is_none_or(|e| {
                    e.channels != session.positions.len()
                        || e.channel_positions != session.positions
                })
        {
            self.pane.eq_mut().loudness = None;
        }
    }

    pub(super) fn loudness_panel(&self) -> Option<Div> {
        let session = self.pane.eq().loudness.as_ref()?;
        Some(column().w(px(274.)).p_2().child(session.panel.clone()))
    }

    pub(super) fn loudness_button(&self, output: &str, cx: &Context<Self>) -> Div {
        let output = output.to_owned();
        row().pt_1().child(
            controls::button("loudness", "Measure loudness", cx, move |view, _, cx| {
                let Some(ep) = view
                    .state
                    .status
                    .endpoint(EndpointKind::Output, &output)
                    .filter(|ep| ep.channels > 0 && ep.channels == ep.channel_positions.len())
                else {
                    view.notice("Output channels unavailable. Reconnect the device.", None);
                    return;
                };
                let positions = ep.channel_positions.clone();
                let name = view.state.endpoint_name(&output, &ep.name).to_owned();
                let panel = cx.new(|cx| Panel::start(&output, &positions, name, cx));
                view.pane.eq_mut().loudness = Some(Session {
                    output: output.clone(),
                    positions,
                    panel,
                });
            })
            .flex_1()
            .text_center(),
        )
    }
}

struct Panel {
    output: String,
    positions: Vec<String>,
    name: String,
    result: Option<Result<(u64, Reading), String>>,
    _reader: Task<()>,
}

impl Panel {
    fn start(output: &str, positions: &[String], name: String, cx: &mut Context<Self>) -> Self {
        let (send, recv) = async_channel::bounded(1);
        let target = output.to_owned();
        let channels = positions.to_vec();
        let worker = std::thread::Builder::new()
            .name("tributary-loudness".into())
            .spawn(move || {
                let run = loudness::measure(
                    &target,
                    &channels,
                    || Ok(!send.is_closed()),
                    |segment, reading| Ok(send.force_send(Ok((segment, reading))).is_ok()),
                );
                if let Err(error) = run {
                    let _ = send.force_send(Err(error.to_string()));
                }
            });
        let result = worker
            .err()
            .map(|_| Err("Unable to start the meter. Try again.".into()));
        let reader = cx.spawn(async move |panel, cx| {
            while let Ok(value) = recv.recv().await {
                if panel
                    .update(cx, |panel, cx| {
                        panel.result = Some(value);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            output: output.to_owned(),
            positions: positions.to_vec(),
            name,
            result,
            _reader: reader,
        }
    }
}

fn level(value: Option<f64>, unit: &str, ready: bool) -> String {
    match value {
        Some(v) => format!("{v:.1} {unit}"),
        None if ready => format!("−∞ {unit}"),
        None => "—".into(),
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = column()
            .gap_1()
            .child(
                row()
                    .justify_between()
                    .child(heading("Loudness"))
                    .child(controls::button(
                        "reset-loudness",
                        "Reset",
                        cx,
                        |v, _, cx| {
                            *v = Self::start(&v.output, &v.positions, v.name.clone(), cx);
                        },
                    )),
            )
            .child(
                subdued(format!("Sink monitor · {}", self.name))
                    .text_xs()
                    .truncate(),
            );
        let (segment, reading) = match self.result.as_ref() {
            Some(Err(message)) => return panel.child(subdued(message.to_owned())),
            Some(Ok((segment, reading))) => (*segment, Some(reading)),
            None => (1, None),
        };
        let line = |label: &str, value: String| {
            row()
                .justify_between()
                .child(subdued(label.to_owned()))
                .child(heading(value))
        };
        let seconds = reading.map_or(0, |r| r.frames / u64::from(r.sample_rate));
        for (label, value, wait) in [
            ("Momentary", reading.and_then(|r| r.momentary_lufs), 1),
            ("Short-term", reading.and_then(|r| r.short_term_lufs), 3),
            ("Integrated", reading.and_then(|r| r.integrated_lufs), 1),
        ] {
            panel = panel.child(line(label, level(value, "LUFS", seconds >= wait)));
        }
        let peak =
            reading.and_then(|r| r.true_peak_dbtp.iter().flatten().copied().reduce(f64::max));
        panel
            .child(
                line("True peak", level(peak, "dBTP", seconds > 0))
                    .when(peak.is_some_and(|v| v > 0.), |r| {
                        r.text_color(rgb(palette().meter_clip))
                    }),
            )
            .child(
                subdued(reading.map_or_else(
                    || "Waiting for audio…".into(),
                    |r| {
                        let reset = if segment > 1 {
                            " · Restarted after gap"
                        } else {
                            ""
                        };
                        format!("{seconds} s · {} Hz{reset}", r.sample_rate)
                    },
                ))
                .text_xs(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::level;
    #[test]
    fn silence_waiting_and_measured_levels_are_distinct() {
        assert_eq!(level(None, "LUFS", false), "—");
        assert_eq!(level(None, "LUFS", true), "−∞ LUFS");
        assert_eq!(level(Some(-19.99), "dBTP", true), "-20.0 dBTP");
    }
}
