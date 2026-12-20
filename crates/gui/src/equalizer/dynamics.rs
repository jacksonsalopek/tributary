use super::{View, button, column, subdued};
use gpui::{Context, Div, prelude::*};
use tributary_sdk::mixer::{DynamicEq, EqChannel, Equalizer, FilterShape, PlaybackOutput};

#[derive(Clone, Copy)]
enum Field {
    Threshold,
    Range,
    Attack,
    Release,
}

impl Field {
    fn description(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        std::ops::RangeInclusive<f64>,
    ) {
        match self {
            Self::Threshold => ("Threshold", "Threshold (−80 to 0 dBFS)", "dBFS", -80. ..=0.),
            Self::Range => ("Range", "Dynamic range (−18 to +18 dB)", "dB", -18. ..=18.),
            Self::Attack => ("Attack", "Attack (0.1 to 500 ms)", "ms", 0.1..=500.),
            Self::Release => ("Release", "Release (1 to 5000 ms)", "ms", 1. ..=5000.),
        }
    }
    fn value(self, settings: &mut DynamicEq) -> &mut f64 {
        match self {
            Self::Threshold => &mut settings.threshold_db,
            Self::Range => &mut settings.range_db,
            Self::Attack => &mut settings.attack_ms,
            Self::Release => &mut settings.release_ms,
        }
    }
}

impl View {
    pub(super) fn toggle_dynamics(&mut self, key: &str, eq: &Equalizer, index: usize) {
        let Some(band) = eq.bands.get(index) else {
            return;
        };
        let stereo = self
            .state
            .status
            .mixer
            .as_ref()
            .and_then(|m| m.outputs.iter().find(|o| o.key == key))
            .is_some_and(|o| o.stereo_eq);
        if band.dynamic.is_none()
            && !(eq.design.linear_len().is_none()
                && stereo
                && band.shape == FilterShape::Bell
                && band.channel == EqChannel::Linked)
        {
            return;
        }
        let mut next = eq.clone();
        next.bands[index].dynamic = band.dynamic.is_none().then(|| DynamicEq {
            range_db: -6.,
            ..Default::default()
        });
        if self.write_eq(key, eq, next) {
            self.pane.eq_mut().select_band(key, index);
        }
    }

    pub(super) fn dynamic_controls(
        &self,
        output: &PlaybackOutput,
        eq: &Equalizer,
        index: usize,
        cx: &Context<Self>,
    ) -> Div {
        let band = eq.bands[index];
        let supported = output.stereo_eq
            && band.shape == FilterShape::Bell
            && band.channel == EqChannel::Linked;
        let mut bar = column().p_1().gap_1().text_xs();
        let Some(mut settings) = band.dynamic else {
            return bar;
        };
        if eq.design.linear_len().is_some() {
            return bar.child(subdued("Dynamics inactive in Linear Phase"));
        }
        if !supported {
            return bar.child(subdued("Dynamics inactive · select a linked stereo bell"));
        }
        for field in [
            Field::Threshold,
            Field::Range,
            Field::Attack,
            Field::Release,
        ] {
            let (name, title, units, range) = field.description();
            let value = *field.value(&mut settings);
            let key = output.key.clone();
            let expected = eq.clone();
            bar = bar.child(button(
                name,
                format!("{name} {value} {units}"),
                cx,
                move |v, w, cx| {
                    let key = key.clone();
                    let expected = expected.clone();
                    let range = range.clone();
                    v.text_dialog(
                        title,
                        &value.to_string(),
                        move |v, text| {
                            let Some(n) = text.parse::<f64>().ok().filter(|n| range.contains(n))
                            else {
                                v.notice(
                                    format!(
                                        "Enter a value from {} to {} {units}.",
                                        range.start(),
                                        range.end()
                                    ),
                                    None,
                                );
                                return false;
                            };
                            let mut next = expected.clone();
                            *field.value(next.bands[index].dynamic.as_mut().unwrap()) = n;
                            v.write_eq(&key, &expected, next)
                        },
                        w,
                        cx,
                    );
                },
            ));
        }
        if let Some(gain) = output
            .dynamic_gain_db
            .get(&index)
            .filter(|_| eq.enabled && band.dynamics_for_layout(supported).is_some())
        {
            bar = bar.child(subdued(format!("Last block Δ {gain:+.1} dB")));
        }
        bar
    }
}
