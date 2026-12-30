//! Display interpolation only. Keep measurements and EQ processing independent.
use super::Plot;
use crate::equalizer::spectrum;
use crate::meter_motion::Motion;
use gpui::{Path, PathBuilder, Pixels, Point, point, px};
use std::time::Instant;

pub(super) fn points(plot: Plot, bins: &[Motion], step: f64, now: Instant) -> Vec<Point<Pixels>> {
    let area = plot.0;
    let range = plot.1;
    let high = range.high.min(bins.len().saturating_sub(1) as f64 * step);
    if high <= range.low || step <= 0. {
        return Vec::new();
    }
    let y = |value: f32| plot.spectrum_y((1. - f64::from(value)) * spectrum::FLOOR);
    // The first and last visible frequencies usually lie between bins. Include
    // their neighbours even if the whole zoomed range is narrower than one bin.
    let edge = |hz: f64| {
        let bin = hz / step;
        let i = (bin as usize).min(bins.len() - 2);
        let a = bins[i].sample(now);
        let b = bins[i + 1].sample(now);
        point(plot.x(hz), y(a + (b - a) * (bin - i as f64) as f32))
    };
    let left = edge(range.low);
    let right = edge(high);
    let mut points = vec![left];
    // Preserve isolated peaks when many treble bins occupy the same few
    // pixels. Keep sparse bass bins at their exact frequencies.
    let mut column = None;
    let first = (range.low / step).ceil() as usize;
    let end = ((high / step).ceil() as usize).min(bins.len());
    for (offset, bin) in bins[first..end].iter().enumerate() {
        let x = plot.x((first + offset) as f64 * step);
        if x <= left.x || x >= right.x {
            continue;
        }
        let bucket = ((x - left.x) / px(3.)).floor();
        let sample = point(x, y(bin.sample(now)));
        if column == Some(bucket) {
            let last = points.last_mut().unwrap();
            if sample.y < last.y {
                *last = sample;
            }
        } else {
            column = Some(bucket);
            points.push(sample);
        }
    }
    points.push(right);

    // Round closely spaced peaks on the log axis. A Gaussian in amplitude is
    // quadratic in dB. Limit its reach in pixels so zooming reveals detail.
    let octave = area.size.width / (range.high / range.low).log2() as f32;
    let radius = (octave / 6.).clamp(px(9.), px(16.));
    let peaks = points.clone();
    let mut start = 0;
    for p in &mut points {
        while peaks[start].x < p.x - radius {
            start += 1;
        }
        for peak in &peaks[start..] {
            if peak.x > p.x + radius {
                break;
            }
            let distance = (p.x - peak.x) / radius;
            p.y = p.y.min(peak.y + area.size.height * distance.powi(2));
        }
    }
    points
}

// The harmonic mean keeps each segment monotone. At a local peak or dip,
// flatten the tangent so the curve cannot invent a higher or lower reading.
fn tangent(a: Point<Pixels>, b: Point<Pixels>, c: Point<Pixels>) -> f32 {
    let before = (b.y - a.y) / (b.x - a.x);
    let after = (c.y - b.y) / (c.x - b.x);
    if before * after > 0. {
        2. * before * after / (before + after)
    } else {
        0.
    }
}

pub(super) fn path(points: &[Point<Pixels>], bottom: Pixels, filled: bool) -> Option<Path<Pixels>> {
    if points.iter().all(|p| p.y >= bottom) {
        return None;
    }
    let first = *points.first()?;
    let mut path = if filled {
        PathBuilder::fill()
    } else {
        PathBuilder::stroke(px(1.6))
    };
    path.move_to(first);
    let mut slope = 0.;
    for (i, pair) in points.windows(2).enumerate() {
        let (a, b) = (pair[0], pair[1]);
        let next = points.get(i + 2).map_or(0., |&c| tangent(a, b, c));
        let dx = (b.x - a.x) / 3.;
        path.cubic_bezier_to(b, a + point(dx, dx * slope), b - point(dx, dx * next));
        slope = next;
    }
    if filled {
        path.line_to(point(points.last()?.x, bottom));
        path.line_to(point(first.x, bottom));
        path.close();
    }
    path.build().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equalizer::Viewport;
    use gpui::{Bounds, size};
    use tributary_sdk::spectrum::{FFT_SIZES, MAX_FFT_SIZE, WindowFunction, analyze_window};

    fn plot(range: Viewport) -> Plot {
        Plot::new(
            Bounds::new(point(px(0.), px(0.)), size(px(790.), px(275.))),
            range,
        )
    }

    #[test]
    fn spectrum_range_redraws_quiet_bins_without_changing_the_eq() {
        let now = Instant::now();
        let bins = [Motion::new(spectrum::fraction(10f64.powf(-105. / 20.)), now); 3];
        let level = |p| points(p, &bins, 10_000., now)[0].y;
        let default = plot(Viewport::default());
        let wide = plot(Viewport {
            spectrum_floor: Some(-120),
            ..Viewport::default()
        });
        assert_eq!(level(default), default.0.bottom());
        assert_eq!(level(wide), wide.0.top() + wide.0.size.height * 0.875);
        assert_eq!(wide.y(6.), default.y(6.));
    }

    #[test]
    fn linked_spectrum_and_eq_use_the_same_pixels_per_db() {
        let now = Instant::now();
        let level = |p, db| {
            let bins = [Motion::new(spectrum::fraction(10f64.powf(db / 20.)), now); 3];
            points(p, &bins, 10_000., now)[0].y
        };
        for span_db in [6., 12., 18., 24., 36.] {
            let p = plot(Viewport {
                span_db,
                spectrum_floor: None,
                ..Viewport::default()
            });
            assert_eq!(level(p, 0.), p.0.top());
            let boost = level(p, -9.) - level(p, -6.);
            assert!((boost - (p.y(0.) - p.y(3.))).abs() < px(0.001));
        }
    }

    #[test]
    fn both_edges_are_drawn_even_when_zoomed_between_two_bins() {
        let now = Instant::now();
        for n in FFT_SIZES {
            let bins = vec![Motion::new(0.5, now); n / 2 + 1];
            for range in [
                Viewport::default(),
                Viewport {
                    high: 22.,
                    ..Viewport::default()
                },
            ] {
                let plot = plot(range);
                let pts = points(plot, &bins, 48000. / n as f64, now);
                assert_eq!(pts.first().unwrap().x, plot.0.left());
                assert_eq!(pts.last().unwrap().x, plot.0.right());
                assert!(pts.windows(2).all(|p| p[0].x < p[1].x));
                assert!(path(&pts, plot.0.bottom(), true).is_some());
                assert!(path(&pts, plot.0.bottom(), false).is_some());
            }
        }
    }

    #[test]
    fn twenty_hz_tone_reaches_the_left_edge_at_its_measured_level() {
        let now = Instant::now();
        let pcm = std::array::from_fn(|i| (std::f32::consts::TAU * 20. * i as f32 / 48000.).sin());
        let frame = analyze_window::<MAX_FFT_SIZE>(&pcm, 48000, 0.1, WindowFunction::Hann);
        let bins: Vec<_> = frame
            .magnitudes
            .iter()
            .map(|&v| Motion::new(spectrum::fraction(v), now))
            .collect();
        let plot = plot(Viewport::default());
        let pts = points(plot, &bins, 48000. / MAX_FFT_SIZE as f64, now);
        let db = (pts[0].y - plot.0.top()) / plot.0.size.height * -90.;
        assert!((-22.5..-19.).contains(&db), "{db}");
        assert!(pts.last().unwrap().y >= plot.0.bottom() - px(1.));
    }

    #[test]
    fn smoothing_preserves_a_narrow_peak_without_overshooting() {
        let now = Instant::now();
        let mut bins = vec![Motion::new(0., now); 2049];
        let plot = plot(Viewport::default());
        let silent = points(plot, &bins, 12., now);
        assert!(path(&silent, plot.0.bottom(), false).is_none());
        bins[1000] = Motion::new(spectrum::fraction(10f64.powf(-22.5 / 20.)), now);
        let pts = points(plot, &bins, 12., now);
        let peak = pts.iter().position(|p| p.x == plot.x(12000.)).unwrap();
        let level = plot.0.top() + plot.0.size.height * 0.25;
        assert_eq!(pts[peak].y, level);
        assert!(pts.iter().all(|p| p.y >= level));
        assert!(pts[peak - 1].y < plot.0.bottom() && pts[peak + 1].y < plot.0.bottom());
        assert_eq!(tangent(pts[peak - 1], pts[peak], pts[peak + 1]), 0.);
    }
}
