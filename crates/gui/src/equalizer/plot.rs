use super::spectrum::{Envelope, FLOOR as SPECTRUM_FLOOR};
use super::viewport::Viewport;
use gpui::{
    App, Bounds, PathBuilder, Pixels, Point, Window, fill, point, prelude::*, px, rgb, size,
};
use tributary_sdk::mixer::{EqBand, EqChannel, Equalizer};

const LABEL: u32 = 0xa8a8a8;
const COLORS: [u32; 6] = [0x5bd8c1, 0xb69bff, 0xf49572, 0x75bfff, 0xf2a2c6, 0xb8da76];

pub(super) fn color(index: usize) -> u32 {
    COLORS[index % COLORS.len()]
}

#[derive(Clone, Copy)]
pub(super) struct Plot(Bounds<Pixels>, Viewport);

impl Plot {
    pub(super) fn new(bounds: Bounds<Pixels>, viewport: Viewport) -> Self {
        Self(
            Bounds::new(
                bounds.origin + point(px(41.), px(26.)),
                size(
                    (bounds.size.width - px(87.)).max(px(1.)),
                    (bounds.size.height - px(55.)).max(px(1.)),
                ),
            ),
            viewport,
        )
    }
    fn x(self, hz: f64) -> Pixels {
        self.0.left() + self.0.size.width * self.1.fraction(hz) as f32
    }
    fn y(self, db: f64) -> Pixels {
        self.0.center().y
            - self.0.size.height
                * (db.clamp(-self.1.span_db, self.1.span_db) / (2. * self.1.span_db)) as f32
    }
    pub(super) fn values(self, pos: Point<Pixels>) -> (f64, f64) {
        let x = ((pos.x - self.0.left()) / self.0.size.width).clamp(0., 1.);
        let y = ((self.0.center().y - pos.y) / self.0.size.height).clamp(-0.5, 0.5);
        // Retain sub-Hz precision when a narrow low-frequency view shows it.
        let hz = self.1.frequency(x.into());
        let hz = (hz * 100.).round() / 100.;
        (
            hz.clamp(self.1.low, self.1.high),
            (f64::from(y) * 20. * self.1.span_db).round() / 10.,
        )
    }
    // Move relative to the exact band value. This preserves the grab
    // offset without snapping a fine drag to the rounded cursor readout.
    pub(super) fn drag_values(self, band: &EqBand, delta: Point<Pixels>) -> (f64, f64) {
        let dx = f64::from(delta.x / self.0.size.width);
        let dy = f64::from(delta.y / self.0.size.height);
        let hz = band.frequency * (self.1.high / self.1.low).powf(dx);
        let db = band.gain_db - dy * 2. * self.1.span_db;
        (
            hz.clamp(self.1.low, self.1.high),
            db.clamp(-self.1.span_db, self.1.span_db),
        )
    }

    fn band_visible(self, band: &EqBand) -> bool {
        (self.1.low..=self.1.high).contains(&band.frequency)
            && (!band.shape.has_gain() || band.gain_db.abs() <= self.1.span_db)
    }

    pub(super) fn handle(self, b: &EqBand) -> Point<Pixels> {
        point(
            self.x(b.frequency),
            self.y(if b.shape.has_gain() { b.gain_db } else { 0. }),
        )
    }
    pub(super) fn hit(self, pos: Point<Pixels>, eq: &Equalizer, selected: usize) -> Option<usize> {
        eq.bands
            .iter()
            .enumerate()
            .filter(|(_, b)| self.band_visible(b))
            .map(|(i, b)| (i, (self.handle(b) - pos).magnitude()))
            .filter(|(_, d)| *d <= 14.)
            .min_by(|(a, da), (b, db)| {
                da.total_cmp(db)
                    .then_with(|| (*b == selected).cmp(&(*a == selected)))
            })
            .map(|(i, _)| i)
    }
    pub(super) fn contains(self, pos: Point<Pixels>) -> bool {
        self.0.contains(&pos)
    }
    pub(super) fn readout(
        self,
        eq: &Equalizer,
        selected: usize,
        dragging: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let cursor = window.mouse_position();
        if !window.is_window_active() || !window.content_mask().bounds.contains(&cursor) {
            return;
        }
        let hit = if dragging {
            Some(selected).filter(|&i| eq.bands.get(i).is_some_and(|b| self.band_visible(b)))
        } else {
            self.hit(cursor, eq, selected)
        };
        let area = self.0;
        let (text, center, width, tint) = if let Some(i) = hit {
            let band = &eq.bands[i];
            let handle = self.handle(band);
            let y = if handle.y - area.top() > px(48.) {
                -33.
            } else {
                33.
            };
            let gain = if band.shape.has_gain() {
                format!("   {:+.1} dB", band.gain_db)
            } else {
                String::new()
            };
            (
                format!(
                    "{}{}   Q {:.2}",
                    super::Parameter::Frequency.display(band),
                    gain,
                    band.q
                ),
                handle + point(px(0.), px(y)),
                px(if band.shape.has_gain() { 180. } else { 125. }),
                if band.enabled && eq.enabled {
                    color(i)
                } else {
                    LABEL
                },
            )
        } else if !dragging && self.contains(cursor) {
            let hz = self.values(cursor).0;
            let text = if self.1.high - self.1.low < 50. {
                format!("{hz:.2} Hz")
            } else {
                format!("{hz:.0} Hz")
            };
            window.paint_quad(fill(
                Bounds::new(point(cursor.x, area.top()), size(px(1.), area.size.height)),
                gpui::Hsla::from(rgb(LABEL)).opacity(0.32),
            ));
            (
                text,
                point(cursor.x, area.bottom() - px(14.)),
                px(78.),
                0xebebeb,
            )
        } else {
            return;
        };
        let width = width.min(area.size.width);
        let x = (center.x - width / 2.)
            .max(area.left())
            .min(area.right() - width);
        let bounds = Bounds::new(point(x, center.y - px(11.)), size(width, px(22.)));
        window.paint_quad(
            fill(bounds, rgb(crate::theme::analyzer().grid))
                .corner_radii(px(5.))
                .border_color(gpui::Hsla::from(rgb(tint)).opacity(0.5))
                .border_widths(px(1.)),
        );
        label(
            text,
            point(bounds.center().x, center.y - px(7.)),
            true,
            tint,
            window,
            cx,
        );
    }
}

fn label(
    text: String,
    pos: Point<Pixels>,
    centered: bool,
    tint: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let mut run = window.text_style().to_run(text.len());
    run.color = rgb(tint).into();
    let line = window
        .text_system()
        .shape_line(text.into(), px(10.5), &[run], None);
    let x = if centered {
        pos.x - line.width / 2.
    } else {
        pos.x
    };
    let _ = line.paint(point(x, pos.y), px(14.), window, cx);
}

fn dot(window: &mut Window, center: Point<Pixels>, diameter: f32, color: u32) {
    window.paint_quad(
        fill(
            Bounds::centered_at(center, size(px(diameter), px(diameter))),
            rgb(color),
        )
        .corner_radii(px(diameter / 2.)),
    );
}

mod trace;

pub(super) fn spectrum(
    plot: Plot,
    channel: u32,
    traces: super::spectrum::Traces,
    envelope: &Envelope,
    now: std::time::Instant,
    window: &mut Window,
    cx: &mut App,
) {
    let area = plot.0;
    let y = |db: f64| {
        area.top() + area.size.height * (db.clamp(SPECTRUM_FLOOR, 0.) / SPECTRUM_FLOOR) as f32
    };
    let colors = crate::theme::analyzer();
    for (bins, pre, visible) in [
        (&envelope.bins[0], true, traces.pre),
        (&envelope.bins[1], false, traces.post),
    ] {
        if !visible {
            continue;
        }
        let points = trace::points(plot, bins, envelope.step_hz, now);
        if let Some(path) = trace::path(&points, area.bottom(), pre) {
            let tint = gpui::Hsla::from(rgb(if pre { colors.pre } else { colors.post }));
            window.paint_path(path, tint.opacity(if pre { 0.30 } else { 0.88 }));
        }
    }
    for db in [0, -30, -60, -90] {
        label(
            db.to_string(),
            point(area.left() - px(27.), y(db.into()) - px(7.)),
            false,
            LABEL,
            window,
            cx,
        );
    }
    let mut x = area.left();
    let y = area.top() - px(13.);
    for (visible, tint, name, width) in [
        (traces.pre, colors.pre, "Pre", 40.),
        (traces.post, colors.post, "Post", 46.),
    ] {
        if visible {
            dot(window, point(x, y), 6., tint);
            label(
                name.into(),
                point(x + px(8.), y - px(7.)),
                false,
                LABEL,
                window,
                cx,
            );
            x += px(width);
        }
    }
    label(
        format!("Ch {}  ·  dBFS", channel + 1),
        point(x, y - px(7.)),
        false,
        LABEL,
        window,
        cx,
    );
}

// Reuse the grid, response paths and handles between spectrum frames. The
// cursor readout is painted separately so hovering never invalidates curves.
#[derive(Default, Clone, PartialEq)]
pub(crate) struct CurveLayer {
    pub(super) eq: Equalizer,
    pub(super) selected: usize,
    pub(super) viewport: Viewport,
    pub(super) response: Response,
}

impl Render for CurveLayer {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let layer = self.clone();
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                paint(
                    Plot::new(bounds, layer.viewport),
                    &layer.eq,
                    layer.selected,
                    layer.response,
                    window,
                    cx,
                );
            },
        )
        .size_full()
    }
}

#[derive(Default, Clone, PartialEq)]
pub(super) struct Response {
    pub bypassed: bool,
    pub preview: bool,
    pub rate: u32,
    pub trim_db: f64,
    pub group: std::collections::BTreeSet<usize>,
    pub dynamic: std::collections::BTreeMap<usize, f32>,
    pub stereo: bool,
    pub input: usize,
}

fn paint(
    plot: Plot,
    eq: &Equalizer,
    selected: usize,
    response: Response,
    window: &mut Window,
    cx: &mut App,
) {
    let Response {
        bypassed,
        preview,
        rate,
        trim_db,
        dynamic,
        group,
        stereo,
        input,
    } = response;
    let area = plot.0;
    let colors = crate::theme::analyzer();
    if preview && !bypassed && area.size.width >= px(240.) {
        label(
            "48 kHz preview".into(),
            point(area.right() - px(76.), area.top() - px(20.)),
            false,
            LABEL,
            window,
            cx,
        );
    }
    if bypassed {
        label(
            "All bypassed".into(),
            point(area.right() - px(62.), area.top() - px(20.)),
            false,
            0xffb48b,
            window,
            cx,
        );
    }
    let mut ticks: Vec<f64> = [
        20., 50., 100., 200., 500., 1000., 2000., 5000., 10_000., 20_000.,
    ]
    .into_iter()
    .filter(|hz| (plot.1.low..=plot.1.high).contains(hz))
    .collect();
    if ticks.len() < 3 {
        ticks = (0..=4)
            .map(|n| plot.1.frequency(f64::from(n) / 4.))
            .collect();
    }
    // Minor divisions reveal the log spacing without competing with the curves.
    for decade in [10., 100., 1000., 10000.] {
        for n in [3, 4, 6, 7, 8, 9] {
            let freq = decade * f64::from(n);
            if (plot.1.low..=plot.1.high).contains(&freq)
                && plot.x(freq) - plot.x(freq - decade) > px(8.)
            {
                window.paint_quad(fill(
                    Bounds::new(
                        point(plot.x(freq), area.top()),
                        size(px(1.), area.size.height),
                    ),
                    gpui::Hsla::from(rgb(colors.grid)).opacity(0.45),
                ));
            }
        }
    }
    let mut last_label = None;
    for hz in ticks {
        let x = plot.x(hz);
        window.paint_quad(fill(
            Bounds::new(point(x, area.top()), size(px(1.), area.size.height)),
            rgb(colors.grid),
        ));
        if last_label.is_none_or(|p| x - p >= px(46.)) {
            let tick = if hz >= 1000. && (hz % 1000.).abs() < 0.01 {
                format!("{:.0}k", hz / 1000.)
            } else if (plot.1.high - plot.1.low) < 10. {
                format!("{hz:.1}")
            } else {
                format!("{hz:.0}")
            };
            label(
                tick,
                point(x, area.bottom() + px(5.)),
                true,
                LABEL,
                window,
                cx,
            );
            last_label = Some(x);
        }
    }
    for step in -3..=3 {
        let db = f64::from(step) * plot.1.span_db / 3.;
        let y = plot.y(db);
        window.paint_quad(fill(
            Bounds::new(point(area.left(), y), size(area.size.width, px(1.))),
            rgb(if step == 0 { colors.axis } else { colors.grid }),
        ));
        let tick = if step == 0 {
            "0 dB".into()
        } else if db.fract().abs() < 0.001 {
            format!("{db:+.0}")
        } else {
            format!("{db:+.1}")
        };
        label(
            tick,
            point(area.right() + px(9.), y - px(7.)),
            false,
            LABEL,
            window,
            cx,
        );
    }
    let mut filters: Vec<_> = eq
        .bands
        .iter()
        .enumerate()
        .filter(|(_, b)| eq.enabled && b.active() && (stereo || b.channel == EqChannel::Linked))
        .map(|(i, b)| (i, b.coefficients(rate), PathBuilder::stroke(px(1.))))
        .collect();
    let steps = (f32::from(area.size.width) / 2.).ceil().clamp(64., 1024.) as usize;
    let directional = filters
        .iter()
        .any(|(i, _, _)| eq.bands[*i].channel != EqChannel::Linked);
    if directional {
        let (direct, cross) = if input == 0 {
            ("L → L", "L → R")
        } else {
            ("R → R", "R → L")
        };
        let y = area.top() - px(20.);
        label(
            direct.into(),
            point(area.right() - px(74.), y),
            false,
            colors.response,
            window,
            cx,
        );
        label(
            cross.into(),
            point(area.right() - px(31.), y),
            false,
            colors.cross,
            window,
            cx,
        );
    }
    let matrix = directional.then(|| eq.stereo_response(rate, stereo));
    let mut cross_path = PathBuilder::stroke(px(1.5));
    let mut cross_visible = false;
    let mut total_path = PathBuilder::stroke(px(2.4));
    let mut fills: Vec<_> = filters
        .iter()
        .map(|_| {
            let mut path = PathBuilder::fill();
            path.move_to(point(area.left(), plot.y(0.)));
            path
        })
        .collect();
    for step in 0..=steps {
        let fraction = step as f64 / steps as f64;
        let hz = plot.1.frequency(fraction);
        let x = plot.x(hz);
        let mut total = trim_db;
        for ((_, filter, path), fill) in filters.iter_mut().zip(&mut fills) {
            let response = filter.response_db(hz.min(f64::from(rate) * 0.49999), rate);
            total += response;
            let p = point(x, plot.y(response));
            if step == 0 {
                path.move_to(p)
            } else {
                path.line_to(p)
            }
            fill.line_to(p);
        }
        if let Some(matrix) = &matrix {
            let h = matrix.at(hz.min(f64::from(rate) * 0.49999));
            let db = |amplitude: f64| trim_db + 20. * amplitude.max(1e-10).log10();
            total = db(h[input][input].norm());
            let cross = db(h[1 - input][input].norm());
            if cross >= -plot.1.span_db {
                let point = point(x, plot.y(cross));
                if cross_visible {
                    cross_path.line_to(point);
                } else {
                    cross_path.move_to(point);
                }
                cross_visible = true;
            } else {
                cross_visible = false;
            }
        }
        let p = point(x, plot.y(total));
        if step == 0 {
            total_path.move_to(p)
        } else {
            total_path.line_to(p)
        }
    }
    for ((i, _, _), mut band_fill) in filters.iter().zip(fills) {
        band_fill.line_to(point(area.right(), plot.y(0.)));
        band_fill.close();
        if let Ok(path) = band_fill.build() {
            let tint: gpui::Hsla = rgb(color(*i)).into();
            window.paint_path(
                path,
                tint.opacity(if *i == selected { 0.23 } else { 0.085 }),
            );
        }
    }
    for (i, _, band_path) in filters {
        if let Ok(path) = band_path.build() {
            let tint: gpui::Hsla = rgb(color(i)).into();
            window.paint_path(path, tint.opacity(if i == selected { 0.8 } else { 0.52 }));
        }
    }
    if directional && let Ok(path) = cross_path.build() {
        window.paint_path(path, rgb(colors.cross));
    }
    if let Ok(path) = total_path.build() {
        window.paint_path(path, rgb(if eq.enabled { colors.response } else { LABEL }));
    }
    if eq.bands.is_empty() {
        label(
            "Double-click to add a band".into(),
            area.center() - point(px(0.), px(32.)),
            true,
            LABEL,
            window,
            cx,
        );
    }
    for i in (0..eq.bands.len())
        .filter(|i| *i != selected)
        .chain((selected < eq.bands.len()).then_some(selected))
    {
        let b = &eq.bands[i];
        if !plot.band_visible(b) {
            continue;
        }
        let pos = plot.handle(b);
        let c = if eq.enabled && b.enabled && (stereo || b.channel == EqChannel::Linked) {
            color(i)
        } else {
            LABEL
        };
        if eq.enabled
            && b.dynamics_for_layout(stereo).is_some()
            && let Some(&delta) = dynamic.get(&i)
            && delta.is_finite()
            && delta.abs() >= 0.1
        {
            let end = point(pos.x, plot.y(b.gain_db + f64::from(delta)));
            let mut movement = PathBuilder::stroke(px(1.6));
            movement.move_to(pos);
            movement.line_to(end);
            movement.move_to(end - point(px(5.), px(0.)));
            movement.line_to(end + point(px(5.), px(0.)));
            if let Ok(path) = movement.build() {
                window.paint_path(path, rgb(c));
            }
            if i == selected {
                label(
                    format!("Δ {delta:+.1}"),
                    point(
                        (end.x + px(9.)).min(area.right() - px(40.)),
                        (end.y - px(14.)).max(area.top()),
                    ),
                    false,
                    c,
                    window,
                    cx,
                );
            }
        }
        if group.contains(&i) {
            dot(window, pos, if i == selected { 25. } else { 21. }, c);
            dot(
                window,
                pos,
                if i == selected { 20. } else { 18. },
                colors.surface,
            );
        }
        dot(window, pos, 15., c);
        label(
            (i + 1).to_string(),
            point(pos.x, pos.y - px(7.)),
            true,
            colors.surface,
            window,
            cx,
        );
    }
}

pub(super) fn draw_target(plot: Plot, points: &[[f64; 2]], window: &mut Window) {
    let tint = 0xf1f4fa;
    let mut path = PathBuilder::stroke(px(1.8));
    // Profile points may extend well beyond a zoomed viewport. Insert the
    // two crossings at logarithmically interpolated gain before painting.
    let edge = |hz| {
        let i = points
            .partition_point(|p| p[0] < hz)
            .clamp(1, points.len() - 1);
        let [lo, a] = points[i - 1];
        let [hi, b] = points[i];
        [
            hz,
            a + (b - a) * ((hz / lo).ln() / (hi / lo).ln()).clamp(0., 1.),
        ]
    };
    let first = edge(plot.1.low);
    path.move_to(point(plot.x(first[0]), plot.y(first[1])));
    for &[hz, db] in points
        .iter()
        .filter(|p| (plot.1.low..=plot.1.high).contains(&p[0]))
    {
        let pos = point(plot.x(hz), plot.y(db));
        path.line_to(pos);
        dot(window, pos, 4., tint);
    }
    let last = edge(plot.1.high);
    path.line_to(point(plot.x(last[0]), plot.y(last[1])));
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(tint));
    }
}

/// A fixed example lets the filter remain recognizable even at zero gain.
pub(super) fn shape_icon(shape: tributary_sdk::mixer::FilterShape) -> impl gpui::IntoElement {
    use gpui::Styled;
    let filter = EqBand::new(shape, 1_000., 8.).coefficients(48_000);
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let mut path = PathBuilder::stroke(px(1.6));
            for step in 0..=32 {
                let x = f64::from(step) / 32.;
                let frequency = 1_000. * 2f64.powf((x - 0.5) * 6.);
                let db = filter.response_db(frequency, 48_000);
                let point = point(
                    bounds.left() + bounds.size.width * x as f32,
                    bounds.center().y - px(db.clamp(-9., 9.) as f32 * 0.8),
                );
                if step == 0 {
                    path.move_to(point)
                } else {
                    path.line_to(point)
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(crate::palette().muted));
            }
        },
    )
    .w(px(22.))
    .h(px(18.))
    .flex_shrink_0()
}

pub(super) fn dial(
    bounds: Bounds<Pixels>,
    fraction: f32,
    tint: u32,
    bipolar: bool,
    window: &mut Window,
) {
    let center = bounds.center();
    let scale = f32::from(bounds.size.width) / 42.;
    let radial = |fraction: f32, radius: f32| {
        let radius = radius * scale;
        let angle = std::f32::consts::PI * (0.75 + fraction * 1.5);
        center + point(px(radius * angle.cos()), px(radius * angle.sin()))
    };
    dot(window, center, 34. * scale, 0x414854);
    dot(window, center, 31. * scale, 0x242931);
    let origin = if bipolar { 0.5 } else { 0. };
    for (start, end, color) in [(0., 1., 0x565c66), (origin, fraction, tint)] {
        if start == end {
            continue;
        }
        let mut arc = PathBuilder::stroke(px(2.));
        arc.move_to(radial(start, 19.));
        for i in 1..=36 {
            arc.line_to(radial(start + (end - start) * i as f32 / 36., 19.));
        }
        if let Ok(path) = arc.build() {
            window.paint_path(path, rgb(color));
        }
    }
    let mut pointer = PathBuilder::stroke(px(2.));
    pointer.move_to(radial(fraction, 6.));
    pointer.line_to(radial(fraction, 14.));
    if let Ok(path) = pointer.build() {
        window.paint_path(path, rgb(tint));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tributary_sdk::mixer::FilterShape;
    #[test]
    fn fine_graph_motion_preserves_the_grab_offset_and_unmoved_axis() {
        let plot = Plot::new(
            Bounds::new(point(px(4.), px(10.)), size(px(660.), px(350.))),
            Viewport::default(),
        );
        let band = EqBand::new(FilterShape::Bell, 21.123, -1.257);
        let (hz, db) = plot.drag_values(&band, point(px(0.), px(-0.1)));
        assert_eq!(hz, band.frequency);
        assert!((0.0..0.02).contains(&(db - band.gain_db)));
        let (hz, db) = plot.drag_values(&band, point(px(0.1), px(0.)));
        assert_eq!(db, band.gain_db);
        assert!(hz > band.frequency && hz - band.frequency < 0.05);
    }

    #[test]
    fn zoomed_curve_nodes_hits_and_pointer_readback_use_the_same_axes() {
        let plot = Plot::new(
            Bounds::new(point(px(4.), px(10.)), size(px(600.), px(280.))),
            Viewport {
                low: 300.,
                high: 5500.,
                span_db: 8.,
            },
        );
        let bell = EqBand::new(FilterShape::Bell, 1200., -5.5);
        let eq = Equalizer {
            bands: vec![bell, EqBand::new(FilterShape::Bell, 9000., 0.)],
            ..Default::default()
        };
        let handle = plot.handle(&bell);
        assert_eq!(plot.values(handle), (1200., -5.5));
        assert_eq!(plot.hit(handle, &eq, 0), Some(0));
        assert_eq!(plot.hit(plot.handle(&eq.bands[1]), &eq, 1), None);
    }
}
