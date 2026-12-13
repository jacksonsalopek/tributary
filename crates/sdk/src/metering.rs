//! Per-channel signal measurements. Channel indices follow the displayed jack order.
use std::{collections::BTreeMap, time::Duration};

/// Legacy peak hold publication rate. VU readings use the latest audio block.
pub const MAX_METER_RATE: u8 = 25;
pub const MAX_VU_RATE: u8 = 120;
pub const METER_INTERVAL: Duration = Duration::from_micros(1_000_000 / MAX_METER_RATE as u64);

/// Linear sine-equivalent amplitudes. Each device or route has one entry per channel.
pub type VuLevels = BTreeMap<String, Vec<f32>>;

/// Selects the measurement streamed by a meter subscription.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MeterKind {
    Peak,
    Vu,
}

impl MeterKind {
    pub fn max_rate(self) -> u8 {
        match self {
            Self::Peak => MAX_METER_RATE,
            Self::Vu => MAX_VU_RATE,
        }
    }

    pub fn signal_name(self) -> &'static str {
        match self {
            Self::Peak => "PeaksChanged",
            Self::Vu => "VuChanged",
        }
    }
}

pub fn route_key(device: &str, route: &str) -> String {
    format!("{device}/{route}")
}

/// Missing channels (including disconnected devices) read as silence.
pub fn channels<'a>(frame: &'a VuLevels, key: &str) -> &'a [f32] {
    frame.get(key).map_or(&[], Vec::as_slice)
}

pub fn amplitude_db(amplitude: f32) -> f32 {
    if amplitude.is_finite() && amplitude > 0.0 {
        20.0 * amplitude.log10()
    } else {
        f32::NEG_INFINITY
    }
}

/// A sine wave with a peak level of −18 dBFS reads 0 VU.
pub fn volume_units(amplitude: f32) -> f32 {
    amplitude_db(amplitude) + 18.0
}

/// Rectified-average VU-style integration with symmetrical rise and fall.
/// A steady tone reaches 99% of its settled indication in 300 ms.
#[derive(Clone, Copy)]
pub struct VuBallistics {
    decay: f32,
}

impl VuBallistics {
    pub fn over(elapsed: Duration) -> Self {
        Self {
            decay: (0.01f32).powf(elapsed.as_secs_f32() / 0.3),
        }
    }

    pub fn advance(self, previous: f32, mean_abs: f32) -> f32 {
        let target = if mean_abs.is_finite() {
            (mean_abs.max(0.) * std::f32::consts::FRAC_PI_2).min(f32::MAX)
        } else {
            0.
        };
        let previous = if previous.is_finite() {
            previous.max(0.)
        } else {
            0.
        };
        target + (previous - target) * self.decay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrated_sine_rises_and_releases_in_300ms() {
        let step = VuBallistics::over(Duration::from_millis(10));
        let amp = 10f32.powf(-18. / 20.);
        let mean = (0..480)
            .map(|i| (std::f32::consts::TAU * i as f32 / 48.).sin().abs() * amp)
            .sum::<f32>()
            / 480.;
        let mut envelope = 0.;
        for _ in 0..30 {
            envelope = step.advance(envelope, mean);
        }
        assert!((envelope / amp - 0.99).abs() < 0.002);
        for _ in 0..90 {
            envelope = step.advance(envelope, mean);
        }
        assert!(volume_units(envelope).abs() < 0.02);
        assert!(
            (VuBallistics::over(Duration::from_millis(300)).advance(envelope, 0.) / envelope
                - 0.01)
                .abs()
                < 1e-6
        );
        assert_eq!(volume_units(0.), f32::NEG_INFINITY);
        assert_eq!(amplitude_db(f32::NAN), f32::NEG_INFINITY);
        assert!(step.advance(f32::INFINITY, f32::MAX).is_finite());
        assert_eq!(step.advance(0., f32::NAN), 0.);
    }
}

/// One completed audio block from a device or patch jack. Peaks are linear,
/// instantaneous block maxima. VUs are calibrated linear envelopes.
/// The sequence increments for each completed block and restarts when a tap is rebuilt.
#[derive(Debug, serde::Serialize)]
pub struct BlockLevels {
    pub sequence: u64,
    pub peaks: Vec<f64>,
    pub vu: Vec<f64>,
}
