use super::*;
use gpui::{
    Bounds, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder,
    Window, canvas, fill, point, size,
};

pub(crate) struct BalanceDrag {
    target: Playback,
    initial: Option<f32>,
    pointer: gpui::Point<Pixels>,
    horizontal: Option<bool>,
    position: f32,
}

impl BalanceDrag {
    fn advance(&mut self, pointer: gpui::Point<Pixels>, fine: bool) -> bool {
        // The master dial can be right at the bottom edge of the display.
        // Pick an axis once so a horizontal drag can reach either extreme.
        let movement = pointer - self.pointer;
        if self.horizontal.is_none() && movement.magnitude() < 2. {
            return false;
        }
        let horizontal = *self
            .horizontal
            .get_or_insert(movement.x.abs() > movement.y.abs());
        let delta = f32::from(if horizontal { movement.x } else { -movement.y });
        self.pointer = pointer;
        let next = (self.position + delta / if fine { 1000. } else { 100. }).clamp(-1., 1.);
        if next == self.position {
            return false;
        }
        self.position = next;
        true
    }
}

fn label(position: Option<f32>) -> String {
    match position {
        None => "Mix".into(),
        Some(p) if p.abs() < 0.005 => "C".into(),
        Some(p) => format!("{:.0}{}", p.abs() * 100., if p < 0. { "L" } else { "R" }),
    }
}

fn parse(text: &str) -> Option<f32> {
    let text = text.trim().to_ascii_uppercase();
    if matches!(text.as_str(), "C" | "CENTER") {
        return Some(0.);
    }
    let value = match text.strip_suffix('L').or_else(|| text.strip_suffix('R')) {
        Some(n) => n.trim().parse::<f32>().ok()?.abs() * if text.ends_with('L') { -1. } else { 1. },
        None => text.parse::<f32>().ok()?,
    };
    (-100.0..=100.0).contains(&value).then_some(value / 100.)
}

// A bipolar arc with a center tick and a single position marker.
fn paint(bounds: Bounds<Pixels>, value: Option<f32>, window: &mut Window) {
    let center = bounds.center() + point(px(0.), px(1.));
    let at = |p: f32, radius: f32| {
        let angle = p * std::f32::consts::PI * 0.75;
        center + point(px(radius * angle.sin()), px(-radius * angle.cos()))
    };
    let p = palette();
    let marker = value.unwrap_or_default();
    let track = gpui::Hsla::from(rgb(p.muted)).opacity(0.55);
    for (start, end, ink) in [(-1., 1., track), (0., marker, rgb(p.accent).into())] {
        if start == end {
            continue;
        }
        let mut arc = PathBuilder::stroke(px(2.));
        arc.move_to(at(start, 10.));
        for i in 1..=32 {
            arc.line_to(at(start + (end - start) * i as f32 / 32., 10.));
        }
        if let Ok(path) = arc.build() {
            window.paint_path(path, ink);
        }
    }
    window.paint_quad(fill(
        Bounds::centered_at(at(0., 10.), size(px(1.), px(5.))),
        rgb(p.muted),
    ));
    if let Some(value) = value {
        let mut hand = PathBuilder::stroke(px(2.));
        hand.move_to(at(value, 3.));
        hand.line_to(at(value, 10.));
        if let Ok(path) = hand.build() {
            window.paint_path(path, rgb(p.accent_text));
        }
        window.paint_quad(
            fill(
                Bounds::centered_at(at(value, 10.), size(px(4.), px(4.))),
                rgb(p.accent_text),
            )
            .corner_radii(px(2.)),
        );
    }
}

impl View {
    pub(super) fn balance_control(
        &self,
        key: &str,
        observed: Option<f32>,
        target: fn(String) -> Playback,
        cx: &Context<Self>,
    ) -> Div {
        let control = target(key.to_owned());
        let position = self
            .balance_drag
            .as_ref()
            .filter(|drag| drag.target == control)
            .map(|drag| drag.position)
            .or(observed);
        let edit = control.clone();
        let dial = div()
            .id("balance-dial")
            .size(px(28.))
            .cursor(CursorStyle::ResizeUpDown)
            .when(self.show_workspace_hints(), |dial| {
                dial.tooltip(controls::tooltip(
                    "Stereo balance",
                    Some("Drag horizontally or vertically. Hold Ctrl for fine control. Double-click to center."),
                ))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        v.mixer_command(Command::Balance(control.clone(), 0.));
                    } else {
                        v.balance_drag = Some(BalanceDrag {
                            target: control.clone(),
                            initial: position,
                            pointer: e.position,
                            horizontal: None,
                            position: position.unwrap_or_default(),
                        });
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| paint(bounds, position, window),
                )
                .size_full(),
            );
        let entry = controls::action("edit-balance", cx, move |v, window, cx| {
            let target = edit.clone();
            let text = position
                .map(|p| format!("{:.2}", p * 100.))
                .unwrap_or_default();
            v.text_dialog(
                "Stereo balance (100L to 100R)",
                &text,
                move |v, text| {
                    if let Some(next) = parse(&text) {
                        return v.mixer_command(Command::Balance(target.clone(), next));
                    }
                    v.notice("Enter 100L through 100R, or C for center.", None);
                    false
                },
                window,
                cx,
            );
        })
        .text_xs()
        .text_center()
        .py_1()
        .w(px(35.))
        .rounded_sm()
        .hover(|s| s.bg(rgb(palette().hover)))
        .when(self.show_workspace_hints(), |d| {
            d.tooltip(controls::hint("Enter stereo balance"))
        })
        .child(label(position));
        row().flex_shrink_0().gap_0().child(dial).child(entry)
    }

    pub(crate) fn cancel_balance(&mut self) -> bool {
        let Some(drag) = self.balance_drag.take() else {
            return false;
        };
        if let Some(initial) = drag.initial
            && initial != drag.position
        {
            self.mixer_command(Command::Balance(drag.target, initial));
        }
        true
    }

    fn adjust_balance(&mut self, pointer: gpui::Point<Pixels>, fine: bool) {
        if let Some(drag) = &mut self.balance_drag
            && drag.advance(pointer, fine)
        {
            let command = Command::Balance(drag.target.clone(), drag.position);
            self.mixer_command(command);
        }
    }

    // Capture release even when a short click ends before the next frame,
    // and when a drag crosses the edge of a deferred channel menu.
    pub(crate) fn balance_events(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moving = view.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                        let _ = moving.update(cx, |v, cx| {
                            if v.balance_drag.is_some() {
                                v.adjust_balance(e.position, e.modifiers.control);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        let _ = view.update(cx, |v, cx| {
                            if v.balance_drag.is_some() {
                                v.adjust_balance(e.position, e.modifiers.control);
                                v.balance_drag = None;
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_locks_to_the_first_axis_and_clamps_at_both_stops() {
        let mut drag = BalanceDrag {
            target: Playback::Output("sink".into()),
            initial: Some(0.),
            pointer: point(px(350.), px(700.)),
            horizontal: None,
            position: 0.,
        };
        assert!(!drag.advance(point(px(350.), px(699.)), false));
        assert!(drag.advance(point(px(240.), px(700.)), false));
        assert_eq!(drag.position, -1.);
        assert!(drag.advance(point(px(250.), px(650.)), true));
        assert_eq!(drag.position, -0.99);
        assert!(drag.advance(point(px(500.), px(650.)), false));
        assert_eq!(drag.position, 1.);
    }

    #[test]
    fn balance_entry_and_labels_share_the_native_range() {
        for (label_text, value) in [("100L", -1.), ("C", 0.), ("25R", 0.25), ("100R", 1.)] {
            assert_eq!(parse(label_text), Some(value));
            assert_eq!(label(Some(value)), label_text);
        }
        assert_eq!(parse(" -25 "), Some(-0.25));
        assert_eq!(parse("20.5l"), Some(-0.205));
        assert_eq!(parse("101R"), None);
        assert_eq!(parse("NaN"), None);
    }
}
