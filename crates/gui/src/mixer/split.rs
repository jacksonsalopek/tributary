//! Preferred fader sizes are independent for the two console orientations.
use super::*;
use crate::layout;
use gpui::{
    Along, Axis, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Point, Size, Stateful,
    Window,
};

type Sizes = Size<Option<Pixels>>;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Limits {
    pub axis: Axis,
    pub min: Pixels,
    pub max: Pixels,
}

impl Limits {
    fn fit(self, size: Pixels) -> Pixels {
        size.round().clamp(self.min, self.max)
    }

    fn key(self, key: &str, size: Pixels) -> Option<Pixels> {
        // The EQ is the leading pane. Moving the divider towards the
        // origin makes the fader bank larger.
        Some(self.fit(match (self.axis, key) {
            (Axis::Horizontal, "left") | (Axis::Vertical, "up") => size + px(16.),
            (Axis::Horizontal, "right") | (Axis::Vertical, "down") => size - px(16.),
            (_, "home") => self.max,
            (_, "end") => self.min,
            _ => return None,
        }))
    }
}

struct Drag {
    limits: Limits,
    offset: Pixels,
    initial: Pixels,
    size: Pixels,
}

impl Drag {
    fn update(&mut self, pointer: Point<Pixels>) {
        self.size = self
            .limits
            .fit(self.offset - pointer.along(self.limits.axis));
    }
}

pub(crate) struct MixerSplit {
    saved: Sizes,
    changes: async_channel::Sender<Sizes>,
    drag: Option<Drag>,
}

impl MixerSplit {
    pub(crate) fn new(cx: &Context<View>) -> Self {
        let (saved, changes) = layout::preferences("mixer-layout.json", cx);
        Self {
            saved,
            changes,
            drag: None,
        }
    }

    pub(crate) fn resizing(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn cancel(&mut self) -> bool {
        self.drag.take().is_some()
    }

    pub(super) fn fit(&self, limits: Limits, default: Pixels) -> Pixels {
        if let Some(drag) = &self.drag
            && drag.limits == limits
        {
            return drag.size;
        }
        limits.fit(self.saved.along(limits.axis).unwrap_or(default))
    }

    pub(super) fn reconcile(&mut self, current: Option<Limits>) {
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| Some(drag.limits) != current)
        {
            self.cancel();
        }
    }

    fn save(&mut self, axis: Axis, size: Option<Pixels>) {
        self.saved = self.saved.apply_along(axis, |_| size);
        let _ = self.changes.try_send(self.saved);
    }
}

impl View {
    pub(super) fn mixer_divider(
        &self,
        limits: Limits,
        position: Pixels,
        size: Pixels,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let axis = limits.axis;
        layout::divider(
            "mixer-divider",
            axis,
            position,
            self.pane.mix().mixer_split.resizing(),
        )
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                if e.click_count == 2 {
                    v.pane.mix_mut().mixer_split.save(axis, None);
                } else {
                    v.pane.mix_mut().mixer_split.drag = Some(Drag {
                        limits,
                        offset: e.position.along(axis) + size,
                        initial: size,
                        size,
                    });
                }
                cx.notify();
            }),
        )
        .on_key_down(cx.listener(move |v, e: &gpui::KeyDownEvent, _, cx| {
            if !v.pane.mix().mixer_split.resizing()
                && let Some(next) = limits.key(&e.keystroke.key, size)
            {
                v.pane.mix_mut().mixer_split.save(axis, Some(next));
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .when(self.show_workspace_hints(), |d| {
            d.tooltip(controls::tooltip(
                "Resize EQ and faders",
                Some("Drag or use the arrow keys. Double-click to reset."),
            ))
        })
    }

    // Capture across both panes, including the floating band editor.
    pub(crate) fn mixer_resize_overlay(&self, cx: &Context<Self>) -> Option<Div> {
        let drag = self.pane.mix().mixer_split.drag.as_ref()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .cursor(layout::cursor(drag.limits.axis))
                .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                    if let Some(drag) = &mut v.pane.mix_mut().mixer_split.drag {
                        if e.pressed_button == Some(MouseButton::Left) {
                            drag.update(e.position);
                        } else {
                            v.pane.mix_mut().mixer_split.cancel();
                        }
                        cx.notify();
                        cx.stop_propagation();
                    }
                })),
        )
    }

    pub(crate) fn release_mixer_split(
        &mut self,
        e: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut drag) = self.pane.mix_mut().mixer_split.drag.take() {
            drag.update(e.position);
            if drag.size != drag.initial {
                self.pane
                    .mix_mut()
                    .mixer_split
                    .save(drag.limits.axis, Some(drag.size));
            }
            cx.stop_propagation();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(axis: Axis) -> Limits {
        Limits {
            axis,
            min: px(160.),
            max: px(310.),
        }
    }

    #[test]
    fn divider_keys_follow_the_orientation_and_stop_at_the_edges() {
        let side = limits(Axis::Horizontal);
        let stack = limits(Axis::Vertical);
        assert_eq!(side.key("left", px(212.)), Some(px(228.)));
        assert_eq!(side.key("right", px(165.)), Some(side.min));
        assert_eq!(side.key("up", px(212.)), None);
        assert_eq!(stack.key("up", px(305.)), Some(stack.max));
        assert_eq!(stack.key("down", px(212.)), Some(px(196.)));
        assert_eq!(stack.key("right", px(212.)), None);
    }

    #[test]
    fn resizing_and_switching_layouts_preserve_each_preferred_size() {
        let mut split = MixerSplit {
            saved: Sizes::default(),
            changes: async_channel::unbounded().0,
            drag: None,
        };
        let side = limits(Axis::Horizontal);
        let stack = limits(Axis::Vertical);
        let default = px(200.);
        split.save(side.axis, Some(px(220.)));
        split.save(stack.axis, Some(px(280.)));
        let small = Limits {
            max: px(240.),
            ..stack
        };
        assert_eq!(split.fit(small, default), small.max);
        assert_eq!(split.fit(stack, default), px(280.));

        let mut drag = Drag {
            limits: side,
            offset: px(720.),
            initial: px(220.),
            size: px(220.),
        };
        drag.update(gpui::point(px(480.), px(90.)));
        split.drag = Some(drag);
        assert_eq!(split.fit(side, default), px(240.));
        split.reconcile(Some(stack));
        assert!(!split.resizing());
        assert_eq!(split.fit(side, default), px(220.));
        split.save(stack.axis, None);
        assert_eq!(split.fit(stack, default), default);
        assert_eq!(split.fit(side, default), px(220.));
    }
}
