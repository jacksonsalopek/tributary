use super::{
    ACCENT, BACKGROUND, BORDER, CONTROL, MUTED, Route, SELECTED, View, column, heading, row,
    subdued,
};
use gpui::{
    Bounds, Context, CursorStyle, Hitbox, HitboxBehavior, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, SharedString, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};
use tributary_sdk::model::{Device, Wire};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Socket {
    Source(String, u8),
    Input(u8),
    Send(u8),
    Monitor(String, u8),
}

impl Socket {
    fn sends(&self) -> bool {
        matches!(self, Self::Source(..) | Self::Send(_))
    }

    fn connection(&self, other: &Self) -> Option<(String, Wire)> {
        match (self, other) {
            (Self::Source(id, from), Self::Input(to))
            | (Self::Input(to), Self::Source(id, from))
            | (Self::Send(from), Self::Monitor(id, to))
            | (Self::Monitor(id, to), Self::Send(from)) => Some((
                id.clone(),
                Wire {
                    from: *from,
                    to: *to,
                },
            )),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct CableDrag {
    device: String,
    revision: u64,
    anchor: Socket,
    previous: Option<(String, Wire)>,
    pressed_at: Point<Pixels>,
    moved: bool,
}

impl CableDrag {
    pub fn moving_wire(&self) -> bool {
        self.moved && self.previous.is_some()
    }
}

struct PortTip(SharedString);

impl gpui::Render for PortTip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        column()
            .rounded_md()
            .bg(rgb(CONTROL))
            .p_2()
            .gap_0()
            .child(self.0.clone())
            .child(subdued(
                "Drag a jack to connect. Drag a cable to move or disconnect.",
            ))
    }
}

#[derive(Default)]
pub struct Layout {
    ports: Rc<RefCell<HashMap<Socket, Hitbox>>>,
    modal: bool,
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
        let drag = view.cable_drag.as_ref().filter(|drag| {
            drag.moved && drag.device == device && self.modal == view.dialog.is_some()
        });
        let compatible = drag.is_some_and(|drag| drag.anchor.connection(&socket).is_some());
        let color = match drag {
            Some(drag) if compatible || drag.anchor == socket => ACCENT,
            Some(_) => BORDER,
            None => 0x91b3ae,
        };
        div()
            .id(SharedString::from(format!("{socket:?}")))
            .size(px(24.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor(if drag.is_some() && !compatible {
                CursorStyle::OperationNotAllowed
            } else {
                CursorStyle::Crosshair
            })
            .hover(|s| s.bg(rgb(SELECTED)))
            .when(
                self.modal == view.dialog.is_some() && view.cable_drag.is_none(),
                |port| port.tooltip(move |_, cx| cx.new(|_| PortTip(label.clone())).into()),
            )
            .relative()
            .child(
                div()
                    .size(px(12.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(color))
                    .bg(rgb(BACKGROUND)),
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
        let modal = self.modal;
        let interactive = modal == view.dialog.is_some();
        let drag = view
            .cable_drag
            .clone()
            .filter(|drag| drag.device == device.id && interactive);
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
                    )
                })
            })
            .chain(device.monitors.iter().flat_map(|monitor| {
                monitor.wires.iter().map(|wire| {
                    (
                        Socket::Send(wire.from),
                        Socket::Monitor(monitor.id.clone(), wire.to),
                    )
                })
            }))
            .collect();

        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, surface, window, _| {
                let ports_ref = ports.borrow();
                let mut curves = Vec::new();
                let mut plugged = HashSet::new();
                for (from, to) in connections {
                    let Some((output, input)) = ports_ref.get(&from).zip(ports_ref.get(&to)) else {
                        continue;
                    };
                    // The dialog's two channel lists scroll independently.
                    if modal
                        && [output, input]
                            .iter()
                            .any(|port| !port.content_mask.bounds.contains(&port.center()))
                    {
                        continue;
                    }
                    let curve = Curve::new(output.center(), input.center());
                    let moving = drag.as_ref().is_some_and(|drag| {
                        drag.moving_wire() && from.connection(&to) == drag.previous
                    });
                    if !moving {
                        curve.paint(window, false);
                        plugged.extend([curve.from, curve.to]);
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
                    curves[index].2.paint(window, true);
                    window.set_cursor_style(CursorStyle::OpenHand, &surface);
                }
                // Seat each cable in the jack. A connected jack has a solid contact,
                // while an available one retains its hollow center.
                for center in plugged {
                    let cap = Bounds::centered_at(center, size(px(8.), px(8.)));
                    window.paint_quad(fill(cap, rgb(BACKGROUND)).corner_radii(px(4.)));
                    let pin = Bounds::centered_at(center, size(px(4.), px(4.)));
                    window.paint_quad(fill(pin, rgb(ACCENT)).corner_radii(px(2.)));
                }
                if let Some(drag) = &drag
                    && drag.moved
                    && let Some(port) = ports_ref.get(&drag.anchor)
                {
                    let mouse = window.mouse_position();
                    let end = ports_ref
                        .iter()
                        .find(|(socket, target)| {
                            target.is_hovered(window) && drag.anchor.connection(socket).is_some()
                        })
                        .map_or(mouse, |(_, port)| port.center());
                    if drag.anchor.sends() {
                        Curve::new(port.center(), end).paint(window, true);
                    } else {
                        Curve::new(end, port.center()).paint(window, true);
                    }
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
                    if !phase.bubble()
                        || e.button != MouseButton::Left
                        || !surface.is_hovered(window)
                    {
                        return;
                    }
                    let ports = start_ports.borrow();
                    let hit = ports.iter().find(|(_, port)| port.is_hovered(window));
                    let (anchor, previous) = if let Some((socket, _)) = hit {
                        (socket.clone(), None)
                    } else {
                        let Some(index) = cable_at(&curves, e.position) else {
                            return;
                        };
                        let (from, to, curve) = &curves[index];
                        let anchor = if (curve.from - e.position).magnitude()
                            < (curve.to - e.position).magnitude()
                        {
                            to
                        } else {
                            from
                        };
                        (anchor.clone(), from.connection(to))
                    };
                    let _ = start_entity.update(cx, |view, cx| {
                        let Some(snapshot) = &view.snapshot else {
                            return;
                        };
                        view.cable_drag = Some(CableDrag {
                            device: device_id.clone(),
                            revision: snapshot.revision,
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
                        if drag.moved
                            && let Some((target, _)) = ports
                                .borrow()
                                .iter()
                                .find(|(_, port)| port.is_hovered(window))
                            && let Some(connection) = drag.anchor.connection(target)
                        {
                            view.finish_cable(drag, Some(connection));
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
        .left_0()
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
                .bg(rgb(CONTROL))
                .border_1()
                .border_color(rgb(0xca807e))
                .text_color(rgb(0xffb4ae))
                .hover(|s| s.bg(rgb(0x502725)))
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

impl View {
    fn finish_cable(&mut self, drag: CableDrag, replacement: Option<(String, Wire)>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if snapshot.revision != drag.revision || drag.previous == replacement {
            return;
        }
        let Some(device) = snapshot
            .config
            .devices
            .iter()
            .find(|device| device.id == drag.device)
        else {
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
        let notice = match (&drag.previous, &replacement) {
            (Some(_), None) => Some("Cable disconnected"),
            (Some(_), Some(_)) => Some("Cable moved"),
            _ => None,
        };
        self.edit_device(
            &drag.device,
            |device| {
                if let Some((id, wire)) = &drag.previous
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
        );
    }
}

#[derive(Clone, Copy)]
struct Curve {
    from: Point<Pixels>,
    a: Point<Pixels>,
    b: Point<Pixels>,
    to: Point<Pixels>,
}

fn cable_at(curves: &[(Socket, Socket, Curve)], pointer: Point<Pixels>) -> Option<usize> {
    curves
        .iter()
        .enumerate()
        .filter_map(|(index, (_, _, curve))| {
            // Both Bézier control points lie inside the endpoint rectangle.
            let radius = px(6.);
            if pointer.x < curve.from.x.min(curve.to.x) - radius
                || pointer.x > curve.from.x.max(curve.to.x) + radius
                || pointer.y < curve.from.y.min(curve.to.y) - radius
                || pointer.y > curve.from.y.max(curve.to.y) + radius
            {
                return None;
            }
            let distance = curve.distance_squared(pointer);
            (distance < 36.).then_some((index, distance))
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

    fn paint(&self, window: &mut gpui::Window, active: bool) {
        let mut builder = PathBuilder::stroke(px(if active { 2.8 } else { 1.8 }));
        builder.move_to(self.from);
        builder.cubic_bezier_to(self.to, self.a, self.b);
        if let Ok(path) = builder.build() {
            let color: gpui::Hsla = rgb(ACCENT).into();
            window.paint_path(path, color.opacity(if active { 1. } else { 0.68 }));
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

    pub fn render(&self, view: &View, cx: &Context<View>) -> gpui::Div {
        let Some(snapshot) = &view.snapshot else {
            return column().child(subdued("Route unavailable"));
        };
        let Some(device) = snapshot
            .config
            .devices
            .iter()
            .find(|device| device.id == self.device)
        else {
            return column().child(subdued("Route unavailable"));
        };
        let route = if self.monitor {
            device
                .monitors
                .iter()
                .find(|item| item.id == self.route)
                .map(|monitor| Route::monitor(monitor, device, &view.status))
        } else {
            device
                .sources
                .iter()
                .find(|item| item.id == self.route)
                .map(|source| Route::source(source, device, &snapshot.config, &view.status))
        };
        let Some(route) = route else {
            return column().child(subdued("Route unavailable"));
        };
        let layout = Layout {
            modal: true,
            ..Default::default()
        };
        let route_key = tributary_sdk::metering::route_key(&device.id, &route.id);
        let group = |left: bool| {
            let levels = tributary_sdk::metering::channels(
                &view.levels,
                if left == self.monitor {
                    &device.id
                } else {
                    &route_key
                },
            );
            let names = if left { &route.inputs } else { &route.outputs };
            let title = if left == self.monitor {
                device.name.clone()
            } else {
                route.name.clone()
            };
            column()
                .flex_1()
                .gap_0()
                .bg(rgb(super::CARD))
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
                        .border_color(rgb(BORDER))
                        .when(view.cable_drag.is_none(), |title_row| {
                            title_row.tooltip(super::hint(title))
                        }),
                )
                .child(
                    column()
                        .id(if left { "wire-from" } else { "wire-to" })
                        .gap_0()
                        .py_1()
                        .max_h(px(232.))
                        .overflow_y_scroll()
                        .children(names.iter().enumerate().map(|(index, name)| {
                            let label = super::channel_label(index, name);
                            let index = index as u8;
                            let socket = match (self.monitor, left) {
                                (false, true) => Socket::Source(route.id.clone(), index),
                                (false, false) => Socket::Input(index),
                                (true, true) => Socket::Send(index),
                                (true, false) => Socket::Monitor(route.id.clone(), index),
                            };
                            let jack =
                                layout.port(socket, label.clone().into(), &device.id, view, cx);
                            row()
                                .flex_shrink_0()
                                .h(px(34.))
                                .gap_1()
                                .when(left, |r| r.pl_3().pr_1())
                                .when(!left, |r| r.flex_row_reverse().pl_1().pr_3())
                                .child(super::channel_readout(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(rgb(MUTED))
                                        .child(label),
                                    levels,
                                    usize::from(index),
                                    !left,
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
