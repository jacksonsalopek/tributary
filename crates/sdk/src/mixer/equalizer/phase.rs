//! Control-thread filter design. No transforms or kernel construction in the editor's
//! paint loop or in the playback callback. The engine partitions the finished taps.
use super::{Biquad, EqBand, EqChannel, EqDesign, FilterShape, Oversampling};
use num_complex::Complex64;
use std::f64::consts::{PI, TAU};

/// Input frames per overlap-save operation, also the convolution staging delay.
pub const FIR_HOP: usize = 256;

impl EqDesign {
    pub fn linear_len(self) -> Option<usize> {
        match self {
            Self::Linear => Some(4096),
            Self::LinearHigh => Some(16384),
            _ => None,
        }
    }

    /// Effective biquad multiplier for a saved preference or the design default.
    pub fn oversampling(self, preference: Option<Oversampling>) -> Oversampling {
        match self {
            Self::Linear | Self::LinearHigh => Oversampling::X1,
            Self::Natural => preference.unwrap_or(Oversampling::X4),
            Self::Matched | Self::Classic => preference.unwrap_or(Oversampling::X1),
        }
    }

    /// Default latency in graph frames, including FIR input staging.
    pub fn latency_frames(self) -> usize {
        self.delay(None)
    }

    pub(super) fn delay(self, preference: Option<Oversampling>) -> usize {
        self.linear_len().map_or_else(
            || self.oversampling(preference).latency_frames(),
            |n| n / 2 + FIR_HOP,
        )
    }

    /// Default rate used by the biquads in this design, in Hz.
    pub fn processing_rate(self, rate: u32) -> u32 {
        rate.saturating_mul(self.oversampling(None) as u32)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Matched => "Matched",
            Self::Natural => "Natural Phase",
            Self::Linear => "Linear Phase",
            Self::LinearHigh => "Linear Phase · High",
        }
    }

    pub fn supports(self, band: &EqBand) -> bool {
        self.linear_len().is_none() || band.shape != FilterShape::AllPass
    }

    /// Single-band target magnitude. The composite linear response is windowed
    /// once after channel mixing, so its realized curve can differ near narrow peaks.
    pub fn band_db(self, filter: &Biquad, hz: f64, rate: u32) -> f64 {
        filter.response_db(hz, self.processing_rate(rate))
    }
}

/// Real, signed L→L, R→L, L→R, R→R gains before adding the common delay.
/// The same frequency samples determine both the kernel and the display.
pub(super) struct Linear {
    pub grid: Vec<[f64; 4]>,
    pub len: usize,
}

impl Linear {
    // Evaluate real, zero-phase gains directly. Rotating both polynomials by
    // one sample makes their real and imaginary terms particularly cheap.
    pub fn new(len: usize, filters: &[(f64, EqChannel, Biquad)]) -> Self {
        let grid = (0..=len / 2)
            .map(|i| {
                let (s, c) = (TAU * i as f64 / len as f64).sin_cos();
                let power = |a: f64, b: f64, d: f64| {
                    let re = (a + d) * c + b;
                    let im = (a - d) * s;
                    re * re + im * im
                };
                let mut m = [1., 0., 0., 1.];
                for (_, channel, f) in filters {
                    let h = (power(f.b0, f.b1, f.b2) / power(1., f.a1, f.a2)).sqrt();
                    let [ll, lr, rl, rr] = m;
                    m = match channel {
                        EqChannel::Linked => [h * ll, h * lr, h * rl, h * rr],
                        EqChannel::Left => [h * ll, h * lr, rl, rr],
                        EqChannel::Right => [ll, lr, h * rl, h * rr],
                        EqChannel::Mid | EqChannel::Side => {
                            let direct = (h + 1.) / 2.;
                            let cross = if *channel == EqChannel::Mid {
                                (h - 1.) / 2.
                            } else {
                                (1. - h) / 2.
                            };
                            [
                                direct * ll + cross * rl,
                                direct * lr + cross * rr,
                                cross * ll + direct * rl,
                                cross * lr + direct * rr,
                            ]
                        }
                    };
                }
                m
            })
            .collect();
        Self { grid, len }
    }

    // DFT interpolation with a centered Hann window. At integer bins the exact
    // window is [1/4, 1/2, 1/4]. Between bins its weights decay cubically.
    pub fn at(&self, bin: f64) -> [f64; 4] {
        let nearest = bin.round() as isize;
        let delta = bin - nearest as f64;
        let sinc = (PI * delta).sin() / PI;
        let mut total = [0.; 4];
        let mut sum = 0.;
        for offset in -16isize..=16 {
            let x = delta - offset as f64;
            let weight = if delta.abs() < 1e-8 {
                match offset.abs() {
                    0 => 0.5,
                    1 => 0.25,
                    _ => continue,
                }
            } else {
                let signed = if offset % 2 == 0 { sinc } else { -sinc };
                signed / (2. * x * (1. - x * x))
            };
            let i = (nearest + offset).unsigned_abs();
            let values = self.grid[i.min(self.len - i)];
            for (value, gain) in total.iter_mut().zip(values) {
                *value += weight * gain;
            }
            sum += weight;
        }
        total.map(|v| v / sum)
    }

    pub fn kernel(&self, path: usize) -> Vec<f64> {
        let n = self.len;
        // Preserve the matrix layout without transforming silent paths.
        if self.grid.iter().all(|bin| bin[path] == 0.) {
            return vec![0.; n];
        }
        let mut bins = vec![Complex64::default(); n];
        for i in 0..n {
            let reversed = i.reverse_bits() >> (usize::BITS - n.ilog2());
            bins[reversed].re = self.grid[i.min(n - i)][path];
        }
        // The spectrum is real and even. Forward and inverse differ only in scale.
        crate::spectrum::transform(&mut bins);
        // Shift by N/2. Both endpoints of the N+1 tap Hann window vanish,
        // so the final zero can be omitted without changing group delay.
        (0..n)
            .map(|i| {
                let offset = i.abs_diff(n / 2);
                let window = 0.5 + 0.5 * (TAU * offset as f64 / n as f64).cos();
                bins[offset].re * window / n as f64
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::Equalizer;

    fn actual(taps: &[f64], hz: f64, rate: u32) -> Complex64 {
        let z = Complex64::from_polar(1., -TAU * hz / f64::from(rate));
        taps.iter()
            .rev()
            .fold(Complex64::default(), |v, b| v * z + b)
            * z.powu(FIR_HOP as u32)
    }

    #[test]
    fn linear_matrix_matches_windowed_audio_at_non_bin_frequencies() {
        for design in [EqDesign::Linear, EqDesign::LinearHigh] {
            let mut eq = Equalizer {
                design,
                ..Default::default()
            };
            eq.bands = [EqChannel::Mid, EqChannel::Right, EqChannel::Side]
                .into_iter()
                .enumerate()
                .map(|(i, channel)| EqBand {
                    channel,
                    q: 4.,
                    ..EqBand::new(FilterShape::Bell, [80., 140., 15000.][i], [12., -8., 6.][i])
                })
                .collect();
            for rate in [44100, 96000] {
                let response = eq.stereo_response(rate, true);
                let kernels = response.linear_kernels().unwrap();
                assert_eq!(kernels.len(), 4);
                for (path, kernel) in kernels.iter().enumerate() {
                    assert_eq!(kernel[0], 0.);
                    assert!(kernel[1..].iter().eq(kernel[1..].iter().rev()));
                    for hz in [
                        0.,
                        20.,
                        79.82,
                        80.,
                        147.54,
                        700.,
                        15000.,
                        19999.9,
                        f64::from(rate) / 2.,
                    ] {
                        let expected = response.at(hz)[path / 2][path % 2];
                        let h = actual(kernel, hz, rate);
                        assert!(
                            (expected - h).norm() < 0.0002,
                            "{design:?} {rate} {hz} {path} {expected} vs {h}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn high_resolution_improves_narrow_bass_and_trim_tracks_realized_peak() {
        let mut achieved = Vec::new();
        for design in [EqDesign::Linear, EqDesign::LinearHigh] {
            let eq = Equalizer {
                design,
                auto_headroom: true,
                bands: vec![EqBand {
                    q: 8.,
                    ..EqBand::new(FilterShape::Bell, 80., 12.)
                }],
                ..Default::default()
            };
            let response = eq.stereo_response(48000, true);
            let kernels = response.linear_kernels().unwrap();
            let db = 20. * actual(&kernels[0], 80., 48000).norm().log10();
            let gain = eq.gain_staging(48000);
            assert!((gain.compensation_db + gain.peak_eq_db).abs() < 1e-8);
            assert!(db + gain.compensation_db < 0.02 && gain.peak_eq_db < 12.);
            achieved.push(db);
        }
        eprintln!("80 Hz +12 dB Q 8 at 48 kHz, standard and high: {achieved:?}");
        assert!(achieved[1] > achieved[0] && achieved[1] > 9.);
    }

    #[test]
    fn natural_converges_toward_analog_phase_and_delayed_bypass_is_flat() {
        let band = EqBand::new(FilterShape::Bell, 15000., 6.);
        let mut eq = Equalizer {
            design: EqDesign::Natural,
            bands: vec![band],
            ..Default::default()
        };
        let rate = 48000;
        let response = eq.stereo_response(rate, true);
        for hz in [1000., 10000., 15000., 18000., 20000.] {
            let r = hz / 15000.;
            let a = 10f64.powf(6. / 40.);
            let analog = Complex64::new(1. - r * r, r * a) / Complex64::new(1. - r * r, r / a);
            let delay = Complex64::from_polar(1., -TAU * hz * 88. / 48000.);
            assert!(
                (response.at(hz)[0][0] / delay / analog)
                    .arg()
                    .to_degrees()
                    .abs()
                    < 0.9
            );
        }
        eq.enabled = false;
        for design in [EqDesign::Natural, EqDesign::Linear, EqDesign::LinearHigh] {
            eq.design = design;
            assert!(eq.needs_processor(true));
            let response = eq.stereo_response(rate, true);
            for hz in [20., 999., 20000.] {
                let delay =
                    Complex64::from_polar(1., -TAU * hz * design.latency_frames() as f64 / 48000.);
                assert!((response.at(hz)[0][0] - delay).norm() < 1e-10);
            }
        }
    }
}
