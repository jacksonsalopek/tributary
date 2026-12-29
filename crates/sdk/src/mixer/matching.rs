//! Offline magnitude-profile capture and constrained bell fitting. Frequencies are Hz,
//! levels are dBFS on captured profiles and dB on drawn correction profiles.
use super::{EqBand, EqDesign, Equalizer, FREQUENCY, FilterShape, MAX_BANDS};
use crate::spectrum::SpectrumFrame;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub points: Vec<[f64; 2]>,
}

impl Profile {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (2..=4096).contains(&self.points.len()),
            "Expected 2–4096 profile points"
        );
        let mut last = 0.;
        for &[hz, db] in &self.points {
            ensure!(
                FREQUENCY.contains(&hz) && hz > last,
                "Profile frequencies must increase from 20 to 20000 Hz"
            );
            ensure!(
                db.is_finite() && db.abs() <= 200.,
                "Profile levels must be finite and within ±200 dB"
            );
            last = hz;
        }
        Ok(())
    }

    fn level(&self, hz: f64) -> f64 {
        let hi = self
            .points
            .partition_point(|p| p[0] < hz)
            .clamp(1, self.points.len() - 1);
        let [x, a] = self.points[hi - 1];
        let [y, b] = self.points[hi];
        a + (b - a) * ((hz / x).ln() / (y / x).ln()).clamp(0., 1.)
    }
}

/// Equal-time mean power per FFT bin, followed by one-third-octave power smoothing.
/// Drop DC and bins below one bin spacing. Reject silent captures.
pub fn capture_profile(frames: &[SpectrumFrame]) -> Result<Profile> {
    ensure!(
        (1..=128).contains(&frames.len()),
        "Capture needs 1–128 spectra"
    );
    let first = &frames[0];
    let n = first.fft_size as usize;
    ensure!(
        (4..=32768).contains(&n) && n.is_power_of_two() && first.sample_rate > 0,
        "Invalid FFT format"
    );
    let mut power = vec![0.; n / 2 + 1];
    for frame in frames {
        ensure!(
            frame.sample_rate == first.sample_rate
                && frame.fft_size == first.fft_size
                && frame.magnitudes.len() == power.len(),
            "FFT format changed during capture"
        );
        for (sum, &amplitude) in power.iter_mut().zip(&frame.magnitudes) {
            ensure!(
                amplitude.is_finite() && amplitude >= 0.,
                "Invalid spectrum amplitude"
            );
            *sum += amplitude * amplitude;
        }
    }
    let spacing = f64::from(first.sample_rate) / n as f64;
    let mut points = Vec::new();
    let half_width = 2f64.powf(1. / 6.);
    for bin in 1..power.len() {
        let hz = bin as f64 * spacing;
        if !FREQUENCY.contains(&hz) {
            continue;
        }
        let lo = ((bin as f64 / half_width).ceil() as usize).max(1);
        let hi = ((bin as f64 * half_width).floor() as usize).min(power.len() - 1);
        let mean = power[lo..=hi].iter().sum::<f64>() / ((hi - lo + 1) * frames.len()) as f64;
        points.push([hz, 10. * mean.max(1e-12).log10()]);
    }
    ensure!(
        points.iter().any(|p| p[1] > -100.),
        "No measurable signal in the capture"
    );
    let profile = Profile { points };
    profile.validate()?;
    Ok(profile)
}

#[derive(Debug, Serialize)]
pub struct Fit {
    pub equalizer: Equalizer,
    pub rms_error_db: f64,
    pub max_error_db: f64,
    pub low_hz: f64,
    pub high_hz: f64,
    pub target_clipped: bool,
}

/// With a source, fit the spectral difference after removing its average level.
/// Otherwise fit the user's absolute correction curve. Each log-frequency sample
/// carries equal weight. Separate boost/cut budgets bound the entire response.
pub fn fit_profile(
    target: &Profile,
    source: Option<&Profile>,
    rate: u32,
    bands: usize,
    limit_db: f64,
) -> Result<Fit> {
    fit_profile_with_design(target, source, rate, bands, limit_db, EqDesign::Matched)
}

/// Fit the same filter response the output will apply, including older Classic curves.
pub fn fit_profile_with_design(
    target: &Profile,
    source: Option<&Profile>,
    rate: u32,
    bands: usize,
    limit_db: f64,
    design: EqDesign,
) -> Result<Fit> {
    fit_profile_for_eq(
        target,
        source,
        rate,
        bands,
        limit_db,
        &design.preset(super::EqPreset::Flat),
    )
}

/// Fit at the device rate in Hz using the output's design and oversampling.
/// The returned EQ starts with unity gain and only the newly fitted bands.
pub fn fit_profile_for_eq(
    target: &Profile,
    source: Option<&Profile>,
    rate: u32,
    bands: usize,
    limit_db: f64,
    output: &Equalizer,
) -> Result<Fit> {
    target.validate()?;
    ensure!(
        (1..=MAX_BANDS).contains(&bands),
        "Band count must be 1–{MAX_BANDS}"
    );
    ensure!(
        (0.1..=18.).contains(&limit_db),
        "Maximum correction must be 0.1–18 dB"
    );
    ensure!(
        (44_100..=192_000).contains(&rate),
        "Fitting requires 44.1–192 kHz"
    );
    let mut low = target.points[0][0];
    let mut high = target.points.last().unwrap()[0].min(f64::from(rate) * 0.49);
    if let Some(source) = source {
        source.validate()?;
        low = low.max(source.points[0][0]);
        high = high.min(source.points.last().unwrap()[0]);
    }
    ensure!(
        high > low,
        "Profiles have no overlapping frequency interval"
    );
    const SAMPLES: usize = 121;
    let frequencies: [f64; SAMPLES] =
        std::array::from_fn(|i| low * (high / low).powf(i as f64 / (SAMPLES - 1) as f64));
    let mut residual = frequencies.map(|hz| target.level(hz) - source.map_or(0., |p| p.level(hz)));
    if source.is_some() {
        let offset = residual.iter().sum::<f64>() / SAMPLES as f64;
        residual.iter_mut().for_each(|r| *r -= offset);
    }
    let clipped = residual.iter().any(|r| r.abs() > limit_db);
    residual
        .iter_mut()
        .for_each(|r| *r = r.clamp(-limit_db, limit_db));
    let mut eq = Equalizer {
        design: output.design,
        oversampling: output.oversampling,
        bands: Vec::new(),
        ..Default::default()
    };
    let requested = residual;
    let processing_rate = eq.processing_rate(rate);
    let (mut boost, mut cut) = (limit_db, limit_db);
    let mut energy = residual.iter().map(|x| x * x).sum::<f64>();
    for _ in 0..bands {
        let mut candidate = None;
        let mut best = energy;
        for (&center, &delta) in frequencies.iter().zip(&residual) {
            let gain = delta.clamp(-cut, boost);
            if gain.abs() < 0.05 {
                continue;
            }
            for q in [0.35, 0.7, 1.4, 2.8, 5.6, 11.2] {
                let mut band = EqBand::new(
                    FilterShape::Bell,
                    center.clamp(*FREQUENCY.start(), *FREQUENCY.end()),
                    gain,
                );
                band.q = q;
                let filter = eq.coefficients(&band, rate);
                let next: [f64; SAMPLES] = std::array::from_fn(|i| {
                    residual[i] - filter.response_db(frequencies[i], processing_rate)
                });
                let error = next.iter().map(|x| x * x).sum::<f64>();
                if error < best {
                    candidate = Some((band, next));
                    best = error;
                }
            }
        }
        if energy - best < 0.0001 {
            break;
        }
        let Some((band, next)) = candidate else { break };
        boost -= band.gain_db.max(0.);
        cut -= (-band.gain_db).max(0.);
        eq.bands.push(band);
        energy = best;
        residual = next;
    }
    eq.validate()?;
    if eq.design.linear_len().is_some() {
        // The final window acts on the whole cascade. Report its achieved
        // error, including finite resolution at low frequencies.
        let response = eq.stereo_response(rate, true);
        residual = std::array::from_fn(|i| {
            let h = response.at(frequencies[i])[0][0].norm().max(1e-10);
            requested[i] - 20. * h.log10()
        });
        energy = residual.iter().map(|x| x * x).sum();
    }
    Ok(Fit {
        equalizer: eq,
        rms_error_db: (energy / SAMPLES as f64).sqrt(),
        max_error_db: residual.iter().map(|x| x.abs()).fold(0., f64::max),
        low_hz: low,
        high_hz: high,
        target_clipped: clipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_the_selected_treble_response() {
        use crate::mixer::Oversampling;
        for (design, oversampling) in [
            (EqDesign::Classic, None),
            (EqDesign::Matched, None),
            (EqDesign::Classic, Some(Oversampling::X8)),
        ] {
            let eq = Equalizer {
                design,
                oversampling,
                ..Default::default()
            };
            // Place the peak exactly on the fit grid, using an available Q.
            let band = EqBand {
                q: 1.4,
                ..EqBand::new(FilterShape::Bell, 20. * 1000f64.powf(115. / 120.), 6.)
            };
            let filter = eq.coefficients(&band, 48_000);
            let profile = Profile {
                points: (0..=120)
                    .map(|i| {
                        let hz = 20. * 1000f64.powf(i as f64 / 120.);
                        [hz, filter.response_db(hz, eq.processing_rate(48_000))]
                    })
                    .collect(),
            };
            let fit = fit_profile_for_eq(&profile, None, 48_000, 1, 12., &eq).unwrap();
            assert_eq!(fit.equalizer.design, design);
            assert_eq!(fit.equalizer.oversampling, oversampling);
            assert!(fit.max_error_db < 1e-8);
        }
    }

    #[test]
    fn fits_a_bell_and_nulls_a_uniform_reference_offset() {
        let mut band = EqBand::new(FilterShape::Bell, 1000., -6.);
        band.q = 1.4;
        let filter = band.coefficients(48000);
        let source = Profile {
            points: (0..=120)
                .map(|i| {
                    let hz = 20. * 1000f64.powf(i as f64 / 120.);
                    [hz, filter.response_db(hz, 48000)]
                })
                .collect(),
        };
        let fit = fit_profile(&source, None, 48000, 4, 12.).unwrap();
        assert!(fit.rms_error_db < 0.12 && fit.max_error_db < 0.5);
        let shifted = Profile {
            points: source.points.iter().map(|p| [p[0], p[1] + 10.]).collect(),
        };
        let flat = fit_profile(&shifted, Some(&source), 48000, 4, 12.).unwrap();
        assert!(flat.equalizer.bands.is_empty() && flat.max_error_db < 1e-10);
    }

    #[test]
    fn rejects_silence_and_bounds_excessive_drawn_gain() {
        let frame = SpectrumFrame {
            sample_rate: 48_000,
            fft_size: 1024,
            magnitudes: vec![0.; 513],
        };
        assert!(capture_profile(&[frame]).is_err());
        let profile = Profile {
            points: vec![[80., 45.], [400., -30.], [5000., 60.]],
        };
        let fit = fit_profile(&profile, None, 44100, 6, 6.).unwrap();
        assert!(fit.target_clipped && fit.equalizer.bands.len() <= 6);
        for hz in 1..22050 {
            let db: f64 = fit
                .equalizer
                .bands
                .iter()
                .map(|b| {
                    fit.equalizer
                        .design
                        .coefficients(b, 44100)
                        .response_db(hz as f64, 44100)
                })
                .sum();
            assert!(db.abs() < 6.0000001);
        }
    }
}
