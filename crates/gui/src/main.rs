mod app_icons;
mod app_picker;
mod appearance_settings;
mod controls;
mod equalizer;
mod input;
mod layout;
mod meter_layer;
mod meter_motion;
mod mixer;
mod portal;
mod service;
mod shortcuts;
mod sidebar;
mod theme;
mod volume;
mod windows;
mod wiring;
use theme::palette;
use windows::Workspace;

use controls::{glyph, hint, icon_button, icons, switch};
use gpui::{Context, Entity, Focusable, Window, div, prelude::*, px, rgb};
use input::TextInput;
use layout::Patchbay;
use meter_layer::{MeterLayer, MeterTracks, WindowRoot};
use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tributary_sdk::channels::{channel_label, display_channel_name, endpoint_labels};
use tributary_sdk::metering::{self, VuLevels};
use tributary_sdk::{
    EndpointKind, Status,
    model::{
        Config, Controls, Device, Monitor, Preferences, Source, SourceKind, Wire,
        default_channel_name,
    },
};

const APP_ID: &str = "audio.fluid.Tributary";

fn main() {
    windows::run();
}

type Edit = Rc<dyn Fn(&mut Config)>;
type TextEdit = Rc<dyn Fn(&mut View, String) -> bool>;
struct Choice {
    name: String,
    app: Option<app_icons::Identity>,
    edit: Edit,
}

type Sections = Vec<(&'static str, Vec<Choice>)>;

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
    Settings(appearance_settings::Settings),
    Wires(wiring::Editor),
    Shortcuts(shortcuts::Setup),
}

struct Notice {
    text: String,
    undo: Option<(u64, Arc<Config>)>,
    expires: Instant,
}

struct View {
    workspace_kind: Workspace,
    model: service::Model,
    state: service::State,
    selected: Option<String>,
    meter_task: Option<gpui::Task<()>>,
    levels: VuLevels,
    meter_tracks: MeterTracks,
    meter_layer: Entity<MeterLayer>,
    dialog: Option<Dialog>,
    notice: Option<Notice>,
    selected_cable: Option<wiring::CableSelection>,
    cable_drag: Option<wiring::CableDrag>,
    volume_drag: Option<volume::Drag>,
    balance_drag: Option<mixer::BalanceDrag>,
    workspace_scroll: gpui::ScrollHandle,
    source_column: layout::RouteColumn,
    monitor_column: layout::RouteColumn,
    console_scroll: gpui::ScrollHandle,
    mixer_split: mixer::MixerSplit,
    running_apps: Vec<mixer::running::App>,
    _running_task: Option<gpui::Task<()>>,
    expanded_playback_app: Option<String>,
    popup: Option<mixer::menu::Popup>,
    eq: equalizer::Editor,
    eq_curves: Entity<equalizer::CurveLayer>,
    output_spectrum: Entity<equalizer::SpectrumLayer>,
    output_vu: Entity<equalizer::OutputVu>,
    output_levels: Entity<equalizer::LevelPanel>,
    level_details: Entity<equalizer::LevelDetails>,
    sidebar: sidebar::Sidebar,
    narrow_editor: bool,
    show_monitors: bool,
    shortcut_setup_pending: bool,
    focus: gpui::FocusHandle,
    dialog_focus: gpui::FocusHandle,
}

impl View {
    fn new(workspace_kind: Workspace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_focus_lost(window, |view, window, _| {
            let anchor = if view.dialog.is_some() {
                &view.dialog_focus
            } else {
                &view.focus
            };
            window.focus(anchor);
        })
        .detach();
        cx.observe_window_activation(window, |view, window, cx| {
            view.shortcut_window_activation(window.is_window_active(), cx);
            view.follow_spectrum(window, cx);
            if !window.is_window_active() && view.popup.take().is_some() {
                cx.notify();
            }
            if !window.is_window_active() && view.cancel_drag() {
                cx.notify();
            }
        })
        .detach();
        let model = cx.global::<service::Model>().clone();
        let state = model.attach(cx.weak_entity());
        let running_task = (workspace_kind == Workspace::Mixer).then(|| {
            let (sender, receiver) = async_channel::bounded(1);
            let running = cx.background_spawn(mixer::running::watch(
                sender,
                cx.compositor_name() == "Wayland",
            ));
            cx.spawn(async move |view, cx| {
                let _running = running;
                while let Ok(apps) = receiver.recv().await {
                    if view
                        .update(cx, |this, cx| {
                            this.running_apps = apps;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        let output_levels = cx.new(|_| equalizer::LevelPanel::default());
        let meter_tracks = MeterTracks::default();
        let meter_layer = cx.new(|_| MeterLayer(meter_tracks.clone()));
        let mut view = Self {
            workspace_kind,
            model,
            state: Default::default(),
            selected: None,
            meter_task: None,
            levels: VuLevels::new(),
            meter_tracks,
            meter_layer,
            dialog: None,
            notice: None,
            selected_cable: None,
            cable_drag: None,
            volume_drag: None,
            balance_drag: None,
            workspace_scroll: Default::default(),
            source_column: Default::default(),
            monitor_column: Default::default(),
            console_scroll: gpui::ScrollHandle::new(),
            mixer_split: mixer::MixerSplit::new(cx),
            running_apps: Vec::new(),
            _running_task: running_task,
            expanded_playback_app: None,
            popup: None,
            eq: Default::default(),
            eq_curves: cx.new(|_| Default::default()),
            output_spectrum: cx.new(|_| Default::default()),
            output_vu: cx.new(|_| Default::default()),
            level_details: cx.new(|cx| equalizer::LevelDetails::new(output_levels.clone(), cx)),
            output_levels,
            sidebar: sidebar::Sidebar::new(cx),
            narrow_editor: true,
            show_monitors: false,
            shortcut_setup_pending: false,
            focus: cx.focus_handle(),
            dialog_focus: cx.focus_handle(),
        };
        view.apply_state(state, cx);
        view
    }

    fn apply_state(&mut self, state: service::State, cx: &mut Context<Self>) -> bool {
        let changed = self.state.generation != state.generation;
        let old = &self.state.status;
        let new = &state.status;
        // Keep both views on the same snapshot without rebuilding the
        // patchbay on every desktop fader or dynamic EQ measurement.
        let status_changed = !Arc::ptr_eq(old, new)
            && (old.connected != new.connected
                || old.error != new.error
                || old.endpoints != new.endpoints
                || match self.workspace_kind {
                    Workspace::Routing => old.live_routes != new.live_routes,
                    Workspace::Mixer => old.mixer != new.mixer,
                });
        let applying = self.state.applying() != state.applying();
        if changed {
            if let Some(snapshot) = &state.snapshot {
                if self
                    .volume_drag
                    .as_ref()
                    .is_some_and(|d| !d.still_current(&snapshot.config))
                {
                    self.volume_drag = None;
                }
                if let Some(Dialog::Shortcuts(setup)) = &mut self.dialog {
                    setup.configuration_changed(&snapshot.config);
                }
                if let Some(Dialog::Settings(settings)) = &mut self.dialog
                    && (settings.general.is_none()
                        || self
                            .state
                            .snapshot
                            .as_ref()
                            .is_none_or(|s| s.config.preferences != snapshot.config.preferences))
                {
                    settings.general = Some(snapshot.config.preferences.clone());
                }
                if let Some(previous) = &self.state.snapshot {
                    self.eq
                        .configuration_changed(&previous.config, &snapshot.config);
                }
            } else {
                self.eq = Default::default();
                self.balance_drag = None;
                self.volume_drag = None;
                self.cable_drag = None;
                self.selected_cable = None;
            }
            if self.notice.as_ref().is_some_and(|n| n.undo.is_some()) {
                self.notice = None;
            }
        }
        if status_changed
            && self
                .state
                .status
                .mixer
                .as_ref()
                .and_then(|m| m.selected_output.as_ref())
                != state
                    .status
                    .mixer
                    .as_ref()
                    .and_then(|m| m.selected_output.as_ref())
        {
            self.popup = None;
            self.eq.target_changed();
            self.balance_drag = None;
        }
        self.state = state;
        if changed {
            self.fix_selection();
        }
        self.follow_meters(cx);
        changed || status_changed || applying
    }

    fn follow_meters(&mut self, cx: &mut Context<Self>) {
        let enabled = self.workspace_kind == Workspace::Routing
            && self.state.status.connected
            && self
                .state
                .snapshot
                .as_ref()
                .is_some_and(|s| s.config.devices.iter().any(|d| d.enabled));
        if !enabled {
            if self.meter_task.take().is_some() {
                self.apply_levels(VuLevels::new(), metering::METER_INTERVAL, cx);
            }
        } else if self.meter_task.is_none() {
            let (sender, receiver) = async_channel::bounded(1);
            let worker = cx.background_spawn(service::levels(sender));
            self.meter_task = Some(cx.spawn(async move |view, cx| {
                let _worker = worker;
                while let Ok((levels, interval)) = receiver.recv().await {
                    if view
                        .update(cx, |this, cx| this.apply_levels(levels, interval, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn apply_levels(&mut self, levels: VuLevels, interval: Duration, cx: &mut Context<Self>) {
        if self
            .meter_tracks
            .update_levels(&levels, interval, &self.state.status)
        {
            self.meter_layer.update(cx, |_, cx| cx.notify());
        }
        if self.state.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.config.devices.iter().any(|device| {
                device_active(&self.levels, &device.id) != device_active(&levels, &device.id)
            })
        }) {
            cx.notify();
        }
        self.levels = levels;
    }

    fn fix_selection(&mut self) {
        let Some(snapshot) = &self.state.snapshot else {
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

    fn notice(&mut self, text: impl Into<String>, undo: Option<(u64, Arc<Config>)>) {
        self.notice = Some(Notice {
            text: text.into(),
            undo,
            expires: Instant::now() + Duration::from_secs(7),
        });
    }

    fn replace(&mut self, generation: u64, config: Arc<Config>) -> bool {
        match self.model.replace(generation, config) {
            Ok(state) => {
                self.state = state;
                self.fix_selection();
                true
            }
            Err(error) => {
                self.notice(error, None);
                false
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
        let Some(snapshot) = self.state.snapshot.as_ref() else {
            self.notice("The Tributary service is unavailable", None);
            return false;
        };
        let previous = snapshot.config.clone();
        let mut config = (*previous).clone();
        if let Err(error) = edit(&mut config) {
            self.notice(error, None);
            return false;
        }
        // Keep invalid text drafts open. Persistence and the daemon's own
        // validation run asynchronously after this local check.
        if let Err(error) = config.validate() {
            self.notice(error.to_string(), None);
            return false;
        }
        if !self.replace(self.state.generation, Arc::new(config)) {
            return false;
        }
        if let Some(message) = deletion {
            self.notice(message, Some((self.state.generation, previous)));
        } else {
            self.notice = None;
        }
        true
    }

    fn undo(&mut self) {
        if let Some((generation, config)) = self.notice.take().and_then(|notice| notice.undo) {
            self.replace(generation, config);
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
                    .device_mut(id)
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
                    .device_mut(device)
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
        device: Option<&(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, name)) = device {
            let id = id.clone();
            self.text_dialog(
                "Rename Device",
                name,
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

    fn save_preferences(&mut self, preferences: Preferences, cx: &mut Context<Self>) -> bool {
        let change_login = self.state.snapshot.as_ref().is_some_and(|snapshot| {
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
                        view.dialog = Some(Dialog::Settings(appearance_settings::Settings::new(
                            Some(preferences),
                            cx,
                        )));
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

    fn selected(&self) -> Option<&Device> {
        self.state
            .snapshot
            .as_ref()?
            .config
            .device(self.selected.as_deref()?)
    }

    fn picker(
        &mut self,
        title: &'static str,
        sections: Sections,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(revision) = self.state.snapshot.as_ref().map(|_| self.state.generation) else {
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
            .state
            .status
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.kind == EndpointKind::Output)
            .cloned();
        let mut choices = Vec::new();
        for endpoint in outputs {
            let name = endpoint.name.clone();
            let device = id.to_owned();
            choices.push(Choice {
                name,
                app: None,
                edit: Rc::new(move |config: &mut Config| {
                    if let Some(device) = config.device_mut(&device) {
                        device.monitors.push(Monitor::new(
                            &endpoint.name,
                            &endpoint.node,
                            device.channels.len(),
                            endpoint.channels,
                        ));
                    }
                }),
            });
        }
        self.picker("Add Monitor", vec![("Output Devices", choices)], window, cx);
    }

    fn source_picker(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let hardware = self
            .state
            .status
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.kind == EndpointKind::Input)
            .map(|endpoint| {
                source_choice(
                    id,
                    endpoint.name.clone(),
                    SourceKind::Hardware {
                        node: endpoint.node.clone(),
                    },
                    endpoint.channels,
                )
            })
            .collect();
        let apps = app_picker::choices(id, &self.state.status.endpoints);
        let upstream = self
            .state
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
                ("Input Devices", hardware),
                ("Virtual Devices", upstream),
                ("Applications", apps),
            ],
            window,
            cx,
        );
    }
}

fn source_choice(id: &str, name: String, kind: SourceKind, count: usize) -> Choice {
    let id = id.to_owned();
    Choice {
        app: app_icons::Identity::source(&kind, &name),
        name: name.clone(),
        edit: Rc::new(move |config| {
            if let Some(device) = config.device_mut(&id) {
                device.sources.push(Source::new(
                    name.clone(),
                    kind.clone(),
                    count,
                    device.channels.len(),
                ));
            }
        }),
    }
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

const INACTIVE_ROUTE_OPACITY: f32 = 0.70;

fn patch_node() -> gpui::Div {
    column()
        .gap_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(palette().border))
        .bg(rgb(palette().card))
}

fn channel_bank(id: &'static str, count: usize) -> gpui::Stateful<gpui::Div> {
    column()
        .id(id)
        .min_h_0()
        .when(count > 8, |bank| bank.max_h(px(256.)).overflow_y_scroll())
}

fn channel_row() -> gpui::Div {
    row().flex_shrink_0().h(px(32.)).gap_1()
}

const CHANNEL_FONT_SIZE: gpui::Pixels = px(13.);

fn channel_labels(
    names: &[String],
    first_channel: usize,
    window: &Window,
) -> (Vec<String>, gpui::Pixels) {
    let labels: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| channel_label(first_channel + index, name))
        .collect();
    let mut style = window.text_style();
    style.font_weight = gpui::FontWeight::MEDIUM;
    let width = labels
        .iter()
        .map(|label| {
            let line = label.lines().next().unwrap_or_default();
            window
                .text_system()
                .layout_line(line, CHANNEL_FONT_SIZE, &[style.to_run(line.len())], None)
                .width
        })
        .fold(px(0.), gpui::Pixels::max);
    (labels, width.ceil().min(px(180.)))
}

fn device_active(levels: &VuLevels, device: &str) -> bool {
    metering::channels(levels, device)
        .iter()
        .any(|level| *level > 0.002)
}

impl View {
    fn meter_track(
        &self,
        key: &str,
        channel: usize,
        enabled: bool,
        live: bool,
    ) -> impl IntoElement + use<> {
        // Paint inactive tracks within their card so they inherit its opacity.
        // The live meter layer paints above the editor and may still have an old sample.
        let amplitude = if enabled {
            metering::channels(&self.levels, key)
                .get(channel)
                .copied()
                .unwrap_or_default()
        } else {
            0.
        };
        let live = live && enabled;
        self.meter_tracks.anchor(key, channel, amplitude, live)
    }
}

fn channel_readout(
    label: impl IntoElement + gpui::Styled,
    label_width: gpui::Pixels,
    track: impl IntoElement,
    mirrored: bool,
) -> gpui::Div {
    row()
        .flex_1()
        .min_w_0()
        .gap_2()
        .text_size(CHANNEL_FONT_SIZE)
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(mirrored, |r| r.flex_row_reverse())
        .child(
            label
                .w(label_width)
                .max_w(gpui::relative(0.5))
                .flex_shrink_0(),
        )
        .child(track)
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

fn primary(button: gpui::Stateful<gpui::Div>) -> gpui::Div {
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

fn titlebar(
    title: &'static str,
    window: &Window,
    show_hint: bool,
    cx: &Context<View>,
) -> impl IntoElement {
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
                .child(heading(title).text_sm())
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
        self.meter_tracks.begin_layout();
        self.follow_spectrum(window, cx);
        let width = window.viewport_size().width;
        let narrow = sidebar::compact(width);
        if narrow {
            self.sidebar.cancel_resize();
        }
        let sidebar_open = if narrow {
            !self.narrow_editor
        } else {
            !self.sidebar.collapsed
        };
        let sidebar_width = self.sidebar.visible_width(width);
        let editor_width = if narrow { width } else { width - sidebar_width };
        let patchbay = Patchbay::for_width(editor_width, self.show_monitors);
        let dialog_open = self.dialog.is_some();
        self.clear_stale_cables(narrow && sidebar_open, patchbay);
        let client_decorations = matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        );
        let resize_grip = matches!(window.window_decorations(), gpui::Decorations::Client { tiling } if !tiling.is_tiled())
            && !window.is_maximized();
        let workspace = if self.workspace_kind == Workspace::Mixer {
            self.begin_mixer_layout();
            let mixer = if let Some(expanded) = self.expanded_eq(window, cx) {
                self.mixer_split.cancel();
                expanded
            } else {
                self.mixer(width, window.viewport_size().height, cx)
            };
            self.end_mixer_layout();
            mixer.into_any_element()
        } else {
            row()
                .relative()
                .size_full()
                .gap_0()
                .items_start()
                .when(sidebar_open, |body| {
                    body.child(self.sidebar(narrow, sidebar_width, !client_decorations, cx))
                })
                .when(!narrow || self.narrow_editor, |body| {
                    body.child(self.workspace(narrow, patchbay, window, cx))
                })
                .when(!narrow && !self.sidebar.collapsed && !dialog_open, |body| {
                    body.child(self.sidebar_divider(sidebar_width, cx))
                })
                .when(
                    !sidebar_open && !dialog_open && !patchbay.compact(),
                    |body| {
                        body.child(gpui::deferred(
                            self.sidebar_toggle(false, narrow, cx)
                                .absolute()
                                .bottom_3()
                                .left_3()
                                .occlude(),
                        ))
                    },
                )
                .into_any_element()
        };
        column()
            .gap_0()
            .size_full()
            .relative()
            .bg(rgb(palette().background))
            .text_color(rgb(palette().text))
            .text_sm()
            .track_focus(&self.focus)
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::release_mixer_split))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::release_mixer_split))
            .on_mouse_move(cx.listener(Self::move_sidebar))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::release_sidebar))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::release_sidebar))
            .on_mouse_move(cx.listener(Self::move_eq))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::release_eq))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::release_eq))
            .on_mouse_move(cx.listener(Self::move_volume))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::release_volume))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::release_volume))
            .when(self.popup.is_some(), |root| root
                .capture_key_down(cx.listener(Self::menu_key))
                .on_scroll_wheel(cx.listener(|v, _, window, cx| {
                    v.close_menu(window);
                    cx.notify();
                })))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if view.popup.is_some() {
                    return;
                }
                if view.mixer_split.resizing() && event.keystroke.key == "escape" {
                    view.mixer_split.cancel();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if view.workspace_kind == Workspace::Mixer && view.dialog.is_none() && (view.graph_view_key(event, window) || view.eq_shortcut(event, cx)) {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                match event.keystroke.key.as_str() {
                    "tab" => {
                        if view.cancel_drag() {
                            cx.notify();
                        }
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
                    "b" if view.workspace_kind == Workspace::Routing && event.keystroke.modifiers.control && !event.keystroke.modifiers.shift && !event.keystroke.modifiers.alt && !event.keystroke.modifiers.platform && view.dialog.is_none() && view.volume_drag.is_none() => {
                        view.toggle_sidebar(window);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "escape" if view.cancel_drag() => {
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "escape" if view.cable_drag.take().is_some() => {
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "delete" | "backspace" if view.show_cable_actions() => {
                        view.disconnect_selected_cable();
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "escape" if view.selected_cable.take().is_some() => {
                        window.focus(if view.dialog.is_some() { &view.dialog_focus } else { &view.focus });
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
            .when(client_decorations, |root| root.child(titlebar(self.workspace_kind.title(), window, self.show_workspace_hints(), cx)))
            .child(div().flex_1().min_h_0().child(workspace))
            .when(self.workspace_kind == Workspace::Mixer, |root| root.child(self.balance_events(cx)))
            .when_some(self.mixer_resize_overlay(cx), |root, overlay| root.child(overlay))
            .when(self.sidebar.resizing(), |root| root.child(div().absolute().inset_0().cursor(gpui::CursorStyle::ResizeLeftRight)))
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
                    gpui::deferred(notice_row(notice, cx)
                        .absolute()
                        .bottom_4()
                        .right_4()
                        .w(px(300.))
                        .max_w((width - px(76.)).max(px(0.)))
                        .rounded_lg()
                        .shadow_md()
                        .border_1()
                        .border_color(rgb(palette().border))
                        .bg(rgb(palette().card))
                        .px_3()
                        .py_2()).with_priority(1),
                )
            })
            .when(!dialog_open && self.show_cable_actions(), |root| {
                root.child(gpui::deferred(wiring::selection_toolbar(cx)).with_priority(1))
            })
            .when(dialog_open, |root| root.child(self.dialog(window, cx)))
            .when(self.cable_drag.as_ref().is_some_and(wiring::CableDrag::moving_wire), |root| {
                root.child(gpui::deferred(wiring::disconnect_target(cx)).with_priority(1))
            })
    }
}

impl View {
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let general = self
            .state
            .snapshot
            .as_ref()
            .map(|s| s.config.preferences.clone());
        self.dialog = Some(Dialog::Settings(appearance_settings::Settings::new(
            general, cx,
        )));
        window.focus(&self.dialog_focus);
    }

    fn cancel_drag(&mut self) -> bool {
        self.mixer_split.cancel()
            || self.sidebar.cancel_resize()
            || self.cancel_balance()
            || self.cancel_volume()
            || self.cancel_eq_drag()
    }

    fn show_workspace_hints(&self) -> bool {
        // GPUI can keep an already-visible tooltip over an occluding element.
        self.dialog.is_none()
            && self.popup.is_none()
            && self.cable_drag.is_none()
            && self.balance_drag.is_none()
            && self.volume_drag.is_none()
            && !self.eq.dragging()
            && !self.sidebar.resizing()
            && !self.mixer_split.resizing()
    }

    fn connection_status(&self, concise: bool) -> gpui::Stateful<gpui::Div> {
        let (status, short, color) = if self.state.snapshot.is_none() {
            ("Waiting for service", "Waiting", 0x929baa)
        } else if self.state.status.error.is_some() {
            (
                "Audio needs attention · see Diagnostics",
                "Audio error",
                0xef5350,
            )
        } else if self.state.applying() {
            ("Applying audio changes…", "Applying…", 0xe6a126)
        } else if self.state.status.connected {
            ("Audio connected", "Connected", 0x22bc70)
        } else {
            ("Connecting to audio…", "Connecting…", 0xe6a126)
        };
        row()
            .id("connection-status")
            .gap(px(7.))
            .child(
                div()
                    .size(px(6.))
                    .rounded_full()
                    .flex_shrink_0()
                    .bg(rgb(color)),
            )
            .child(
                subdued(if concise { short } else { status }.to_owned())
                    .text_xs()
                    .min_w_0()
                    .truncate(),
            )
            .when(self.show_workspace_hints(), |row| {
                row.tooltip(hint(status.to_owned()))
            })
    }

    fn sidebar(
        &self,
        narrow: bool,
        width: gpui::Pixels,
        show_brand: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let devices = self
            .state
            .snapshot
            .iter()
            .flat_map(|snapshot| &snapshot.config.devices)
            .map(|device| {
                let selected = Some(&device.id) == self.selected.as_ref();
                let select_id = device.id.clone();
                let toggle_id = device.id.clone();
                let active = device_active(&self.levels, &device.id);
                row()
                    .id(gpui::SharedString::from(device.id.clone()))
                    .h(px(44.))
                    .gap_0()
                    .pr_2()
                    .flex_shrink_0()
                    .rounded_md()
                    .when_else(
                        selected,
                        |item| item.bg(rgb(palette().selected)),
                        |item| item.hover(|style| style.bg(rgb(palette().hover))),
                    )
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
                        .child(glyph("device.svg").text_color(rgb(if active {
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
            .when(!narrow, |sidebar| sidebar.w(width))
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
                        .child(heading("Routing").text_lg()),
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
                        subdued("Virtual Devices")
                            .flex_1()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM),
                    )
                    .when(self.state.snapshot.is_some(), |bar| {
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
                                .state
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
                    .child(self.sidebar_toggle(true, narrow, cx))
                    .child(self.connection_status(true).ml_2().flex_1())
                    .child(icon_button(
                        "open-mixer",
                        "gain.svg",
                        "Open Mixer",
                        self.show_workspace_hints(),
                        cx,
                        |_, _, cx| cx.defer(|cx| windows::open(Workspace::Mixer, cx)),
                    ))
                    .child(icon_button(
                        "shortcuts",
                        icons::KEYBOARD,
                        "Global Shortcuts",
                        self.show_workspace_hints(),
                        cx,
                        |view, window, cx| view.open_shortcuts(window, cx),
                    ))
                    .child(icon_button(
                        "preferences",
                        icons::SETTINGS,
                        "Settings",
                        self.show_workspace_hints(),
                        cx,
                        Self::open_settings,
                    )),
            )
    }

    fn workspace(
        &self,
        narrow: bool,
        patchbay: Patchbay,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let selected = self.selected().zip(self.state.snapshot.as_ref());
        column()
            .id("workspace")
            .track_scroll(&self.workspace_scroll)
            .min_w_0()
            .flex_1()
            .h_full()
            .gap_0()
            .when(!patchbay.compact() || selected.is_none(), |editor| editor.overflow_y_scroll())
            .when_some(selected, |editor, (device, snapshot)| {
                editor
                    .child(self.device_header(device, narrow, patchbay, cx))
                    .child(div()
                        .p(if patchbay.compact() { px(10.) } else { px(22.) })
                        .when(patchbay.compact(), |d| d.flex_1().min_h_0())
                        .child(self.device_editor(device, &snapshot.config, patchbay, window, cx)))
            })
            .when(selected.is_none(), |editor| {
                editor
                    .when(narrow || self.sidebar.collapsed, |editor| editor.child(row().justify_end().px_3().py_2()
                        .when(patchbay.compact(), |r| r.justify_between().child(self.sidebar_toggle(false, narrow, cx)))
                        .child(self.connection_status(false))))
                    .when(self.state.snapshot.is_some(), |editor| editor.child(
                        column().p_5().gap_2().items_start()
                            .child(heading("Create a virtual device").text_xl())
                            .child(subdued("Combine applications and input devices into a device other apps can use."))
                            .child(button("create-device", "Create device", cx, |view, window, cx| view.name_dialog(None, window, cx)).mt_2())
                    ))
            })
            // Leave room to scroll the final control above the floating sidebar button.
            .when(self.sidebar.collapsed && !patchbay.compact(), |editor| {
                editor.child(div().h(px(56.)).flex_shrink_0())
            })
    }

    fn device_header(
        &self,
        device: &Device,
        narrow: bool,
        patchbay: Patchbay,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let rename = (device.id.clone(), device.name.clone());
        let delete = device.id.clone();
        column()
            .gap_1()
            .px(if patchbay.compact() { px(10.) } else { px(22.) })
            .py(if patchbay.compact() { px(10.) } else { px(18.) })
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(palette().border))
            .child(
                row()
                    .gap_2()
                    .when(
                        patchbay.compact() && (narrow || self.sidebar.collapsed),
                        |r| r.child(self.sidebar_toggle(false, narrow, cx)),
                    )
                    .child(
                        heading(device.name.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(if patchbay.compact() { px(22.) } else { px(28.) }),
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
                    .when(patchbay.two_columns(), |meta| {
                        let side = |id, label, monitors| {
                            mixer::menu::segment(
                                id,
                                label,
                                self.show_monitors == monitors,
                                cx,
                                move |view| {
                                    view.show_monitors = monitors;
                                },
                            )
                            .px_2()
                            .h(px(30.))
                        };
                        meta.child(
                            mixer::menu::segments()
                                .bg(rgb(palette().panel))
                                .child(side(
                                    "sources",
                                    format!("Sources ({})", device.sources.len()),
                                    false,
                                ))
                                .child(side(
                                    "monitors",
                                    format!("Monitors ({})", device.monitors.len()),
                                    true,
                                )),
                        )
                    })
                    .when(!narrow || !patchbay.two_columns(), |meta| {
                        meta.child(
                            subdued(format!("{} output channels", device.channels.len()))
                                .text_xs()
                                .flex_shrink_0(),
                        )
                    })
                    .when(narrow, |meta| {
                        meta.child(self.connection_status(patchbay.two_columns()))
                    }),
            )
    }

    fn device_editor(
        &self,
        device: &Device,
        config: &Config,
        patchbay: Patchbay,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let add_pair = device.id.clone();
        let source_picker = device.id.clone();
        let monitor_picker = device.id.clone();
        let compact = patchbay.compact();
        let layout = wiring::Layout::default();
        let sources = device
            .sources
            .iter()
            .map(|source| Route::source(source, device, config, &self.state.status));
        let monitors = device
            .monitors
            .iter()
            .map(|monitor| Route::monitor(monitor, device, &self.state.status));
        let card = |route| self.route_card(device, route, &layout, compact, window, cx);
        let pairs = device
            .channels
            .chunks_exact(2)
            .enumerate()
            .map(|(pair, names)| {
                let remove = device.id.clone();
                let prefix = if compact { "Ch" } else { "Channels" };
                let (labels, label_width) = channel_labels(names, pair * 2, window);
                // Allow for the rename button’s border and padding and keep short names clickable.
                let label_width = (label_width + px(6.)).max(px(24.));
                patch_node()
                    .when(!device.enabled, |card| card.opacity(INACTIVE_ROUTE_OPACITY))
                    .id(("pair", pair))
                    .flex_shrink_0()
                    .child(
                        row().h(px(42.)).px_3().justify_between().border_b_1().border_color(rgb(palette().control))
                            .when(compact, |r| r.px_1().gap_0())
                            .child(heading(format!("{prefix} {}–{}", pair * 2 + 1, pair * 2 + 2)).text_sm()
                                .when(compact, |d| d.pl_1().text_xs()))
                            .when(device.channels.len() > 2, |header| header.child(icon_button("remove", icons::TRASH, "Remove channel pair", self.show_workspace_hints(), cx, move |view, window, _| {
                                    if view.commit(
                                        |config| config.remove_pair(&remove, pair),
                                        Some("Channel pair deleted"),
                                    ) {
                                        window.focus(&view.focus);
                                    }
                                }))),
                    )
                    .children(names.iter().zip(labels).enumerate().map(|(index, (name, label))| {
                        let channel = pair * 2 + index;
                        let id = device.id.clone();
                        let name = name.clone();
                        let rename = controls::action(("channel", channel), cx, move |view, window, cx| {
                            let id = id.clone();
                            let original_name = name.clone();
                            view.text_dialog(
                                "Rename Channel",
                                display_channel_name(&name),
                                move |view, name| {
                                    view.try_commit(|config| {
                                        let label = config.device_mut(&id)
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
                            .h(px(28.))
                            .flex().items_center()
                            .px(px(2.))
                            .rounded_md()
                            .hover(|style| style.bg(rgb(palette().hover)))
                            .child(div().min_w_0().truncate().child(label.clone()))
                            .when(self.show_workspace_hints(), |name| {
                                name.tooltip(hint(format!("Rename {label}")))
                            });
                        channel_row()
                            .px_1()
                            .when(patchbay.shows_sources(), |row| row.child(layout.port(
                                wiring::Socket::Input(channel as u8), label.clone().into(),
                                &device.id, self, cx,
                            )))
                            .child(channel_readout(rename.min_w_0().overflow_hidden(), label_width, self.meter_track(&device.id, channel, device.enabled, self.dialog.is_none()), false))
                            .when(patchbay.shows_monitors(), |row| row.child(layout.port(
                                wiring::Socket::Output(channel as u8), label.clone().into(),
                                &device.id, self, cx,
                            )))
                    }))
            });
        // A pixel basis keeps long names from claiming the output meter's
        // space during the sidebar's intrinsic layout pass.
        let panel = || column().gap(px(10.)).flex_1().flex_basis(px(0.)).min_h_0();
        let section = |title: &'static str| {
            row()
                .justify_between()
                .h(px(32.))
                .flex_shrink_0()
                .child(heading(title).text_color(rgb(palette().muted)))
        };
        let empty = |label: &'static str| {
            subdued(label)
                .text_sm()
                .p_3()
                .bg(rgb(palette().panel))
                .rounded_lg()
        };
        let scroll = (!compact).then_some(&self.workspace_scroll);
        div()
            .relative()
            .w_full()
            .flex()
            .gap(if compact { px(24.) } else { px(44.) })
            .when(compact, |row| row.h_full())
            .when(!compact, |row| row.items_start())
            .when(patchbay.shows_sources(), |diagram| {
                diagram.child(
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
                        .child(self.source_column.populate(
                            "source-list",
                            sources,
                            scroll,
                            window,
                            card,
                        )),
                )
            })
            .child(
                panel()
                    .map(|mut panel| {
                        panel.style().flex_grow =
                            Some(if patchbay.two_columns() { 0.56 } else { 0.68 });
                        panel
                    })
                    .child(
                        section(if compact {
                            "Outputs"
                        } else {
                            "Output Channels"
                        })
                        .when(device.channels.len() < 64, |header| {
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
                    .child(
                        channel_bank("output-banks", device.channels.len())
                            .gap(px(10.))
                            .when(compact, |bank| bank.max_h_full().overflow_y_scroll())
                            .children(pairs),
                    ),
            )
            .when(patchbay.shows_monitors(), |diagram| {
                diagram.child(
                    panel()
                        .child(section("Monitors").child(icon_button(
                            "add-monitor",
                            icons::ADD,
                            "Add monitor",
                            self.show_workspace_hints(),
                            cx,
                            move |view, window, cx| {
                                view.monitor_picker(&monitor_picker, window, cx)
                            },
                        )))
                        .when(device.monitors.is_empty(), |panel| {
                            panel.child(empty("No monitors"))
                        })
                        .child(self.monitor_column.populate(
                            "monitor-list",
                            monitors,
                            scroll,
                            window,
                            card,
                        )),
                )
            })
            .child(layout.canvas(device, self, cx))
    }

    fn route_card(
        &self,
        device: &Device,
        route: Route,
        layout: &wiring::Layout,
        compact: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = metering::route_key(&device.id, &route.id);
        let enabled = route.enabled(device);
        let monitor = route.monitor.is_some();
        let colors = palette().route_controls(enabled);
        let controls = self.route_controls(device, &route, colors, cx);
        let labels = if monitor {
            &route.outputs
        } else {
            &route.inputs
        };
        let (labels, label_width) = channel_labels(labels, 0, window);
        let ports = || {
            channel_bank("route-channels", labels.len())
                .gap_0()
                .bg(rgb(palette().panel))
                .children(labels.into_iter().enumerate().map(|(index, label)| {
                    let socket = if monitor {
                        wiring::Socket::Monitor(route.id.clone(), index as u8)
                    } else {
                        wiring::Socket::Source(route.id.clone(), index as u8)
                    };
                    let jack = layout.port(socket, label.clone().into(), &device.id, self, cx);
                    let name = div()
                        .min_w_0()
                        .text_color(rgb(palette().text))
                        .when(!monitor, |name| name.text_right())
                        .truncate()
                        .child(label);
                    channel_row()
                        .px_3()
                        .when(!monitor, |r| r.pr_1())
                        .when(monitor, |r| r.pl_1().flex_row_reverse())
                        .child(channel_readout(
                            name,
                            label_width,
                            self.meter_track(&key, index, enabled, self.dialog.is_none()),
                            monitor,
                        ))
                        .child(jack)
                }))
        };
        let capture = (device.id.clone(), route.id.clone());
        patch_node()
            .flex_shrink_0()
            .when(!enabled, |card| card.opacity(INACTIVE_ROUTE_OPACITY))
            .id(gpui::SharedString::from(route.id.clone()))
            .child(self.route_header(device, &route, colors, compact, cx))
            .when(route.waiting_for_input(), |card| {
                card.child(subdued("Waiting for input device").px_2())
            })
            .child(ports())
            .child(
                controls
                    .px_2()
                    .py_1()
                    .border_t_1()
                    .border_color(rgb(palette().control)),
            )
            .when_some(route.capture_mute, |card, active| {
                card.child(
                    row()
                        .px_3()
                        .when(compact, |r| r.px_2().text_xs())
                        .py_1()
                        .justify_between()
                        .border_t_1()
                        .border_color(rgb(palette().control))
                        .child(div().text_color(rgb(colors.muted)).child("Mute direct playback"))
                        .child(controls::switch_with_palette(
                            "capture-mute",
                            active,
                            if active {
                                "Restore the app’s normal playback output"
                            } else {
                                "Hear this app only through enabled monitors while its source is connected"
                            },
                            self.show_workspace_hints(),
                            colors,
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
            })
    }

    fn route_header(
        &self,
        device: &Device,
        route: &Route,
        colors: theme::Palette,
        compact: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let toggle_id = (device.id.clone(), route.id.clone());
        let delete_id = (device.id.clone(), route.id.clone());
        let edit_id = (device.id.clone(), route.id.clone());
        let enabled = route.controls.enabled;
        let monitor = route.monitor.is_some();
        let wire_count = route.wires.len();
        row()
            .h(px(42.))
            .px_3()
            .when(compact, |r| r.px_1().gap_1())
            .border_b_1()
            .border_color(rgb(palette().control))
            .child(
                row()
                    .id("route-name")
                    .flex_1()
                    .min_w_0()
                    .when(compact, |r| r.pl_1().gap_1().text_xs())
                    .child(if let Some(app) = &route.app {
                        app.icon(route.enabled(device) && !route.source_waiting)
                            .into_any_element()
                    } else {
                        glyph(route.icon)
                            .size(px(20.))
                            .when(
                                route.monitor.is_some()
                                    && theme::contrast(0xffffff, palette().card) < 3.,
                                |icon| icon.rounded_sm().bg(rgb(0x33373c)),
                            )
                            .text_color(rgb(match route.monitor {
                                Some(state) => state.color(),
                                None if route.enabled(device) => palette().accent,
                                None => palette().muted,
                            }))
                            .into_any_element()
                    })
                    .child(heading(route.name.clone()).min_w_0().truncate())
                    .when(self.show_workspace_hints(), |name| {
                        name.tooltip(controls::tooltip(route.name.clone(), route.description()))
                    }),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .gap_0()
                    .child(icon_button(
                        "wires",
                        icons::WIRING,
                        format!(
                            "Edit {} channel mapping ({} {})",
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
                                    device.remove_route(&delete_id.1);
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
            .child(controls::switch_with_palette(
                "toggle",
                enabled,
                format!(
                    "{} {}",
                    if enabled { "Disable" } else { "Enable" },
                    route.name
                ),
                self.show_workspace_hints(),
                colors,
                cx,
                move |view, _, _| {
                    view.edit_route(
                        &toggle_id.0,
                        &toggle_id.1,
                        |controls, _| controls.enabled = !controls.enabled,
                        None,
                    );
                },
            ))
    }

    fn route_controls(
        &self,
        device: &Device,
        route: &Route,
        colors: theme::Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let mute = (device.id.clone(), route.id.clone());
        let muted = route.controls.mute;
        row()
            .gap_1()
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
                        .bg(rgb(colors.selected))
                        .text_color(rgb(colors.accent_text))
                }),
            )
            .child(self.volume_slider(device, route, cx))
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

    fn dialog(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let dialog = self.dialog.as_ref().unwrap();
        let compact_settings =
            matches!(dialog, Dialog::Settings(_)) && window.viewport_size().height < px(500.);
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
                        .filter(|(_, choice)| choice.name.to_lowercase().contains(&query))
                        .collect();
                    if filtered.is_empty() {
                        continue;
                    }
                    any = true;
                    // The pass-through group contains just its namesake choice.
                    let show_heading = entries.len() != 1 || entries[0].name != *section;
                    let choices = filtered.into_iter().map(|(index, choice)| {
                        let edit = choice.edit.clone();
                        controls::action(("choice", index), cx, move |view, window, _| {
                            if view.state.snapshot.as_ref().map(|_| view.state.generation)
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
                        .when_some(choice.app.as_ref(), |row, app| {
                            row.gap_2().child(app.icon(true))
                        })
                        .child(div().min_w_0().truncate().child(choice.name.clone()))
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
            Dialog::Settings(settings) => (
                "Settings",
                settings.render(self, compact_settings, cx),
                448.,
            ),
            Dialog::Shortcuts(setup) => ("Global Shortcuts", setup.render(self, cx), 480.),
            Dialog::Wires(editor) => ("Channel Mapping", editor.render(self, window, cx), 576.),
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
            .when(matches!(dialog, Dialog::Shortcuts(_)), |overlay| {
                overlay.capture_key_down(cx.listener(Self::shortcut_key))
            })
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
                            .h(px(if compact_settings { 44. } else { 54. }))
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
                            .when(compact_settings, |body| body.py_2())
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
            .when(self.show_cable_actions(), |overlay| {
                overlay.child(gpui::deferred(wiring::selection_toolbar(cx)).with_priority(1))
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MonitorConnection {
    Connected,
    WaitingForDevice,
    Connecting,
    Unwired,
    Disabled,
    DeviceDisabled,
    ServiceUnavailable,
}

impl MonitorConnection {
    fn icon(self) -> &'static str {
        match self {
            Self::Connected => icons::OUTPUT,
            _ => icons::OUTPUT_OFF,
        }
    }

    fn color(self) -> u32 {
        match self {
            Self::Connected => 0xffffff,
            _ => 0x9b9b9b,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Connected => "Output connected",
            Self::WaitingForDevice => "Waiting for output device",
            Self::Connecting => "Output available · waiting for channel connection",
            Self::Unwired => "Output available · no channels routed to this monitor",
            Self::Disabled => "Monitor off",
            Self::DeviceDisabled => "Virtual device off",
            Self::ServiceUnavailable => "Audio service unavailable",
        }
    }
}

struct Route {
    id: String,
    icon: &'static str,
    app: Option<app_icons::Identity>,
    name: String,
    controls: Controls,
    wires: Vec<Wire>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    monitor: Option<MonitorConnection>,
    source_waiting: bool,
    capture_mute: Option<bool>,
}

impl Route {
    fn waiting_for_input(&self) -> bool {
        self.source_waiting && self.app.is_none()
    }

    fn description(&self) -> Option<&'static str> {
        if self.source_waiting && self.app.is_some() {
            Some("Waiting for application audio")
        } else {
            self.monitor.map(MonitorConnection::description)
        }
    }

    fn enabled(&self, device: &Device) -> bool {
        device.enabled && self.controls.enabled
    }

    fn source(source: &Source, device: &Device, config: &Config, status: &Status) -> Self {
        let wired = source
            .wires
            .iter()
            .map(|wire| usize::from(wire.from) + 1)
            .max()
            .unwrap_or(0);
        let mut app = app_icons::Identity::source(&source.kind, &source.name);
        let (inputs, capture_mute) = match &source.kind {
            SourceKind::PassThru => (device.channels.clone(), None),
            SourceKind::Device { device } => {
                let upstream = config.device(device);
                (
                    upstream.map_or_else(
                        || endpoint_labels(None, wired),
                        |item| item.channels.clone(),
                    ),
                    None,
                )
            }
            SourceKind::Hardware { node } => {
                let endpoint = status.endpoint(EndpointKind::Input, node);
                (endpoint_labels(endpoint, wired), None)
            }
            SourceKind::Application {
                property,
                value,
                mute_when_capturing,
            } => {
                let endpoint = status.application_endpoint(*property, value);
                if let (Some(app), Some(endpoint)) = (&mut app, endpoint) {
                    app.with_endpoint(endpoint);
                }
                (endpoint_labels(endpoint, wired), Some(*mute_when_capturing))
            }
        };
        Self {
            id: source.id.clone(),
            app,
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
            monitor: None,
            source_waiting: device.enabled
                && source.controls.enabled
                && !matches!(source.kind, SourceKind::PassThru)
                && !source.wires.is_empty()
                && !status
                    .live_routes
                    .contains(&metering::route_key(&device.id, &source.id)),
            capture_mute,
        }
    }

    fn monitor(monitor: &Monitor, device: &Device, status: &Status) -> Self {
        let endpoint = status.endpoint(EndpointKind::Output, &monitor.node);
        let connection = if !monitor.controls.enabled {
            MonitorConnection::Disabled
        } else if !device.enabled {
            MonitorConnection::DeviceDisabled
        } else if !status.connected {
            MonitorConnection::ServiceUnavailable
        } else if endpoint.is_none() {
            MonitorConnection::WaitingForDevice
        } else if monitor.wires.is_empty() {
            MonitorConnection::Unwired
        } else if status
            .live_routes
            .contains(&metering::route_key(&device.id, &monitor.id))
        {
            MonitorConnection::Connected
        } else {
            MonitorConnection::Connecting
        };
        let wired = monitor
            .wires
            .iter()
            .map(|wire| usize::from(wire.to) + 1)
            .max()
            .unwrap_or(0);
        Self {
            id: monitor.id.clone(),
            app: None,
            icon: connection.icon(),
            name: monitor.name.clone(),
            controls: monitor.controls.clone(),
            wires: monitor.wires.clone(),
            inputs: device.channels.clone(),
            outputs: endpoint_labels(endpoint, wired),
            monitor: Some(connection),
            source_waiting: false,
            capture_mute: None,
        }
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;

    #[test]
    fn waiting_for_an_app_only_changes_its_header() {
        let device = Device::new("Mix", 2);
        let app = Source::new(
            "Player",
            SourceKind::Application {
                property: tributary_sdk::model::AppProperty::Name,
                value: "Player".into(),
                mute_when_capturing: false,
            },
            2,
            2,
        );
        let input = Source::new("Mic", SourceKind::Hardware { node: "mic".into() }, 2, 2);
        let mut status = Status::default();
        let route = |source: &Source, status: &Status| {
            Route::source(source, &device, &Config::default(), status)
        };
        let waiting = route(&app, &status);
        assert_eq!(waiting.description(), Some("Waiting for application audio"));
        assert!(!waiting.waiting_for_input());
        assert!(route(&input, &status).waiting_for_input());

        status
            .live_routes
            .insert(metering::route_key(&device.id, &app.id));
        let live = route(&app, &status);
        assert_eq!(live.description(), None);
        assert!(!live.waiting_for_input());
        assert_eq!(waiting.inputs, live.inputs);
    }

    #[test]
    fn monitor_icon_is_neutral_and_slashed_until_connected() {
        use MonitorConnection::*;
        assert_eq!(
            (Connected.icon(), Connected.color()),
            (icons::OUTPUT, 0xffffff)
        );
        for state in [
            WaitingForDevice,
            Connecting,
            Unwired,
            Disabled,
            DeviceDisabled,
            ServiceUnavailable,
        ] {
            assert_eq!((state.icon(), state.color()), (icons::OUTPUT_OFF, 0x9b9b9b));
        }
    }

    #[test]
    fn monitor_connection_follows_routing_and_hardware_independently_of_signal() {
        let mut device = Device::new("Mix", 2);
        let mut monitor = Monitor::new("Headphones", "usb", 2, 2);
        let mut status = Status::default();
        let state = |device: &Device, monitor: &Monitor, status: &Status| {
            Route::monitor(monitor, device, status).monitor.unwrap()
        };
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::ServiceUnavailable
        );
        status.connected = true;
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::WaitingForDevice
        );
        status.endpoints.push(
            serde_json::from_value(serde_json::json!({
                "node": monitor.node,
                "name": monitor.name,
                "kind": "output",
                "channels": 2
            }))
            .unwrap(),
        );
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::Connecting
        );
        status
            .live_routes
            .insert(metering::route_key(&device.id, &monitor.id));
        monitor.controls.mute = true;
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::Connected
        );
        monitor.wires.clear();
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::Unwired
        );
        status.endpoints.clear();
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::WaitingForDevice
        );
        device.enabled = false;
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::DeviceDisabled
        );
        monitor.controls.enabled = false;
        assert_eq!(
            state(&device, &monitor, &status),
            MonitorConnection::Disabled
        );
    }
}
