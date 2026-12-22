//! The mixer scrolls in channel units so wheel steps, the thumb and
//! keyboard navigation agree even when only a single fader fits.
use super::{console::STRIP, *};
use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, Window};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) const BAR: f32 = 24.;
const BUTTON: f32 = 28.;
const EASE: Duration = Duration::from_millis(110);

struct Motion {
    from: f32,
    start: Instant,
}

struct Drag {
    start: Pixels,
    initial: f32,
    travel: Pixels,
}

#[derive(Default)]
pub(crate) struct ConsoleScroll {
    position: f32,
    target: f32,
    page: f32,
    limit: f32,
    reveal: Option<usize>,
    anchor: Option<(usize, String)>,
    drag: Option<Drag>,
    motion: Option<Motion>,
    settle: Option<gpui::Task<()>>,
}

fn wheel_delta(delta: ScrollDelta) -> f32 {
    // GPUI on Linux reports three lines per detent, including fractional
    // lines from high-resolution wheels. A trackpad already reports pixels.
    let d = delta.pixel_delta(px(STRIP / 3.));
    let primary = if d.x.abs() > d.y.abs() { d.x } else { d.y };
    -primary / px(STRIP)
}

impl ConsoleScroll {
    pub(super) fn reveal(&mut self, index: usize) {
        self.reveal = Some(index);
    }

    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn cancel(&mut self) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        self.jump(drag.initial.round());
        true
    }

    fn jump(&mut self, position: f32) {
        self.motion = None;
        self.settle = None;
        self.position = position.clamp(0., self.limit);
        self.target = self.position;
    }

    fn slide(&mut self, target: f32) {
        self.settle = None;
        self.target = target.round().clamp(0., self.limit);
        self.motion = (self.target != self.position).then(|| Motion {
            from: self.position,
            start: Instant::now(),
        });
    }

    pub(super) fn layout(&mut self, channels: &[running::Channel<'_>], visible: usize) -> Pixels {
        let limit = channels.len().saturating_sub(visible) as f32;
        if self.limit != limit || self.page != visible as f32 {
            self.limit = limit;
            self.page = visible as f32;
            self.drag = None;
            self.jump(self.target.round());
        }
        // Keep the leading app in place when an earlier app opens or closes.
        // At the start, always show the first app in the current list.
        if let Some((index, id)) = &self.anchor
            && self.position == *index as f32
            && self.motion.is_none()
            && !self.dragging()
            && channels
                .get(*index)
                .is_none_or(|channel| channel.id() != *id)
            && let Some(new_index) = channels.iter().position(|channel| channel.id() == *id)
        {
            self.jump(new_index as f32);
        }
        if let Some(index) = self.reveal.take() {
            let end = index as f32;
            self.jump(self.position.clamp(end + 1. - self.page, end));
        }
        if let Some(motion) = &self.motion {
            let t = (motion.start.elapsed().as_secs_f32() / EASE.as_secs_f32()).min(1.);
            self.position = self.target + (motion.from - self.target) * (1. - t).powi(3);
            if t >= 1. {
                self.motion = None;
            }
        }
        let first = self.position as usize;
        self.anchor =
            (first > 0 && self.position == self.target).then(|| (first, channels[first].id()));
        px(STRIP * self.position).round()
    }

    fn key(&mut self, key: &str) -> bool {
        if self.dragging() {
            return false;
        }
        match key {
            "left" => self.slide(self.target - 1.),
            "right" => self.slide(self.target + 1.),
            "pageup" => self.slide(self.target - self.page),
            "pagedown" => self.slide(self.target + self.page),
            "home" => self.jump(0.),
            "end" => self.jump(self.limit),
            _ => return false,
        }
        true
    }

    fn move_thumb(&mut self, x: Pixels) {
        if let Some(drag) = &self.drag {
            self.jump(drag.initial + (x - drag.start) / drag.travel * self.limit);
        }
    }
}

impl View {
    pub(super) fn scroll_channels(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.volume_drag.is_some() || self.pane.dragging() {
            cx.stop_propagation();
            return;
        }
        if self.popup.is_some() {
            self.close_menu(window);
        }
        let scroll = &mut self.pane.mix_mut().console_scroll;
        let delta = wheel_delta(event.delta);
        let next = (scroll.target + delta).clamp(0., scroll.limit);
        if next == scroll.target {
            // Let a short window scroll vertically once the bank reaches its end.
            return;
        }
        if !event.delta.precise() && delta.fract() == 0. {
            scroll.slide(next);
        } else {
            // Follow the fingers directly. Align once at the end of a gesture,
            // never round away a succession of small deltas.
            scroll.jump(next);
            scroll.settle = Some(cx.spawn(async move |view, cx| {
                gpui::Timer::after(Duration::from_millis(150)).await;
                let _ = view.update(cx, |view, cx| {
                    let scroll = &mut view.pane.mix_mut().console_scroll;
                    scroll.slide(scroll.position);
                    cx.notify();
                });
            }));
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn channel_step(&self, forward: bool, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let scroll = &self.pane.mix().console_scroll;
        let (id, icon, label, enabled) = if forward {
            (
                "next-apps",
                icons::CHEVRON_RIGHT,
                "Next channel",
                scroll.target < scroll.limit,
            )
        } else {
            (
                "previous-apps",
                icons::CHEVRON_LEFT,
                "Previous channel",
                scroll.target > 0.,
            )
        };
        let button = if enabled {
            icon_button(
                id,
                icon,
                label,
                self.show_workspace_hints(),
                cx,
                move |v, _, _| {
                    let scroll = &mut v.pane.mix_mut().console_scroll;
                    scroll.slide(scroll.target + if forward { 1. } else { -1. });
                },
            )
        } else {
            row()
                .id(id)
                .justify_center()
                .opacity(0.35)
                .child(glyph(icon))
        };
        button.w(px(BUTTON)).h(px(BAR)).flex_shrink_0()
    }

    pub(super) fn channel_scrollbar(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let scroll = &self.pane.mix().console_scroll;
        // Leave room for the keyboard focus border on both sides.
        let track = width - px(2. * BUTTON + 2.);
        let length = (track * (scroll.page / (scroll.limit + scroll.page)))
            .max(px(24.).min(track * 0.5))
            .round();
        let travel = track - length;
        let left = (travel * (scroll.position / scroll.limit)).round();
        let active = scroll.dragging();
        let scroll_motion = scroll.motion.is_some();
        let start = Rc::new(Cell::new(px(0.)));
        let measured = start.clone();
        let rail = div()
            .on_children_prepainted(move |bounds, window, _| {
                measured.set(bounds[0].left());
                if scroll_motion {
                    window.request_animation_frame();
                }
            })
            .id("channel-scrollbar")
            .tab_index(0)
            .group("channel-scrollbar")
            .flex()
            .flex_col()
            .justify_center()
            .h_full()
            .flex_1()
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded_md()
            .focus(|s| s.border_color(rgb(palette().accent)))
            .on_key_down(cx.listener(|v, event: &gpui::KeyDownEvent, _, cx| {
                if v.pane.mix_mut().console_scroll.key(&event.keystroke.key) {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, event: &MouseDownEvent, _, cx| {
                    let x = event.position.x - start.get();
                    let scroll = &mut v.pane.mix_mut().console_scroll;
                    if x < left {
                        scroll.slide(scroll.target - scroll.page);
                    } else if x > left + length {
                        scroll.slide(scroll.target + scroll.page);
                    } else {
                        scroll.jump(scroll.position);
                        scroll.drag = Some(Drag {
                            start: event.position.x,
                            initial: scroll.position,
                            travel,
                        });
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(rgb(palette().border))
                    .child(
                        div()
                            .relative()
                            .left(left)
                            .w(length)
                            .h_full()
                            .rounded_full()
                            .bg(rgb(if active {
                                palette().accent
                            } else {
                                palette().muted
                            }))
                            .group_hover("channel-scrollbar", |s| s.bg(rgb(palette().accent))),
                    ),
            );
        row()
            .gap_0()
            .w(width)
            .h(px(BAR))
            .flex_shrink_0()
            .child(self.channel_step(false, cx))
            .child(rail)
            .child(self.channel_step(true, cx))
    }

    pub(crate) fn move_channel_scroll(
        &mut self,
        e: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scroll = &mut self.pane.mix_mut().console_scroll;
        if scroll.dragging() {
            if e.pressed_button == Some(MouseButton::Left) {
                scroll.move_thumb(e.position.x);
            } else {
                scroll.cancel();
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(crate) fn release_channel_scroll(
        &mut self,
        e: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scroll = &mut self.pane.mix_mut().console_scroll;
        if scroll.dragging() {
            scroll.move_thumb(e.position.x);
            scroll.drag = None;
            scroll.slide(scroll.position);
            cx.stop_propagation();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;
    use running::Channel;

    fn idle(name: &str) -> Channel<'_> {
        Channel::Idle { id: name, name }
    }

    #[test]
    fn wheel_and_trackpad_use_the_dominant_axis_and_preserve_distance() {
        assert_eq!(wheel_delta(ScrollDelta::Lines(point(0., -3.))), 1.);
        assert_eq!(wheel_delta(ScrollDelta::Lines(point(3., 0.))), -1.);
        assert_eq!(wheel_delta(ScrollDelta::Lines(point(0., -6.))), 2.);
        assert_eq!(wheel_delta(ScrollDelta::Lines(point(0.75, 0.))), -0.25);
        assert_eq!(
            wheel_delta(ScrollDelta::Pixels(point(px(2.), -px(21.)))),
            0.25
        );
        assert_eq!(
            wheel_delta(ScrollDelta::Pixels(point(px(42.), -px(1.)))),
            -0.5
        );
        assert_eq!(wheel_delta(ScrollDelta::default()), 0.);
    }

    #[test]
    fn navigation_accumulates_and_stops_at_complete_strips() {
        let apps = [idle("A"), idle("B"), idle("C"), idle("D"), idle("E")];
        let mut scroll = ConsoleScroll::default();
        scroll.layout(&apps, 2);
        assert!(scroll.key("right"));
        assert!(scroll.key("right"));
        assert_eq!(scroll.target, 2.);
        assert!(scroll.key("pagedown"));
        assert_eq!(scroll.target, 3.);
        assert!(scroll.key("pageup"));
        assert_eq!(scroll.target, 1.);
        scroll.key("end");
        assert_eq!(scroll.layout(&apps, 2), px(3. * STRIP));
        assert_eq!(scroll.layout(&apps, 4), px(STRIP));
        assert_eq!(scroll.layout(&apps[..2], 4), px(0.));
        scroll.reveal(4);
        assert_eq!(scroll.layout(&apps, 2), px(3. * STRIP));
        scroll.reveal(1);
        assert_eq!(scroll.layout(&apps, 2), px(STRIP));
    }

    #[test]
    fn scroll_keeps_the_leading_app_visible_across_launches_and_exits() {
        let apps = [idle("A"), idle("B"), idle("C"), idle("D"), idle("E")];
        let mut scroll = ConsoleScroll::default();
        scroll.layout(&apps[1..], 2);
        scroll.jump(1.);
        assert_eq!(scroll.layout(&apps[1..], 2), px(STRIP));
        assert_eq!(scroll.layout(&apps, 2), px(2. * STRIP));
        assert_eq!(scroll.layout(&apps[1..], 2), px(STRIP));
        scroll.key("home");
        assert_eq!(scroll.layout(&apps, 2), px(0.));
    }

    #[test]
    fn drag_preserves_grab_offset_clamps_and_cancels() {
        let mut scroll = ConsoleScroll {
            limit: 8.,
            ..Default::default()
        };
        scroll.jump(1.);
        scroll.drag = Some(Drag {
            start: px(234.),
            initial: 1.,
            travel: px(160.),
        });
        scroll.move_thumb(px(264.));
        assert_eq!(scroll.position, 2.5);
        scroll.move_thumb(px(900.));
        assert_eq!(scroll.position, 8.);
        assert!(scroll.cancel());
        assert_eq!(scroll.position, 1.);
        assert!(!scroll.dragging());
    }
}
