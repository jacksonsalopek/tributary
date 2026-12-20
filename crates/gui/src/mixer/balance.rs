use super::*;
use crate::dial::{Dial, DragPointer};
#[cfg(test)]
use gpui::point;
use gpui::{MouseButton, MouseMoveEvent, MouseUpEvent, Window, canvas};

pub(crate) struct BalanceDrag {
    target: Playback,
    initial: Option<f32>,
    pointer: DragPointer,
    horizontal: Option<bool>,
    position: f32,
}

impl BalanceDrag {
    pub(crate) fn available(&self, state: &crate::service::State) -> bool {
        self.target.has_balance(state)
    }

    fn advance(&mut self, pointer: gpui::Point<Pixels>, fine: bool) -> bool {
        // The master dial can be right at the bottom edge of the display.
        // Pick an axis once so a horizontal drag can reach either extreme.
        let movement = self.pointer.delta(pointer);
        if self.horizontal.is_none() && movement.magnitude() < 2. {
            return false;
        }
        let horizontal = *self
            .horizontal
            .get_or_insert(movement.x.abs() > movement.y.abs());
        let movement = self.pointer.step(pointer, fine);
        let delta = f32::from(if horizontal { movement.x } else { -movement.y });
        let next = (self.position + delta / 100.).clamp(-1., 1.);
        if next == self.position {
            return false;
        }
        self.position = next;
        true
    }
}

pub(crate) fn label(position: Option<f32>) -> String {
    match position {
        None => "Mix".into(),
        Some(p) if p.abs() < 0.005 => "C".into(),
        Some(p) => format!("{:.0}{}", p.abs() * 100., if p < 0. { "L" } else { "R" }),
    }
}

pub(crate) fn parse(text: &str) -> Option<f32> {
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

pub(crate) trait BalanceControl: PlaybackControls {
    fn balance_drag(&self) -> Option<&BalanceDrag>;
    fn balance_drag_mut(&mut self) -> &mut Option<BalanceDrag>;
    fn edit_balance(
        &mut self,
        target: Playback,
        position: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    fn balance_control(
        &self,
        key: &str,
        observed: Option<f32>,
        target: fn(String) -> Playback,
        cx: &Context<Self>,
    ) -> Div {
        let control = target(key.to_owned());
        let position = self
            .balance_drag()
            .filter(|drag| drag.target == control)
            .map(|drag| drag.position)
            .or(observed);
        let edit = control.clone();
        let dial = Dial::Balance(position).element("balance-dial", 28., true, cx, move |v, pointer, reset, cx| {
            if reset {
                v.mixer_command(Command::Balance(control.clone(), 0.));
            } else {
                *v.balance_drag_mut() = Some(BalanceDrag {
                    target: control.clone(), initial: position, pointer: DragPointer::new(pointer),
                    horizontal: None, position: position.unwrap_or_default(),
                });
            }
            cx.stop_propagation();
        }).when(self.control_hints(), |dial| dial.tooltip(controls::tooltip("Stereo balance",
            Some("Drag horizontally or vertically. Hold Ctrl for fine control. Double-click to center."))));
        let entry = controls::action("edit-balance", cx, move |v, window, cx| {
            v.edit_balance(edit.clone(), position, window, cx);
        })
        .text_xs()
        .text_center()
        .py_1()
        .w(px(35.))
        .rounded_sm()
        .hover(|s| s.bg(rgb(palette().hover)))
        .when(self.control_hints(), |d| {
            d.tooltip(controls::hint("Enter stereo balance"))
        })
        .child(label(position));
        row().flex_shrink_0().gap_0().child(dial).child(entry)
    }

    fn cancel_balance(&mut self) -> bool {
        let Some(drag) = self.balance_drag_mut().take() else {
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
        if let Some(drag) = self.balance_drag_mut()
            && drag.advance(pointer, fine)
        {
            let command = Command::Balance(drag.target.clone(), drag.position);
            self.mixer_command(command);
        }
    }

    // Capture release even when a short click ends before the next frame,
    // and when a drag crosses the edge of a deferred channel menu.
    fn balance_events(&self, cx: &Context<Self>) -> impl IntoElement + use<Self> {
        let view = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moving = view.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                        let _ = moving.update(cx, |v, cx| {
                            if v.balance_drag().is_some() {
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
                            if v.balance_drag().is_some() {
                                v.adjust_balance(e.position, e.modifiers.control);
                                *v.balance_drag_mut() = None;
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

impl BalanceControl for View {
    fn balance_drag(&self) -> Option<&BalanceDrag> {
        self.balance_drag.as_ref()
    }
    fn balance_drag_mut(&mut self) -> &mut Option<BalanceDrag> {
        &mut self.balance_drag
    }
    fn edit_balance(
        &mut self,
        target: Playback,
        position: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = position
            .map(|p| format!("{:.2}", p * 100.))
            .unwrap_or_default();
        self.text_dialog(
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
            pointer: DragPointer::new(point(px(350.), px(700.))),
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
