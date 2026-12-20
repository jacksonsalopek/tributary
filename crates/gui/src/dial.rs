//! Shared 270° dial. The caller owns units, parameter scaling and reset values.
use crate::palette;
use gpui::{
    Bounds, Context, Div, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point, Stateful,
    Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};

// Track travel in tenths of a pixel. A modifier change affects only the
// next delta, including when Ctrl is released before the mouse button.
pub(crate) struct DragPointer {
    previous: Point<Pixels>,
    travel: Point<Pixels>,
}

impl DragPointer {
    pub(crate) fn new(pressed: Point<Pixels>) -> Self {
        Self {
            previous: pressed,
            travel: Point::default(),
        }
    }

    pub(crate) fn delta(&self, position: Point<Pixels>) -> Point<Pixels> {
        position - self.previous
    }

    fn scaled_step(&mut self, position: Point<Pixels>, fine: bool) -> Point<Pixels> {
        let delta = self.delta(position);
        self.previous = position;
        delta * if fine { 1. } else { 10. }
    }

    pub(crate) fn step(&mut self, position: Point<Pixels>, fine: bool) -> Point<Pixels> {
        self.scaled_step(position, fine) / 10.
    }

    pub(crate) fn advance(&mut self, position: Point<Pixels>, fine: bool) -> Point<Pixels> {
        let step = self.scaled_step(position, fine);
        self.travel += step;
        self.travel / 10.
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Dial {
    Balance(Option<f32>),
    Band {
        fraction: f32,
        tint: u32,
        bipolar: bool,
    },
}

impl Dial {
    pub(crate) fn element<V: 'static>(
        self,
        id: impl Into<gpui::ElementId>,
        diameter: f32,
        resettable: bool,
        cx: &Context<V>,
        press: impl Fn(&mut V, Point<Pixels>, bool, &mut Context<V>) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .size(px(diameter))
            .flex_shrink_0()
            .cursor(gpui::CursorStyle::ResizeUpDown)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                    press(v, e.position, resettable && e.click_count == 2, cx);
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| self.paint(bounds, window),
                )
                .size_full(),
            )
    }

    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window) {
        let colors = palette();
        let flat = matches!(self, Self::Balance(_));
        let center = bounds.center() + point(px(0.), px(if flat { 1. } else { 0. }));
        let scale = f32::from(bounds.size.width) / if flat { 28. } else { 42. };
        let (value, origin, tint, track, marker) = match self {
            Self::Balance(position) => (
                position.map(|v| (v + 1.) * 0.5),
                0.5,
                colors.accent,
                gpui::Hsla::from(rgb(colors.muted)).opacity(0.55),
                colors.accent_text,
            ),
            Self::Band {
                fraction,
                tint,
                bipolar,
            } => {
                for (diameter, color) in [(34., 0x414854), (31., 0x242931)] {
                    let side = px(diameter * scale);
                    window.paint_quad(
                        fill(Bounds::centered_at(center, size(side, side)), rgb(color))
                            .corner_radii(side / 2.),
                    );
                }
                (
                    Some(fraction),
                    if bipolar { 0.5 } else { 0. },
                    tint,
                    rgb(0x565c66).into(),
                    tint,
                )
            }
        };
        let at = |fraction: f32, radius: f32| {
            let radius = radius * scale;
            let angle = std::f32::consts::PI * (0.75 + fraction * 1.5);
            center + point(px(radius * angle.cos()), px(radius * angle.sin()))
        };
        let radius = if flat { 10. } else { 19. };
        let steps = if flat { 32 } else { 36 };
        for (start, end, ink) in [
            (0., 1., track),
            (origin, value.unwrap_or(origin), rgb(tint).into()),
        ] {
            if start == end {
                continue;
            }
            let mut arc = PathBuilder::stroke(px(2.));
            arc.move_to(at(start, radius));
            for i in 1..=steps {
                arc.line_to(at(start + (end - start) * i as f32 / steps as f32, radius));
            }
            if let Ok(path) = arc.build() {
                window.paint_path(path, ink);
            }
        }
        if flat {
            window.paint_quad(fill(
                Bounds::centered_at(at(0.5, radius), size(px(1.), px(5.))),
                rgb(colors.muted),
            ));
        }
        if let Some(value) = value {
            let (from, to) = if flat { (3., 10.) } else { (6., 14.) };
            let mut hand = PathBuilder::stroke(px(2.));
            hand.move_to(at(value, from));
            hand.line_to(at(value, to));
            if let Ok(path) = hand.build() {
                window.paint_path(path, rgb(marker));
            }
            if flat {
                window.paint_quad(
                    fill(
                        Bounds::centered_at(at(value, radius), size(px(4.), px(4.))),
                        rgb(marker),
                    )
                    .corner_radii(px(2.)),
                );
            }
        }
    }
}
