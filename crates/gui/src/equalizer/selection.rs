use super::Parameter;
use std::collections::BTreeSet;
use tributary_sdk::mixer::{EqBand, Equalizer, FREQUENCY, GAIN, Q};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub primary: usize,
    pub visible: bool,
    pub members: BTreeSet<usize>,
}

impl Default for Selection {
    fn default() -> Self {
        Self::hidden(0)
    }
}

impl Selection {
    // Keep a keyboard cursor even when no band is being edited.
    pub fn hidden(index: usize) -> Self {
        Self {
            visible: false,
            ..Self::single(index)
        }
    }

    pub fn single(index: usize) -> Self {
        Self {
            primary: index,
            visible: true,
            members: BTreeSet::from([index]),
        }
    }

    pub fn toggle(&mut self, index: usize) {
        if !self.visible {
            *self = Self::single(index);
        } else if self.members.contains(&index) {
            if self.members.len() == 1 {
                return;
            }
            self.members.remove(&index);
            if self.primary == index {
                self.primary = *self.members.last().unwrap();
            }
        } else {
            self.members.insert(index);
            self.primary = index;
        }
    }

    pub fn reset(&self, param: Parameter, eq: &mut Equalizer) {
        for &index in &self.members {
            let Some(band) = eq.bands.get_mut(index) else {
                continue;
            };
            match param {
                Parameter::Q => band.q = EqBand::new(band.shape, band.frequency, 0.).q,
                Parameter::Gain if band.shape.has_gain() => band.gain_db = 0.,
                _ => {}
            }
        }
    }

    /// Frequency and Q use a common ratio. Gain uses a common dB offset.
    /// Stop the group when the first applicable band reaches its bound.
    pub fn adjust(
        &self,
        param: Parameter,
        before: &Equalizer,
        next: &mut Equalizer,
        requested: f64,
    ) -> bool {
        let range = match param {
            Parameter::Frequency => FREQUENCY,
            Parameter::Gain => GAIN,
            Parameter::Q => Q,
        };
        let Some(primary) = before.bands.get(self.primary) else {
            return false;
        };
        if !range.contains(&requested) {
            return false;
        }
        let gain = matches!(param, Parameter::Gain);
        let applies = |band: &EqBand| !gain || band.shape.has_gain();
        if !applies(primary) {
            return false;
        }
        let relative = |from: f64, to: f64| if gain { to - from } else { to / from };
        let desired = relative(param.value(primary), requested);
        let mut delta = desired;
        for index in &self.members {
            if let Some(band) = before.bands.get(*index).filter(|b| applies(b)) {
                let v = param.value(band);
                delta = delta.clamp(relative(v, *range.start()), relative(v, *range.end()));
            }
        }
        for &index in &self.members {
            if let Some(band) = before.bands.get(index).filter(|b| applies(b)) {
                let start = param.value(band);
                let v = if index == self.primary && delta == desired {
                    requested
                } else if gain {
                    start + delta
                } else {
                    start * delta
                };
                param.set(
                    &mut next.bands[index],
                    v.clamp(*range.start(), *range.end()),
                );
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tributary_sdk::mixer::FilterShape;
    #[test]
    fn resetting_selected_dials_preserves_other_values_and_uses_shape_defaults() {
        let mut eq = Equalizer {
            bands: vec![
                EqBand::new(FilterShape::Bell, 100., -2.),
                EqBand::new(FilterShape::Notch, 500., 12.),
                EqBand::new(FilterShape::Bell, 1500., 3.),
            ],
            ..Default::default()
        };
        let mut group = Selection::single(0);
        group.toggle(1);
        for band in &mut eq.bands {
            band.q = 5.;
        }
        group.reset(Parameter::Q, &mut eq);
        assert_eq!(eq.bands[0].q, 1.);
        assert_eq!(eq.bands[1].q, std::f64::consts::FRAC_1_SQRT_2);
        assert_eq!(eq.bands[2].q, 5.);
        assert_eq!(eq.bands[0].gain_db, -2.);
        group.reset(Parameter::Gain, &mut eq);
        assert_eq!(eq.bands[0].gain_db, 0.);
        assert_eq!(eq.bands[1].gain_db, 12.);
        assert_eq!(eq.bands[2].gain_db, 3.);
    }

    #[test]
    fn adjustments_preserve_ratios_and_limit_the_group_at_the_first_bound() {
        let mut eq = Equalizer {
            bands: vec![
                EqBand::new(FilterShape::Bell, 100., -2.),
                EqBand::new(FilterShape::Bell, 10_000., 17.),
                EqBand::new(FilterShape::Notch, 500., 12.),
            ],
            ..Equalizer::default()
        };
        eq.bands[1].q = 9.;
        let group = Selection {
            primary: 0,
            visible: true,
            members: (0..3).collect(),
        };
        let mut next = eq.clone();
        assert!(group.adjust(Parameter::Gain, &eq, &mut next, 4.));
        assert_eq!(
            next.bands.iter().map(|b| b.gain_db).collect::<Vec<_>>(),
            [-1., 18., 12.]
        );
        group.adjust(Parameter::Frequency, &eq, &mut next, 1500.);
        assert_eq!(
            next.bands.iter().map(|b| b.frequency).collect::<Vec<_>>(),
            [200., 20_000., 1000.]
        );
        group.adjust(Parameter::Q, &eq, &mut next, 18.);
        assert_eq!((next.bands[0].q, next.bands[1].q), (2., 18.));
        assert!(!group.adjust(Parameter::Q, &eq, &mut next, f64::NAN));
    }
    #[test]
    fn shift_click_after_dismissal_starts_a_new_selection() {
        let mut s = Selection::hidden(2);
        assert!(!s.visible);
        s.toggle(1);
        assert_eq!(s, Selection::single(1));
    }

    #[test]
    fn toggling_a_band_always_leaves_an_editable_primary() {
        let mut s = Selection::single(1);
        s.toggle(2);
        assert_eq!(s.primary, 2);
        s.toggle(2);
        s.toggle(1);
        assert_eq!(s, Selection::single(1));
    }
}
