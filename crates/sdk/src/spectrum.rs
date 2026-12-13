//! One-sided, Hann-windowed magnitude spectrum of signed PCM.
//! Magnitudes use linear peak amplitude. A bin-centred sine of amplitude 1
//! reads 1 (0 dBFS), including the coherent-gain correction for the window.
use num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::{f64::consts::TAU, sync::OnceLock};

pub const FFT_SIZE: usize = 1024;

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
    let mut bins = [Complex64::default(); FFT_SIZE];
    static HANN: OnceLock<[f64; FFT_SIZE]> = OnceLock::new();
    let hann = HANN.get_or_init(|| {
        std::array::from_fn(|i| 0.5 - 0.5 * (TAU * i as f64 / FFT_SIZE as f64).cos())
    });
    let bits = FFT_SIZE.ilog2();
    for (i, &value) in samples.iter().enumerate() {
        let sample = if value.is_finite() {
            f64::from(value)
        } else {
            0.
        };
        let reversed = i.reverse_bits() >> (usize::BITS - bits);
        bins[reversed].re = sample * hann[i];
    }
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
    let scale = f64::from(gain.abs()) / (FFT_SIZE as f64 * 0.5);
    let magnitudes = bins[..=FFT_SIZE / 2]
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let sides = if i == 0 || i == FFT_SIZE / 2 { 1. } else { 2. };
            z.norm() * scale * sides
        })
        .collect();
    SpectrumFrame {
        sample_rate,
        fft_size: FFT_SIZE as u32,
        magnitudes,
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
