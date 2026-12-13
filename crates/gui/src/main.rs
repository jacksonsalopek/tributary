mod controls;
mod input;
mod portal;
mod service;
mod theme;
mod wiring;
use theme::palette;

use controls::{glyph, hint, icon_button, icons, switch};
use gio::prelude::*;
use gpui::{
    App, Application, Bounds, Context, Entity, Focusable, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size,
};
use input::TextInput;
use std::{
    rc::Rc,
    time::{Duration, Instant},
};
use tributary_sdk::{
    Client, Endpoint, EndpointKind, Peaks, Snapshot, Status,
    model::{
        AppProperty, Config, Controls, Device, Monitor, Preferences, Source, SourceKind, Wire,
        default_channel_name, identity,
    },
    new_id,
};

const APP_ID: &str = "audio.fluid.Tributary";

fn main() {
    let registration = gio::Application::new(Some(APP_ID), gio::ApplicationFlags::FLAGS_NONE);
    if registration.register(gio::Cancellable::NONE).is_ok() && registration.is_remote() {
        registration.activate();
        return;
    }

    let application = Application::new().with_assets(controls::Icons);
    application.run(|cx: &mut App| {
        theme::start(cx);
        input::bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(360.), px(420.))),
                    window_decorations: (cx.compositor_name() == "Wayland")
                        .then_some(gpui::WindowDecorations::Client),
                    ..Default::default()
                },
                |window, cx| {
                    window.set_app_id(APP_ID);
                    window.set_window_title("Tributary");
                    let view = cx.new(|cx| View::new(window, cx));
                    window.focus(&view.read(cx).focus);
                    view
                },
            )
            .expect("open Tributary window");
        let activation = Rc::new(std::cell::Cell::new(false));
        registration.connect_activate({
            let activation = activation.clone();
            move |_| activation.set(true)
        });
        cx.spawn(async move |cx| {
            let _registration = registration;
            let glib = gio::glib::MainContext::default();
            loop {
                while glib.pending() {
                    glib.iteration(false);
                }
                if activation.replace(false) {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                }
                gpui::Timer::after(Duration::from_millis(40)).await;
            }
        })
        .detach();
        cx.activate(true);
    });
}

type Edit = Rc<dyn Fn(&mut Config)>;
type TextEdit = Rc<dyn Fn(&mut View, String) -> bool>;
type Sections = Vec<(&'static str, Vec<(String, Edit)>)>;

enum Dialog {
    Text {
        title: &'static str,
        input: Entity<TextInput>,
        apply: TextEdit,
    },
    Picker {
        revision: u64,
        title: &'static str,
        search: Entity<TextInput>,
        sections: Sections,
    },
    Preferences(Preferences),
    Wires(wiring::Editor),
}

struct Notice {
    text: String,
    undo: Option<(u64, Config)>,
    expires: Instant,
}

struct View {
    client: Option<Client>,
    snapshot: Option<Snapshot>,
    selected: Option<String>,
    status: Status,
    peaks: Peaks,
    dialog: Option<Dialog>,
    notice: Option<Notice>,
    cable_drag: Option<wiring::CableDrag>,
    narrow_editor: bool,
    focus: gpui::FocusHandle,
    dialog_focus: gpui::FocusHandle,
}

impl View {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_focus_lost(window, |view, window, _| {
            let anchor = if view.dialog.is_some() {
                &view.dialog_focus
            } else {
                &view.focus
            };
            window.focus(anchor);
        })
        .detach();
        let (sender, receiver) = async_channel::bounded(1);
        let frames = cx.background_spawn(service::watch(sender));
        cx.spawn(async move |view, cx| {
            let _frames = frames;
            while let Ok(update) = receiver.recv().await {
                if view
                    .update(cx, |this, cx| {
                        let changed = this.apply_update(update);
                        let expired = this
                            .notice
                            .as_ref()
                            .is_some_and(|notice| Instant::now() >= notice.expires);
                        if expired {
                            this.notice = None;
                        }
                        if changed || expired {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            client: None,
            snapshot: None,
            selected: None,
            status: Status::default(),
            peaks: Peaks::new(),
            dialog: None,
            notice: None,
            cable_drag: None,
            narrow_editor: false,
            focus: cx.focus_handle(),
            dialog_focus: cx.focus_handle(),
        }
    }

    fn apply_update(&mut self, update: service::Update) -> bool {
        match update {
            service::Update::Configuration(snapshot) => {
                // A signal can have been read before a more recent local write.
                if self
                    .snapshot
                    .as_ref()
                    .is_some_and(|old| old.revision >= snapshot.revision)
                {
                    return false;
                }
                self.snapshot = Some(snapshot);
                self.fix_selection();
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|notice| notice.undo.is_some())
                {
                    self.notice = None;
                }
                true
            }
            service::Update::Status(status) => {
                let changed = self.status != status;
                self.status = status;
                changed
            }
            service::Update::Peaks(peaks) => {
                let changed = self.peaks != peaks;
                self.peaks = peaks;
                changed
            }
            service::Update::Disconnected => {
                let changed = self.snapshot.take().is_some()
                    || self.status.connected
                    || !self.peaks.is_empty();
                self.status = Status::default();
                self.peaks.clear();
                self.client = None;
                changed
            }
        }
    }

    fn fix_selection(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if !snapshot
            .config
            .devices
            .iter()
            .any(|device| Some(&device.id) == self.selected.as_ref())
        {
            self.selected = snapshot
                .config
                .devices
                .first()
                .map(|device| device.id.clone());
            self.cable_drag = None;
        }
    }

    fn notice(&mut self, text: impl Into<String>, undo: Option<(u64, Config)>) {
        self.notice = Some(Notice {
            text: text.into(),
            undo,
            expires: Instant::now() + Duration::from_secs(7),
        });
    }

    fn replace(&mut self, revision: u64, config: &Config) -> Option<u64> {
        let result = (|| {
            if self.client.is_none() {
                self.client = Some(Client::connect()?);
            }
            self.client.as_ref().unwrap().replace(revision, config)
        })();
        match result {
            Ok(revision) => Some(revision),
            Err(error) => {
                self.client = None;
                self.notice(error.to_string(), None);
                None
            }
        }
    }

    fn commit(&mut self, edit: impl FnOnce(&mut Config), deletion: Option<&str>) -> bool {
        self.try_commit(
            |config| {
                edit(config);
                Ok(())
            },
            deletion,
        )
    }

    fn try_commit(
        &mut self,
        edit: impl FnOnce(&mut Config) -> Result<(), &'static str>,
        deletion: Option<&str>,
    ) -> bool {
        let Some(snapshot) = self.snapshot.as_ref() else {
            self.notice("The Tributary service is unavailable", None);
            return false;
        };
        let mut config = snapshot.config.clone();
        if let Err(error) = edit(&mut config) {
            self.notice(error, None);
            return false;
        }
        let Some(revision) = self.replace(snapshot.revision, &config) else {
            return false;
        };
        let previous = self.snapshot.replace(Snapshot { revision, config });
        self.fix_selection();
        if let Some((message, previous)) = deletion.zip(previous) {
            self.notice(message, Some((revision, previous.config)));
        } else {
            self.notice = None;
        }
        true
    }

    fn undo(&mut self) {
        if let Some((revision, config)) = self.notice.take().and_then(|notice| notice.undo)
            && let Some(revision) = self.replace(revision, &config)
        {
            self.snapshot = Some(Snapshot { revision, config });
            self.fix_selection();
        }
    }

    fn edit_device(
        &mut self,
        id: &str,
        edit: impl FnOnce(&mut Device),
        deletion: Option<&str>,
    ) -> bool {
        self.try_commit(
            |config| {
                let device = config
                    .devices
                    .iter_mut()
                    .find(|item| item.id == id)
                    .ok_or("This device is no longer available")?;
                edit(device);
                Ok(())
            },
            deletion,
        )
    }

    fn edit_route(
        &mut self,
        device: &str,
        route: &str,
        edit: impl FnOnce(&mut Controls, &mut Vec<Wire>),
        deletion: Option<&str>,
    ) -> bool {
        self.try_commit(
            |config| {
                let (controls, wires) = config
                    .devices
                    .iter_mut()
                    .find(|item| item.id == device)
                    .and_then(|device| device.route_mut(route))
                    .ok_or("This route is no longer available")?;
                edit(controls, wires);
                Ok(())
            },
            deletion,
        )
    }

    fn text_dialog(
        &mut self,
        title: &'static str,
        value: &str,
        apply: impl Fn(&mut Self, String) -> bool + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| TextInput::new(value, "", cx));
        window.focus(&input.focus_handle(cx));
        self.dialog = Some(Dialog::Text {
            title,
            input,
            apply: Rc::new(apply),
        });
    }

    fn name_dialog(
        &mut self,
        device: Option<&Device>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(device) = device {
            let id = device.id.clone();
            self.text_dialog(
                "Rename Device",
                &device.name,
                move |view, name| view.edit_device(&id, |device| device.name = name, None),
                window,
                cx,
            );
        } else {
            self.text_dialog(
                "Create Device",
                "Tributary Audio",
                |view, name| {
                    let mut created = None;
                    let saved = view.commit(
                        |config| {
                            let device =
                                Device::new(name, config.preferences.default_channels.into());
                            created = Some(device.id.clone());
                            config.devices.push(device);
                        },
                        None,
                    );
                    if saved {
                        view.select(created);
                    }
                    saved
                },
                window,
                cx,
            );
        }
    }

    fn select(&mut self, id: Option<String>) {
        self.selected = id;
        self.narrow_editor = true;
        self.cable_drag = None;
    }

    fn shortcuts(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async {
            Client::connect()
                .and_then(|client| client.configure_shortcuts())
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.notice(
                    result
                        .err()
                        .unwrap_or_else(|| "Global shortcuts configured".into()),
                    None,
                );
                cx.notify();
            });
        })
        .detach();
    }

    fn save_preferences(&mut self, preferences: Preferences, cx: &mut Context<Self>) -> bool {
        let change_login = self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.config.preferences.start_at_login != preferences.start_at_login
        });
        if portal::sandboxed() && change_login {
            let (send, receive) = futures::channel::oneshot::channel();
            portal::background(preferences.start_at_login, move |result| {
                let _ = send.send(result);
            });
            cx.spawn(async move |view, cx| {
                let result = receive
                    .await
                    .unwrap_or_else(|_| Err("Background request was interrupted".into()));
                let _ = view.update(cx, |view, cx| {
                    let saved = match result {
                        Ok(()) => {
                            view.commit(|config| config.preferences = preferences.clone(), None)
                        }
                        Err(error) => {
                            view.notice(error, None);
                            false
                        }
                    };
                    if !saved && view.dialog.is_none() {
                        view.dialog = Some(Dialog::Preferences(preferences));
                    }
                    cx.notify();
                });
            })
            .detach();
            true
        } else {
            self.commit(|config| config.preferences = preferences, None)
        }
    }

    fn peak(&self, key: &str) -> f32 {
        self.peaks
            .get(key)
            .map(|values| values.iter().copied().fold(0., f32::max))
            .unwrap_or(0.)
    }

    fn selected(&self) -> Option<&Device> {
        self.snapshot
            .as_ref()?
            .config
            .devices
            .iter()
            .find(|device| Some(&device.id) == self.selected.as_ref())
    }

    fn picker(
        &mut self,
        title: &'static str,
        sections: Sections,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(revision) = self.snapshot.as_ref().map(|snapshot| snapshot.revision) else {
            self.notice("The Tributary service is unavailable", None);
            return;
        };
        let search = cx.new(|cx| TextInput::new("", "Search", cx));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        window.focus(&search.focus_handle(cx));
        self.dialog = Some(Dialog::Picker {
            revision,
            title,
            search,
            sections,
        });
    }
    fn monitor_picker(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let outputs = self
            .status
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.kind == EndpointKind::Output)
            .cloned();
        let mut choices = Vec::new();
        for endpoint in outputs {
            let name = endpoint.name.clone();
            let device = id.to_owned();
            choices.push((
                name,
                Rc::new(move |config: &mut Config| {
                    if let Some(device) = config.devices.iter_mut().find(|item| item.id == device) {
                        device.monitors.push(Monitor {
                            id: new_id(),
                            name: endpoint.name.clone(),
                            node: endpoint.node.clone(),
                            controls: Controls::default(),
                            wires: identity(endpoint.channels.min(device.channels.len())),
                        });
                    }
                }) as Edit,
            ));
        }
        self.picker("Add Monitor", vec![("Audio Devices", choices)], window, cx);
    }

    fn source_picker(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut apps = Vec::new();
        let mut hardware = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for endpoint in self.status.endpoints.iter().cloned() {
            match endpoint.kind {
                EndpointKind::Input => hardware.push(source_choice(
                    id,
                    endpoint.name,
                    SourceKind::Hardware {
                        node: endpoint.node,
                    },
                    endpoint.channels,
                )),
                EndpointKind::Application => {
                    if let (Some(property), Some(value)) = (endpoint.property, endpoint.value)
                        && seen.insert((property.key(), value.to_lowercase()))
                    {
                        apps.push(source_choice(
                            id,
                            endpoint.name,
                            SourceKind::Application {
                                property,
                                value,
                                mute_when_capturing: true,
                            },
                            endpoint.channels,
                        ));
                    }
                }
                EndpointKind::Output => {}
            }
        }
        for app in gio::AppInfo::all()
            .into_iter()
            .filter(|app| app.should_show())
        {
            let desktop = app.downcast_ref::<gio::DesktopAppInfo>();
            let flatpak = desktop
                .and_then(|app| app.string("X-Flatpak"))
                .map(|s| s.to_string());
            let candidate = std::path::Path::new(&app.executable())
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned);
            let (property, value) = match (flatpak, candidate) {
                (Some(id), _) => (AppProperty::Flatpak, id),
                (None, Some(binary)) if binary != "env" && binary != "sh" => {
                    (AppProperty::Binary, binary)
                }
                _ => (AppProperty::Name, app.name().to_string()),
            };
            if seen.insert((property.key(), value.to_lowercase())) {
                apps.push(source_choice(
                    id,
                    app.display_name().to_string(),
                    SourceKind::Application {
                        property,
                        value,
                        mute_when_capturing: true,
                    },
                    2,
                ));
            }
        }
        apps.sort_by_key(|(name, _)| name.to_lowercase());
        let upstream = self
            .snapshot
            .as_ref()
            .map(|snapshot| {
                snapshot
                    .config
                    .devices
                    .iter()
                    .filter(|device| device.id != id)
                    .map(|device| {
                        source_choice(
                            id,
                            device.name.clone(),
                            SourceKind::Device {
                                device: device.id.clone(),
                            },
                            device.channels.len(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.picker(
            "Add Source",
            vec![
                (
                    "Pass-Thru",
                    vec![source_choice(
                        id,
                        "Pass-Thru".into(),
                        SourceKind::PassThru,
                        64,
                    )],
                ),
                ("Audio Devices", hardware),
                ("Tributary Devices", upstream),
                ("Applications", apps),
            ],
            window,
            cx,
        );
    }
}

fn source_choice(id: &str, name: String, kind: SourceKind, count: usize) -> (String, Edit) {
    let id = id.to_owned();
    let title = name.clone();
    (
        title,
        Rc::new(move |config| {
            if let Some(device) = config.devices.iter_mut().find(|item| item.id == id) {
                device.sources.push(Source::new(
                    name.clone(),
                    kind.clone(),
                    count,
                    device.channels.len(),
                ));
            }
        }),
    )
}

fn column() -> gpui::Div {
    div().flex().flex_col().gap_2().min_w_0()
}

fn row() -> gpui::Div {
    div().flex().items_center().gap_2().min_w_0()
}

fn heading(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(label.into())
}

fn subdued(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div().text_color(rgb(palette().muted)).child(label.into())
}

fn patch_node() -> gpui::Div {
    column()
        .gap_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(palette().border))
        .bg(rgb(palette().card))
}

fn level_meter(peak: f32) -> impl IntoElement {
    // Each segment spans 3 dB. Reserve the last segment for full scale.
    let db = 20. * peak.log10();
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let segments = 20;
            let gap = px(2.);
            let stride = (bounds.size.width + gap) / segments as f32;
            if stride <= gap {
                return;
            }
            for index in 0..segments {
                let threshold = -3. * (segments - 1 - index) as f32;
                let color = if db < threshold || !peak.is_finite() {
                    palette().control
                } else if threshold == 0. {
                    palette().meter_clip
                } else if threshold >= -6. {
                    palette().meter_warning
                } else {
                    palette().accent
                };
                let origin = gpui::point(bounds.origin.x + stride * index as f32, bounds.origin.y);
                let segment = Bounds::new(origin, size(stride - gap, bounds.size.height));
                window.paint_quad(gpui::fill(segment, rgb(color)));
            }
        },
    )
    .w_full()
    .h(px(4.))
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    cx: &Context<View>,
    action: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    controls::action(id, cx, action)
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(palette().border))
        .bg(rgb(palette().control))
        .hover(|style| style.bg(rgb(palette().hover)))
        .child(label.into())
}

fn notice_row(notice: &Notice, cx: &Context<View>) -> gpui::Div {
    row()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(notice.undo.is_some(), |message| message.whitespace_nowrap())
                .child(notice.text.clone()),
        )
        .when(notice.undo.is_some(), |row| {
            row.child(
                controls::action("undo", cx, |view, _, _| view.undo())
                    .flex_shrink_0()
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().accent_text))
                    .hover(|style| style.bg(rgb(palette().selected)))
                    .child("Undo"),
            )
        })
}

fn titlebar(window: &Window, show_hint: bool, cx: &Context<View>) -> impl IntoElement {
    let controls = window.window_controls();
    row()
        .gap_0()
        .h(px(36.))
        .flex_shrink_0()
        .px_2()
        .bg(rgb(palette().background))
        .border_b_1()
        .border_color(rgb(palette().border))
        .child(
            row()
                .h_full()
                .flex_1()
                .px_2()
                .gap_2()
                .child(
                    glyph("tributary-mark.svg")
                        .size(px(18.))
                        .text_color(rgb(palette().accent_text)),
                )
                .child(heading("Tributary").text_sm())
                .on_mouse_down(gpui::MouseButton::Left, move |event, window, _| {
                    if event.click_count == 2 && controls.maximize {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
                .on_mouse_down(gpui::MouseButton::Right, move |event, window, _| {
                    if controls.window_menu {
                        window.show_window_menu(event.position);
                    }
                }),
        )
        .when(controls.minimize, |bar| {
            bar.child(icon_button(
                "minimize",
                "minimize.svg",
                "Minimize window",
                show_hint,
                cx,
                |_, window, _| window.minimize_window(),
            ))
        })
        .when(controls.maximize, |bar| {
            let (icon, label) = if window.is_maximized() {
                ("restore.svg", "Restore window")
            } else {
                ("maximize.svg", "Maximize window")
            };
            bar.child(icon_button(
                "maximize",
                icon,
                label,
                show_hint,
                cx,
                |_, window, _| window.zoom_window(),
            ))
        })
        .child(icon_button(
            "close-window",
            icons::CLOSE,
            "Close window",
            show_hint,
            cx,
            |_, window, _| window.remove_window(),
        ))
}

impl gpui::Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = window.viewport_size().width;
        let narrow = width < px(820.);
        let editor_width = if narrow { width } else { width - px(240.) };
        let stacked = editor_width < px(840.);
        let dialog_open = self.dialog.is_some();
        if stacked && !dialog_open {
            self.cable_drag = None;
        }
        let client_decorations = matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        );
        let resize_grip = matches!(window.window_decorations(), gpui::Decorations::Client { tiling } if !tiling.is_tiled())
            && !window.is_maximized();
        let workspace = row()
            .size_full()
            .gap_0()
            .items_start()
            .when(!narrow || !self.narrow_editor, |body| {
                body.child(self.sidebar(narrow, !client_decorations, cx))
            })
            .when(!narrow || self.narrow_editor, |body| {
                body.child(self.workspace(narrow, stacked, cx))
            });
        column()
            .gap_0()
            .size_full()
            .relative()
            .bg(rgb(palette().background))
            .text_color(rgb(palette().text))
            .text_sm()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "tab" => {
                        let backwards = event.keystroke.modifiers.shift;
                        if backwards {
                            window.focus_prev();
                        } else {
                            window.focus_next();
                        }
                        if view.dialog.is_some() && !view.dialog_focus.contains_focused(window, cx) {
                            // The dialog is painted last, after all workspace tab stops.
                            if backwards {
                                window.focus(&view.focus);
                                window.focus_prev();
                            } else {
                                window.focus(&view.dialog_focus);
                                window.focus_next();
                            }
                        }
                        cx.stop_propagation();
                    }
                    "escape" if view.cable_drag.take().is_some() => {
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "escape" if view.dialog.is_some() => {
                        view.dialog = None;
                        window.focus(&view.focus);
                        cx.notify();
                    }
                    "enter" if matches!(&view.dialog, Some(Dialog::Text { input, .. }) if input.focus_handle(cx).is_focused(window)) => {
                        view.submit_text(window, cx);
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .when(client_decorations, |root| root.child(titlebar(window, self.show_workspace_hints(), cx)))
            .child(div().flex_1().min_h_0().child(workspace))
            .when(resize_grip && !dialog_open, |root| {
                root.child(div().absolute().bottom_0().right_0().size(px(13.))
                    .cursor(gpui::CursorStyle::ResizeUpLeftDownRight)
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                        window.start_window_resize(gpui::ResizeEdge::BottomRight);
                        cx.stop_propagation();
                    }))
            })
            .when_some(self.notice.as_ref().filter(|_| !dialog_open), |root, notice| {
                root.child(
                    notice_row(notice, cx)
                        .absolute()
                        .bottom_4()
                        .right_4()
                        .w(px(300.))
                        .max_w(gpui::relative(0.9))
                        .rounded_lg()
                        .shadow_md()
                        .border_1()
                        .border_color(rgb(palette().border))
                        .bg(rgb(palette().card))
                        .px_3()
                        .py_2(),
                )
            })
            .when(dialog_open, |root| root.child(self.dialog(cx)))
            .when(self.cable_drag.as_ref().is_some_and(wiring::CableDrag::moving_wire), |root| {
                root.child(wiring::disconnect_target(cx))
            })
    }
}

impl View {
    fn show_workspace_hints(&self) -> bool {
        // GPUI can keep an already-visible tooltip over an occluding element.
        self.dialog.is_none() && self.cable_drag.is_none()
    }

    fn connection_status(&self) -> gpui::Div {
        let (status, color) = if self.snapshot.is_none() {
            ("Waiting for service", palette().muted)
        } else if let Some(error) = &self.status.error {
            (error.as_str(), palette().muted)
        } else if self.status.connected {
            ("PipeWire connected", palette().accent)
        } else {
            ("Connecting to PipeWire…", palette().muted)
        };
        row()
            .gap(px(7.))
            .child(
                div()
                    .size(px(6.))
                    .rounded_full()
                    .flex_shrink_0()
                    .bg(rgb(color)),
            )
            .child(subdued(status.to_owned()).text_xs())
    }

    fn sidebar(&self, narrow: bool, show_brand: bool, cx: &Context<Self>) -> impl IntoElement {
        let devices = self
            .snapshot
            .iter()
            .flat_map(|snapshot| &snapshot.config.devices)
            .map(|device| {
                let selected = Some(&device.id) == self.selected.as_ref();
                let select_id = device.id.clone();
                let toggle_id = device.id.clone();
                let peak = self.peak(&device.id);
                row()
                    .id(gpui::SharedString::from(device.id.clone()))
                    .h(px(44.))
                    .gap_0()
                    .pr_2()
                    .flex_shrink_0()
                    .rounded_md()
                    .when(selected, |item| item.bg(rgb(palette().selected)))
                    .child(
                        controls::action("select", cx, move |view, _, _| {
                            view.select(Some(select_id.clone()))
                        })
                        .h_full()
                        .flex_1()
                        .min_w_0()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .gap(px(11.))
                        .px_3()
                        .hover(|style| style.bg(rgb(palette().hover)))
                        .child(glyph("device.svg").text_color(rgb(if peak > 0.002 {
                            palette().accent
                        } else {
                            palette().muted
                        })))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(if selected {
                                    palette().text
                                } else {
                                    palette().muted
                                }))
                                .when(selected, |name| name.font_weight(gpui::FontWeight::MEDIUM))
                                .child(device.name.clone()),
                        )
                        .when(self.show_workspace_hints(), |item| {
                            item.tooltip(hint(device.name.clone()))
                        }),
                    )
                    .child(switch(
                        "enable",
                        device.enabled,
                        format!(
                            "{} {}",
                            if device.enabled { "Disable" } else { "Enable" },
                            device.name
                        ),
                        self.show_workspace_hints(),
                        cx,
                        move |view, _, _| {
                            view.edit_device(
                                &toggle_id,
                                |device| device.enabled = !device.enabled,
                                None,
                            );
                        },
                    ))
            });
        column()
            .h_full()
            .gap_0()
            .flex_shrink_0()
            .bg(rgb(palette().panel))
            .border_r_1()
            .border_color(rgb(palette().border))
            .when(narrow, |sidebar| sidebar.w_full())
            .when(!narrow, |sidebar| sidebar.w(px(240.)))
            .when(show_brand, |sidebar| {
                sidebar.child(
                    row()
                        .h(px(68.))
                        .px_5()
                        .flex_shrink_0()
                        .gap(px(11.))
                        .child(
                            glyph("tributary-mark.svg")
                                .size(px(25.))
                                .text_color(rgb(palette().accent_text)),
                        )
                        .child(heading("Tributary").text_lg()),
                )
            })
            .child(
                row()
                    .pl_5()
                    .pr_3()
                    .pt_3()
                    .pb_2()
                    .flex_shrink_0()
                    .justify_between()
                    .child(
                        subdued("Virtual devices")
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM),
                    )
                    .when(self.snapshot.is_some(), |bar| {
                        bar.child(icon_button(
                            "add-device",
                            icons::ADD,
                            "Create device",
                            self.show_workspace_hints(),
                            cx,
                            |view, window, cx| view.name_dialog(None, window, cx),
                        ))
                    }),
            )
            .child(
                column()
                    .id("device-list")
                    .px_2()
                    .gap(px(3.))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(devices)
                    .when(
                        narrow
                            && self
                                .snapshot
                                .as_ref()
                                .is_some_and(|s| s.config.devices.is_empty()),
                        |list| {
                            list.child(
                                subdued("Create a device to start routing audio.")
                                    .px_3()
                                    .py_2(),
                            )
                        },
                    ),
            )
            .child(
                row()
                    .px_3()
                    .py_3()
                    .gap_0()
                    .border_t_1()
                    .border_color(rgb(palette().border))
                    .flex_shrink_0()
                    .child(self.connection_status().flex_1())
                    .child(icon_button(
                        "shortcuts",
                        icons::KEYBOARD,
                        "Global shortcuts",
                        self.show_workspace_hints(),
                        cx,
                        |view, _, cx| view.shortcuts(cx),
                    ))
                    .when_some(self.snapshot.as_ref(), |bar, snapshot| {
                        let preferences = snapshot.config.preferences.clone();
                        bar.child(icon_button(
                            "preferences",
                            icons::SETTINGS,
                            "Preferences",
                            self.show_workspace_hints(),
                            cx,
                            move |view, window, _| {
                                view.dialog = Some(Dialog::Preferences(preferences.clone()));
                                window.focus(&view.dialog_focus);
                            },
                        ))
                    }),
            )
    }

    fn workspace(&self, narrow: bool, stacked: bool, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.selected().zip(self.snapshot.as_ref());
        column()
            .id("workspace")
            .flex_1()
            .h_full()
            .gap_0()
            .overflow_y_scroll()
            .when_some(selected, |editor, (device, snapshot)| {
                editor
                    .child(self.device_header(device, narrow, cx))
                    .child(div().p(if narrow { px(14.) } else { px(22.) }).child(
                        self.device_editor(device, &snapshot.config, stacked, cx)
                    ))
            })
            .when(selected.is_none(), |editor| {
                editor
                    .when(narrow, |editor| editor.child(row().justify_between().px_3().py_2()
                        .child(self.back_to_devices(cx)).child(self.connection_status())))
                    .when(self.snapshot.is_some(), |editor| editor.child(
                        column().p_5().gap_2().items_start()
                            .child(heading("Create a virtual device").text_xl())
                            .child(subdued("Combine app audio and hardware inputs into a device other apps can use."))
                            .child(button("create-device", "Create device", cx, |view, window, cx| view.name_dialog(None, window, cx)).mt_2())
                    ))
            })
    }

    fn back_to_devices(&self, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        icon_button(
            "back",
            icons::BACK,
            "Back to devices",
            self.show_workspace_hints(),
            cx,
            |view, _, _| view.narrow_editor = false,
        )
    }

    fn device_header(&self, device: &Device, narrow: bool, cx: &Context<Self>) -> gpui::Div {
        let rename = device.clone();
        let delete = device.id.clone();
        column()
            .gap_1()
            .px(if narrow { px(14.) } else { px(22.) })
            .py(if narrow { px(12.) } else { px(18.) })
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(palette().border))
            .child(
                row()
                    .gap_2()
                    .when(narrow, |header| header.child(self.back_to_devices(cx)))
                    .child(
                        heading(device.name.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(if narrow { px(22.) } else { px(28.) }),
                    )
                    .child(
                        row()
                            .gap_0()
                            .child(icon_button(
                                "rename-device",
                                icons::EDIT,
                                "Rename device",
                                self.show_workspace_hints(),
                                cx,
                                move |view, window, cx| view.name_dialog(Some(&rename), window, cx),
                            ))
                            .child(icon_button(
                                "delete-device",
                                icons::TRASH,
                                "Delete device",
                                self.show_workspace_hints(),
                                cx,
                                move |view, window, _| {
                                    if view.commit(
                                        |config| config.remove_device(&delete),
                                        Some("Device deleted"),
                                    ) {
                                        view.narrow_editor = false;
                                        window.focus(&view.focus);
                                    }
                                },
                            )),
                    ),
            )
            .child(
                row()
                    .gap_3()
                    .when(narrow, |meta| meta.pl(px(38.)).flex_wrap())
                    .child(
                        subdued(format!("{} output channels", device.channels.len()))
                            .text_xs()
                            .flex_shrink_0(),
                    )
                    .when(narrow, |meta| meta.child(self.connection_status())),
            )
    }

    fn device_editor(
        &self,
        device: &Device,
        config: &Config,
        narrow: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let add_pair = device.id.clone();
        let source_picker = device.id.clone();
        let monitor_picker = device.id.clone();
        let layout = wiring::Layout::default();
        let sources = device.sources.iter().map(|source| {
            self.route_card(
                device,
                Route::source(source, device, config, &self.status),
                &layout,
                narrow,
                cx,
            )
        });
        let monitors = device.monitors.iter().map(|monitor| {
            self.route_card(
                device,
                Route::monitor(monitor, device, &self.status),
                &layout,
                narrow,
                cx,
            )
        });
        let pairs = device
            .channels
            .chunks_exact(2)
            .enumerate()
            .map(|(pair, names)| {
                let remove = device.id.clone();
                patch_node()
                    .id(("pair", pair))
                    .px_1()
                    .py_1()
                    .when(device.channels.len() > 2, |card| {
                        card.child(
                            row()
                                .justify_between()
                                .px_2()
                                .child(subdued(format!("Channels {}–{}", pair * 2 + 1, pair * 2 + 2)).text_xs())
                                .child(icon_button("remove", icons::TRASH, "Remove channel pair", self.show_workspace_hints(), cx, move |view, window, _| {
                                    if view.commit(
                                        |config| config.remove_pair(&remove, pair),
                                        Some("Channel pair deleted"),
                                    ) {
                                        window.focus(&view.focus);
                                    }
                                })),
                        )
                    })
                    .children(names.iter().enumerate().map(|(index, name)| {
                        let channel = pair * 2 + index;
                        let id = device.id.clone();
                        let name = name.clone();
                        let label = channel_label(channel, &name);
                        let rename = controls::action(("channel", channel), cx, move |view, window, cx| {
                            let id = id.clone();
                            let original_name = name.clone();
                            view.text_dialog(
                                "Rename Channel",
                                display_channel_name(&name),
                                move |view, name| {
                                    view.try_commit(|config| {
                                        let label = config.devices.iter_mut()
                                            .find(|device| device.id == id)
                                            .and_then(|device| device.channels.get_mut(channel))
                                            .ok_or("This channel is no longer available")?;
                                        if label != &original_name {
                                            return Err("The channel changed. Reopen it to edit its current name.");
                                        }
                                        *label = name;
                                        Ok(())
                                    }, None)
                                },
                                window,
                                cx,
                            );
                        });
                        let rename = rename
                            .h(px(32.))
                            .flex().items_center()
                            .when(!narrow, |name| name.justify_center())
                            .px_2()
                            .rounded_md()
                            .hover(|style| style.bg(rgb(palette().hover)))
                            .child(div().min_w_0().truncate().child(label.clone()))
                            .when(self.show_workspace_hints(), |name| {
                                name.tooltip(hint(format!("Rename {label}")))
                            });
                        row()
                            .h(px(42.))
                            .px_1()
                            .gap_1()
                            .when(index > 0, |r| r.border_t_1().border_color(rgb(palette().control)))
                            .when(!narrow, |row| row.child(layout.port(
                                wiring::Socket::Input(channel as u8), format!("Receive · {label}").into(),
                                &device.id, self, cx,
                            )))
                            .child(rename.flex_1().min_w_0().overflow_hidden())
                            .when(!narrow, |row| row.child(layout.port(
                                wiring::Socket::Send(channel as u8), format!("Send · {label}").into(),
                                &device.id, self, cx,
                            )))
                    }))
            });
        let panel = || {
            column()
                .gap(px(10.))
                .when(!narrow, |panel| panel.flex_1())
                .when(narrow, |panel| panel.flex_shrink_0().w_full())
        };
        let section = |title: &'static str| {
            row()
                .justify_between()
                .h(px(32.))
                .child(heading(title).text_color(rgb(palette().muted)))
        };
        let empty = |label: &'static str| {
            subdued(label)
                .text_sm()
                .p_3()
                .bg(rgb(palette().panel))
                .rounded_lg()
        };
        let diagram = div()
            .relative()
            .flex()
            .gap(if narrow { px(18.) } else { px(44.) })
            .when(narrow, |row| row.flex_col())
            .when(!narrow, |row| row.items_start())
            .child(
                panel()
                    .child(section("Sources").child(icon_button(
                        "add-source",
                        icons::ADD,
                        "Add source",
                        self.show_workspace_hints(),
                        cx,
                        move |view, window, cx| view.source_picker(&source_picker, window, cx),
                    )))
                    .when(device.sources.is_empty(), |panel| {
                        panel.child(empty("No sources"))
                    })
                    .children(sources),
            )
            .child(
                panel()
                    .when(!narrow, |mut panel| {
                        panel.style().flex_grow = Some(0.68);
                        panel
                    })
                    .child(
                        section("Output channels").when(device.channels.len() < 64, |header| {
                            header.child(icon_button(
                                "add-pair",
                                icons::ADD,
                                "Add output channel pair",
                                self.show_workspace_hints(),
                                cx,
                                move |view, _, _| {
                                    view.commit(
                                        |config| {
                                            if let Some(device) = config
                                                .devices
                                                .iter()
                                                .find(|device| device.id == add_pair)
                                                && device.channels.len() < 64
                                            {
                                                let mut labels = device.channels.clone();
                                                let count = labels.len();
                                                labels.extend([
                                                    default_channel_name(count),
                                                    default_channel_name(count + 1),
                                                ]);
                                                config.set_channels(&add_pair, labels);
                                            }
                                        },
                                        None,
                                    );
                                },
                            ))
                        }),
                    )
                    .children(pairs),
            )
            .child(
                panel()
                    .child(section("Monitors").child(icon_button(
                        "add-monitor",
                        icons::ADD,
                        "Add monitor",
                        self.show_workspace_hints(),
                        cx,
                        move |view, window, cx| view.monitor_picker(&monitor_picker, window, cx),
                    )))
                    .when(device.monitors.is_empty(), |panel| {
                        panel.child(empty("No hardware monitors"))
                    })
                    .children(monitors),
            );
        diagram.when(!narrow, |diagram| {
            diagram.child(layout.canvas(device, self, cx))
        })
    }

    fn route_card(
        &self,
        device: &Device,
        route: Route,
        layout: &wiring::Layout,
        narrow: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = format!("{}/{}", device.id, route.id);
        let meter = self.peak(&key);
        let toggle_id = (device.id.clone(), route.id.clone());
        let delete_id = (device.id.clone(), route.id.clone());
        let edit_id = (device.id.clone(), route.id.clone());
        let monitor = route.monitor;
        let controls = self.route_controls(device, &route, cx);
        let labels = if monitor {
            &route.outputs
        } else {
            &route.inputs
        };
        let side_jacks = !narrow
            && labels.len() <= 2
            && labels
                .iter()
                .all(|name| matches!(name.as_str(), "Left" | "Right" | "L" | "R" | "Mono"));
        let ports = || {
            column()
                .gap_0()
                .py_1()
                .bg(rgb(palette().panel))
                .border_color(rgb(palette().control))
                .when(side_jacks, |bank| {
                    bank.flex_shrink_0()
                        .px_1()
                        .when(monitor, |bank| bank.border_r_1().rounded_l_lg())
                        .when(!monitor, |bank| bank.border_l_1().rounded_r_lg())
                })
                .when(!side_jacks, |bank| bank.px_2().border_t_1().rounded_b_lg())
                .children(labels.iter().enumerate().map(|(index, label)| {
                    let socket = if monitor {
                        wiring::Socket::Monitor(route.id.clone(), index as u8)
                    } else {
                        wiring::Socket::Source(route.id.clone(), index as u8)
                    };
                    let label = channel_label(index, label);
                    let jack = layout.port(socket, label.clone().into(), &device.id, self, cx);
                    let name = div()
                        .min_w_0()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(palette().text))
                        .truncate()
                        .child(label);
                    let channel = row().gap_1().w_full().when(side_jacks, |r| r.h(px(42.)));
                    if monitor {
                        channel.child(jack).child(name)
                    } else {
                        channel.justify_end().child(name).child(jack)
                    }
                }))
        };
        let capture = (device.id.clone(), route.id.clone());
        let wire_count = route.wires.len();
        let waiting = device.enabled && route.dynamic && !self.status.live_routes.contains(&key);
        let enabled = route.controls.enabled;
        let body = column()
            .gap_2()
            .p_3()
            .child(
                row()
                    .justify_between()
                    .child(glyph(route.icon).size(px(20.)).text_color(rgb(if enabled {
                        palette().accent
                    } else {
                        palette().muted
                    })))
                    .child(heading(route.name.clone()).flex_1().min_w_0().truncate())
                    .child(switch(
                        "toggle",
                        enabled,
                        format!(
                            "{} {}",
                            if enabled { "Disable" } else { "Enable" },
                            route.name
                        ),
                        self.show_workspace_hints(),
                        cx,
                        move |view, _, _| {
                            view.edit_route(
                                &toggle_id.0,
                                &toggle_id.1,
                                |controls, _| controls.enabled = !controls.enabled,
                                None,
                            );
                        },
                    )),
            )
            .when(waiting, |card| {
                card.child(subdued("Waiting for audio endpoint"))
            })
            .child(level_meter(meter))
            .child(
                controls
                    .child(div().flex_1())
                    .child(icon_button(
                        "wires",
                        icons::WIRING,
                        format!(
                            "Edit {} wiring ({} {})",
                            route.name,
                            wire_count,
                            if wire_count == 1 {
                                "connection"
                            } else {
                                "connections"
                            }
                        ),
                        self.show_workspace_hints(),
                        cx,
                        move |view, window, _| {
                            view.dialog = Some(Dialog::Wires(wiring::Editor::new(
                                edit_id.0.clone(),
                                edit_id.1.clone(),
                                monitor,
                            )));
                            window.focus(&view.dialog_focus);
                        },
                    ))
                    .child(icon_button(
                        "delete",
                        icons::TRASH,
                        format!("Remove {}", route.name),
                        self.show_workspace_hints(),
                        cx,
                        move |view, _, _| {
                            view.edit_device(
                                &delete_id.0,
                                |device| {
                                    if monitor {
                                        device.monitors.retain(|route| route.id != delete_id.1);
                                    } else {
                                        device.sources.retain(|route| route.id != delete_id.1);
                                    }
                                },
                                Some(if monitor {
                                    "Monitor deleted"
                                } else {
                                    "Source deleted"
                                }),
                            );
                        },
                    )),
            )
            .when_some(route.capture_mute, |card, active| {
                card.child(
                    row()
                        .justify_between()
                        .child(subdued("Mute when capturing"))
                        .child(switch(
                            "capture-mute",
                            active,
                            if active {
                                "Keep playback audible during capture"
                            } else {
                                "Mute playback during capture"
                            },
                            self.show_workspace_hints(),
                            cx,
                            move |view, _, _| {
                                view.edit_device(
                                    &capture.0,
                                    |device| {
                                        if let Some(source) = device
                                            .sources
                                            .iter_mut()
                                            .find(|source| source.id == capture.1)
                                            && let SourceKind::Application {
                                                mute_when_capturing,
                                                ..
                                            } = &mut source.kind
                                        {
                                            *mute_when_capturing = !*mute_when_capturing;
                                        }
                                    },
                                    None,
                                );
                            },
                        )),
                )
            });
        patch_node()
            .id(gpui::SharedString::from(route.id.clone()))
            .when(side_jacks, |node| {
                node.flex_row()
                    .when(monitor, |node| node.flex_row_reverse())
            })
            .child(body.when(side_jacks, |body| body.flex_1()))
            .when(!narrow, |node| node.child(ports()))
    }

    fn route_controls(&self, device: &Device, route: &Route, cx: &Context<Self>) -> gpui::Div {
        let id = (device.id.clone(), route.id.clone());
        let mute = id.clone();
        let gain = id;
        let volume = format!("{}", (route.controls.gain * 100.).round());
        let muted = route.controls.mute;
        let gain_label = format!("{volume}%");
        row()
            .gap_1()
            .child(
                controls::action("volume", cx, move |view, window, cx| {
                    let id = gain.clone();
                    view.text_dialog(
                        "Volume (0–400%)",
                        &volume,
                        move |view, value| match value.parse::<f32>() {
                            Ok(value) if (0.0..=400.0).contains(&value) => view.edit_route(
                                &id.0,
                                &id.1,
                                |controls, _| controls.gain = value / 100.,
                                None,
                            ),
                            _ => {
                                view.notice("Enter a volume from 0 to 400", None);
                                false
                            }
                        },
                        window,
                        cx,
                    );
                })
                .h(px(30.))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .rounded_md()
                .bg(rgb(palette().control))
                .hover(|s| s.bg(rgb(palette().hover)))
                .text_xs()
                .child(glyph(icons::GAIN).text_color(rgb(palette().muted)))
                .child(gain_label)
                .when(
                    self.show_workspace_hints() && !cx.has_active_drag(),
                    |gain| gain.tooltip(hint(format!("Adjust {} volume", route.name))),
                ),
            )
            .child(
                icon_button(
                    "mute",
                    if muted { icons::MUTED } else { icons::SPEAKER },
                    format!("{} {}", if muted { "Unmute" } else { "Mute" }, route.name),
                    self.show_workspace_hints(),
                    cx,
                    move |view, _, _| {
                        view.edit_route(
                            &mute.0,
                            &mute.1,
                            |controls, _| controls.mute = !controls.mute,
                            None,
                        );
                    },
                )
                .when(muted, |button| {
                    button
                        .bg(rgb(palette().selected))
                        .text_color(rgb(palette().accent_text))
                }),
            )
    }

    fn submit_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Text { input, apply, .. }) = &self.dialog else {
            return;
        };
        let input = input.clone();
        let apply = apply.clone();
        let value = input.read(cx).value().trim().to_owned();
        if value.is_empty() {
            self.notice("Enter a value", None);
        } else if apply(self, value) {
            self.dialog = None;
            window.focus(&self.focus);
            return;
        }
        window.focus(&input.focus_handle(cx));
    }

    fn dialog(&self, cx: &Context<Self>) -> impl IntoElement {
        let dialog = self.dialog.as_ref().unwrap();
        let primary = |button: gpui::Stateful<gpui::Div>| {
            row().justify_end().pt_1().child(
                button
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(34.))
                    .px_4()
                    .rounded_md()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().on_accent))
                    .bg(rgb(palette().accent))
                    .hover(|style| style.bg(rgb(palette().accent_hover)))
                    .focus(|style| style.border_color(rgb(palette().text))),
            )
        };
        let (title, body, width) = match dialog {
            Dialog::Text { title, input, .. } => (
                *title,
                column().gap_3().child(input.clone()).child(primary(
                    controls::action("save-text", cx, |view, window, cx| {
                        view.submit_text(window, cx)
                    })
                    .child(if *title == "Create Device" {
                        "Create"
                    } else {
                        "Save"
                    }),
                )),
                400.,
            ),
            Dialog::Picker {
                revision,
                title,
                search,
                sections,
            } => {
                let revision = *revision;
                let query = search.read(cx).value().trim().to_lowercase();
                let mut list = column()
                    .id("picker-results")
                    .gap_3()
                    .min_h_0()
                    .max_h(px(360.))
                    .overflow_y_scroll();
                let mut any = false;
                for (index, (section, entries)) in sections.iter().enumerate() {
                    let filtered: Vec<_> = entries
                        .iter()
                        .enumerate()
                        .filter(|(_, (name, _))| name.to_lowercase().contains(&query))
                        .collect();
                    if filtered.is_empty() {
                        continue;
                    }
                    any = true;
                    // The pass-through group contains just its namesake choice.
                    let show_heading = entries.len() != 1 || entries[0].0 != *section;
                    let choices = filtered.into_iter().map(|(index, (name, edit))| {
                        let edit = edit.clone();
                        controls::action(("choice", index), cx, move |view, window, _| {
                            if view.snapshot.as_ref().map(|snapshot| snapshot.revision)
                                != Some(revision)
                            {
                                view.notice(
                                    "Routing changed. Reopen this list to see the current choices.",
                                    None,
                                );
                                return;
                            }
                            if view.commit(|config| edit(config), None) {
                                view.dialog = None;
                                window.focus(&view.focus);
                            }
                        })
                        .h(px(34.))
                        .px_2()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .hover(|style| style.bg(rgb(palette().control)))
                        .child(div().min_w_0().truncate().child(name.clone()))
                    });
                    list = list.child(
                        column()
                            .id(("picker-section", index))
                            .gap_0()
                            .flex_shrink_0()
                            .when(show_heading, |group| {
                                group.child(
                                    heading(*section)
                                        .text_xs()
                                        .text_color(rgb(palette().muted))
                                        .px_2()
                                        .pb_1(),
                                )
                            })
                            .children(choices),
                    );
                }
                (
                    *title,
                    column()
                        .min_h_0()
                        .gap_3()
                        .child(div().flex_shrink_0().child(search.clone()))
                        .child(list.when(!any, |list| {
                            list.child(
                                subdued(if query.is_empty() {
                                    "None available"
                                } else {
                                    "No matches"
                                })
                                .px_2()
                                .py_2(),
                            )
                        })),
                    448.,
                )
            }
            Dialog::Preferences(preferences) => {
                let saved = preferences.clone();
                let setting_row = |label: &'static str| {
                    row()
                        .gap_3()
                        .min_h(px(44.))
                        .justify_between()
                        .child(div().flex_1().child(label))
                };
                let divider = || div().h(px(1.)).bg(rgb(palette().border));
                let step = |increase: bool| {
                    let (id, label, description, next) = if increase {
                        (
                            "more",
                            "+",
                            "More channels",
                            preferences.default_channels.saturating_add(2).min(64),
                        )
                    } else {
                        (
                            "fewer",
                            "−",
                            "Fewer channels",
                            preferences.default_channels.saturating_sub(2).max(2),
                        )
                    };
                    let enabled = next != preferences.default_channels;
                    let control = if enabled {
                        controls::action(id, cx, move |view, _, _| {
                            if let Some(Dialog::Preferences(item)) = &mut view.dialog {
                                item.default_channels = next;
                            }
                        })
                        .hover(|style| style.bg(rgb(palette().hover)))
                        .tooltip(hint(description))
                    } else {
                        div().id(id).text_color(rgb(palette().muted)).opacity(0.45)
                    };
                    control
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .child(label)
                };
                (
                    "Preferences",
                    column()
                        .gap_3()
                        .child(
                            column()
                                .gap_0()
                                .child(setting_row("Start at login").child(switch(
                                    "login",
                                    preferences.start_at_login,
                                    "Start at login",
                                    true,
                                    cx,
                                    |view, _, _| {
                                        if let Some(Dialog::Preferences(item)) = &mut view.dialog {
                                            item.start_at_login = !item.start_at_login;
                                        }
                                    },
                                )))
                                .child(divider())
                                .child(setting_row("Show tray icon").child(switch(
                                    "tray",
                                    preferences.show_tray,
                                    "Show tray icon",
                                    true,
                                    cx,
                                    |view, _, _| {
                                        if let Some(Dialog::Preferences(item)) = &mut view.dialog {
                                            item.show_tray = !item.show_tray;
                                        }
                                    },
                                )))
                                .child(divider())
                                .child(
                                    setting_row("Default channels").child(
                                        row()
                                            .gap_0()
                                            .rounded_md()
                                            .bg(rgb(palette().control))
                                            .child(step(false))
                                            .child(
                                                div().w(px(26.)).text_center().child(
                                                    preferences.default_channels.to_string(),
                                                ),
                                            )
                                            .child(step(true)),
                                    ),
                                ),
                        )
                        .child(primary(
                            controls::action("save-preferences", cx, move |view, window, cx| {
                                if view.save_preferences(saved.clone(), cx) {
                                    view.dialog = None;
                                    window.focus(&view.focus);
                                }
                            })
                            .child("Save"),
                        )),
                    400.,
                )
            }
            Dialog::Wires(editor) => ("Channel Wiring", editor.render(self, cx), 576.),
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .occlude()
            .track_focus(&self.dialog_focus)
            .bg(gpui::rgba(0x000000b5))
            .child(
                column()
                    .w_full()
                    .max_w(px(width))
                    .max_h(gpui::relative(0.95))
                    .gap_0()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(palette().border))
                    .bg(rgb(palette().panel))
                    .shadow_lg()
                    .child(
                        row()
                            .flex_shrink_0()
                            .justify_between()
                            .h(px(54.))
                            .px_4()
                            .border_b_1()
                            .border_color(rgb(palette().border))
                            .child(heading(title).text_base())
                            .child(icon_button(
                                "close-dialog",
                                icons::CLOSE,
                                "Close dialog",
                                self.cable_drag.is_none(),
                                cx,
                                |view, window, _| {
                                    view.dialog = None;
                                    window.focus(&view.focus);
                                },
                            )),
                    )
                    .child(
                        body.id("dialog-body")
                            .min_h_0()
                            .p_4()
                            .when(!matches!(dialog, Dialog::Picker { .. }), |body| {
                                body.overflow_y_scroll()
                            }),
                    )
                    .when_some(self.notice.as_ref(), |dialog, notice| {
                        dialog.child(
                            notice_row(notice, cx)
                                .w_full()
                                .flex_shrink_0()
                                .border_t_1()
                                .border_color(rgb(palette().border))
                                .px_4()
                                .py_2(),
                        )
                    }),
            )
    }
}

struct Route {
    id: String,
    icon: &'static str,
    name: String,
    controls: Controls,
    wires: Vec<Wire>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    monitor: bool,
    dynamic: bool,
    capture_mute: Option<bool>,
}

fn display_channel_name(name: &str) -> &str {
    match name {
        "Left" => "L",
        "Right" => "R",
        name => name,
    }
}

fn channel_label(index: usize, name: &str) -> String {
    let name = display_channel_name(name);
    if matches!((index, name), (0..=1, "L" | "R") | (0, "Mono")) {
        return name.to_owned();
    }
    let number = index + 1;
    if name == format!("Channel {number}") {
        format!("Ch {number}")
    } else {
        format!("{number} · {name}")
    }
}

fn endpoint_labels(endpoint: Option<&Endpoint>, wired: usize) -> Vec<String> {
    let count = endpoint.map_or(0, |item| item.channels);
    let width = if count == 0 { 2 } else { count };
    (0..width.max(wired).min(64))
        .map(|index| {
            let position = endpoint
                .and_then(|item| item.channel_positions.get(index))
                .map(String::as_str);
            match position {
                Some("FL") => "L".into(),
                Some("FR") => "R".into(),
                Some("MONO") => "Mono".into(),
                None | Some("") if count == 1 && index == 0 => "Mono".into(),
                _ => format!("Channel {}", index + 1),
            }
        })
        .collect()
}

impl Route {
    fn source(source: &Source, device: &Device, config: &Config, status: &Status) -> Self {
        let wired = source
            .wires
            .iter()
            .map(|wire| usize::from(wire.from) + 1)
            .max()
            .unwrap_or(0);
        let (inputs, capture_mute) = match &source.kind {
            SourceKind::PassThru => (device.channels.clone(), None),
            SourceKind::Device { device } => {
                let upstream = config.devices.iter().find(|item| &item.id == device);
                (
                    upstream.map_or_else(
                        || endpoint_labels(None, wired),
                        |item| item.channels.clone(),
                    ),
                    None,
                )
            }
            SourceKind::Hardware { node } => {
                let endpoint = status.endpoints.iter().find(|item| &item.node == node);
                (endpoint_labels(endpoint, wired), None)
            }
            SourceKind::Application {
                property,
                value,
                mute_when_capturing,
            } => {
                let endpoint = status.endpoints.iter().find(|endpoint| {
                    endpoint
                        .property
                        .is_some_and(|item| item.key() == property.key())
                        && endpoint.value.as_ref() == Some(value)
                });
                (endpoint_labels(endpoint, wired), Some(*mute_when_capturing))
            }
        };
        Self {
            id: source.id.clone(),
            icon: match &source.kind {
                SourceKind::PassThru => icons::PASS_THRU,
                SourceKind::Hardware { .. } => icons::INPUT,
                SourceKind::Application { .. } => icons::APP,
                SourceKind::Device { .. } => icons::WIRING,
            },
            name: source.name.clone(),
            controls: source.controls.clone(),
            wires: source.wires.clone(),
            inputs,
            outputs: device.channels.clone(),
            monitor: false,
            dynamic: source.controls.enabled && !matches!(source.kind, SourceKind::PassThru),
            capture_mute,
        }
    }

    fn monitor(monitor: &Monitor, device: &Device, status: &Status) -> Self {
        let endpoint = status
            .endpoints
            .iter()
            .find(|endpoint| endpoint.node == monitor.node);
        let wired = monitor
            .wires
            .iter()
            .map(|wire| usize::from(wire.to) + 1)
            .max()
            .unwrap_or(0);
        Self {
            id: monitor.id.clone(),
            icon: icons::OUTPUT,
            name: monitor.name.clone(),
            controls: monitor.controls.clone(),
            wires: monitor.wires.clone(),
            inputs: device.channels.clone(),
            outputs: endpoint_labels(endpoint, wired),
            monitor: true,
            dynamic: monitor.controls.enabled,
            capture_mute: None,
        }
    }
}

#[cfg(test)]
mod channel_tests {
    use super::*;

    #[test]
    fn channel_names_follow_port_positions_and_keep_offline_wires_addressable() {
        let mut input: Endpoint = serde_json::from_value(serde_json::json!({
            "node": "test", "name": "Test Input", "kind": "input", "channels": 2
        }))
        .unwrap();
        assert_eq!(endpoint_labels(Some(&input), 0), ["Channel 1", "Channel 2"]);
        input.channel_positions = vec!["FR".into(), "FL".into()];
        assert_eq!(endpoint_labels(Some(&input), 3), ["R", "L", "Channel 3"]);
        input.channels = 1;
        input.channel_positions.clear();
        assert_eq!(endpoint_labels(Some(&input), 1), ["Mono"]);
        for (index, old, short) in [(0, "Left", "L"), (1, "Right", "R")] {
            assert_eq!(default_channel_name(index), short);
            assert_eq!(channel_label(index, old), short);
            assert_eq!(channel_label(index, short), short);
        }
        assert_eq!(channel_label(0, "Mono"), "Mono");
        assert_eq!(channel_label(2, "R"), "3 · R");
        assert_eq!(channel_label(0, "Presenter"), "1 · Presenter");
        assert_eq!(channel_label(2, "Channel 3"), "Ch 3");
        assert_eq!(endpoint_labels(None, 64).len(), 64);
    }
}
