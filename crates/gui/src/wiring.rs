use super::{
    ACCENT, BACKGROUND, Dialog, Route, SELECTED, View, button, column, heading, row, subdued,
};
use gpui::{
    Context, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point, SharedString, canvas, div,
    point, prelude::*, px, rgb,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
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

struct SocketLabel(SharedString);

impl gpui::Render for SocketLabel {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(320.))
            .px_2()
            .rounded_md()
            .bg(rgb(ACCENT))
            .text_color(rgb(BACKGROUND))
            .child(self.0.clone())
    }
}

#[derive(Default)]
pub struct Layout {
    ports: Rc<RefCell<HashMap<Socket, Point<Pixels>>>>,
}

impl Layout {
    pub fn port(
        &self,
        socket: Socket,
        label: SharedString,
        device: &str,
        view: &View,
        cx: &Context<View>,
    ) -> impl IntoElement + use<> {
        let ports = self.ports.clone();
        let location = socket.clone();
        let click = socket.clone();
        let id = device.to_owned();
        let drop_id = id.clone();
        let named_port = matches!(socket, Socket::Source(..) | Socket::Monitor(..));
        let tooltip = label.clone();
        let drag_label = label.clone();
        button(
            SharedString::from(format!("{socket:?}")),
            label,
            cx,
            move |view, _, _| {
                if let Some(previous) = view.socket.take() {
                    if previous != click && !view.connect(&id, &previous, &click) {
                        view.socket = Some(click.clone());
                    }
                } else {
                    view.socket = Some(click.clone());
                }
            },
        )
        .relative()
        .min_w(px(23.))
        .when(named_port, |port| {
            port.w_full()
                .max_w(px(154.))
                .whitespace_nowrap()
                .overflow_hidden()
                .tooltip(move |_, cx| cx.new(|_| SocketLabel(tooltip.clone())).into())
        })
        .text_center()
        .text_xs()
        .when(view.socket.as_ref() == Some(&socket), |port| {
            port.bg(rgb(SELECTED))
                .text_color(rgb(ACCENT))
                .border_color(rgb(ACCENT))
        })
        .on_drag(socket.clone(), move |_: &Socket, _, _, cx| {
            cx.new(|_| SocketLabel(drag_label.clone()))
        })
        .on_drop(cx.listener(move |view, from: &Socket, _, cx| {
            view.socket = None;
            view.connect(&drop_id, from, &socket);
            cx.notify();
        }))
        .child(
            canvas(
                move |bounds, _, _| {
                    let x = if location.sends() {
                        bounds.right()
                    } else {
                        bounds.left()
                    };
                    ports
                        .borrow_mut()
                        .insert(location.clone(), point(x, bounds.center().y));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
            .top_0()
            .left_0(),
        )
    }

    pub fn canvas(
        &self,
        device: &Device,
        view: &View,
        cx: &Context<View>,
    ) -> impl IntoElement + use<> {
        let ports = self.ports.clone();
        let selected = view.wire.clone();
        let armed = view.socket.clone();
        let dialog = view.dialog.is_some();
        let entity = cx.weak_entity();
        let connections: Vec<_> = device
            .sources
            .iter()
            .flat_map(|source| {
                source.wires.iter().map(|&wire| {
                    (
                        (source.id.clone(), wire),
                        Socket::Source(source.id.clone(), wire.from),
                        Socket::Input(wire.to),
                    )
                })
            })
            .chain(device.monitors.iter().flat_map(|monitor| {
                monitor.wires.iter().map(|&wire| {
                    (
                        (monitor.id.clone(), wire),
                        Socket::Send(wire.from),
                        Socket::Monitor(monitor.id.clone(), wire.to),
                    )
                })
            }))
            .collect();

        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let ports = ports.borrow();
                let mut curves = Vec::new();
                for (key, from, to) in &connections {
                    if let Some((&from, &to)) = ports.get(from).zip(ports.get(to)) {
                        let curve = Curve::new(from, to);
                        let active = selected.as_ref() == Some(key);
                        curve.paint(window, active);
                        curves.push((key.clone(), curve));
                    }
                }
                if let Some(armed) = &armed
                    && let Some(&port) = ports.get(armed)
                    && bounds.contains(&window.mouse_position())
                {
                    let mouse = window.mouse_position();
                    let (from, to) = if armed.sends() {
                        (port, mouse)
                    } else {
                        (mouse, port)
                    };
                    Curve::new(from, to).paint(window, true);
                }

                if !dialog {
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if !phase.bubble()
                            || event.button != MouseButton::Left
                            || !bounds.contains(&event.position)
                        {
                            return;
                        }
                        // Let the socket controls own clicks near connection endpoints.
                        let hit = curves
                            .iter()
                            .filter_map(|(key, curve)| {
                                let distance = curve.distance_squared(event.position);
                                (distance < 36.).then_some((distance, key))
                            })
                            .min_by(|a, b| a.0.total_cmp(&b.0));
                        if let Some((_, key)) = hit {
                            let _ = entity.update(cx, |view, cx| {
                                view.wire = Some(key.clone());
                                view.socket = None;
                                window.focus(&view.focus);
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full()
        .top_0()
        .left_0()
    }
}

#[derive(Clone, Copy)]
struct Curve {
    from: Point<Pixels>,
    a: Point<Pixels>,
    b: Point<Pixels>,
    to: Point<Pixels>,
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
        let mut builder = PathBuilder::stroke(px(if active { 3. } else { 1.5 }));
        builder.move_to(self.from);
        builder.cubic_bezier_to(self.to, self.a, self.b);
        if let Ok(path) = builder.build() {
            let color: gpui::Hsla = rgb(ACCENT).into();
            window.paint_path(path, color.opacity(if active { 1. } else { 0.5 }));
        }
    }

    fn distance_squared(&self, target: Point<Pixels>) -> f32 {
        (2..31)
            .map(|step| {
                let t = step as f32 / 32.;
                let m = 1. - t;
                let at = self.from * (m * m * m)
                    + self.a * (3. * m * m * t)
                    + self.b * (3. * m * t * t)
                    + self.to * (t * t * t);
                let x = f32::from(target.x - at.x);
                let y = f32::from(target.y - at.y);
                x * x + y * y
            })
            .fold(f32::INFINITY, f32::min)
    }
}

impl View {
    fn connect(&mut self, device: &str, from: &Socket, to: &Socket) -> bool {
        let Some((route, wire)) = from.connection(to) else {
            return false;
        };
        self.edit_route(
            device,
            &route,
            |_, wires| {
                if !wires.contains(&wire) {
                    wires.push(wire);
                }
            },
            None,
        )
    }

    pub fn delete_selected_wire(&mut self) {
        if let Some(((route, wire), device)) = self.wire.take().zip(self.selected.clone()) {
            self.edit_route(
                &device,
                &route,
                |_, wires| wires.retain(|item| *item != wire),
                Some("Wire deleted"),
            );
        }
    }
}

pub struct Editor {
    device: String,
    route: String,
    monitor: bool,
    from: u8,
    to: u8,
}

impl Editor {
    pub fn new(device: String, route: String, monitor: bool) -> Self {
        Self {
            device,
            route,
            monitor,
            from: 0,
            to: 0,
        }
    }

    pub fn render(&self, view: &View, cx: &Context<View>) -> gpui::Div {
        let current = view.snapshot.as_ref().and_then(|snapshot| {
            let device = snapshot
                .config
                .devices
                .iter()
                .find(|device| device.id == self.device)?;
            if self.monitor {
                let monitor = device
                    .monitors
                    .iter()
                    .find(|monitor| monitor.id == self.route)?;
                Some(Route::monitor(monitor, device, &view.status))
            } else {
                let source = device
                    .sources
                    .iter()
                    .find(|source| source.id == self.route)?;
                Some(Route::source(
                    source,
                    device,
                    &snapshot.config,
                    &view.status,
                ))
            }
        });
        let Some(route) = current else {
            return column().child(subdued("Route unavailable"));
        };
        let from = self.from.min((route.inputs.len() - 1) as u8);
        let to = self.to.min((route.outputs.len() - 1) as u8);
        let wire = Wire { from, to };
        let device = self.device.clone();
        let id = route.id.clone();
        column()
            .child(heading(route.name))
            .child(
                row()
                    .items_start()
                    .child(channel_list("From", &route.inputs, from, true, cx))
                    .child(channel_list("To", &route.outputs, to, false, cx)),
            )
            .child(if route.wires.contains(&wire) {
                subdued("These channels are connected").into_any_element()
            } else {
                button("add-wire", "Add Wire", cx, move |view, _, _| {
                    view.edit_route(
                        &device,
                        &id,
                        |_, wires| {
                            if !wires.contains(&wire) {
                                wires.push(wire);
                            }
                        },
                        None,
                    );
                })
                .into_any_element()
            })
            .children(route.wires.iter().map(|&wire| {
                let device = self.device.clone();
                let id = route.id.clone();
                row()
                    .id(("wire", usize::from(wire.from) * 64 + usize::from(wire.to)))
                    .justify_between()
                    .child(subdued(format!(
                        "{} → {}",
                        route.inputs[usize::from(wire.from)],
                        route.outputs[usize::from(wire.to)]
                    )))
                    .child(button("remove", "Remove", cx, move |view, _, _| {
                        view.edit_route(
                            &device,
                            &id,
                            |_, wires| wires.retain(|item| *item != wire),
                            Some("Wire deleted"),
                        );
                    }))
            }))
    }
}

fn channel_list(
    title: &'static str,
    names: &[String],
    selected: u8,
    input: bool,
    cx: &Context<View>,
) -> impl IntoElement {
    column().flex_1().child(subdued(title)).child(
        column()
            .id(title)
            .max_h(px(158.))
            .overflow_y_scroll()
            .gap_1()
            .children(names.iter().enumerate().map(|(index, name)| {
                button(("port", index), name.clone(), cx, move |view, _, _| {
                    if let Some(Dialog::Wires(editor)) = &mut view.dialog {
                        if input {
                            editor.from = index as u8;
                        } else {
                            editor.to = index as u8;
                        }
                    }
                })
                .when(index == usize::from(selected), |item| {
                    item.bg(rgb(SELECTED))
                        .text_color(rgb(ACCENT))
                        .border_color(rgb(ACCENT))
                })
            })),
    )
}
