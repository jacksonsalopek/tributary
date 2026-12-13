//! Frame-clock presentation of the daemon's calibrated VU envelope.
use std::time::{Duration, Instant};
use tributary_sdk::metering::volume_units;

/// The meter spans −60 to 0 dBFS. A nominal 0 VU reads at 70% of the track.
pub(super) fn fraction(amplitude: f32) -> f32 {
    ((volume_units(amplitude) + 42.) / 60.).clamp(0., 1.)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Motion {
    from: f32,
    to: f32,
    started: Instant,
    interval: Duration,
}

impl Motion {
    pub(super) fn new(fraction: f32, now: Instant) -> Self {
        Self {
            from: fraction,
            to: fraction,
            started: now,
            interval: Duration::ZERO,
        }
    }

    /// Transition to a new meter fraction over one measurement interval.
    /// A repeated reading leaves an in-progress transition on its original schedule.
    pub(super) fn change_target(&mut self, now: Instant, target: f32, interval: Duration) -> bool {
        // A fraction of 1/4096 is less than a pixel even on a 4K-wide track.
        // Compare against the last accepted target so gradual changes accumulate.
        const EPSILON: f32 = 1. / 4096.;
        if target == self.to || ((target - self.to).abs() < EPSILON && target != 0. && target != 1.)
        {
            return false;
        }
        self.from = self.sample(now);
        self.to = target;
        self.started = now;
        self.interval = interval;
        true
    }

    pub(super) fn sample(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= self.interval {
            return self.to;
        }
        let progress = elapsed.div_duration_f32(self.interval);
        self.from + (self.to - self.from) * progress
    }

    pub(super) fn animating(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.started) < self.interval
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_millis(40);

    #[test]
    fn calibrated_readings_keep_the_original_scale() {
        assert_eq!(fraction(0.), 0.);
        assert_eq!(fraction(0.0001), 0.);
        assert_eq!(fraction(f32::NAN), 0.);
        assert!((fraction(10f32.powf(-18. / 20.)) - 0.7).abs() < 1e-6);
        assert_eq!(fraction(2.), 1.);
    }

    #[test]
    fn frame_time_controls_motion_and_a_late_frame_reaches_the_measured_value() {
        let start = Instant::now();
        let mut motion = Motion::new(0., start);
        assert!(motion.change_target(start, 1., INTERVAL));
        for hz in [120, 144, 240, 360] {
            let mut previous = 0.;
            for frame in 1.. {
                let time = start + Duration::from_secs_f64(f64::from(frame) / f64::from(hz));
                if time >= start + INTERVAL {
                    break;
                }
                let value = motion.sample(time);
                assert!(motion.animating(time));
                assert!(value > previous && value < 1.);
                previous = value;
            }
        }
        assert_eq!(motion.sample(start + INTERVAL), 1.);
        assert!(!motion.animating(start + INTERVAL));
        assert_eq!(motion.sample(start + Duration::from_secs(5)), 1.);
    }

    #[test]
    fn retarget_during_motion_starts_at_the_painted_position() {
        let start = Instant::now();
        let middle = start + INTERVAL / 2;
        let mut motion = Motion::new(0., start);
        motion.change_target(start, 1., INTERVAL);
        assert!(!motion.change_target(middle, 1., INTERVAL));
        assert_eq!(motion.sample(middle), 0.5);
        assert!(motion.change_target(middle, 0., INTERVAL));
        assert_eq!(motion.sample(middle), 0.5);
        assert_eq!(motion.sample(middle + INTERVAL / 2), 0.25);
        assert_eq!(motion.sample(middle + INTERVAL), 0.);
        assert!(!motion.animating(middle + INTERVAL));
    }

    #[test]
    fn negligible_jitter_stays_idle_and_a_reset_reaches_exact_silence() {
        let now = Instant::now();
        let mut motion = Motion::new(0.5, now);
        assert!(!motion.change_target(now, 0.5001, INTERVAL));
        assert!(!motion.animating(now));
        assert!(motion.change_target(now, 0.5003, INTERVAL));
        assert!(motion.change_target(now + INTERVAL, 0.0001, Duration::ZERO));
        assert!(!motion.animating(now + INTERVAL));
        assert!(motion.change_target(now + INTERVAL, 0., Duration::ZERO));
        assert_eq!(motion.sample(now + INTERVAL), 0.);
    }
}
