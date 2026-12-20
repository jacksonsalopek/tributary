use super::{Plot, View, button, column, heading, palette, row, subdued};
use gpui::{Context, Div, Pixels, Point, Task, prelude::*, rgb};
use std::collections::BTreeMap;
use tributary_sdk::mixer::{
    Equalizer, MAX_BANDS, PlaybackOutput,
    matching::{Fit, Profile, fit_profile_with_design},
};

const STEPS: u16 = 240;
const LIMIT_DB: f64 = 12.;

pub(super) struct Drawing {
    pub output: String,
    pub expected: Equalizer,
    pub rate: u32,
    points: BTreeMap<u16, f64>,
    stroke: Option<(Plot, u16)>,
    changed: bool,
    worker: Option<Task<()>>,
    fit: Option<Fit>,
}

impl Drawing {
    fn new(output: String, expected: Equalizer, rate: u32) -> Self {
        Self {
            output,
            expected,
            rate,
            points: BTreeMap::from([(0, 0.), (STEPS, 0.)]),
            stroke: None,
            changed: false,
            worker: None,
            fit: None,
        }
    }

    pub fn ready(&self) -> bool {
        self.fit.is_some()
    }

    pub fn profile(&self) -> Profile {
        Profile {
            points: self
                .points
                .iter()
                .map(|(&step, &gain)| {
                    [20. * 1000f64.powf(f64::from(step) / f64::from(STEPS)), gain]
                })
                .collect(),
        }
    }

    fn edit(&mut self, hz: f64, db: f64, previous: Option<u16>) -> u16 {
        let step = (((hz / 20.).log10() / 3.) * f64::from(STEPS))
            .round()
            .clamp(0., f64::from(STEPS)) as u16;
        if let Some(last) = previous {
            self.points
                .retain(|&point, _| point <= step.min(last) || point >= step.max(last));
        }
        self.points.insert(step, db);
        self.changed = true;
        self.fit = None;
        step
    }

    pub fn press(&mut self, plot: Plot, pos: Point<Pixels>) {
        if self.worker.is_none() && plot.contains(pos) {
            let (hz, db) = plot.values(pos);
            let step = self.edit(hz, db, None);
            self.stroke = Some((plot, step));
        }
    }

    pub fn move_to(&mut self, pos: Point<Pixels>, held: bool) -> bool {
        let Some((plot, previous)) = self.stroke else {
            return false;
        };
        let (hz, db) = plot.values(pos);
        let step = self.edit(hz, db, Some(previous));
        self.stroke = held.then_some((plot, step));
        true
    }
}

impl View {
    pub(super) fn start_drawing(&mut self, output: &str, rate: u32) {
        if !self.pane.eq().dragging()
            && let Some(eq) = self.current_eq(output)
        {
            self.pane.eq_mut().drawing = Some(Drawing::new(output.into(), eq, rate));
            self.pane.eq_mut().wheel = None;
        }
    }

    pub(super) fn fit_drawing(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.pane.eq_mut().drawing else {
            return;
        };
        if d.worker.is_some() || !d.changed {
            return;
        }
        let rate = d.rate;
        let design = d.expected.design;
        let profile = d.profile();
        let fit = cx.background_spawn(async move {
            fit_profile_with_design(&profile, None, rate, MAX_BANDS, LIMIT_DB, design)
        });
        d.worker = Some(cx.spawn(async move |view, cx| {
            let result = fit.await;
            let _ = view.update(cx, |v, cx| {
                if let Some(d) = &mut v.pane.eq_mut().drawing {
                    d.worker = None;
                    match result {
                        Ok(fit) => d.fit = Some(fit),
                        Err(error) => v.notice(error.to_string(), None),
                    }
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn apply_drawing(&mut self) {
        let Some(d) = &self.pane.eq().drawing else {
            return;
        };
        let Some(fit) = &d.fit else { return };
        let key = d.output.clone();
        let before = d.expected.clone();
        let mut next = before.clone();
        next.bands.clone_from(&fit.equalizer.bands);
        if self.write_eq(&key, &before, next) {
            self.pane.eq_mut().drawing = None;
            self.pane.eq_mut().session(&key).history.selection = Default::default();
        }
    }

    pub(super) fn drawing_panel(
        &self,
        output: &PlaybackOutput,
        eq: &Equalizer,
        d: &Drawing,
        compose: impl FnOnce(Div) -> Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut bar = row()
            .px_3()
            .py_2()
            .flex_wrap()
            .child(heading("Draw target").text_base().flex_1())
            .child(button("cancel-target", "Cancel", cx, |v, _, _| {
                v.pane.eq_mut().drawing = None
            }));
        if d.worker.is_some() {
            bar = bar.child(subdued("Fitting…"));
        } else if d.fit.is_some() {
            bar = bar.child(button("apply-target", "Apply bands", cx, |v, _, _| {
                v.apply_drawing()
            }));
        } else if d.changed {
            bar = bar.child(button("fit-target", "Fit target", cx, |v, _, cx| {
                v.fit_drawing(cx)
            }));
        }
        let mut panel = column()
            .gap_0()
            .flex_shrink_0()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(palette().border))
            .bg(rgb(palette().panel))
            .child(bar)
            .child(compose(gpui::div().child(self.eq_graph(
                output,
                eq,
                self.pane.eq().selected(&output.key),
                cx,
            ))));
        if let Some(fit) = &d.fit {
            let clipped = if fit.target_clipped {
                " · target limited to ±12 dB"
            } else {
                ""
            };
            panel = panel.child(
                subdued(format!(
                    "{} bands · RMS error {:.2} dB · maximum error {:.2} dB{clipped}",
                    fit.equalizer.bands.len(),
                    fit.rms_error_db,
                    fit.max_error_db
                ))
                .px_3()
                .py_2(),
            );
        } else {
            panel = panel.child(
                subdued("Click or drag the target curve. Fitting replaces the EQ bands on apply.")
                    .px_3()
                    .py_2()
                    .text_xs(),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drawing_replaces_crossed_points_preserving_endpoints_and_sorted_unique_bins() {
        let mut d = Drawing::new("phones".into(), Equalizer::default(), 48000);
        d.edit(300., 8., None);
        d.edit(700., 4., None);
        let from = d.edit(1_000., -3., None);
        d.edit(200., 5., Some(from));
        d.edit(200., 3., None);
        let profile = d.profile();
        profile.validate().unwrap();
        assert_eq!(profile.points.len(), 4);
        assert_eq!(profile.points[0], [20., 0.]);
        assert_eq!(profile.points[1][1], 3.);
        assert_eq!(profile.points[2][1], -3.);
        assert_eq!(profile.points[3], [20_000., 0.]);
    }
}
