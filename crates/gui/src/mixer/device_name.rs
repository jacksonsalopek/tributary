//! Keep the picker width fixed while revealing long device names on hover.
use crate::palette;
use gpui::{
    App, Hsla, Pixels, SharedString, Window, div, linear_color_stop, linear_gradient, prelude::*,
    px, rgb,
};
use std::time::Instant;

#[derive(Default)]
struct Scroll {
    overflow: Pixels,
    hover: Option<Instant>,
}

// Hold the last characters fully in view before reversing. Returning the
// exact endpoint also removes the fade, independent of animation frame timing.
fn scroll_offset(overflow: Pixels, elapsed: f32) -> Pixels {
    const SPEED: f32 = 42.;
    const START_PAUSE: f32 = 0.6;
    const END_PAUSE: f32 = 2.;
    let travel = f32::from(overflow) / SPEED;
    let phase = elapsed % (START_PAUSE + 2. * travel + END_PAUSE) - START_PAUSE;
    if phase <= 0. {
        px(0.)
    } else if phase < travel {
        px(phase * SPEED)
    } else if phase <= travel + END_PAUSE {
        overflow
    } else {
        px((2. * travel + END_PAUSE - phase) * SPEED)
    }
}

#[derive(IntoElement)]
pub(super) struct DeviceName {
    name: SharedString,
    background: u32,
}

impl DeviceName {
    pub fn new(name: &str, background: u32) -> Self {
        Self {
            name: name.to_owned().into(),
            background,
        }
    }
}

impl RenderOnce for DeviceName {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window.use_keyed_state("name-scroll", cx, |_, _| Scroll::default());
        let Scroll { overflow, hover } = *scroll.read(cx);
        let mut offset = px(0.);
        if overflow > px(0.)
            && window.is_window_hovered()
            && let Some(start) = hover
        {
            offset = scroll_offset(overflow, start.elapsed().as_secs_f32());
            window.request_animation_frame();
        }
        let fade = |left: bool| {
            let gradient = |color| {
                let color = Hsla::from(rgb(color));
                linear_gradient(
                    if left { 270. } else { 90. },
                    linear_color_stop(color.opacity(0.), 0.),
                    linear_color_stop(color, 1.),
                )
            };
            let hidden = if left { offset } else { overflow - offset };
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(15.).min(hidden))
                .map(|d| if left { d.left_0() } else { d.right_0() })
                .bg(gradient(self.background))
                .group_hover("device-choice", |s| s.bg(gradient(palette().hover)))
        };
        let measure = scroll.clone();
        div()
            .flex()
            .min_w_0()
            .relative()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .relative()
                    .left(-offset)
                    .child(self.name),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when(offset > px(0.), |d| d.child(fade(true)))
                    .when(offset < overflow, |d| d.child(fade(false))),
            )
            .on_children_prepainted(move |bounds, _, cx| {
                let overflow = (bounds[0].size.width - bounds[1].size.width).max(px(0.));
                if overflow != measure.read(cx).overflow {
                    measure.update(cx, |s, cx| {
                        s.overflow = overflow;
                        cx.notify();
                    });
                }
            })
            .id("device-name")
            .on_hover(move |hovered, _, cx| {
                scroll.update(cx, |s, cx| {
                    s.hover = hovered.then(Instant::now);
                    cx.notify();
                });
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_holds_the_unfaded_end_before_returning() {
        let offset = |t| scroll_offset(px(84.), t);
        assert_eq!(offset(0.5), px(0.));
        assert!((offset(1.6) - px(42.)).abs() < px(0.01));
        for t in [2.61, 3.6, 4.59] {
            assert_eq!(offset(t), px(84.));
        }
        assert!((offset(5.6) - px(42.)).abs() < px(0.01));
        assert_eq!(offset(6.7), px(0.));
    }
}
