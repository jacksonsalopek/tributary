mod actions;

use super::{Patchbay, Route, View, column, heading, palette, row, subdued};
use gpui::{
    Bounds, Context, CursorStyle, Hitbox, HitboxBehavior, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, SharedString, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use tributary_sdk::model::{Device, Wire};

pub use tributary_sdk::routing::PatchPort as Socket;
use tributary_sdk::routing::PortDirection;

#[derive(Clone)]
struct CableScope {
    device: String,
    revision: u64,
    // Some(route) identifies a Channel Mapping dialog; None is the patchbay.
    dialog_route: Option<String>,
}

impl CableScope {
    fn current(&self, view: &View) -> bool {
        view.selected.as_ref() == Some(&self.device)
            && view
                .state
                .snapshot
                .as_ref()
                .is_some_and(|_| view.state.generation == self.revision)
            && match (&view.dialog, &self.dialog_route) {
                (None, None) => true,
                (Some(crate::Dialog::Wires(editor)), Some(route)) => {
                    editor.device == self.device && editor.route == *route
                }
                _ => false,
            }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Cable {
    from: Socket,
    to: Socket,
}

impl Cable {
    fn anchor_for(&self, target: &Socket) -> &Socket {
        if target.direction() == self.from.direction() {
            &self.to
        } else {
            &self.from
        }
    }

    fn contains(&self, socket: &Socket) -> bool {
        socket == &self.from || socket == &self.to
    }

    fn connection(&self) -> Option<(String, Wire)> {
        self.from.connection(&self.to)
    }

    fn reconnected(&self, target: &Socket) -> Option<(String, Wire)> {
        self.anchor_for(target).connection(target)
    }
}

#[derive(Clone)]
pub struct CableSelection {
    scope: CableScope,
    cable: Cable,
}

#[derive(Clone)]
pub struct CableDrag {
    scope: CableScope,
    anchor: Socket,
    previous: Option<Cable>,
    pressed_at: Point<Pixels>,
    moved: bool,
}

impl CableDrag {
    pub fn moving_wire(&self) -> bool {
        self.moved && self.previous.is_some()
    }
}

#[derive(Default)]
pub struct Layout {
    ports: Rc<RefCell<HashMap<Socket, Hitbox>>>,
    dialog_route: Option<String>,
}

impl Layout {
    pub fn port(
        &self,
        socket: Socket,
        label: SharedString,
        device: &str,
        view: &View,
        _: &Context<View>,
    ) -> impl IntoElement + use<> {
        let ports = self.ports.clone();
        let label = SharedString::from(format!("{} · {label}", socket.direction()));
        let drag = view.cable_drag.as_ref().filter(|drag| {
            drag.moved
                && drag.scope.device == device
                && self.dialog_route.is_some() == view.dialog.is_some()
        });
        let selected = view
            .selected_cable
            .as_ref()
            .filter(|s| s.scope.device == device && s.scope.dialog_route == self.dialog_route);
        let compatible = drag.is_some_and(|drag| drag.anchor.connection(&socket).is_some());
        let target = selected.is_some_and(|s| s.cable.reconnected(&socket).is_some());
        let color = match drag {
            Some(drag) if compatible || drag.anchor == socket => palette().accent,
            Some(_) => palette().border,
            None if selected.is_some_and(|s| s.cable.contains(&socket)) => palette().accent,
            None => palette().jack,
        };
        div()
            .id(SharedString::from(format!("{socket:?}")))
            .size(px(24.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor(
                if drag.is_some() && !compatible || drag.is_none() && selected.is_some() && !target
                {
                    CursorStyle::OperationNotAllowed
                } else if selected.is_some() && drag.is_none() {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::Crosshair
                },
            )
            .hover(|s| s.bg(rgb(palette().selected)))
            .when(
                self.dialog_route.is_some() == view.dialog.is_some() && view.cable_drag.is_none(),
                |port| {
                    port.tooltip(super::controls::tooltip(
                        label,
                        Some(if selected.is_some() {
                            "Click a compatible port to move the cable."
                        } else {
                            "Drag between ports to connect. Click a cable to edit it."
                        }),
                    ))
                },
            )
            .relative()
            .child(
                div()
                    .size(px(12.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(color))
                    .bg(rgb(palette().background)),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        ports.borrow_mut().insert(
                            socket.clone(),
                            window.insert_hitbox(bounds, HitboxBehavior::Normal),
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }

    pub fn canvas(
        &self,
        device: &Device,
        view: &View,
        cx: &Context<View>,
    ) -> impl IntoElement + use<> {
        let ports = self.ports.clone();
        let dialog_route = self.dialog_route.clone();
        let modal = dialog_route.is_some();
        let interactive = modal == view.dialog.is_some();
        let drag = view
            .cable_drag
            .clone()
            .filter(|drag| drag.scope.device == device.id && interactive);
        let selected = view
            .selected_cable
            .as_ref()
            .filter(|s| {
                interactive && s.scope.device == device.id && s.scope.dialog_route == dialog_route
            })
            .map(|s| s.cable.clone());
        let entity = cx.weak_entity();
        let device_id = device.id.clone();
        let connections: Vec<_> = device
            .sources
            .iter()
            .flat_map(|source| {
                source.wires.iter().map(|wire| {
                    (
                        Socket::Source(source.id.clone(), wire.from),
                        Socket::Input(wire.to),
                        device.enabled && source.controls.enabled,
                    )
                })
            })
            .chain(device.monitors.iter().flat_map(|monitor| {
                monitor.wires.iter().map(|wire| {
                    (
                        Socket::Output(wire.from),
                        Socket::Monitor(monitor.id.clone(), wire.to),
                        device.enabled && monitor.controls.enabled,
                    )
                })
            }))
            .collect();

        // Only the moving cable can cross a meter. Keep its paint above the
        // animated bars without moving the routing surface or its hitboxes.
        let preview = drag
            .as_ref()
            .filter(|drag| drag.moved)
            .map(|_| Rc::new(Cell::new(None)));
        let preview_curve = preview.clone();
        let surface = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, surface, window, _| {
                let ports_ref = ports.borrow();
                let mut curves = Vec::new();
                let mut contacts = HashMap::<_, JackContact>::new();
                let mut selected_curve = None;
                for (from, to, enabled) in connections {
                    // Banks scroll independently, and Channel Mapping shows just one route.
                    let ports = [&from, &to].map(|socket| {
                        ports_ref
                            .get(socket)
                            .filter(|port| port.content_mask.bounds.contains(&port.center()))
                    });
                    let moving = drag.as_ref().is_some_and(|drag| {
                        drag.moving_wire()
                            && drag
                                .previous
                                .as_ref()
                                .is_some_and(|c| c.from == from && c.to == to)
                    });
                    if !moving {
                        let visible = ports.iter().all(Option::is_some);
                        for port in ports.into_iter().flatten() {
                            contacts
                                .entry(port.center())
                                .or_default()
                                .include(visible, enabled);
                        }
                    }
                    let [Some(output), Some(input)] = ports else {
                        continue;
                    };
                    let curve = Curve::new(output.center(), input.center());
                    if !moving {
                        if selected
                            .as_ref()
                            .is_some_and(|c| c.from == from && c.to == to)
                        {
                            selected_curve = Some(curve);
                        } else {
                            curve.paint(
                                window,
                                if enabled {
                                    CableStroke::Enabled
                                } else {
                                    CableStroke::Disabled
                                },
                            );
                        }
                    }
                    curves.push((from, to, curve));
                }
                let curves = Rc::new(curves);
                let hovered = if interactive
                    && drag.is_none()
                    && surface.is_hovered(window)
                    && !ports_ref.values().any(|port| port.is_hovered(window))
                {
                    cable_at(&curves, window.mouse_position())
                } else {
                    None
                };
                if let Some(index) = hovered {
                    curves[index].2.paint(window, CableStroke::Highlighted);
                    window.set_cursor_style(CursorStyle::OpenHand, &surface);
                }
                if let Some(curve) = selected_curve {
                    curve.paint(window, CableStroke::Highlighted);
                    for center in [curve.from, curve.to] {
                        window.paint_quad(
                            fill(
                                Bounds::centered_at(center, size(px(18.), px(18.))),
                                gpui::transparent_black(),
                            )
                            .corner_radii(px(9.))
                            .border_widths(px(1.5))
                            .border_color(rgb(palette().accent)),
                        );
                    }
                }
                // Seat each cable in the jack. A connected jack has a solid contact,
                // while an available one retains its hollow center.
                for (center, contact) in contacts {
                    if !contact.visible {
                        continue;
                    }
                    let cap = Bounds::centered_at(center, size(px(8.), px(8.)));
                    window.paint_quad(fill(cap, rgb(palette().background)).corner_radii(px(4.)));
                    let pin = Bounds::centered_at(center, size(px(4.), px(4.)));
                    let color: gpui::Hsla = if contact.enabled {
                        rgb(palette().accent).into()
                    } else {
                        gpui::Hsla::from(rgb(palette().muted)).opacity(0.68)
                    };
                    window.paint_quad(fill(pin, color).corner_radii(px(2.)));
                }
                if let (Some(drag), Some(preview)) = (&drag, &preview_curve)
                    && let Some(port) = ports_ref.get(&drag.anchor)
                {
                    let mouse = window.mouse_position();
                    let end = ports_ref
                        .iter()
                        .find(|(socket, target)| {
                            target.is_hovered(window) && drag.anchor.connection(socket).is_some()
                        })
                        .map_or(mouse, |(_, port)| port.center());
                    let curve = if drag.anchor.direction() == PortDirection::Output {
                        Curve::new(port.center(), end)
                    } else {
                        Curve::new(end, port.center())
                    };
                    preview.set(Some((curve, window.content_mask())));
                }
                drop(ports_ref);
                if !interactive {
                    return;
                }
                let hover_curves = curves.clone();
                let hover_surface = surface.clone();
                let hover_ports = ports.clone();
                let start_ports = ports.clone();
                let start_entity = entity.clone();
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if !phase.bubble() || e.button != MouseButton::Left {
                        return;
                    }
                    let ports = start_ports.borrow();
                    let hit_port = ports
                        .iter()
                        .find(|(_, port)| port.is_hovered(window))
                        .map(|(socket, _)| socket);
                    let hit_cable = surface
                        .is_hovered(window)
                        .then(|| cable_at(&curves, e.position))
                        .flatten();
                    let _ = start_entity.update(cx, |view, cx| {
                        let scope = CableScope {
                            device: device_id.clone(),
                            revision: view.state.generation,
                            dialog_route: dialog_route.clone(),
                        };
                        if !scope.current(view) {
                            return;
                        }
                        let (anchor, previous) = if let Some(socket) = hit_port {
                            match &view.selected_cable {
                                Some(s) if s.cable.contains(socket) => {
                                    (s.cable.anchor_for(socket).clone(), Some(s.cable.clone()))
                                }
                                _ => (socket.clone(), None),
                            }
                        } else if let Some(index) = hit_cable {
                            let (from, to, curve) = &curves[index];
                            let anchor = if (curve.from - e.position).magnitude()
                                < (curve.to - e.position).magnitude()
                            {
                                to
                            } else {
                                from
                            };
                            let cable = Cable {
                                from: from.clone(),
                                to: to.clone(),
                            };
                            view.selected_cable = Some(CableSelection {
                                scope: scope.clone(),
                                cable: cable.clone(),
                            });
                            (anchor.clone(), Some(cable))
                        } else {
                            if view.selected_cable.take().is_some() {
                                cx.notify();
                            }
                            return;
                        };
                        view.cable_drag = Some(CableDrag {
                            scope,
                            anchor,
                            previous,
                            pressed_at: e.position,
                            moved: false,
                        });
                        window.focus(if modal {
                            &view.dialog_focus
                        } else {
                            &view.focus
                        });
                        cx.notify();
                        cx.stop_propagation();
                    });
                });

                let moving_entity = entity.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = moving_entity.update(cx, |view, cx| {
                        let Some(drag) = view.cable_drag.as_mut() else {
                            let next = if hover_surface.is_hovered(window)
                                && !hover_ports
                                    .borrow()
                                    .values()
                                    .any(|port| port.is_hovered(window))
                            {
                                cable_at(&hover_curves, e.position)
                            } else {
                                None
                            };
                            if hovered != next {
                                cx.notify();
                            }
                            return;
                        };
                        if !e.dragging() {
                            view.cable_drag = None;
                        } else if drag.moved || (drag.pressed_at - e.position).magnitude() >= 3. {
                            drag.moved = true;
                        } else {
                            return;
                        }
                        cx.notify();
                    });
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if !phase.bubble() || e.button != MouseButton::Left {
                        return;
                    }
                    let _ = entity.update(cx, |view, cx| {
                        let Some(drag) = view.cable_drag.take() else {
                            return;
                        };
                        let ports = ports.borrow();
                        if let Some((target, _)) =
                            ports.iter().find(|(_, port)| port.is_hovered(window))
                        {
                            if drag.moved {
                                if let Some(connection) = drag.anchor.connection(target) {
                                    view.finish_cable(drag, Some(connection));
                                }
                            } else if drag.previous.is_none()
                                && target == &drag.anchor
                                && let Some(selected) = view.selected_cable.clone()
                                && let Some(connection) = selected.cable.reconnected(target)
                            {
                                view.change_cable(
                                    selected.scope,
                                    Some(selected.cable),
                                    Some(connection),
                                );
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .size_full()
        .top_0()
        .left_0();
        let Some(preview) = preview else {
            return surface.into_any_element();
        };
        div()
            .absolute()
            .inset_0()
            .child(surface)
            .child(gpui::deferred(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        if let Some((curve, mask)) = preview.take() {
                            window.with_content_mask(Some(mask), |window| {
                                curve.paint(window, CableStroke::Highlighted)
                            });
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            ))
            .into_any_element()
    }
}

pub fn disconnect_target(cx: &Context<View>) -> impl IntoElement {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_4()
        .flex()
        .justify_center()
        .child(
            div()
                .id("disconnect-cable")
                .occlude()
                .cursor(CursorStyle::ClosedHand)
                .rounded_lg()
                .bg(rgb(palette().control))
                .border_1()
                .border_color(rgb(palette().meter_clip))
                .text_color(rgb(palette().meter_clip))
                .hover(|s| s.bg(rgb(palette().danger_surface)))
                .px_4()
                .py_2()
                .child("Drop to disconnect")
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        if let Some(drag) = view.cable_drag.take()
                            && drag.moving_wire()
                        {
                            view.finish_cable(drag, None);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }),
                ),
        )
}

pub fn selection_toolbar(cx: &Context<View>) -> impl IntoElement {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_4()
        .flex()
        .justify_center()
        .child(actions::selection_actions(cx))
}

impl View {
    pub(super) fn clear_stale_cables(&mut self, hidden: bool, patchbay: Patchbay) {
        let visible =
            |socket: &Socket| self.dialog.is_some() || (!hidden && patchbay.shows(socket));
        if self
            .selected_cable
            .as_ref()
            .is_some_and(|s| !s.scope.current(self) || !visible(&s.cable.from))
        {
            self.selected_cable = None;
        }
        if self
            .cable_drag
            .as_ref()
            .is_some_and(|d| !d.scope.current(self) || !visible(&d.anchor))
        {
            self.cable_drag = None;
        }
    }

    pub(super) fn show_cable_actions(&self) -> bool {
        self.selected_cable.is_some() && self.cable_drag.is_none()
    }

    pub(super) fn disconnect_selected_cable(&mut self) {
        if let Some(selected) = self.selected_cable.clone() {
            self.change_cable(selected.scope, Some(selected.cable), None);
        }
    }

    fn finish_cable(&mut self, drag: CableDrag, replacement: Option<(String, Wire)>) {
        self.change_cable(drag.scope, drag.previous, replacement);
    }

    fn change_cable(
        &mut self,
        scope: CableScope,
        previous: Option<Cable>,
        replacement: Option<(String, Wire)>,
    ) {
        if !scope.current(self) {
            return;
        }
        let previous = previous.as_ref().and_then(Cable::connection);
        if previous == replacement {
            return;
        }
        let Some(device) = self.selected() else {
            return;
        };
        if let Some((id, wire)) = &replacement {
            let wires = device
                .sources
                .iter()
                .find(|source| &source.id == id)
                .map(|source| &source.wires)
                .or_else(|| {
                    device
                        .monitors
                        .iter()
                        .find(|monitor| &monitor.id == id)
                        .map(|monitor| &monitor.wires)
                });
            if wires.is_none_or(|wires| wires.contains(wire)) {
                return;
            }
        }
        let notice = match (&previous, &replacement) {
            (Some(_), None) => Some("Cable disconnected"),
            (Some(_), Some(_)) => Some("Cable moved"),
            _ => None,
        };
        if self.edit_device(
            &scope.device,
            |device| {
                if let Some((id, wire)) = &previous
                    && let Some((_, wires)) = device.route_mut(id)
                {
                    wires.retain(|old| old != wire);
                }
                if let Some((id, wire)) = replacement
                    && let Some((_, wires)) = device.route_mut(&id)
                {
                    wires.push(wire);
                }
            },
            notice,
        ) {
            self.selected_cable = None;
        }
    }
}

impl Patchbay {
    fn shows(self, socket: &Socket) -> bool {
        match socket {
            Socket::Source(..) | Socket::Input(_) => self.shows_sources(),
            Socket::Output(_) | Socket::Monitor(..) => self.shows_monitors(),
        }
    }
}

#[derive(Clone, Copy)]
struct Curve {
    from: Point<Pixels>,
    a: Point<Pixels>,
    b: Point<Pixels>,
    to: Point<Pixels>,
}

#[derive(Default)]
struct JackContact {
    visible: bool,
    enabled: bool,
}

impl JackContact {
    fn include(&mut self, cable_visible: bool, route_enabled: bool) {
        self.visible |= cable_visible;
        self.enabled |= route_enabled;
    }
}

enum CableStroke {
    Enabled,
    Disabled,
    Highlighted,
}

fn cable_at(curves: &[(Socket, Socket, Curve)], pointer: Point<Pixels>) -> Option<usize> {
    curves
        .iter()
        .enumerate()
        .filter_map(|(index, (_, _, curve))| {
            // Both Bézier control points lie inside the endpoint rectangle.
            let radius = px(9.);
            if pointer.x < curve.from.x.min(curve.to.x) - radius
                || pointer.x > curve.from.x.max(curve.to.x) + radius
                || pointer.y < curve.from.y.min(curve.to.y) - radius
                || pointer.y > curve.from.y.max(curve.to.y) + radius
            {
                return None;
            }
            let distance = curve.distance_squared(pointer);
            (distance <= f32::from(radius).powi(2)).then_some((index, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

impl Curve {
    fn new(from: Point<Pixels>, to: Point<Pixels>) -> Self {
        let bend = (to.x - from.x) * 0.45;
        Self {
            from,
            a: point(from.x + bend, from.y),
            b: point(to.x - bend, to.y),
            to,
        }
    }

    fn paint(&self, window: &mut gpui::Window, stroke: CableStroke) {
        let palette = palette();
        let (width, color, opacity) = match stroke {
            CableStroke::Enabled => (1.8, palette.accent, 0.68),
            CableStroke::Disabled => (1.8, palette.muted, 0.48),
            CableStroke::Highlighted => (2.8, palette.accent, 1.),
        };
        let mut builder = PathBuilder::stroke(px(width));
        builder.move_to(self.from);
        builder.cubic_bezier_to(self.to, self.a, self.b);
        if let Ok(path) = builder.build() {
            let color: gpui::Hsla = rgb(color).into();
            window.paint_path(path, color.opacity(opacity));
        }
    }

    fn distance_squared(&self, target: Point<Pixels>) -> f32 {
        let mut closest = f32::MAX;
        let mut previous = self.from;
        for step in 1..=24 {
            let t = step as f32 / 24.;
            let m = 1. - t;
            let at = self.from * (m * m * m)
                + self.a * (3. * m * m * t)
                + self.b * (3. * m * t * t)
                + self.to * (t * t * t);
            let segment = at - previous;
            let delta = target - previous;
            let (dx, dy) = (f32::from(segment.x), f32::from(segment.y));
            let fraction = ((f32::from(delta.x) * dx + f32::from(delta.y) * dy)
                / (dx * dx + dy * dy).max(f32::EPSILON))
            .clamp(0., 1.);
            let offset = delta - segment * fraction;
            closest = closest.min(f32::from(offset.x).powi(2) + f32::from(offset.y).powi(2));
            previous = at;
        }
        closest
    }
}

pub struct Editor {
    device: String,
    route: String,
    monitor: bool,
}

impl Editor {
    pub fn new(device: String, route: String, monitor: bool) -> Self {
        Self {
            device,
            route,
            monitor,
        }
    }

    pub fn render(&self, view: &View, window: &gpui::Window, cx: &Context<View>) -> gpui::Div {
        let Some(snapshot) = &view.state.snapshot else {
            return column().child(subdued("Route unavailable"));
        };
        let Some(device) = snapshot.config.device(&self.device) else {
            return column().child(subdued("Route unavailable"));
        };
        let route = if self.monitor {
            device
                .monitors
                .iter()
                .find(|item| item.id == self.route)
                .map(|monitor| {
                    Route::monitor(monitor, device, &snapshot.config, &view.state.status)
                })
        } else {
            device
                .sources
                .iter()
                .find(|item| item.id == self.route)
                .map(|source| Route::source(source, device, &snapshot.config, &view.state.status))
        };
        let Some(route) = route else {
            return column().child(subdued("Route unavailable"));
        };
        let layout = Layout {
            dialog_route: Some(self.route.clone()),
            ..Default::default()
        };
        let route_key = tributary_sdk::metering::route_key(&device.id, &route.id);
        let group = |left: bool| {
            let (key, title, enabled) = if left == self.monitor {
                (&device.id, &device.name, device.enabled)
            } else {
                (&route_key, &route.name, route.enabled(device))
            };
            let colors = palette().route_controls(enabled);
            let names = if left { &route.inputs } else { &route.outputs };
            let (labels, label_width) = super::channel_labels(names, 0, window);
            column()
                .when(!enabled, |bank| bank.opacity(super::INACTIVE_ROUTE_OPACITY))
                .flex_1()
                .gap_0()
                .bg(rgb(palette().card))
                .rounded_md()
                .child(
                    heading(title.clone())
                        .id(if left { "from-name" } else { "to-name" })
                        .w_full()
                        .truncate()
                        .px_3()
                        .py_2()
                        .text_sm()
                        .border_b_1()
                        .border_color(rgb(palette().border))
                        .when(view.cable_drag.is_none(), |title_row| {
                            title_row.tooltip(super::hint(title.clone()))
                        }),
                )
                .child(
                    column()
                        .id(if left { "wire-from" } else { "wire-to" })
                        .gap_0()
                        .py_1()
                        .max_h(px(232.))
                        .overflow_y_scroll()
                        .children(labels.into_iter().enumerate().map(|(index, label)| {
                            let index = index as u8;
                            let socket = match (self.monitor, left) {
                                (false, true) => Socket::Source(route.id.clone(), index),
                                (false, false) => Socket::Input(index),
                                (true, true) => Socket::Output(index),
                                (true, false) => Socket::Monitor(route.id.clone(), index),
                            };
                            let jack =
                                layout.port(socket, label.clone().into(), &device.id, view, cx);
                            super::channel_row()
                                .when(left, |r| r.pl_3().pr_1())
                                .when(!left, |r| r.flex_row_reverse().pl_1().pr_3())
                                .child(super::channel_readout(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(rgb(colors.muted))
                                        .when(left && !self.monitor, |name| name.text_right())
                                        .child(label),
                                    label_width,
                                    view.meter_track(key, usize::from(index), enabled, true),
                                    !left && self.monitor,
                                ))
                                .child(jack)
                        })),
                )
        };
        column().child(
            row()
                .relative()
                .items_start()
                .gap(px(48.))
                .child(group(true))
                .child(group(false))
                .child(layout.canvas(device, view, cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_layouts_keep_both_ends_of_each_visible_cable_editable() {
        for width in [360., 480., 699., 700., 839., 840., 940.] {
            for monitors in [false, true] {
                let layout = Patchbay::for_width(px(width), monitors);
                assert_eq!(layout.two_columns(), width < 700.);
                for port in [Socket::Source("app".into(), 0), Socket::Input(0)] {
                    assert_eq!(layout.shows(&port), width >= 700. || !monitors);
                }
                for port in [Socket::Output(0), Socket::Monitor("speakers".into(), 0)] {
                    assert_eq!(layout.shows(&port), width >= 700. || monitors);
                }
            }
        }
    }

    #[test]
    fn a_shared_contact_follows_enabled_routes_regardless_of_draw_order() {
        for cables in [
            [(true, false), (false, true)],
            [(false, true), (true, false)],
        ] {
            let mut contact = JackContact::default();
            for (visible, enabled) in cables {
                contact.include(visible, enabled);
            }
            assert!(contact.visible && contact.enabled);
        }
        let mut disabled = JackContact::default();
        disabled.include(true, false);
        assert!(disabled.visible && !disabled.enabled);
        let mut hidden = JackContact::default();
        hidden.include(false, true);
        assert!(!hidden.visible);
    }

    #[test]
    fn selecting_a_replacement_port_preserves_the_opposite_endpoint() {
        let cable = Cable {
            from: Socket::Source("mic".into(), 3),
            to: Socket::Input(0),
        };
        assert_eq!(
            cable.reconnected(&Socket::Input(1)),
            Some(("mic".into(), Wire { from: 3, to: 1 }))
        );
        assert_eq!(
            cable.reconnected(&Socket::Source("keys".into(), 2)),
            Some(("keys".into(), Wire { from: 2, to: 0 }))
        );
        assert_eq!(
            cable.reconnected(&Socket::Monitor("speakers".into(), 0)),
            None
        );

        let cable = Cable {
            from: Socket::Output(1),
            to: Socket::Monitor("speakers".into(), 3),
        };
        assert_eq!(
            cable.reconnected(&Socket::Output(0)),
            Some(("speakers".into(), Wire { from: 0, to: 3 }))
        );
        assert_eq!(
            cable.reconnected(&Socket::Monitor("headphones".into(), 0)),
            Some(("headphones".into(), Wire { from: 1, to: 0 }))
        );
        assert_eq!(cable.reconnected(&Socket::Input(0)), None);
    }

    #[test]
    fn nearby_parallel_cables_pick_the_nearest_line_with_a_forgiving_hit_area() {
        let cable = |channel, y| {
            (
                Socket::Source("mic".into(), channel),
                Socket::Input(channel),
                Curve::new(point(px(0.), px(y)), point(px(100.), px(y))),
            )
        };
        let curves = [cable(0, 20.), cable(1, 32.)];
        let hit = |y| cable_at(&curves, point(px(50.), px(y)));
        assert_eq!(hit(12.), Some(0));
        assert_eq!(hit(25.), Some(0));
        assert_eq!(hit(27.), Some(1));
        assert_eq!(hit(44.), None);
    }
}
