//! Parametric output EQ. Frequencies are in hertz, gains in dB and Q is dimensionless.
use super::EqPreset;
use anyhow::{Result, ensure};
use num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;
mod matched;
mod phase;
pub use phase::FIR_HOP;

pub const MAX_BANDS: usize = 24;
pub const FREQUENCY: std::ops::RangeInclusive<f64> = 20.0..=20_000.0;
pub const GAIN: std::ops::RangeInclusive<f64> = -18.0..=18.0;
pub const PREAMP: std::ops::RangeInclusive<f64> = -24.0..=24.0;
pub const Q: std::ops::RangeInclusive<f64> = 0.1..=18.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u32)]
pub enum FilterShape {
    Bell,
    LowShelf,
    HighShelf,
    LowCut,
    HighCut,
    Notch,
    BandPass,
    AllPass,
    TiltShelf,
}

impl FilterShape {
    pub const ALL: [Self; 9] = [
        Self::Bell,
        Self::LowShelf,
        Self::HighShelf,
        Self::LowCut,
        Self::HighCut,
        Self::Notch,
        Self::BandPass,
        Self::AllPass,
        Self::TiltShelf,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Bell => "Bell",
            Self::LowShelf => "Low shelf",
            Self::HighShelf => "High shelf",
            Self::LowCut => "Low cut",
            Self::HighCut => "High cut",
            Self::Notch => "Notch",
            Self::BandPass => "Band pass",
            Self::AllPass => "All pass",
            Self::TiltShelf => "Tilt shelf",
        }
    }
    pub fn has_gain(self) -> bool {
        matches!(
            self,
            Self::Bell | Self::LowShelf | Self::HighShelf | Self::TiltShelf
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u32)]
pub enum EqChannel {
    #[default]
    Linked,
    Left,
    Right,
    Mid,
    Side,
}

impl EqChannel {
    pub const ALL: [Self; 5] = [Self::Linked, Self::Left, Self::Right, Self::Mid, Self::Side];
    pub fn label(self) -> &'static str {
        match self {
            Self::Linked => "Stereo",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Mid => "Mid",
            Self::Side => "Side",
        }
    }
}

/// A stereo-linked, frequency-selective gain change above a detector threshold.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[repr(C)]
pub struct DynamicEq {
    pub threshold_db: f64,
    pub range_db: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
}

impl Default for DynamicEq {
    fn default() -> Self {
        Self {
            threshold_db: -24.,
            range_db: 0.,
            attack_ms: 10.,
            release_ms: 120.,
        }
    }
}

impl DynamicEq {
    fn validate(&self) -> Result<()> {
        ensure!(
            (-80.0..=0.0).contains(&self.threshold_db),
            "Dynamic threshold must be −80 to 0 dBFS"
        );
        ensure!(
            GAIN.contains(&self.range_db),
            "Dynamic range must be −18 to +18 dB"
        );
        ensure!(
            (0.1..=500.).contains(&self.attack_ms),
            "Attack must be 0.1 to 500 ms"
        );
        ensure!(
            (1.0..=5000.).contains(&self.release_ms),
            "Release must be 1 to 5000 ms"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<DynamicEq>,
    #[serde(default)]
    pub channel: EqChannel,
    pub shape: FilterShape,
    pub frequency: f64,
    pub gain_db: f64,
    pub q: f64,
    pub enabled: bool,
}

impl EqBand {
    pub fn new(shape: FilterShape, frequency: f64, gain_db: f64) -> Self {
        Self {
            shape,
            channel: EqChannel::Linked,
            dynamic: None,
            frequency,
            gain_db,
            q: if shape == FilterShape::Bell {
                1.
            } else {
                std::f64::consts::FRAC_1_SQRT_2
            },
            enabled: true,
        }
    }
    pub fn active(&self) -> bool {
        self.active_for_layout(true)
    }

    pub fn active_for_layout(&self, stereo: bool) -> bool {
        self.enabled
            && (stereo || self.channel == EqChannel::Linked)
            && (!self.shape.has_gain()
                || self.gain_db != 0.
                || self.dynamics_for_layout(stereo).is_some())
    }

    pub fn dynamics_for_layout(&self, stereo: bool) -> Option<DynamicEq> {
        self.dynamic.filter(|d| {
            self.enabled
                && stereo
                && self.shape == FilterShape::Bell
                && self.channel == EqChannel::Linked
                && d.range_db != 0.
        })
    }
    /// Original RBJ response. For configured outputs use `eq.coefficients(band, rate)`.
    pub fn coefficients(&self, rate: u32) -> Biquad {
        let (s, c) = (TAU * (self.frequency / f64::from(rate)).min(0.49)).sin_cos();
        let alpha = s / (2. * self.q);
        let a = 10f64.powf(self.gain_db / 40.);
        let (b0, b1, b2, a0, a1, a2) = match self.shape {
            FilterShape::Bell => (
                1. + alpha * a,
                -2. * c,
                1. - alpha * a,
                1. + alpha / a,
                -2. * c,
                1. - alpha / a,
            ),
            FilterShape::BandPass => (alpha, 0., -alpha, 1. + alpha, -2. * c, 1. - alpha),
            FilterShape::AllPass => (
                1. - alpha,
                -2. * c,
                1. + alpha,
                1. + alpha,
                -2. * c,
                1. - alpha,
            ),
            FilterShape::Notch => (1., -2. * c, 1., 1. + alpha, -2. * c, 1. - alpha),
            FilterShape::LowCut => (
                (1. + c) / 2.,
                -(1. + c),
                (1. + c) / 2.,
                1. + alpha,
                -2. * c,
                1. - alpha,
            ),
            FilterShape::HighCut => (
                (1. - c) / 2.,
                1. - c,
                (1. - c) / 2.,
                1. + alpha,
                -2. * c,
                1. - alpha,
            ),
            FilterShape::LowShelf | FilterShape::HighShelf | FilterShape::TiltShelf => {
                let sign = if self.shape == FilterShape::LowShelf {
                    -1.
                } else {
                    1.
                };
                // A tilt has opposite endpoint gains in dB and unity magnitude at its pivot.
                let scale = if self.shape == FilterShape::TiltShelf {
                    1.
                } else {
                    a
                };
                let slope = 2. * a.sqrt() * alpha;
                let numerator = a + 1. + sign * (a - 1.) * c;
                let denominator = a + 1. - sign * (a - 1.) * c;
                (
                    scale * (numerator + slope),
                    -2. * scale * (sign * (a - 1.) + (a + 1.) * c),
                    scale * (numerator - slope),
                    denominator + slope,
                    2. * (sign * (a - 1.) - (a + 1.) * c),
                    denominator - slope,
                )
            }
        };
        Biquad {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}
impl Biquad {
    /// Complex transfer function evaluated on the unit circle.
    pub fn response(&self, frequency: f64, rate: u32) -> Complex64 {
        let z = Complex64::from_polar(1., -TAU * frequency / f64::from(rate));
        self.at_z(z)
    }

    fn at_z(&self, z: Complex64) -> Complex64 {
        let numerator = self.b0 + z * (self.b1 + z * self.b2);
        let denominator = 1. + z * (self.a1 + z * self.a2);
        numerator / denominator
    }

    pub fn response_db(&self, frequency: f64, rate: u32) -> f64 {
        10. * self.response(frequency, rate).norm_sqr().max(1e-20).log10()
    }
}

/// Per-output processing choice. Missing fields in existing files select Classic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u32)]
pub enum EqDesign {
    #[default]
    Classic,
    Matched,
    Natural,
    Linear,
    LinearHigh,
    // Append only. The discriminants cross the Zig ABI.
    LinearLow,
    LinearMedium,
}

impl EqDesign {
    /// Default coefficients for this design without an oversampling override.
    pub fn coefficients(self, band: &EqBand, rate: u32) -> Biquad {
        self.coefficients_at(band, rate, self.processing_rate(rate))
    }

    fn coefficients_at(self, band: &EqBand, rate: u32, processing_rate: u32) -> Biquad {
        // A saved pivot above the device's usable range stays at the same
        // audible frequency when the internal rate changes.
        let band = EqBand {
            frequency: band.frequency.min(0.49 * f64::from(rate)),
            ..*band
        };
        match self {
            Self::Classic | Self::Natural => band.coefficients(processing_rate),
            Self::Matched
            | Self::Linear
            | Self::LinearHigh
            | Self::LinearLow
            | Self::LinearMedium => matched::coefficients(&band, processing_rate),
        }
    }

    pub fn preset(self, preset: EqPreset) -> Equalizer {
        Equalizer {
            design: self,
            ..preset.into()
        }
    }
}

/// Internal sample-rate multiplier, serialized as the integer factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
#[repr(u32)]
pub enum Oversampling {
    X1 = 1,
    X2 = 2,
    X4 = 4,
    X8 = 8,
}

impl Oversampling {
    pub const ALL: [Self; 4] = [Self::X1, Self::X2, Self::X4, Self::X8];

    /// Interpolation plus decimation delay in graph frames. Each successive
    /// half-band pair runs at twice the input rate of the previous pair.
    pub fn latency_frames(self) -> usize {
        match self {
            Self::X1 => 0,
            Self::X2 => 80,
            Self::X4 => 80 + 8,
            Self::X8 => 80 + 8 + 4,
        }
    }
}

impl TryFrom<u32> for Oversampling {
    type Error = &'static str;
    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::ALL
            .into_iter()
            .find(|&f| f as u32 == value)
            .ok_or("Choose an oversampling factor of 1, 2, 4 or 8")
    }
}

impl From<Oversampling> for u32 {
    fn from(value: Oversampling) -> Self {
        value as u32
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Equalizer {
    #[serde(default)]
    pub design: EqDesign,
    /// Absent keeps the design default (Natural Phase 4×, otherwise 1×).
    /// Linear Phase retains this preference but always convolves at 1×.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oversampling: Option<Oversampling>,
    pub enabled: bool,
    pub bands: Vec<EqBand>,
    #[serde(default)]
    pub preamp_db: f64,
    #[serde(default)]
    pub auto_headroom: bool,
}

/// Complex transfer matrix of a cascade, excluding its scalar gain stage.
/// Rows select the output (L, R), columns the input (L, R).
pub struct StereoResponse {
    filters: Vec<(f64, EqChannel, Biquad)>,
    rate: u32,
    processing_rate: u32,
    delay: usize,
    linear: Option<phase::Linear>,
}

impl StereoResponse {
    /// Reuse a prepared response when producing a kernel with automatic trim.
    pub fn gain_staging(&self, preamp_db: f64, auto_headroom: bool) -> GainStaging {
        let response = self;
        let rate = self.rate;
        let linked = response.linear.is_none()
            && response
                .filters
                .iter()
                .all(|(_, channel, _)| *channel == EqChannel::Linked);
        let nyquist = f64::from(rate) / 2.;
        let amplitude = |hz| {
            if linked {
                let z = Complex64::from_polar(1., -TAU * hz / f64::from(response.processing_rate));
                return response
                    .filters
                    .iter()
                    .map(|(_, _, f)| f.at_z(z).norm_sqr())
                    .product::<f64>()
                    .sqrt();
            }
            response
                .at(hz)
                .into_iter()
                .map(|[l, r]| l.norm() + r.norm())
                .fold(0., f64::max)
        };
        let mut peak = 1.;
        if !response.filters.is_empty() {
            peak = amplitude(0.).max(amplitude(nyquist));
            for (hz, _, _) in &response.filters {
                peak = peak.max(amplitude(*hz));
            }
            let step = 2f64.powf(1. / 96.);
            let mut hz = 1.;
            while hz < nyquist {
                peak = peak.max(amplitude(hz));
                hz *= step;
            }
        }
        let peak_eq_db = 20. * peak.max(1e-10).log10();
        let compensation_db = if auto_headroom {
            -peak_eq_db.max(0.)
        } else {
            0.
        };
        GainStaging {
            peak_eq_db,
            compensation_db,
            headroom_db: -(preamp_db + compensation_db + peak_eq_db),
        }
    }

    /// Signed, windowed FIR coefficients for the renderer. One path applies
    /// to all linked planes. Stereo matrices have four paths in row-major order.
    pub fn linear_kernels(&self) -> Option<Vec<Vec<f64>>> {
        let linear = self.linear.as_ref()?;
        let count = if self
            .filters
            .iter()
            .all(|(_, ch, _)| *ch == EqChannel::Linked)
        {
            1
        } else {
            4
        };
        Some((0..count).map(|i| linear.kernel(i)).collect())
    }

    /// The response includes the selected mode's fixed delay. Magnitudes use
    /// the realized FIR response and the oversampled biquads' passband model.
    pub fn at(&self, hz: f64) -> [[Complex64; 2]; 2] {
        let cycles = hz / f64::from(self.rate.max(1));
        let mut matrix = if let Some(linear) = &self.linear {
            let [ll, lr, rl, rr] = linear.at(cycles.clamp(0., 0.5) * linear.len as f64);
            [[ll.into(), lr.into()], [rl.into(), rr.into()]]
        } else {
            self.matrix(hz)
        };
        let delay = self.delay;
        if delay != 0 {
            let phase = Complex64::from_polar(1., -TAU * cycles * delay as f64);
            for element in matrix.iter_mut().flatten() {
                *element *= phase;
            }
        }
        matrix
    }

    fn matrix(&self, hz: f64) -> [[Complex64; 2]; 2] {
        let one = Complex64::new(1., 0.);
        let zero = Complex64::new(0., 0.);
        let mut matrix = [[one, zero], [zero, one]];
        let z = Complex64::from_polar(1., -TAU * hz / f64::from(self.processing_rate.max(1)));
        for (_, channel, filter) in &self.filters {
            let h = filter.at_z(z);
            let [left, right] = &mut matrix;
            for (left, right) in left.iter_mut().zip(right) {
                let (l, r) = (*left, *right);
                let (l, r) = match channel {
                    EqChannel::Linked => (h * l, h * r),
                    EqChannel::Left => (h * l, r),
                    EqChannel::Right => (l, h * r),
                    EqChannel::Mid => {
                        let delta = (h - one) * ((l + r) * 0.5);
                        (l + delta, r + delta)
                    }
                    EqChannel::Side => {
                        let delta = (h - one) * ((l - r) * 0.5);
                        (l + delta, r - delta)
                    }
                };
                *left = l;
                *right = r;
            }
        }
        matrix
    }
}

/// Static frequency-response estimate referenced to a full-scale sine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GainStaging {
    pub peak_eq_db: f64,
    pub compensation_db: f64,
    pub headroom_db: f64,
}
impl Default for Equalizer {
    fn default() -> Self {
        EqDesign::Matched.preset(EqPreset::Flat)
    }
}
impl From<EqPreset> for Equalizer {
    fn from(preset: EqPreset) -> Self {
        let (low, high) = preset.shelves();
        let (low_hz, high_hz) = if preset == EqPreset::Flat {
            (100., 8000.)
        } else {
            (250., 3000.)
        };
        Self {
            // Presets stored by name predate selectable designs.
            design: EqDesign::Classic,
            oversampling: None,
            enabled: true,
            preamp_db: 0.,
            auto_headroom: false,
            bands: vec![
                EqBand::new(FilterShape::LowShelf, low_hz, low.into()),
                EqBand::new(FilterShape::Bell, 1000., 0.),
                EqBand::new(FilterShape::HighShelf, high_hz, high.into()),
            ],
        }
    }
}
impl Equalizer {
    /// Load preset bands while retaining the output's processing choices.
    pub fn preset(&self, preset: EqPreset) -> Self {
        Self {
            oversampling: self.oversampling,
            ..self.design.preset(preset)
        }
    }

    pub fn effective_oversampling(&self) -> Oversampling {
        self.design.oversampling(self.oversampling)
    }

    /// Rate in Hz for coefficients, response evaluation and dynamic detectors.
    pub fn processing_rate(&self, rate: u32) -> u32 {
        rate.saturating_mul(self.effective_oversampling() as u32)
    }

    /// Total processing delay at 48 kHz, including bypass.
    pub fn latency_frames(&self) -> usize {
        self.latency_frames_at(48_000)
    }

    /// Total delay in graph frames at the negotiated sample rate, including bypass.
    pub fn latency_frames_at(&self, rate: u32) -> usize {
        self.design.latency_frames_at(rate, self.oversampling)
    }

    /// Coefficients for the selected processing rate, given the device rate in Hz.
    pub fn coefficients(&self, band: &EqBand, rate: u32) -> Biquad {
        self.design
            .coefficients_at(band, rate, self.processing_rate(rate))
    }

    pub fn active(&self) -> bool {
        self.active_for_layout(true)
    }

    pub fn active_for_layout(&self, stereo: bool) -> bool {
        self.enabled
            && (self.preamp_db != 0. || self.bands.iter().any(|b| b.active_for_layout(stereo)))
    }

    /// Delayed modes retain their timing through Flat and bypass.
    pub fn needs_processor(&self, stereo: bool) -> bool {
        self.latency_frames() != 0 || self.active_for_layout(stereo)
    }

    pub fn stereo_response(&self, rate: u32, stereo: bool) -> StereoResponse {
        let filters = self
            .bands
            .iter()
            .filter(|b| {
                self.enabled
                    && rate != 0
                    && self.design.supports(b)
                    && b.active()
                    && (stereo || b.channel == EqChannel::Linked)
            })
            .map(|b| {
                (
                    b.frequency.min(0.49 * f64::from(rate)),
                    b.channel,
                    self.coefficients(b, rate),
                )
            })
            .collect();
        let mut response = StereoResponse {
            filters,
            rate,
            processing_rate: self.processing_rate(rate),
            delay: self.latency_frames_at(rate),
            linear: None,
        };
        response.linear = self
            .design
            .linear_len_at(rate)
            .map(|len| phase::Linear::new(self.design, len, &response.filters));
        response
    }

    /// Estimate for a front-left/front-right output.
    pub fn gain_staging(&self, rate: u32) -> GainStaging {
        self.gain_staging_for_layout(rate, true)
    }

    /// Sample the maximum output row sum on a 1/96-octave grid, including DC,
    /// Nyquist and every band center. This is a control-thread operation.
    pub fn gain_staging_for_layout(&self, rate: u32, stereo: bool) -> GainStaging {
        if !self.enabled || rate == 0 {
            return GainStaging::default();
        }
        let response = self.stereo_response(rate, stereo);
        response.gain_staging(self.preamp_db, self.auto_headroom)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            PREAMP.contains(&self.preamp_db),
            "Preamp must be between −24 and +24 dB"
        );
        ensure!(
            self.bands.len() <= MAX_BANDS,
            "An equalizer can have at most {MAX_BANDS} bands"
        );
        for band in &self.bands {
            if let Some(dynamic) = band.dynamic {
                dynamic.validate()?;
            }
            ensure!(
                FREQUENCY.contains(&band.frequency),
                "Frequency must be between 20 and 20000 Hz"
            );
            ensure!(
                GAIN.contains(&band.gain_db),
                "Gain must be between −18 and +18 dB"
            );
            ensure!(Q.contains(&band.q), "Q must be between 0.1 and 18");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Config;

    #[test]
    fn bell_center_bandwidth_and_all_shapes_at_multiple_rates() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let mut b = EqBand::new(FilterShape::Bell, 1000., 9.);
            let db = |b: &EqBand, hz| b.coefficients(rate).response_db(hz, rate);
            assert!((db(&b, 1000.) - 9.).abs() < 1e-8);
            let broad = db(&b, 1500.);
            b.q = 8.;
            assert!(db(&b, 1500.) < broad - 3.);
            b.gain_db = -9.;
            assert!((db(&b, 1000.) + 9.).abs() < 1e-8);
            for (shape, low, high) in [
                (FilterShape::LowShelf, -9., 0.),
                (FilterShape::HighShelf, 0., -9.),
            ] {
                let shelf = EqBand::new(shape, 1000., -9.);
                assert!(
                    (db(&shelf, 20.) - low).abs() < 0.02
                        && (db(&shelf, 18000.) - high).abs() < 0.02
                );
            }
            let cut = EqBand::new(FilterShape::LowCut, 1000., 0.);
            assert!(db(&cut, 50.) < -50. && db(&cut, 10000.).abs() < 0.01);
            let cut = EqBand::new(FilterShape::HighCut, 1000., 0.);
            assert!(db(&cut, 10000.) < -40. && db(&cut, 50.).abs() < 0.01);
            let notch = EqBand::new(FilterShape::Notch, 1000., 0.);
            assert!(db(&notch, 1000.) < -100.);
        }
    }

    #[test]
    fn band_pass_all_pass_and_tilt_match_their_transfer_functions() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let pivot = 1000.;
            let nyquist = f64::from(rate) / 2.;
            let pass = EqBand::new(FilterShape::BandPass, pivot, 0.).coefficients(rate);
            assert!(pass.response_db(pivot, rate).abs() < 1e-9);
            assert!(pass.response_db(0., rate) < -120.);
            assert!(pass.response_db(nyquist, rate) < -120.);
            let phase = EqBand::new(FilterShape::AllPass, pivot, 0.).coefficients(rate);
            for hz in [0., 90., pivot, 10_000., nyquist] {
                assert!(phase.response_db(hz, rate).abs() < 1e-9);
            }
            assert!((phase.response(pivot, rate) + 1.).norm() < 1e-9);
            for gain in [-18., -6., 6., 18.] {
                let tilt = EqBand::new(FilterShape::TiltShelf, pivot, gain).coefficients(rate);
                for (hz, target) in [(0., -gain / 2.), (pivot, 0.), (nyquist, gain / 2.)] {
                    assert!((tilt.response_db(hz, rate) - target).abs() < 1e-8);
                }
            }
        }
    }

    #[test]
    fn filter_poles_stay_stable_at_parameter_limits() {
        for rate in [44_100, 48_000, 96_000, 192_000, 384_000, 768_000, 1_536_000] {
            for shape in FilterShape::ALL {
                for frequency in [20., 20_000.] {
                    for gain in [-18., 18.] {
                        for q in [0.1, 18.] {
                            let b = EqBand {
                                q,
                                ..EqBand::new(shape, frequency, gain)
                            };
                            for f in [b.coefficients(rate), matched::coefficients(&b, rate)] {
                                // Second-order Jury stability conditions for a monic denominator.
                                assert!(
                                    1. + f.a1 + f.a2 > 0.
                                        && 1. - f.a1 + f.a2 > 0.
                                        && f.a2.abs() < 1.
                                );
                                assert!(f.response_db(frequency, rate).is_finite());
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn legacy_output_and_custom_bypassed_bands_round_trip() {
        let mut config = Config::default();
        assert_eq!(config.output_equalizer("phones").design, EqDesign::Matched);
        config.set_output_preset("phones", EqPreset::Warm);
        let mut eq = config.output_equalizer("phones");
        assert_eq!(eq.design, EqDesign::Classic);
        assert!(eq.active());
        assert_eq!((eq.bands[2].frequency, eq.bands[2].gain_db), (3000., -6.));
        eq.enabled = false;
        eq.bands[0].enabled = false;
        assert!(!eq.active());
        config.set_output_equalizer("phones", eq.clone());
        let restored: Config =
            serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(restored.output_equalizer("phones"), eq);
        assert!(restored.output_presets.is_empty());
        config.set_output_preset("phones", EqPreset::Flat);
        assert!(config.output_equalizers.is_empty());
        assert!(!config.output_equalizer("phones").active());
    }

    #[test]
    fn design_round_trips_and_missing_fields_preserve_classic() {
        for design in [
            EqDesign::Matched,
            EqDesign::Classic,
            EqDesign::Natural,
            EqDesign::Linear,
            EqDesign::LinearHigh,
            EqDesign::LinearLow,
            EqDesign::LinearMedium,
        ] {
            let eq = design.preset(EqPreset::Bright);
            let mut json = serde_json::to_value(&eq).unwrap();
            assert_eq!(
                serde_json::from_value::<Equalizer>(json.clone()).unwrap(),
                eq
            );
            json["design"] = "unknown".into();
            assert!(serde_json::from_value::<Equalizer>(json.clone()).is_err());
            json.as_object_mut().unwrap().remove("design");
            assert_eq!(
                serde_json::from_value::<Equalizer>(json).unwrap(),
                EqDesign::Classic.preset(EqPreset::Bright)
            );
        }
    }

    #[test]
    fn oversampling_round_trips_and_defaults_preserve_saved_designs() {
        for (name, factor, delay) in [
            ("classic", 1, 0),
            ("matched", 1, 0),
            ("natural", 4, 88),
            ("linear", 1, 2304),
            ("linear_high", 1, 8448),
            ("linear_low", 1, 768),
            ("linear_medium", 1, 1280),
        ] {
            let mut payload = serde_json::json!({"enabled": false, "bands": [], "design": name});
            let original: Equalizer = serde_json::from_value(payload.clone()).unwrap();
            assert_eq!(original.processing_rate(48_000), 48_000 * factor);
            assert_eq!(original.latency_frames(), delay);
            assert!(
                serde_json::to_value(&original)
                    .unwrap()
                    .get("oversampling")
                    .is_none()
            );
            for (factor, frames) in [(1, 0), (2, 80), (4, 88), (8, 92)] {
                payload["oversampling"] = factor.into();
                let eq: Equalizer = serde_json::from_value(payload.clone()).unwrap();
                let saved = serde_json::to_value(&eq).unwrap();
                assert_eq!(saved["oversampling"], factor);
                assert_eq!(serde_json::from_value::<Equalizer>(saved).unwrap(), eq);
                let linear = eq.design.linear_len().is_some();
                assert_eq!(
                    eq.processing_rate(48_000),
                    if linear { 48_000 } else { 48_000 * factor }
                );
                assert_eq!(eq.latency_frames(), if linear { delay } else { frames });
                assert_eq!(eq.needs_processor(true), eq.latency_frames() != 0);
                assert_eq!(eq.preset(EqPreset::Warm).oversampling, eq.oversampling);
            }
            for bad in [0, 3, 16, -1] {
                payload["oversampling"] = bad.into();
                assert!(serde_json::from_value::<Equalizer>(payload.clone()).is_err());
            }
        }
    }

    #[test]
    fn oversampled_response_uses_internal_rate_and_graph_delay() {
        let band = EqBand::new(FilterShape::Bell, 15_000., 6.);
        for factor in Oversampling::ALL {
            let eq = Equalizer {
                design: EqDesign::Classic,
                oversampling: Some(factor),
                bands: vec![band],
                auto_headroom: true,
                ..Default::default()
            };
            let hz = 20_000.;
            let rate = 48_000 * factor as u32;
            let delay =
                Complex64::from_polar(1., -TAU * hz * factor.latency_frames() as f64 / 48_000.);
            let expected = band.coefficients(rate).response(hz, rate) * delay;
            assert!((eq.stereo_response(48_000, true).at(hz)[0][0] - expected).norm() < 1e-9);
            assert!((eq.gain_staging(48_000).compensation_db + 6.).abs() < 1e-8);
            let voice = eq.stereo_response(16_000, true).at(7840.)[0][0];
            assert!((20. * voice.norm().log10() - 6.).abs() < 1e-8);
        }
    }

    #[test]
    fn preamp_and_static_compensation_follow_the_complete_active_curve() {
        let legacy: Equalizer = serde_json::from_str(r#"{"enabled":true,"bands":[]}"#).unwrap();
        assert_eq!((legacy.preamp_db, legacy.auto_headroom), (0., false));
        let mut eq = Equalizer {
            design: EqDesign::Matched,
            oversampling: None,
            preamp_db: 3.,
            auto_headroom: true,
            bands: vec![],
            enabled: true,
        };
        assert!(eq.active());
        assert_eq!(eq.gain_staging(48_000).headroom_db, -3.);
        let mut bell = EqBand::new(FilterShape::Bell, 7431., 6.);
        bell.q = 18.;
        eq.bands = vec![bell, bell];
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let stage = eq.gain_staging(rate);
            assert!((stage.peak_eq_db - 12.).abs() < 1e-8);
            assert!((stage.compensation_db + 12.).abs() < 1e-8);
            assert!((stage.headroom_db + 3.).abs() < 1e-8);
        }
        eq.bands[1].enabled = false;
        assert!((eq.gain_staging(48_000).compensation_db + 6.).abs() < 1e-8);
        eq.auto_headroom = false;
        assert!((eq.gain_staging(48_000).headroom_db + 9.).abs() < 1e-8);
        eq.enabled = false;
        assert!(!eq.active());
        assert_eq!(eq.gain_staging(48_000), GainStaging::default());
        for invalid in [25., -25., f64::NAN] {
            eq.preamp_db = invalid;
            assert!(eq.validate().is_err());
        }
    }

    #[test]
    fn stereo_transfer_preserves_order_and_signed_crossfeed() {
        let mut eq = Equalizer {
            design: EqDesign::Classic,
            bands: vec![EqBand::new(FilterShape::Bell, 1000., 20. * 2f64.log10()); 2],
            ..Equalizer::default()
        };
        eq.bands[0].channel = EqChannel::Mid;
        eq.bands[1].channel = EqChannel::Left;
        let check = |eq: &Equalizer, stereo, expected: [[f64; 2]; 2]| {
            let matrix = eq.stereo_response(48_000, stereo).at(1000.);
            for (v, target) in matrix
                .into_iter()
                .flatten()
                .zip(expected.into_iter().flatten())
            {
                assert!((v - target).norm() < 1e-8);
            }
        };
        check(&eq, true, [[3., 1.], [0.5, 1.5]]);
        let mut matched = eq.clone();
        matched.design = EqDesign::Matched;
        let h = matched
            .design
            .coefficients(&matched.bands[0], 48000)
            .response(1000., 48000);
        let same = (h + 1.) / 2.;
        let cross = (h - 1.) / 2.;
        assert_eq!(
            matched.stereo_response(48000, true).at(1000.),
            [[h * same, h * cross], [cross, same]]
        );
        eq.bands.reverse();
        check(&eq, true, [[3., 0.5], [1., 1.5]]);
        eq.bands[1].channel = EqChannel::Side;
        check(&eq, true, [[3., -0.5], [-1., 1.5]]);
        check(&eq, false, [[1., 0.], [0., 1.]]);
        assert!(!eq.active_for_layout(false));
        eq.enabled = false;
        check(&eq, true, [[1., 0.], [0., 1.]]);
    }

    #[test]
    fn compensation_estimates_full_scale_inputs_including_crossfeed() {
        let mut eq = Equalizer {
            bands: vec![EqBand::new(FilterShape::AllPass, 3600., 0.)],
            auto_headroom: true,
            ..Equalizer::default()
        };
        eq.bands[0].channel = EqChannel::Mid;
        let staging = eq.gain_staging(48_000);
        // At a quarter turn, either row's two magnitudes add to sqrt(2).
        assert!((staging.compensation_db + 10. * 2f64.log10()).abs() < 0.002);
        assert_eq!(
            eq.gain_staging_for_layout(48_000, false).compensation_db,
            0.
        );
    }

    #[test]
    fn dynamic_settings_validate_and_only_activate_on_supported_bands() {
        let mut eq = Equalizer::default();
        eq.bands[1].dynamic = Some(DynamicEq {
            range_db: -6.,
            ..DynamicEq::default()
        });
        assert!(
            eq.validate().is_ok() && eq.active_for_layout(true) && !eq.active_for_layout(false)
        );
        eq.bands[1].channel = EqChannel::Side;
        assert!(!eq.active());
        eq.bands[1].channel = EqChannel::Linked;
        eq.bands[1].shape = FilterShape::HighShelf;
        assert!(!eq.active());
        eq.bands[1].dynamic.as_mut().unwrap().threshold_db = 0.5;
        assert!(eq.validate().is_err());
        eq.bands[1].dynamic.as_mut().unwrap().threshold_db = -40.;
        eq.bands[1].dynamic.as_mut().unwrap().release_ms = f64::INFINITY;
        assert!(eq.validate().is_err());
        let old: EqBand = serde_json::from_str(
            r#"{"shape":"bell","frequency":1000,"gain_db":0,"q":1,"enabled":true}"#,
        )
        .unwrap();
        assert!(old.dynamic.is_none());
    }

    #[test]
    fn rejects_invalid_bands_even_when_bypassed() {
        let mut eq = Equalizer {
            enabled: false,
            ..Equalizer::default()
        };
        for (frequency, gain, q) in [
            (0., 0., 1.),
            (21000., 0., 1.),
            (800., f64::NAN, 1.),
            (800., 19., 1.),
            (800., 0., 0.),
        ] {
            eq.bands[0] = EqBand {
                frequency,
                gain_db: gain,
                q,
                ..eq.bands[0]
            };
            assert!(eq.validate().is_err());
        }
        eq.bands = vec![EqBand::new(FilterShape::Bell, 1000., 0.); MAX_BANDS + 1];
        assert!(eq.validate().is_err());
    }
}
