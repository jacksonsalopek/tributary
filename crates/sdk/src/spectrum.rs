//! Calibrated one-sided amplitude spectra of signed PCM.
//! Magnitudes use linear peak amplitude. A bin-centred sine of amplitude 1
//! reads 1 (0 dBFS), including the coherent-gain correction for the window.
use num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::{f64::consts::TAU, sync::OnceLock};

pub const FFT_SIZE: usize = 1024;

pub const FFT_SIZES: [usize; 3] = [256, FFT_SIZE, 4096];
pub const MAX_FFT_SIZE: usize = FFT_SIZES[2];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WindowFunction {
    #[default]
    Hann,
    Blackman,
    Rectangular,
}

impl WindowFunction {
    pub const ALL: [Self; 3] = [Self::Hann, Self::Blackman, Self::Rectangular];

    pub fn name(self) -> &'static str {
        match self {
            Self::Hann => "hann",
            Self::Blackman => "blackman",
            Self::Rectangular => "rectangular",
        }
    }

    pub fn parse(name: &str) -> anyhow::Result<Self> {
        Self::ALL
            .into_iter()
            .find(|w| w.name() == name)
            .ok_or_else(|| anyhow::anyhow!("Expected hann, blackman or rectangular"))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, zbus::zvariant::Type)]
pub struct SpectrumFrame {
    pub sample_rate: u32,
    pub fft_size: u32,
    /// Bins 0 through Nyquist, inclusive.
    pub magnitudes: Vec<f64>,
}

impl SpectrumFrame {
    pub fn frequency_hz(&self, bin: usize) -> Option<f32> {
        (self.fft_size > 0 && bin < self.magnitudes.len())
            .then(|| bin as f32 * self.sample_rate as f32 / self.fft_size as f32)
    }
}

/// Analyze one channel. Samples that are NaN or infinite contribute silence.
pub fn analyze(samples: &[f32; FFT_SIZE], sample_rate: u32, gain: f32) -> SpectrumFrame {
    analyze_window(samples, sample_rate, gain, WindowFunction::Hann)
}

/// N is one of the supported radix-2 resolutions. This code runs off the audio thread.
pub fn analyze_window<const N: usize>(
    samples: &[f32; N],
    sample_rate: u32,
    gain: f32,
    window: WindowFunction,
) -> SpectrumFrame {
    const {
        assert!(N == 256 || N == FFT_SIZE || N == MAX_FFT_SIZE);
    }
    static WINDOWS: [[OnceLock<Vec<f64>>; 3]; 3] = [const { [const { OnceLock::new() }; 3] }; 3];
    let size = FFT_SIZES.iter().position(|&size| size == N).unwrap();
    let weights = WINDOWS[size][window as usize].get_or_init(|| {
        (0..N)
            .map(|i| {
                let phase = TAU * i as f64 / N as f64;
                match window {
                    WindowFunction::Hann => 0.5 - 0.5 * phase.cos(),
                    WindowFunction::Blackman => {
                        0.42 - 0.5 * phase.cos() + 0.08 * (2. * phase).cos()
                    }
                    WindowFunction::Rectangular => 1.,
                }
            })
            .collect()
    });
    let mut bins = vec![Complex64::default(); N];
    let bits = N.ilog2();
    for (i, &value) in samples.iter().enumerate() {
        let sample = if value.is_finite() {
            f64::from(value)
        } else {
            0.
        };
        let reversed = i.reverse_bits() >> (usize::BITS - bits);
        bins[reversed].re = sample * weights[i];
    }
    transform(&mut bins);
    let scale = f64::from(gain.abs()) / weights.iter().sum::<f64>();
    let magnitudes = bins[..=N / 2]
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let sides = if i == 0 || i == N / 2 { 1. } else { 2. };
            z.norm() * scale * sides
        })
        .collect();
    SpectrumFrame {
        sample_rate,
        fft_size: N as u32,
        magnitudes,
    }
}

/// In-place radix-2 transform of bit-reversed samples.
pub(crate) fn transform(bins: &mut [Complex64]) {
    let bits = bins.len().ilog2();
    // Iterative radix-2 Cooley–Tukey, with bit reversal performed above.
    for stage in 1..=bits {
        let width = 1 << stage;
        let step = Complex64::from_polar(1., -TAU / width as f64);
        for block in bins.chunks_exact_mut(width) {
            let (even, odd) = block.split_at_mut(width / 2);
            let mut twiddle = Complex64::new(1., 0.);
            for (a, b) in even.iter_mut().zip(odd) {
                let product = twiddle * *b;
                (*a, *b) = (*a + product, *a - product);
                twiddle *= step;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separates_two_tones_and_calibrates_hann_gain() {
        let samples = std::array::from_fn(|i| {
            let phase = TAU * i as f64 / FFT_SIZE as f64;
            (0.5 * (phase * 20.).sin() + 0.25 * (phase * 96.).cos()) as f32
        });
        let frame = analyze(&samples, 48_000, 0.5);
        assert_eq!(frame.frequency_hz(20), Some(937.5));
        assert_eq!(frame.frequency_hz(512), Some(24_000.));
        assert_eq!(frame.frequency_hz(513), None);
        assert!((frame.magnitudes[20] - 0.25).abs() < 1e-6);
        assert!((frame.magnitudes[96] - 0.125).abs() < 1e-6);
        assert!(frame.magnitudes[48] < 1e-6);
    }
    #[test]
    fn dc_and_nyquist_are_single_sided_and_non_finite_samples_are_silent() {
        let input = std::array::from_fn(|i| if i % 2 == 0 { 1. } else { 0. });
        let frame = analyze(&input, 48_000, 1.);
        assert!((frame.magnitudes[0] - 0.5).abs() < 1e-6);
        assert!((frame.magnitudes[FFT_SIZE / 2] - 0.5).abs() < 1e-6);
        assert!(
            analyze(&[f32::NAN; FFT_SIZE], 48_000, 1.)
                .magnitudes
                .iter()
                .all(|v| *v == 0.)
        );
    }
}

#[cfg(test)]
mod resolution_tests {
    use super::*;

    #[test]
    fn calibrated_amplitude_survives_window_and_resolution_changes() {
        fn verify<const N: usize>() {
            let pcm = std::array::from_fn::<_, N, _>(|i| {
                (0.25 + 0.5 * (TAU * 40. * i as f64 / N as f64).sin()) as f32
            });
            for window in WindowFunction::ALL {
                let frame = analyze_window(&pcm, 96_000, 1., window);
                assert_eq!(frame.magnitudes.len(), N / 2 + 1);
                assert!((frame.magnitudes[0] - 0.25).abs() < 1e-6);
                assert!((frame.magnitudes[40] - 0.5).abs() < 1e-6);
                assert!(frame.magnitudes[20] < 1e-6);
            }
        }
        verify::<256>();
        verify::<1024>();
        verify::<4096>();
    }
}
