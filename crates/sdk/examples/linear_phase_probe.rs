//! Feasibility measurement for a bounded linear-phase EQ. Run with
//! `cargo run --locked -p tributary-sdk --example linear_phase_probe`.
use num_complex::Complex64;
use std::f64::consts::{PI, TAU};
use tributary_sdk::mixer::{EqBand, FilterShape};

const RATE: u32 = 48_000;

/// Project an even magnitude spectrum onto a symmetric, odd-length FIR and
/// taper the truncation with a Hann window. This runs entirely off-thread.
fn design(band: EqBand, taps: usize) -> Vec<f64> {
    const GRID: usize = 16_384;
    let filter = band.coefficients(RATE);
    let delay = taps / 2;
    let mut half = vec![0.; delay + 1];
    for k in 0..=GRID / 2 {
        let omega = TAU * k as f64 / GRID as f64;
        let hz = k as f64 * f64::from(RATE) / GRID as f64;
        let sides = if k == 0 || k == GRID / 2 { 1. } else { 2. };
        let magnitude = sides * filter.response(hz, RATE).norm() / GRID as f64;
        let cosine = omega.cos();
        let (mut previous, mut current) = (cosine, 1.);
        for coefficient in &mut half {
            *coefficient += magnitude * current;
            (previous, current) = (current, 2. * cosine * current - previous);
        }
    }
    (0..taps)
        .map(|i| {
            let d = i.abs_diff(delay);
            half[d] * (0.5 + 0.5 * (PI * d as f64 / delay as f64).cos())
        })
        .collect()
}

fn transfer(h: &[f64], hz: f64) -> Complex64 {
    let z = Complex64::from_polar(1., -TAU * hz / f64::from(RATE));
    h.iter().rev().fold(Complex64::default(), |a, &b| a * z + b)
}

fn main() {
    for (frequency, gain_db, q) in [(4000., 6., 1.), (80., 12., 8.)] {
        let band = EqBand {
            q,
            ..EqBand::new(FilterShape::Bell, frequency, gain_db)
        };
        for taps in [257, 1025] {
            let h = design(band, taps);
            assert!(h.iter().eq(h.iter().rev()));
            let response = transfer(&h, frequency);
            let measured_db = 20. * response.norm().log10();
            let expected = match (frequency as u32, taps) {
                (4_000, 257) => 5.969,
                (4_000, 1025) => 5.998,
                (80, 257) => 1.155,
                (80, 1025) => 2.531,
                _ => unreachable!(),
            };
            assert!((measured_db - expected).abs() < 0.002);
            let phase_delta =
                (transfer(&h, frequency + 0.25) / transfer(&h, frequency - 0.25)).arg();
            let group_delay = -phase_delta * f64::from(RATE) / (TAU * 0.5);
            assert!((group_delay - (taps / 2) as f64).abs() < 1e-6);
            println!(
                "{taps} taps, {frequency} Hz, Q {q}, target {gain_db:+.2} dB, measured {measured_db:+.3} dB, group delay {group_delay:.3} samples"
            );
        }
    }

    // A flat, symmetric FIR is an impulse at its center. At this frequency
    // the two resolutions give opposite phasors.
    let hz = 7812.5;
    let phase = |delay| Complex64::from_polar(1., -TAU * hz * delay / f64::from(RATE));
    let halfway = (phase(128.) + phase(512.)) * 0.5;
    assert!(halfway.norm() < 1e-12);
    println!(
        "At {hz} Hz the midpoint of a flat 128→512 sample delay crossfade nulls below −240 dB."
    );
}
