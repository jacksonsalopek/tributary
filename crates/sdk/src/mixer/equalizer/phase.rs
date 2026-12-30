//! Control-thread filter design. No transforms or kernel construction in the editor's
//! paint loop or in the playback callback. The engine partitions the finished taps.
use super::{Biquad, EqBand, EqChannel, EqDesign, FilterShape, Oversampling};
use num_complex::Complex64;
use std::f64::consts::{PI, TAU};

/// Input frames per overlap-save operation, also the convolution staging delay.
pub const FIR_HOP: usize = 256;

impl EqDesign {
    /// FIR length at 48 kHz. Use linear_len_at for a negotiated device.
    pub fn linear_len(self) -> Option<usize> {
        self.linear_len_at(48_000)
    }

    /// Scale the short filters with the 44.1/48 kHz rate families. Saved
    /// Linear and Linear High curves retain their original length at all rates.
    pub fn linear_len_at(self, rate: u32) -> Option<usize> {
        let multiplier = match rate {
            ..=64_000 => 1,
            ..=128_000 => 2,
            _ => 4,
        };
        match self {
            Self::LinearLow => Some(1024 * multiplier),
            Self::LinearMedium => Some(2048 * multiplier),
            Self::Linear => Some(4096),
            Self::LinearHigh => Some(16384),
            _ => None,
        }
    }

    /// Effective biquad multiplier for a saved preference or the design default.
    pub fn oversampling(self, preference: Option<Oversampling>) -> Oversampling {
        match self {
            Self::Linear | Self::LinearHigh | Self::LinearLow | Self::LinearMedium => {
                Oversampling::X1
            }
            Self::Natural => preference.unwrap_or(Oversampling::X4),
            Self::Matched | Self::Classic => preference.unwrap_or(Oversampling::X1),
        }
    }

    /// Default latency at 48 kHz in graph frames, including FIR input staging.
    pub fn latency_frames(self) -> usize {
        self.latency_frames_at(48_000, None)
    }

    /// Delay in graph frames for this design at the negotiated rate and saved multiplier.
    pub fn latency_frames_at(self, rate: u32, preference: Option<Oversampling>) -> usize {
        self.linear_len_at(rate).map_or_else(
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
            Self::LinearLow => "Linear Phase · Low",
            Self::LinearMedium => "Linear Phase · Medium",
            Self::Linear => "Linear Phase · Standard",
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
    grid: Vec<[f64; 4]>,
    pub len: usize,
    grid_len: usize,
}

impl Linear {
    // Evaluate real, zero-phase gains directly. Rotating both polynomials by
    // one sample makes their real and imaginary terms particularly cheap.
    pub fn new(design: EqDesign, len: usize, filters: &[(f64, EqChannel, Biquad)]) -> Self {
        // Sample narrow peaks between the short filter's bins without
        // lengthening playback or changing the biquad sample rate.
        let grid_len = match design {
            EqDesign::LinearLow | EqDesign::LinearMedium => 4 * len,
            _ => len,
        };
        let grid = (0..=grid_len / 2)
            .map(|i| {
                let (s, c) = (TAU * i as f64 / grid_len as f64).sin_cos();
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
        Self {
            grid,
            len,
            grid_len,
        }
    }

    pub fn at(&self, bin: f64) -> [f64; 4] {
        if self.grid_len != self.len {
            return self.tukey_at(bin * 4.);
        }
        // DFT interpolation with a centered Hann window. At integer bins the
        // weights are [1/4, 1/2, 1/4]. Between bins they decay cubically.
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

    // The half-tapered Tukey window is the sum of three half-length
    // Hann windows centered at -N/4, 0, N/4. Its frequency weights are
    // Hann(x) * (1 + 2 cos(πx)), where x spans eight design bins per
    // half-length bin. Reuse the periodic numerator for plot and trim.
    fn tukey_at(&self, bin: f64) -> [f64; 4] {
        let nearest = bin.round() as isize;
        let delta = bin - nearest as f64;
        let numerators: [f64; 16] = std::array::from_fn(|i| {
            let (s, c) = (PI * (delta - i as f64) / 8.).sin_cos();
            s * (1. + 2. * c) / (2. * PI)
        });
        let mut total = [0.; 4];
        let mut sum = 0.;
        for offset in -160isize..=160 {
            let x = (delta - offset as f64) / 8.;
            let weight = if delta.abs() < 1e-8 && offset % 8 == 0 {
                match offset.abs() {
                    0 => 1.5,
                    8 => -0.25,
                    _ => continue,
                }
            } else {
                numerators[offset.rem_euclid(16) as usize] / (x * (1. - x * x))
            };
            let i = (nearest + offset).unsigned_abs();
            let values = self.grid[i.min(self.grid_len - i)];
            for (value, gain) in total.iter_mut().zip(values) {
                *value += weight * gain;
            }
            sum += weight;
        }
        total.map(|v| v / sum)
    }

    pub fn kernel(&self, path: usize) -> Vec<f64> {
        let n = self.len;
        let m = self.grid_len;
        // Preserve the matrix layout without transforming silent paths.
        if self.grid.iter().all(|bin| bin[path] == 0.) {
            return vec![0.; n];
        }
        let mut bins = vec![Complex64::default(); m];
        for i in 0..m {
            let reversed = i.reverse_bits() >> (usize::BITS - m.ilog2());
            bins[reversed].re = self.grid[i.min(m - i)][path];
        }
        // The spectrum is real and even. Forward and inverse differ only in scale.
        crate::spectrum::transform(&mut bins);
        // Shift by N/2. Both endpoints of the N+1 tap window vanish,
        // so the final zero can be omitted without changing group delay.
        (0..n)
            .map(|i| {
                let offset = i.abs_diff(n / 2);
                // Tukey α=0.5 leaves the middle half at unity and tapers
                // each outer quarter to zero. Keep the original Hann otherwise.
                let distance = if m == n {
                    offset
                } else {
                    2 * offset.saturating_sub(n / 4)
                };
                let window = 0.5 + 0.5 * (TAU * distance as f64 / n as f64).cos();
                bins[offset].re * window / m as f64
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
        for design in [
            EqDesign::LinearLow,
            EqDesign::LinearMedium,
            EqDesign::Linear,
            EqDesign::LinearHigh,
        ] {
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
            for rate in [44100, 96000, 192000] {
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
    fn short_filter_plots_follow_actual_taps_through_notches_and_stopbands() {
        let rate = 48000;
        for design in [EqDesign::LinearLow, EqDesign::LinearMedium] {
            let eq = Equalizer {
                design,
                bands: vec![
                    EqBand::new(FilterShape::LowCut, 120., 0.),
                    EqBand::new(FilterShape::Notch, 1500., 0.),
                    EqBand::new(FilterShape::Notch, 1500., 0.),
                    EqBand::new(FilterShape::HighCut, 9000., 0.),
                ],
                ..Default::default()
            };
            let response = eq.stereo_response(rate, true);
            let taps = &response.linear_kernels().unwrap()[0];
            for hz in [0., 20.5, 119., 1488., 1500., 1500.01, 9010., 20000., 24000.] {
                let measured = actual(taps, hz, rate);
                let plotted = response.at(hz)[0][0];
                assert!((plotted - measured).norm() < 0.00002, "{design:?} {hz} Hz");
                if hz == 1500. {
                    assert!(measured.norm() < 0.001);
                }
            }
        }
    }

    #[test]
    fn short_filters_track_bass_across_rate_families_and_trim_positive_ripple() {
        for (design, len, boost, cut) in [
            (EqDesign::LinearLow, 1024, 3.916, -2.482),
            (EqDesign::LinearMedium, 2048, 5.386, -4.263),
        ] {
            for (rate, scale) in [(48000, 1), (96000, 2), (192000, 4)] {
                for (gain, expected) in [(12., boost), (-12., cut)] {
                    let eq = Equalizer {
                        design,
                        bands: vec![EqBand {
                            q: 8.,
                            ..EqBand::new(FilterShape::Bell, 80., gain)
                        }],
                        ..Default::default()
                    };
                    let response = eq.stereo_response(rate, true);
                    let kernel = &response.linear_kernels().unwrap()[0];
                    assert_eq!(kernel.len(), len * scale);
                    assert_eq!(eq.latency_frames_at(rate), kernel.len() / 2 + FIR_HOP);
                    let center = 20. * actual(kernel, 80., rate).norm().log10();
                    assert!(
                        (center - expected).abs() < 0.002,
                        "{design:?} {rate} {center}"
                    );
                    let trim = response.gain_staging(0., true).compensation_db;
                    // The nominal cut has a positive sidelobe away from its center.
                    assert!(trim < -0.1);
                    for hz in [20., 32.5, 34.3, 80., 173.4, 1000.] {
                        let h = actual(kernel, hz, rate);
                        assert!((h - response.at(hz)[0][0]).norm() < 0.0002);
                        assert!(20. * h.norm().log10() + trim < 0.01);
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
        for design in [
            EqDesign::Natural,
            EqDesign::LinearLow,
            EqDesign::LinearMedium,
            EqDesign::Linear,
            EqDesign::LinearHigh,
        ] {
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
