//! Inline route gain control. Pointer motion paints immediately, while audio updates
//! are coalesced to the engine's configuration refresh interval.
use super::{Route, View, hint, palette};
use gpui::{
    Bounds, Context, Div, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Window, canvas, div,
    fill, point, prelude::*, px, rgb, size,
};
use std::{cell::Cell, rc::Rc, time::Duration};
use tributary_sdk::model::{Config, Device};

const MAX_GAIN: f32 = 4.;
const UNITY_POSITION: f32 = 2. / 3.;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(200);
const THUMB: f32 = 10.;

fn position(gain: f32) -> f32 {
    if gain <= 1. {
        gain * UNITY_POSITION
    } else {
        UNITY_POSITION + (gain - 1.) / (MAX_GAIN - 1.) * (1. - UNITY_POSITION)
    }
}

#[derive(Clone, Copy)]
struct Track {
    left: Pixels,
    width: Pixels,
}

#[derive(Debug, PartialEq)]
enum Press {
    Reset,
    Drag { thumb_offset: Option<Pixels> },
}

impl Track {
    fn press(self, x: Pixels, gain: f32, click_count: usize) -> Press {
        if click_count == 2 {
            return Press::Reset;
        }
        let offset = x - self.x(gain);
        Press::Drag {
            thumb_offset: (offset.abs() <= px(THUMB / 2.)).then_some(offset),
        }
    }

    fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            left: bounds.left() + px(THUMB / 2.),
            width: (bounds.size.width - px(THUMB)).max(px(1.)),
        }
    }

    fn x(self, gain: f32) -> Pixels {
        self.left + self.width * position(gain)
    }

    fn gain(self, x: Pixels) -> f32 {
        let fraction = ((x - self.left) / self.width).clamp(0., 1.);
        if (x - self.x(1.)).abs() <= px(2.) {
            return 1.;
        }
        let gain = if fraction <= UNITY_POSITION {
            fraction / UNITY_POSITION
        } else {
            1. + (fraction - UNITY_POSITION) / (1. - UNITY_POSITION) * (MAX_GAIN - 1.)
        };
        (gain * 100.).round() / 100.
    }
}

fn keyboard_gain(key: &str, shift: bool, gain: f32) -> Option<f32> {
    let percent = (gain * 100.).round();
    let step = if shift { 10. } else { 1. };
    let next = match key {
        "left" | "down" => percent - step,
        "right" | "up" => percent + step,
        "home" => 0.,
        "end" => MAX_GAIN * 100.,
        _ => return None,
    };
    Some((next / 100.).clamp(0., MAX_GAIN))
}

pub(super) struct Drag {
    device: String,
    route: String,
    track: Track,
    pressed: Pixels,
    thumb_offset: Option<Pixels>,
    original: f32,
    applied: f32,
    value: f32,
    _preview: gpui::Task<()>,
}

impl Drag {
    fn move_to(&mut self, x: Pixels) {
        self.value = match self.thumb_offset {
            Some(_) if x == self.pressed => self.original,
            offset => self.track.gain(x - offset.unwrap_or_default()),
        };
    }

    pub(super) fn still_current(&self, config: &Config) -> bool {
        route_gain(config, &self.device, &self.route) == Some(self.applied)
    }
}

fn route_gain(config: &Config, device: &str, route: &str) -> Option<f32> {
    let device = config.device(device)?;
    device
        .sources
        .iter()
        .find(|s| s.id == route)
        .map(|s| s.controls.gain)
        .or_else(|| {
            device
                .monitors
                .iter()
                .find(|m| m.id == route)
                .map(|m| m.controls.gain)
        })
}

impl View {
    fn set_gain(&mut self, device: &str, route: &str, expected: f32, gain: f32) -> bool {
        if gain == expected {
            return true;
        }
        self.try_commit(
            |config| {
                let (controls, _) = config
                    .device_mut(device)
                    .and_then(|d| d.route_mut(route))
                    .ok_or("This route is no longer available")?;
                if controls.gain != expected {
                    return Err("Volume changed in another app");
                }
                controls.gain = gain;
                Ok(())
            },
            None,
        )
    }

    fn preview_volume(&mut self) {
        let Some(mut drag) = self.volume_drag.take() else {
            return;
        };
        if self.set_gain(&drag.device, &drag.route, drag.applied, drag.value) {
            drag.applied = drag.value;
            self.volume_drag = Some(drag);
        }
    }

    pub(super) fn cancel_volume(&mut self) -> bool {
        let Some(drag) = self.volume_drag.take() else {
            return false;
        };
        self.set_gain(&drag.device, &drag.route, drag.applied, drag.original);
        true
    }

    pub(super) fn move_volume(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = &mut self.volume_drag {
            if event.pressed_button == Some(MouseButton::Left) {
                let previous = drag.value;
                drag.move_to(event.position.x);
                if drag.value == previous {
                    return;
                }
            } else {
                self.cancel_volume();
            }
            cx.notify();
        }
    }

    pub(super) fn release_volume(
        &mut self,
        event: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut drag) = self.volume_drag.take() {
            drag.move_to(event.position.x);
            self.set_gain(&drag.device, &drag.route, drag.applied, drag.value);
            cx.notify();
            cx.stop_propagation();
        }
    }

    pub(super) fn volume_slider(&self, device: &Device, route: &Route, cx: &Context<Self>) -> Div {
        let colors = palette()
            .gain_colors(route.controls.mute || !device.enabled || !route.controls.enabled);
        let device = device.id.clone();
        let route_id = route.id.clone();
        let saved = route.controls.gain;
        let active = self
            .volume_drag
            .as_ref()
            .filter(|d| d.device == device && d.route == route_id);
        let value = active.map_or(saved, |d| d.value);
        let measured = Rc::new(Cell::new(None));
        let bounds_for_paint = measured.clone();
        let rail = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let track = Track::from_bounds(bounds);
                bounds_for_paint.set(Some(track));
                let center = bounds.center().y;
                let rail = Bounds::new(
                    point(track.left, center - px(2.)),
                    size(track.width, px(4.)),
                );
                window.paint_quad(fill(rail, rgb(colors.rail)).corner_radii(px(2.)));
                let x = track.x(value);
                let filled = Bounds::new(rail.origin, size(x - track.left, rail.size.height));
                window.paint_quad(fill(filled, rgb(colors.fill)).corner_radii(px(2.)));
                let unity = Bounds::new(point(track.x(1.), center - px(4.)), size(px(1.), px(8.)));
                window.paint_quad(fill(unity, rgb(colors.detail)));
                let thumb = Bounds::centered_at(point(x, center), size(px(THUMB), px(THUMB)));
                window.paint_quad(fill(thumb, rgb(colors.thumb)).corner_radii(px(THUMB / 2.)));
            },
        )
        .size_full();
        let key_device = device.clone();
        let key_route = route_id.clone();
        super::row()
            .gap_1()
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .id("volume")
                    .tab_index(0)
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .px_1()
                    .rounded_md()
                    .cursor_pointer()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus(move |s| s.border_color(rgb(colors.focus)))
                    .hover(move |s| s.bg(rgb(colors.hover)))
                    .when(self.show_workspace_hints(), |d| {
                        d.tooltip(hint(format!(
                            "{} volume · Double-click to reset to 100%",
                            route.name
                        )))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                            let Some(track) = measured.get() else { return };
                            let Some(saved) = view.snapshot.as_ref().and_then(|snapshot| {
                                route_gain(&snapshot.config, &device, &route_id)
                            }) else {
                                return;
                            };
                            let pressed = event.position.x;
                            let Press::Drag { thumb_offset } =
                                track.press(pressed, saved, event.click_count)
                            else {
                                view.volume_drag = None;
                                view.set_gain(&device, &route_id, saved, 1.);
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            };
                            let preview = cx.spawn(async move |view, cx| {
                                loop {
                                    gpui::Timer::after(PREVIEW_INTERVAL).await;
                                    if view
                                        .update(cx, |view, cx| {
                                            view.preview_volume();
                                            if view.volume_drag.is_none() {
                                                cx.notify();
                                            }
                                        })
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                            });
                            let mut drag = Drag {
                                device: device.clone(),
                                route: route_id.clone(),
                                track,
                                pressed,
                                thumb_offset,
                                original: saved,
                                applied: saved,
                                value: saved,
                                _preview: preview,
                            };
                            drag.move_to(pressed);
                            view.volume_drag = Some(drag);
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(move |view, event: &gpui::KeyDownEvent, _, cx| {
                        if view.volume_drag.is_none()
                            && let Some(current) = view
                                .snapshot
                                .as_ref()
                                .and_then(|s| route_gain(&s.config, &key_device, &key_route))
                            && let Some(next) = keyboard_gain(
                                &event.keystroke.key,
                                event.keystroke.modifiers.shift,
                                current,
                            )
                        {
                            view.set_gain(&key_device, &key_route, current, next);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(rail),
            )
            .child(
                div()
                    .w(px(36.))
                    .text_right()
                    .text_xs()
                    .text_color(rgb(colors.detail))
                    .child(format!("{:.0}%", value * 100.)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_scale_preserves_range_and_has_an_exact_unity_detent() {
        let track = Track {
            left: px(10.),
            width: px(120.),
        };
        for gain in [0., 0.25, 0.75, 1., 1.75, 4.] {
            assert_eq!(track.gain(track.x(gain)), gain);
        }
        assert_eq!(track.gain(track.x(1.) + px(1.)), 1.);
        assert_eq!(track.gain(px(-100.)), 0.);
        assert_eq!(track.gain(px(200.)), 4.);
    }

    #[test]
    fn double_click_resets_anywhere_and_other_presses_grab_or_seek() {
        let track = Track {
            left: px(10.),
            width: px(120.),
        };
        for count in [1, 3] {
            assert_eq!(
                track.press(track.x(0.5) + px(3.), 0.5, count),
                Press::Drag {
                    thumb_offset: Some(px(3.))
                }
            );
            assert_eq!(
                track.press(track.x(3.), 0.5, count),
                Press::Drag { thumb_offset: None }
            );
        }
        for position in [0., 0.5, 1., 4.] {
            assert_eq!(track.press(track.x(position), 0.5, 2), Press::Reset);
        }
    }

    #[test]
    fn keyboard_changes_volume_in_percent_and_reaches_both_limits() {
        assert_eq!(keyboard_gain("right", false, 1.), Some(1.01));
        assert_eq!(keyboard_gain("left", true, 1.), Some(0.9));
        assert_eq!(keyboard_gain("down", false, 0.), Some(0.));
        assert_eq!(keyboard_gain("up", true, 3.99), Some(4.));
        assert_eq!(keyboard_gain("home", false, 1.), Some(0.));
        assert_eq!(keyboard_gain("end", false, 1.), Some(4.));
        assert_eq!(keyboard_gain("tab", false, 1.), None);
    }
}
