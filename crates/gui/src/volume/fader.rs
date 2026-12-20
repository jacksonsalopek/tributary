//! Application faders and their shared scale use the same gain transform as
//! the pointer. A handle's center marks its gain, even at either endpoint.
use super::{MAX_GAIN, Scale, Track, desktop_gain, desktop_percent};
use crate::palette;
use gpui::{
    App, Bounds, Div, FontFeatures, FontWeight, Hsla, Pixels, Point, TextAlign, Window, canvas,
    div, fill, point, prelude::*, px, rgb, size,
};
use std::sync::LazyLock;

const HANDLE_HEIGHT: f32 = 24.;
// Preserve the original grab area and endpoint insets around the smaller handle.
pub(super) const HIT_HEIGHT: f32 = HANDLE_HEIGHT + 4.;
const RAIL: f32 = 4.;
static TABULAR: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(vec![("tnum".into(), 1)].into()));

fn snap(value: Pixels, scale: f32) -> Pixels {
    (value * scale).round() / scale
}

// The ruler, idle strips and interactive faders all use the full control bounds.
pub(super) fn track(bounds: Bounds<Pixels>) -> Track {
    Track::from_bounds(bounds.inset(px(5.)), true, Scale::Desktop)
}

fn label(
    text: String,
    anchor: Point<Pixels>,
    ink: u32,
    align: TextAlign,
    window: &mut Window,
    cx: &mut App,
) {
    let mut run = window.text_style().to_run(text.len());
    run.color = rgb(ink).into();
    run.font.features = TABULAR.clone();
    let font_size = if align == TextAlign::Center {
        run.font.weight = FontWeight::MEDIUM;
        px(12.5)
    } else {
        px(11.)
    };
    let line = window
        .text_system()
        .shape_line(text.into(), font_size, &[run], None);
    let offset = match align {
        TextAlign::Left => px(0.),
        TextAlign::Center => line.width / 2.,
        TextAlign::Right => line.width,
    };
    let _ = line.paint(anchor - point(offset, px(8.)), px(16.), window, cx);
}

pub(crate) fn scale(on_right: bool) -> Div {
    div().size_full().px(px(2.)).child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let track = track(bounds);
                let (x, align) = if on_right {
                    (bounds.left(), TextAlign::Left)
                } else {
                    (bounds.right(), TextAlign::Right)
                };
                for percent in [
                    desktop_percent(MAX_GAIN),
                    140.,
                    120.,
                    100.,
                    75.,
                    50.,
                    25.,
                    0.,
                ] {
                    if (percent == 120. || percent == 140.) && track.length < px(154.) {
                        continue;
                    }
                    label(
                        format!("{percent:.0}%"),
                        point(
                            x,
                            snap(
                                -track.axis(Scale::Desktop.gain(percent)),
                                window.scale_factor(),
                            ),
                        ),
                        if percent == 100. {
                            palette().text
                        } else {
                            palette().muted
                        },
                        align,
                        window,
                        cx,
                    );
                }
            },
        )
        .size_full(),
    )
}

pub(super) fn paint(
    bounds: Bounds<Pixels>,
    track: Track,
    gain: Option<f32>,
    muted: bool,
    highlight: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let p = palette();
    let colors = p.gain_colors(gain.is_some(), muted);
    let scale = window.scale_factor();
    let radius = px(RAIL / 2.);
    let left = snap(bounds.center().x - radius, scale);
    let center = left + radius;
    let y_at = |value| snap(-track.axis(value), scale);
    let handle = gain.map(|value| (value, y_at(value.min(MAX_GAIN))));
    let axis = |y| point(center, y);
    let rail = Bounds::from_corners(
        point(left, y_at(MAX_GAIN) - radius),
        point(left + px(RAIL), y_at(0.) + radius),
    );
    let subdued = gain.is_none();
    let ink = |color: u32, amount: f32| {
        Hsla::from(rgb(color)).opacity(if subdued { amount * 0.5 } else { amount })
    };

    // The desktop percentage scale changes slope at 100%. Match the tick
    // positions to the ruler on both sides of that point.
    let (low_steps, high_steps) = if track.length >= px(260.) {
        (20, 6)
    } else {
        (8, 3)
    };
    let tick_height = snap(px(1.), scale);
    for n in 0..=low_steps + high_steps {
        let unity = n == low_steps;
        let (gain, major) = if n <= low_steps {
            (
                desktop_gain(100. * n as f32 / low_steps as f32),
                n % (low_steps / 4) == 0,
            )
        } else {
            let step = n - low_steps;
            (
                if step == high_steps {
                    MAX_GAIN
                } else {
                    desktop_gain(100. + 60. * step as f32 / high_steps as f32)
                },
                step % (high_steps / 3) == 0,
            )
        };
        let y = y_at(gain);
        if unity && handle.is_some_and(|(_, pos)| (pos - y).abs() <= px(HIT_HEIGHT / 2.)) {
            continue;
        }
        let (w, opacity) = if unity {
            (px(14.), 1.)
        } else if major {
            (px(9.), 0.65)
        } else {
            (px(4.), 0.25)
        };
        let color = ink(colors.detail, opacity);
        for x in [center - px(12.) - w, center + px(12.)] {
            window.paint_quad(fill(Bounds::new(point(x, y), size(w, tick_height)), color));
        }
    }
    window.paint_quad(fill(rail, ink(colors.rail, 0.76)).corner_radii(radius));
    let Some((gain, y)) = handle else {
        return;
    };
    let level = Bounds::from_corners(point(rail.left(), y), rail.bottom_right());
    window.paint_quad(fill(level, ink(colors.fill, 0.68)).corner_radii(radius));

    // Keep the readout centered on the selected tick, including at the stops.
    let cap = Bounds::centered_at(axis(y), size(px(54.), px(HANDLE_HEIGHT)));
    let (surface, text) = if muted {
        (if highlight { p.hover } else { p.control }, p.text)
    } else {
        (
            if highlight { p.accent_hover } else { p.accent },
            p.on_accent,
        )
    };
    let edge = if muted { p.border } else { p.panel };
    window.paint_quad(fill(cap.dilate(px(1.)), rgb(edge)).corner_radii(px(6.)));
    window.paint_quad(fill(cap, rgb(surface)).corner_radii(px(5.)));
    label(
        format!("{:.0}%", desktop_percent(gain)),
        axis(y),
        text,
        TextAlign::Center,
        window,
        cx,
    );
}

pub(crate) fn idle(status: &'static str) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .relative()
        .child(
            canvas(
                |_, _, _| {},
                |bounds, _, window, cx| {
                    paint(bounds, track(bounds), None, false, false, window, cx)
                },
            )
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    crate::subdued(status)
                        .text_xs()
                        .px_2()
                        .py_1()
                        .bg(rgb(palette().panel)),
                ),
        )
}
