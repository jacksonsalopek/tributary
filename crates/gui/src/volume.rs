//! Shared application and route gain control. Pointer motion paints immediately, while audio updates
//! are coalesced by the shared writer.
pub(super) mod fader;
use super::{
    Route, View,
    controls::tooltip,
    palette,
    service::{Command, Playback},
};
use crate::mixer::PlaybackControls;
use gpui::{
    Bounds, Context, Div, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, ScrollDelta,
    ScrollWheelEvent, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use tributary_sdk::mixer::{desktop_gain, desktop_percent};
use tributary_sdk::model::{Config, Controls, Device, VolumePreferences};

const UNITY_POSITION: f32 = 2. / 3.;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(16);
const THUMB: f32 = 10.;

#[derive(Clone, Copy, PartialEq)]
enum Scale {
    Route,
    Desktop(VolumePreferences),
}

impl Scale {
    fn maximum(self) -> f32 {
        match self {
            Self::Route => Controls::MAX_GAIN,
            Self::Desktop(p) => p.maximum_gain(),
        }
    }
    fn unity(self) -> f32 {
        if self.maximum() <= 1. {
            1.
        } else {
            UNITY_POSITION
        }
    }

    fn decibels(self) -> bool {
        matches!(self, Self::Desktop(p) if p.decibels)
    }

    fn label(self, gain: f32) -> String {
        if !self.decibels() {
            return format!("{:.0}%", self.percent(gain));
        }
        if gain <= 0. {
            return "−∞ dB".into();
        }
        let db = gain.log10() * 20.;
        if db < -99. {
            format!("{db:.0} dB")
        } else if db.abs() < 0.05 {
            "0 dB".into()
        } else {
            format!("{db:+.1} dB")
        }
    }

    fn percent(self, gain: f32) -> f32 {
        match self {
            Self::Route => gain * 100.,
            Self::Desktop(_) => desktop_percent(gain),
        }
    }

    fn gain(self, percent: f32) -> f32 {
        if percent >= self.percent(self.maximum()) {
            return self.maximum();
        }
        match self {
            Self::Route => percent / 100.,
            Self::Desktop(_) => desktop_gain(percent),
        }
        .max(0.)
    }

    fn wheel_gain(self, delta: ScrollDelta, gain: f32) -> Option<f32> {
        // Leave touchpad swipes and horizontal scrolling (including Shift-wheel)
        // to the enclosing panel. GPUI reports three lines per Linux wheel notch.
        let ScrollDelta::Lines(lines) = delta else {
            return None;
        };
        if lines.y == 0. || lines.x.abs() > lines.y.abs() {
            return None;
        }
        if lines.y > 0. && gain >= self.maximum() {
            return Some(gain);
        }
        // Keep fractional steps from high-resolution wheels across updates.
        Some(self.gain(self.percent(gain) + lines.y / 3.))
    }

    fn position(self, gain: f32) -> f32 {
        if self.maximum() < 1. {
            return self.percent(gain.min(self.maximum())) / self.percent(self.maximum());
        }
        let percent = self.percent(gain.min(self.maximum()));
        if percent <= 100. {
            percent / 100. * self.unity()
        } else {
            self.unity()
                + (percent - 100.) / (self.percent(self.maximum()) - 100.) * (1. - self.unity())
        }
    }
}

#[derive(Clone, Copy)]
struct Track {
    scale: Scale,
    start: Pixels,
    length: Pixels,
    vertical: bool,
}

#[derive(Debug, PartialEq)]
enum Press {
    Reset,
    Drag { thumb_offset: Option<Pixels> },
}

impl Track {
    fn handle_size(vertical: bool) -> Pixels {
        px(if vertical { fader::HIT_HEIGHT } else { THUMB })
    }

    fn press(self, x: Pixels, gain: f32, click_count: usize) -> Press {
        if click_count == 2 {
            return Press::Reset;
        }
        let offset = x - self.axis(gain);
        Press::Drag {
            thumb_offset: (offset.abs() <= Self::handle_size(self.vertical) / 2.).then_some(offset),
        }
    }

    fn from_bounds(bounds: Bounds<Pixels>, vertical: bool, scale: Scale) -> Self {
        let (start, length) = if vertical {
            (-bounds.bottom(), bounds.size.height)
        } else {
            (bounds.left(), bounds.size.width)
        };
        let handle = Self::handle_size(vertical);
        Self {
            scale,
            start: start + handle / 2.,
            length: (length - handle).max(px(1.)),
            vertical,
        }
    }

    // Both orientations use an axis that increases toward maximum volume.
    fn coordinate(self, position: gpui::Point<Pixels>) -> Pixels {
        if self.vertical {
            -position.y
        } else {
            position.x
        }
    }

    fn axis(self, gain: f32) -> Pixels {
        self.start + self.length * self.scale.position(gain)
    }

    fn gain(self, x: Pixels) -> f32 {
        let fraction = ((x - self.start) / self.length).clamp(0., 1.);
        if self.scale.maximum() < 1. {
            return self
                .scale
                .gain(fraction * self.scale.percent(self.scale.maximum()));
        }
        if (x - self.axis(1.)).abs() <= px(2.) {
            return 1.;
        }
        let percent = if fraction <= self.scale.unity() {
            fraction / self.scale.unity() * 100.
        } else {
            100. + (fraction - self.scale.unity()) / (1. - self.scale.unity())
                * (self.scale.percent(self.scale.maximum()) - 100.)
        };
        match self.scale {
            Scale::Route => self.scale.gain(percent.round()),
            Scale::Desktop(_) if fraction == 1. => self.scale.maximum(),
            Scale::Desktop(_) => self.scale.gain(percent),
        }
    }
}

fn keyboard_gain(scale: Scale, key: &str, shift: bool, gain: f32) -> Option<f32> {
    let percent = scale.percent(gain).round();
    let step = if shift { 10. } else { 1. };
    let next = match key {
        "left" | "down" => percent - step,
        "right" | "up" => percent + step,
        "home" => 0.,
        "end" => scale.percent(scale.maximum()),
        _ => return None,
    };
    if matches!(key, "right" | "up") && gain >= scale.maximum() {
        return Some(gain);
    }
    Some(scale.gain(next))
}

#[derive(Clone, PartialEq)]
pub(crate) enum Target {
    Route { device: String, route: String },
    Live(Playback),
}

// A scrolling list can move a slider under a stationary pointer. Only a
// gesture that started on that slider should change its level.
#[derive(Default)]
pub(crate) struct Wheel {
    previous: Option<(gpui::Point<Pixels>, Instant)>,
    first: bool,
    target: Option<Target>,
}

impl Wheel {
    fn observe(&mut self, position: gpui::Point<Pixels>, now: Instant) {
        self.first = self.previous.is_none_or(|(point, at)| {
            point != position || now.duration_since(at) > Duration::from_millis(180)
        });
        if self.first {
            self.target = None;
        }
        self.previous = Some((position, now));
    }

    fn accepts(&mut self, target: &Target) -> bool {
        if self.first {
            self.target = Some(target.clone());
        }
        self.target.as_ref() == Some(target)
    }

    fn adjusting(&self, target: &Target) -> bool {
        self.target.as_ref() == Some(target)
            && self
                .previous
                .is_some_and(|(_, at)| at.elapsed() < Duration::from_millis(500))
    }
}

impl Target {
    fn scale(&self, config: Option<&Config>) -> Scale {
        let prefs = config.map(|cfg| cfg.playback_volume).unwrap_or_default();
        match self {
            Self::Live(Playback::Output(key)) => {
                Scale::Desktop(config.map(|cfg| cfg.output_volume(key)).unwrap_or_default())
            }
            Self::Route { .. } => Scale::Route,
            Self::Live(Playback::Input(_)) => Scale::Desktop(VolumePreferences {
                maximum_percent: 100,
                ..prefs
            }),
            Self::Live(_) => Scale::Desktop(prefs),
        }
    }

    pub(crate) fn gain(&self, state: &crate::service::State) -> Option<f32> {
        match self {
            Self::Route { device, route } => {
                route_gain(&state.snapshot.as_ref()?.config, device, route)
            }
            Self::Live(control) => control.gain(&state.status),
        }
    }
}

pub(super) struct Drag {
    target: Target,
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

    pub(crate) fn input_selected(&self, state: &crate::service::State) -> bool {
        match &self.target {
            Target::Live(Playback::Input(key)) => state
                .status
                .mixer
                .as_ref()
                .is_some_and(|m| m.selected_input.as_ref() == Some(key)),
            _ => true,
        }
    }

    pub(crate) fn available(&self, state: &crate::service::State) -> bool {
        self.target.gain(state).is_some()
            && self.track.scale
                == self
                    .target
                    .scale(state.snapshot.as_ref().map(|doc| doc.config.as_ref()))
    }

    pub(super) fn still_current(&self, config: &Config) -> bool {
        match &self.target {
            Target::Route { device, route } => {
                route_gain(config, device, route) == Some(self.applied)
            }
            Target::Live(_) => self.track.scale == self.target.scale(Some(config)),
        }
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

impl Volume for View {
    fn volume_wheel(&self) -> &Wheel {
        &self.volume_wheel
    }

    fn volume_wheel_mut(&mut self) -> &mut Wheel {
        &mut self.volume_wheel
    }

    fn dragging_control(&self) -> bool {
        self.volume_drag.is_some()
            || self.balance_drag.is_some()
            || self.cable_drag.is_some()
            || self.pane.dragging()
    }

    fn volume_drag(&self) -> Option<&Drag> {
        self.volume_drag.as_ref()
    }
    fn volume_drag_mut(&mut self) -> &mut Option<Drag> {
        &mut self.volume_drag
    }
    fn current_gain(&self, target: &Target) -> Option<f32> {
        let gain = target.gain(&self.state)?;
        match target {
            Target::Live(key) => Some(self.model.pending_gain(key).unwrap_or(gain)),
            Target::Route { .. } => Some(gain),
        }
    }

    fn set_gain(&mut self, target: &Target, expected: f32, gain: f32) -> bool {
        if gain == expected {
            return true;
        }
        match target {
            Target::Live(control) => {
                self.current_gain(target).is_some()
                    && self.mixer_command(Command::Gain(control.clone(), gain))
            }
            Target::Route { device, route } => self.try_commit(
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
            ),
        }
    }
}

impl View {
    pub(super) fn volume_slider(&self, device: &Device, route: &Route, cx: &Context<Self>) -> Div {
        self.gain_slider(
            Slider {
                target: Target::Route {
                    device: device.id.clone(),
                    route: route.id.clone(),
                },
                name: &route.name,
                saved: route.controls.gain,
                enabled: route.enabled(device),
                muted: route.controls.mute,
            },
            gpui::Axis::Horizontal,
            cx,
        )
    }
}

pub(crate) struct Slider<'a> {
    target: Target,
    name: &'a str,
    saved: f32,
    enabled: bool,
    muted: bool,
}

// Hosts bind the gesture to their own model. The track, drag preview,
// keyboard steps and cancellation are identical for both orientations.
pub(crate) trait Volume: PlaybackControls {
    fn volume_wheel(&self) -> &Wheel;
    fn volume_wheel_mut(&mut self) -> &mut Wheel;
    fn dragging_control(&self) -> bool;
    fn volume_drag(&self) -> Option<&Drag>;
    fn volume_drag_mut(&mut self) -> &mut Option<Drag>;
    fn current_gain(&self, target: &Target) -> Option<f32>;
    fn set_gain(&mut self, target: &Target, expected: f32, gain: f32) -> bool;
    fn preview_volume(&mut self) {
        let Some(mut drag) = self.volume_drag_mut().take() else {
            return;
        };
        if self.set_gain(&drag.target, drag.applied, drag.value) {
            drag.applied = drag.value;
            *self.volume_drag_mut() = Some(drag);
        }
    }

    fn cancel_volume(&mut self) -> bool {
        let Some(drag) = self.volume_drag_mut().take() else {
            return false;
        };
        self.set_gain(&drag.target, drag.applied, drag.original);
        true
    }

    // Deferred menus occlude the host div. Follow an active drag anywhere
    // in the window and catch even a release before the next paint.
    fn volume_events(&self, cx: &Context<Self>) -> impl IntoElement + use<Self> {
        let view = cx.weak_entity();
        let active = self.volume_drag().is_some();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let wheel = view.clone();
                window.on_mouse_event(move |e: &ScrollWheelEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = wheel.update(cx, |v, _| {
                            v.volume_wheel_mut().observe(e.position, Instant::now());
                        });
                    }
                });
                if active {
                    let moving = view.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if !phase.capture() {
                            return;
                        }
                        let _ = moving.update(cx, |v, cx| {
                            let Some(drag) = v.volume_drag_mut() else {
                                return;
                            };
                            if e.pressed_button == Some(MouseButton::Left) {
                                let previous = drag.value;
                                drag.move_to(drag.track.coordinate(e.position));
                                if drag.value == previous {
                                    return;
                                }
                            } else {
                                v.cancel_volume();
                            }
                            cx.stop_propagation();
                            cx.notify();
                        });
                    });
                }
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        let _ = view.update(cx, |v, cx| {
                            if let Some(mut drag) = v.volume_drag_mut().take() {
                                drag.move_to(drag.track.coordinate(e.position));
                                v.set_gain(&drag.target, drag.applied, drag.value);
                                cx.notify();
                                cx.stop_propagation();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn app_slider(
        &self,
        app: &tributary_sdk::mixer::PlaybackApp,
        axis: gpui::Axis,
        cx: &Context<Self>,
    ) -> Div {
        self.gain_slider(
            Slider {
                target: Target::Live(Playback::Application(app.key.clone())),
                name: &app.name,
                saved: app.gain,
                enabled: true,
                muted: app.muted() == Some(true),
            },
            axis,
            cx,
        )
    }

    fn stream_slider(
        &self,
        stream: &tributary_sdk::mixer::PlaybackStream,
        axis: gpui::Axis,
        cx: &Context<Self>,
    ) -> Div {
        self.gain_slider(
            Slider {
                target: Target::Live(Playback::Stream(stream.key.clone())),
                name: &stream.name,
                saved: stream.gain,
                enabled: true,
                muted: stream.muted == Some(true),
            },
            axis,
            cx,
        )
    }

    fn input_slider(
        &self,
        input: &tributary_sdk::mixer::CaptureInput,
        name: &str,
        gain: f32,
        cx: &Context<Self>,
    ) -> Div {
        self.gain_slider(
            Slider {
                target: Target::Live(Playback::Input(input.key.clone())),
                name,
                saved: gain,
                enabled: true,
                muted: input.muted == Some(true),
            },
            gpui::Axis::Horizontal,
            cx,
        )
    }

    fn output_slider(
        &self,
        output: &tributary_sdk::mixer::PlaybackOutput,
        gain: f32,
        cx: &Context<Self>,
    ) -> Div {
        self.gain_slider(
            Slider {
                target: Target::Live(Playback::Output(output.key.clone())),
                name: self
                    .playback_state()
                    .endpoint_name(&output.key, &output.name),
                saved: gain,
                enabled: true,
                muted: output.muted == Some(true),
            },
            gpui::Axis::Horizontal,
            cx,
        )
    }

    fn gain_slider(&self, slider: Slider<'_>, axis: gpui::Axis, cx: &Context<Self>) -> Div {
        let Slider {
            target,
            name,
            saved,
            enabled,
            muted,
        } = slider;
        let prefs = self.playback_state().volume_preferences();
        let scale = target.scale(
            self.playback_state()
                .snapshot
                .as_ref()
                .map(|doc| doc.config.as_ref()),
        );
        let vertical = axis == gpui::Axis::Vertical;
        let colors = palette().gain_colors(enabled, muted);
        let active = self.volume_drag().filter(|drag| drag.target == target);
        let value = active.map_or(saved, |d| d.value);
        let dragging = active.is_some();
        let can_hover = self.volume_drag().is_none();
        let input = matches!(target, Target::Live(Playback::Input(_)));
        let measured = Rc::new(Cell::new(None));
        let bounds_for_paint = measured.clone();
        let rail = canvas(
            move |bounds, window, _| {
                // Include the focus border so hover matches the slider's cursor and hit area.
                vertical.then(|| {
                    window.insert_hitbox(bounds.dilate(px(1.)), gpui::HitboxBehavior::Normal)
                })
            },
            move |bounds, hitbox, window, cx| {
                if let Some(hitbox) = hitbox {
                    let track = fader::track(hitbox.bounds, prefs);
                    bounds_for_paint.set(Some(track));
                    let highlight = dragging || (can_hover && hitbox.is_hovered(window));
                    fader::paint(
                        hitbox.bounds,
                        track,
                        Some(value),
                        muted,
                        highlight,
                        window,
                        cx,
                    );
                    return;
                }
                let track = Track::from_bounds(bounds, false, scale);
                bounds_for_paint.set(Some(track));
                let center = bounds.center().y;
                let rail = Bounds::new(
                    point(track.start, center - px(2.)),
                    size(track.length, px(4.)),
                );
                window.paint_quad(fill(rail, rgb(colors.rail)).corner_radii(px(2.)));
                let x = track.axis(value);
                let filled = Bounds::new(rail.origin, size(x - track.start, rail.size.height));
                window.paint_quad(fill(filled, rgb(colors.fill)).corner_radii(px(2.)));
                let unity =
                    Bounds::new(point(track.axis(1.), center - px(4.)), size(px(1.), px(8.)));
                window.paint_quad(fill(unity, rgb(colors.detail)));
                let thumb = Bounds::centered_at(point(x, center), size(px(THUMB), px(THUMB)));
                window.paint_quad(fill(thumb, rgb(colors.thumb)).corner_radii(px(THUMB / 2.)));
            },
        )
        .size_full();
        let key_target = target.clone();
        let wheel_target = target.clone();
        super::row()
            .when(vertical, |r| r.flex_col().w_full().min_h_0())
            .gap_1()
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .id("volume")
                    .tab_index(0)
                    .flex_1()
                    .min_w_0()
                    .when(vertical, |d| d.w_full().min_h_0())
                    .when(!vertical, |d| d.h(px(28.)).px_1())
                    .rounded_md()
                    .when(vertical, |d| d.cursor(gpui::CursorStyle::ResizeUpDown))
                    .when(!vertical, |d| d.cursor_pointer())
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus(move |s| s.border_color(rgb(colors.focus)))
                    .when(!vertical, |d| d.hover(move |s| s.bg(rgb(colors.hover))))
                    .when(
                        !self.volume_wheel().adjusting(&target)
                            && (self.control_hints() || (input && !Self::QUICK && can_hover)),
                        |d| {
                            let control = if input { "gain" } else { "volume" };
                            d.tooltip(tooltip(
                                format!("{name} {control}"),
                                Some(if vertical {
                                    "Double-click to reset to 100% · Right-click for settings"
                                } else if scale.maximum() < 1. {
                                    "Double-click to reset to the output limit"
                                } else {
                                    "Double-click to reset to 100%"
                                }),
                            ))
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                            let Some(track) = measured.get() else { return };
                            let Some(saved) = view.current_gain(&target) else {
                                return;
                            };
                            let pressed = track.coordinate(event.position);
                            let Press::Drag { thumb_offset } =
                                track.press(pressed, saved, event.click_count)
                            else {
                                *view.volume_drag_mut() = None;
                                view.set_gain(&target, saved, scale.maximum().min(1.));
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
                                            if view.volume_drag().is_none() {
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
                                target: target.clone(),
                                track,
                                pressed,
                                thumb_offset,
                                original: saved,
                                applied: saved,
                                value: saved,
                                _preview: preview,
                            };
                            drag.move_to(pressed);
                            *view.volume_drag_mut() = Some(drag);
                            cx.notify();
                        }),
                    )
                    .on_scroll_wheel(cx.listener(move |view, event: &ScrollWheelEvent, _, cx| {
                        if !view.dragging_control()
                            && let Some(current) = view.current_gain(&wheel_target)
                            && let Some(next) = scale.wheel_gain(event.delta, current)
                            && view.volume_wheel_mut().accepts(&wheel_target)
                        {
                            // Keep the same control under the pointer even at a limit.
                            cx.stop_propagation();
                            view.set_gain(&wheel_target, current, next);
                            cx.notify();
                        }
                    }))
                    .on_key_down(cx.listener(move |view, event: &gpui::KeyDownEvent, _, cx| {
                        if view.volume_drag().is_none()
                            && let Some(current) = view.current_gain(&key_target)
                            && let Some(next) = keyboard_gain(
                                scale,
                                &event.keystroke.key,
                                event.keystroke.modifiers.shift,
                                current,
                            )
                        {
                            view.set_gain(&key_target, current, next);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(rail),
            )
            .when(!vertical, |r| {
                r.child(
                    div()
                        .w(px(if scale.decibels() { 60. } else { 36. }))
                        .text_right()
                        .text_xs()
                        .text_color(rgb(colors.detail))
                        .child(scale.label(value)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moving_list_cannot_redirect_wheel_input_to_another_slider() {
        let mut wheel = Wheel::default();
        let first = Target::Live(Playback::Stream("a".into()));
        let second = Target::Live(Playback::Stream("b".into()));
        let at = point(px(50.), px(50.));
        let moved = point(px(50.), px(60.));
        let now = Instant::now();
        // The first notch scrolls the list outside a slider.
        wheel.observe(at, now);
        wheel.observe(at, now + Duration::from_millis(30));
        assert!(!wheel.accepts(&first));
        wheel.observe(moved, now + Duration::from_millis(60));
        assert!(wheel.accepts(&first));
        wheel.observe(moved, now + Duration::from_millis(90));
        assert!(wheel.accepts(&first));
        assert!(!wheel.accepts(&second));
        wheel.observe(moved, now + Duration::from_millis(400));
        assert!(wheel.accepts(&second));
    }

    #[test]
    fn wheel_changes_percentage_on_both_scales_and_preserves_partial_notches() {
        let wheel = |y| ScrollDelta::Lines(point(0., y));
        let desktop = Scale::Desktop(VolumePreferences::default());
        assert_eq!(desktop.wheel_gain(wheel(-3.), 1.), Some(desktop_gain(99.)));
        assert_eq!(Scale::Route.wheel_gain(wheel(6.), 1.), Some(1.02));
        let mut gain = 1.;
        for _ in 0..4 {
            gain = desktop.wheel_gain(wheel(0.75), gain).unwrap();
        }
        assert!((desktop.percent(gain) - 101.).abs() < 0.001);
    }

    #[test]
    fn wheel_stops_at_limits_and_leaves_navigation_to_the_panel() {
        let scale = Scale::Desktop(VolumePreferences {
            maximum_percent: 50,
            decibels: true,
        });
        let up = ScrollDelta::Lines(point(0., 3.));
        assert_eq!(scale.wheel_gain(up, desktop_gain(49.5)), Some(0.125));
        // Raising an externally set volume above our limit must never lower it.
        assert_eq!(scale.wheel_gain(up, 1.), Some(1.));
        assert_eq!(
            scale.wheel_gain(ScrollDelta::Lines(point(0., -3.)), 0.),
            Some(0.)
        );
        assert_eq!(
            scale.wheel_gain(ScrollDelta::Lines(point(3., 0.)), 1.),
            None
        );
        assert_eq!(
            scale.wheel_gain(ScrollDelta::Pixels(point(px(0.), px(12.))), 1.),
            None
        );
    }

    #[test]
    fn input_gain_follows_the_device_across_default_changes_and_removal() {
        use tributary_sdk::mixer::{CaptureInput, MixerState};

        let input = |key: &str, gain| CaptureInput {
            key: key.into(),
            unavailable: false,
            gain,
            muted: Some(false),
        };
        let target = Target::Live(Playback::Input("desk".into()));
        let gain = |selected: &str, inputs| {
            let mut state = crate::service::State::default();
            std::sync::Arc::make_mut(&mut state.status).mixer = Some(MixerState {
                inputs,
                selected_input: Some(selected.into()),
                ..Default::default()
            });
            target.gain(&state)
        };
        let desk = input("desk", Some(0.125));
        let headset = input("headset", Some(1.));
        assert_eq!(gain("desk", vec![desk.clone()]), Some(0.125));
        assert_eq!(gain("headset", vec![headset.clone(), desk]), Some(0.125));
        assert_eq!(gain("desk", vec![input("desk", None)]), None);
        assert_eq!(gain("headset", vec![headset]), None);
    }

    #[test]
    fn pointer_scale_preserves_range_and_has_an_exact_unity_detent() {
        let track = Track {
            scale: Scale::Route,
            start: px(10.),
            length: px(120.),
            vertical: false,
        };
        for gain in [0., 0.25, 0.75, 1., 1.75, 4.] {
            assert_eq!(track.gain(track.axis(gain)), gain);
        }
        assert_eq!(track.gain(track.axis(1.) + px(1.)), 1.);
        assert_eq!(track.gain(px(-100.)), 0.);
        assert_eq!(track.gain(px(200.)), 4.);
    }

    #[test]
    fn limited_tracks_reach_the_configured_stop_without_changing_readbacks() {
        for maximum_percent in [1, 50, 75, 100, 125, 150, 159, 175, 200] {
            let scale = Scale::Desktop(VolumePreferences {
                maximum_percent,
                decibels: true,
            });
            let track = Track {
                scale,
                start: px(0.),
                length: px(180.),
                vertical: false,
            };
            assert_eq!(track.gain(px(180.)), scale.maximum());
            assert_eq!(track.axis(8.), px(180.));
            assert_eq!(keyboard_gain(scale, "up", false, 8.), Some(8.));
            assert_eq!(scale.label(0.), "−∞ dB");
            assert_eq!(scale.label(0.125), "-18.1 dB");
            assert_eq!(scale.label(1.), "0 dB");
            assert_eq!(scale.label(4.), "+12.0 dB");
            assert_eq!(scale.label(8.), "+18.1 dB");
        }
    }

    #[test]
    fn desktop_tracks_share_exact_stops_and_steps_with_output_volume() {
        let track = Track {
            scale: Scale::Desktop(VolumePreferences::default()),
            start: px(0.),
            length: px(300.),
            vertical: false,
        };
        for percent in [0., 0.8, 25., 50., 75., 100., 125., 150., 175., 200.] {
            let gain = desktop_gain(percent);
            assert!((track.gain(track.axis(gain)) - gain).abs() < 1e-5);
        }
        assert!((track.gain(px(100.)) - 0.125).abs() < 1e-6);
        assert_eq!(track.gain(px(300.)), 8.);
        assert_eq!(track.scale.label(8.), "200%");
        assert_eq!(
            keyboard_gain(
                Scale::Desktop(VolumePreferences::default()),
                "up",
                true,
                0.125
            ),
            Some(desktop_gain(60.))
        );
        assert_eq!(
            keyboard_gain(
                Scale::Desktop(VolumePreferences::default()),
                "down",
                false,
                1.
            ),
            Some(desktop_gain(99.))
        );
        assert_eq!(
            keyboard_gain(
                Scale::Desktop(VolumePreferences::default()),
                "end",
                false,
                1.
            ),
            Some(8.)
        );
    }

    #[test]
    fn console_fader_increases_upward_and_ignores_horizontal_motion() {
        // The 690 px window has a common lower stop across its two layouts.
        for (top, unity) in [(110., 265.), (372., 440.)] {
            let bounds = Bounds::from_corners(point(px(0.), px(top)), point(px(84.), px(557.)));
            let track = fader::track(bounds, VolumePreferences::default());
            for (y, gain) in [(538., 0.), (unity, 1.), (top + 19., 8.)] {
                assert_eq!(-track.axis(gain).round(), px(y));
                for x in [0., 55., 240.] {
                    assert_eq!(track.gain(track.coordinate(point(px(x), px(y)))), gain);
                }
            }
        }
    }

    #[test]
    fn grabbing_the_edge_of_a_fader_does_not_change_its_value() {
        let track = Track::from_bounds(
            Bounds::new(gpui::Point::default(), size(px(100.), px(200.))),
            true,
            Scale::Desktop(VolumePreferences::default()),
        );
        let offset = px(fader::HIT_HEIGHT / 2. - 1.);
        let edge = track.axis(0.5) + offset;
        assert_eq!(
            track.press(edge, 0.5, 1),
            Press::Drag {
                thumb_offset: Some(offset)
            }
        );
        assert_eq!(track.press(edge, 0.5, 2), Press::Reset);
        assert_eq!(
            track.press(edge + px(2.), 0.5, 1),
            Press::Drag { thumb_offset: None }
        );
    }

    #[test]
    fn double_click_resets_anywhere_and_other_presses_grab_or_seek() {
        let track = Track {
            scale: Scale::Route,
            start: px(10.),
            length: px(120.),
            vertical: false,
        };
        for count in [1, 3] {
            assert_eq!(
                track.press(track.axis(0.5) + px(3.), 0.5, count),
                Press::Drag {
                    thumb_offset: Some(px(3.))
                }
            );
            assert_eq!(
                track.press(track.axis(3.), 0.5, count),
                Press::Drag { thumb_offset: None }
            );
        }
        for position in [0., 0.5, 1., 4.] {
            assert_eq!(track.press(track.axis(position), 0.5, 2), Press::Reset);
        }
    }

    #[test]
    fn keyboard_changes_volume_in_percent_and_reaches_both_limits() {
        assert_eq!(keyboard_gain(Scale::Route, "right", false, 1.), Some(1.01));
        assert_eq!(keyboard_gain(Scale::Route, "left", true, 1.), Some(0.9));
        assert_eq!(keyboard_gain(Scale::Route, "down", false, 0.), Some(0.));
        assert_eq!(keyboard_gain(Scale::Route, "up", true, 3.99), Some(4.));
        assert_eq!(keyboard_gain(Scale::Route, "home", false, 1.), Some(0.));
        assert_eq!(keyboard_gain(Scale::Route, "end", false, 1.), Some(4.));
        assert_eq!(keyboard_gain(Scale::Route, "tab", false, 1.), None);
    }
}
