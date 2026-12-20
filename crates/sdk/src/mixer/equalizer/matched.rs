//! Minimum-phase spectral factors at the graph rate. See docs/audits/output-eq.md
//! for the analog targets and the two matching conditions for each family.
use super::{Biquad, EqBand, FilterShape};
use std::f64::consts::PI;

// With u = sin²(π f / rate), the squared magnitude of this polynomial
// (apart from a common factor of 16) is
//   [dc (1-u) - nyquist u]² + slope² u (1-u).
// Positive endpoints and the positive square root select the causal,
// minimum-phase factor. A zero endpoint or slope permits a transmission zero.
fn factor(dc: f64, nyquist: f64, slope: f64) -> [f64; 3] {
    [
        dc + nyquist + slope,
        2. * (dc - nyquist),
        dc + nyquist - slope,
    ]
}

fn ratio(b: [f64; 3], a: [f64; 3], scale: f64) -> Biquad {
    Biquad {
        b0: scale * b[0] / a[0],
        b1: scale * b[1] / a[0],
        b2: scale * b[2] / a[0],
        a1: a[1] / a[0],
        a2: a[2] / a[0],
    }
}

fn sinc(x: f64) -> f64 {
    if x == 0. { 1. } else { x.sin() / x }
}

pub(super) fn coefficients(band: &EqBand, rate: u32) -> Biquad {
    use FilterShape::*;
    // An all-pass explicitly requests the original phase rotation.
    if band.shape == AllPass || rate == 0 {
        return band.coefficients(rate);
    }
    let rate = f64::from(rate);
    let w = PI * (band.frequency / rate).min(0.49);
    let (sin, cos) = w.sin_cos();
    let (u, v) = (sin * sin, cos * cos);
    let a = 10f64.powf(band.gain_db / 40.);
    let q = band.q;
    // Match near the top of the audible band. Shelves use a lower second
    // point to balance the two shoulders of their transition. The cap
    // keeps the fit away from Nyquist even on low-rate voice devices.
    let resonant = matches!(band.shape, Bell | BandPass | Notch);
    let anchor = if resonant { 19_500. } else { 17_000. };
    let p = PI * (anchor / rate).min(0.44);
    // Divided difference (sin² p - sin² w)/(p² - w²), continuous at p=w.
    let delta = sinc(p + w) * sinc(p - w);
    if resonant {
        // Match the analog detuning (f/f0 - f0/f)² with
        // (x-u)² / (x * ((1-x)*lo + x*hi)), x=sin²(π f/rate).
        // Constrain the low-frequency asymptote and the upper anchor.
        let lo = (u / w).powi(2);
        let hi = (((w * delta / sinc(p)).powi(2) - lo * p.cos().powi(2)) / p.sin().powi(2)).max(0.);
        let section = |k: f64| {
            let ny = (v * v + hi * k * k).sqrt();
            // Rationalize ny - v for narrow bass bands.
            factor(u, ny, k * (lo + 2. * u * hi / (ny + v)).sqrt())
        };
        return match band.shape {
            Bell => ratio(section(a / q), section(1. / (q * a)), 1.),
            BandPass => ratio(
                factor(0., hi.sqrt() / q, lo.sqrt() / q),
                section(1. / q),
                1.,
            ),
            Notch => ratio(factor(u, v, 0.), section(1. / q), 1.),
            _ => unreachable!(),
        };
    }

    // For shelves and cuts approximate (f/f0)² by x / T(x). The linear
    // polynomial T passes through the exact pivot and the upper anchor.
    let stretch = sinc(p).powi(2) / delta;
    let dc = u * stretch;
    let end = (1. - v * stretch).max(0.);
    // Factor (T - k*x)² + k*x*T / Q² for each side of the ratio.
    let section = |k: f64| {
        let loss = k / (q * q);
        let ny = ((end - k).powi(2) + end * loss).sqrt();
        let slope = (dc * (loss + 2. * (ny + end - k))).sqrt();
        factor(dc, ny, slope)
    };
    match band.shape {
        LowCut => ratio(factor(0., 1., 0.), section(1.), 1.),
        HighCut => ratio(section(0.), section(1.), 1.),
        HighShelf => ratio(section(a), section(1. / a), 1.),
        LowShelf => ratio(section(1. / a), section(a), a * a),
        TiltShelf => ratio(section(a), section(1. / a), 1. / a),
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::{EqBand, FilterShape, coefficients};
    use FilterShape::*;

    // Continuous-time magnitude, evaluated without any digital frequency mapping.
    fn analog(band: &EqBand, ratio: f64) -> f64 {
        let a = 10f64.powf(band.gain_db / 40.);
        let x = ratio * ratio;
        let loss = ratio / band.q;
        let section = |k: f64| (1. - k * x).hypot(k.sqrt() * loss);
        match band.shape {
            Bell => (1. - x).hypot(a * loss) / (1. - x).hypot(loss / a),
            LowShelf => a * a * section(1. / a) / section(a),
            HighShelf => section(a) / section(1. / a),
            TiltShelf => section(a) / section(1. / a) / a,
            HighCut => 1. / section(1.),
            LowCut => x / section(1.),
            BandPass => loss / section(1.),
            Notch => (1. - x).abs() / section(1.),
            AllPass => 1.,
        }
    }

    #[test]
    fn stable_at_limits_and_matches_dc_pivot_and_upper_anchor() {
        for rate in [8000, 32_000, 44_100, 48_000, 88_200, 96_000, 192_000] {
            for shape in FilterShape::ALL {
                let anchor = match shape {
                    Bell | BandPass | Notch => 19_500_f64,
                    _ => 17_000_f64,
                }
                .min(0.44 * f64::from(rate));
                for frequency in [20., 1000., anchor, 15_000., 20_000.] {
                    let pivot = frequency.min(0.49 * f64::from(rate));
                    for gain in [-18., 0., 18.] {
                        for q in [0.1, 0.707, 1., 8., 18.] {
                            let band = EqBand {
                                q,
                                ..EqBand::new(shape, frequency, gain)
                            };
                            let f = coefficients(&band, rate);
                            assert!(
                                1. + f.a1 + f.a2 > 0. && 1. - f.a1 + f.a2 > 0. && f.a2.abs() < 1.
                            );
                            for hz in [0., pivot, anchor] {
                                let target = analog(&band, hz / pivot);
                                let actual = f.response(hz, rate).norm();
                                assert!(
                                    (actual - target).abs() < 1e-6 * target.max(1.),
                                    "{band:?} at {rate} Hz, {hz} Hz: {actual} vs {target}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn opposite_gains_cancel_magnitude_and_phase() {
        for shape in [Bell, LowShelf, HighShelf, TiltShelf] {
            for rate in [44_100, 48_000, 96_000, 192_000] {
                for frequency in [20., 15_000., 20_000.] {
                    let band = EqBand {
                        q: 18.,
                        ..EqBand::new(shape, frequency, 18.)
                    };
                    let boost = coefficients(&band, rate);
                    let cut = coefficients(
                        &EqBand {
                            gain_db: -18.,
                            ..band
                        },
                        rate,
                    );
                    for hz in [0., frequency, 18_000., 20_000., f64::from(rate) / 2.] {
                        assert!(
                            (boost.response(hz, rate) * cut.response(hz, rate) - 1.).norm() < 1e-6
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn treble_bell_tracks_analog_shoulders_across_rates() {
        let band = EqBand {
            q: 1.,
            ..EqBand::new(Bell, 15_000., 6.)
        };
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let f = coefficients(&band, rate);
            for hz in (20..=20_000).step_by(20).map(f64::from) {
                let target = 20. * analog(&band, hz / band.frequency).log10();
                assert!((f.response_db(hz, rate) - target).abs() < 0.16);
            }
        }
    }
}
