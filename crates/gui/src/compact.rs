//! Compact playback controls shared by the gallery and desktop popover.
use crate::{
    TextInput, Workspace, column, controls, glyph, heading, icons,
    mixer::{
        BalanceDrag, MuteIcon, PlaybackControls,
        balance::{self, BalanceControl},
        menu::{Menu, Menus, Popup},
    },
    palette, row,
    service::{Command, Model, Playback, State},
    subdued, ui,
    volume::{self, Target, Volume},
    windows,
};
use gpui::{
    Axis, Context, Div, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, Window, div,
    prelude::*, px, rgb,
};
use tributary_sdk::mixer::PlaybackApp;

pub(crate) const BASE_HEIGHT: f32 = 248.;

pub(crate) struct Compact {
    extra_rows: usize,
    pub state: State,
    pub focus: FocusHandle,
    popup: Option<Popup>,
    volume: Option<volume::Drag>,
    balance: Option<BalanceDrag>,
    entry: Option<(Playback, Entity<TextInput>)>,
    error: Option<String>,
    #[cfg(debug_assertions)]
    pub inline: bool,
    model: Option<Model>,
}

impl Compact {
    pub fn new(state: State, cx: &mut Context<Self>) -> Self {
        Self {
            extra_rows: 0,
            state,
            focus: cx.focus_handle(),
            popup: None,
            volume: None,
            balance: None,
            entry: None,
            error: None,
            #[cfg(debug_assertions)]
            inline: true,
            model: None,
        }
    }

    pub fn live(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = cx.global::<Model>().clone();
        let state = model.attach(cx.weak_entity(), Self::receive);
        let mut panel = Self::new(state, cx);
        panel.model = Some(model);
        cx.observe_window_activation(window, |v, w, _| {
            if !w.is_window_active() {
                v.cancel_volume();
                v.cancel_balance();
                w.remove_window();
            }
        })
        .detach();
        panel
    }

    fn receive(&mut self, state: State, error: Option<&str>, cx: &mut Context<Self>) {
        let changed = self.state.status.mixer != state.status.mixer
            || self.state.status.endpoints != state.status.endpoints
            || self.state.status.connected != state.status.connected
            || self.state.status.error != state.status.error
            || self.state.generation != state.generation
            || self.state.applying() != state.applying();
        if self.volume.as_ref().is_some_and(|d| !d.available(&state)) {
            self.volume = None;
        }
        if self.balance.as_ref().is_some_and(|d| !d.available(&state)) {
            self.balance = None;
        }
        if self
            .entry
            .as_ref()
            .is_some_and(|(key, _)| !key.has_balance(&state))
        {
            self.entry = None;
        }
        self.state = state;
        if error.is_some() {
            self.error = Some("Audio change failed. Check the device in Mixer.".into());
        }
        if changed || error.is_some() {
            cx.notify();
        }
    }

    fn footer(&self, cx: &Context<Self>) -> Div {
        row()
            .flex_shrink_0()
            .children([Workspace::Mixer, Workspace::Routing].into_iter().map(|w| {
                let label = if w == Workspace::Mixer {
                    "Open Mixer"
                } else {
                    "Open Routing"
                };
                controls::button(label, label, cx, move |_, window, cx| {
                    cx.defer(move |cx| windows::open(w, cx));
                    window.remove_window();
                })
                .flex_1()
                .text_center()
            }))
    }

    fn app_row(&self, app: &PlaybackApp, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let key = &app.key;
        let mut values = app.streams.iter().filter_map(|s| s.balance);
        let balance = values
            .next()
            .map(|first| values.all(|x| (x - first).abs() < 0.0001).then_some(first));
        row()
            .id(gpui::SharedString::from(key.clone()))
            .flex_shrink_0()
            .child(
                div()
                    .w(px(100.))
                    .min_w_0()
                    .truncate()
                    .child(app.name.clone()),
            )
            .child(self.app_slider(app, Axis::Horizontal, cx))
            .when_some(app.muted(), |r, muted| {
                r.child(self.mute_button(
                    Playback::Application(key.clone()),
                    &app.name,
                    muted,
                    MuteIcon::Speaker,
                    cx,
                ))
            })
            .when_some(balance, |r, value| {
                r.child(self.menu(
                    "app-settings",
                    Menu::Balance(key.clone()),
                    cx,
                    |b| {
                        b.child(glyph(icons::MORE)).when(self.control_hints(), |d| {
                            d.tooltip(controls::hint("Channel settings"))
                        })
                    },
                    || {
                        ui::labeled_row("Balance", ui::LabelRow::Compact)
                            .w(px(210.))
                            .child(self.balance_control(key, value, Playback::Application, cx))
                    },
                ))
            })
    }

    fn has_input(&self) -> bool {
        let status = &self.state.status;
        status.mixer.as_ref().is_some_and(|m| m.can_select_input)
            && status
                .endpoints
                .iter()
                .any(|e| e.kind == tributary_sdk::EndpointKind::Input)
    }

    // Reserve the first player row even when idle. Longer lists scroll in place.
    fn fit_panel(&mut self, window: &mut Window) {
        if self.model.is_none()
            || self.volume.is_some()
            || self.balance.is_some()
            || self.popup.is_some()
        {
            return;
        }
        let apps = self
            .state
            .status
            .mixer
            .as_ref()
            .map_or(0, |m| m.applications.len());
        let rows = apps.saturating_sub(1).min(5)
            + usize::from(self.has_input())
            + usize::from(self.entry.is_some())
            + usize::from(self.error.is_some());
        if self.extra_rows != rows {
            self.extra_rows = rows;
            window.resize(gpui::size(
                window.viewport_size().width,
                px(BASE_HEIGHT + rows as f32 * 40.),
            ));
        }
    }

    fn playback(&self, cx: &Context<Self>) -> Div {
        let status = &self.state.status;
        let Some(mixer) = status.mixer.as_ref() else {
            return subdued("Waiting for audio…");
        };
        let selected = mixer
            .outputs
            .iter()
            .find(|o| Some(&o.key) == mixer.selected_output.as_ref());
        column()
            .child(
                row()
                    .child(heading("Output"))
                    .child(self.device_picker(false, mixer, &status.endpoints, false, cx))
                    .child(div().flex_1())
                    .child(controls::connection_status(
                        &self.state,
                        true,
                        self.control_hints(),
                    )),
            )
            .when(selected.is_none(), |c| {
                c.child(subdued("Connect an output to control playback."))
            })
            .when_some(selected, |c, out| {
                c.child(
                    row()
                        .when_some(out.gain, |r, gain| {
                            r.child(self.output_slider(out, gain, cx))
                        })
                        .when(out.gain.is_none(), |r| {
                            r.child(subdued("Read-only").flex_1())
                        })
                        .when_some(out.muted, |r, muted| {
                            r.child(self.mute_button(
                                Playback::Output(out.key.clone()),
                                &out.name,
                                muted,
                                MuteIcon::Speaker,
                                cx,
                            ))
                        }),
                )
            })
            .when(self.has_input(), |c| {
                c.child(row().child(heading("Input")).child(self.device_picker(
                    true,
                    mixer,
                    &status.endpoints,
                    false,
                    cx,
                )))
            })
            .child(ui::separator(Axis::Horizontal))
            .child(heading("Applications"))
            .when(mixer.applications.is_empty(), |c| {
                c.child(subdued("No apps playing"))
            })
            .child(
                column()
                    .min_h_0()
                    .id("quick-players")
                    .overflow_y_scroll()
                    .children(mixer.applications.iter().map(|app| self.app_row(app, cx))),
            )
            .when_some(self.entry.as_ref(), |c, (_, input)| {
                c.child(
                    row()
                        .child(subdued("Balance"))
                        .child(div().flex_1().child(input.clone()))
                        .child(controls::button("apply", "Apply", cx, Self::submit)),
                )
            })
            .when_some(self.error.clone(), |c, error| c.child(subdued(error)))
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((target, input)) = &self.entry else {
            return;
        };
        let Some(value) = balance::parse(input.read(cx).value()) else {
            self.error = Some("Enter 100L through 100R, or C for center.".to_string());
            return;
        };
        if self.mixer_command(Command::Balance(target.clone(), value)) {
            self.entry = None;
            self.error = None;
            window.focus(&self.focus);
        }
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.is_some() {
            return;
        }
        match e.keystroke.key.as_str() {
            "escape" => {
                if !self.cancel_volume() && !self.cancel_balance() {
                    if self.entry.take().is_none() && self.model.is_some() {
                        window.remove_window();
                    } else {
                        self.error = None;
                        window.focus(&self.focus);
                    }
                }
            }
            "enter" if self.entry.is_some() => self.submit(window, cx),
            "tab" if e.keystroke.modifiers.shift => window.focus_prev(),
            "tab" => window.focus_next(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Menus for Compact {
    fn popup(&self) -> Option<&Popup> {
        self.popup.as_ref()
    }
    fn popup_mut(&mut self) -> &mut Option<Popup> {
        &mut self.popup
    }
    fn menu_focus(&self) -> &FocusHandle {
        &self.focus
    }
    fn cancel_menu_drag(&mut self) -> bool {
        self.cancel_balance()
    }
}

impl PlaybackControls for Compact {
    fn control_hints(&self) -> bool {
        self.popup.is_none() && self.volume.is_none() && self.balance.is_none()
    }
    fn mixer_command(&mut self, command: Command) -> bool {
        #[cfg(debug_assertions)]
        if self.model.is_none() {
            return crate::gallery::apply(&mut self.state, command);
        }
        let Some(model) = &self.model else {
            return false;
        };
        self.error = model.command(command).err().map(str::to_owned);
        self.error.is_none()
    }
}

impl BalanceControl for Compact {
    fn balance_drag(&self) -> Option<&BalanceDrag> {
        self.balance.as_ref()
    }
    fn balance_drag_mut(&mut self) -> &mut Option<BalanceDrag> {
        &mut self.balance
    }
    fn edit_balance(
        &mut self,
        target: Playback,
        position: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menu(window);
        let input = cx.new(|cx| TextInput::new(&balance::label(position), "C", cx));
        window.focus(&input.focus_handle(cx));
        self.entry = Some((target, input));
    }
}

impl Volume for Compact {
    fn volume_drag(&self) -> Option<&volume::Drag> {
        self.volume.as_ref()
    }
    fn volume_drag_mut(&mut self) -> &mut Option<volume::Drag> {
        &mut self.volume
    }
    fn current_gain(&self, target: &Target) -> Option<f32> {
        let observed = target.gain(&self.state)?;
        if let (Some(model), Target::Live(control)) = (&self.model, target) {
            return Some(model.pending_gain(control).unwrap_or(observed));
        }
        Some(observed)
    }
    fn set_gain(&mut self, target: &Target, expected: f32, gain: f32) -> bool {
        let Target::Live(control) = target else {
            return false;
        };
        expected == gain
            || (self.current_gain(target).is_some()
                && self.mixer_command(Command::Gain(control.clone(), gain)))
    }
}

impl gpui::Render for Compact {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit_panel(window);
        self.begin_popovers();
        let body = self.playback(cx);
        self.end_popovers();
        let root = column()
            .size_full()
            .p_3()
            .text_sm()
            .track_focus(&self.focus)
            .text_color(rgb(palette().text))
            .bg(rgb(palette().background))
            .on_mouse_move(cx.listener(Self::move_volume))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release_volume))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release_volume))
            .when(self.popup.is_some(), |d| {
                d.capture_key_down(cx.listener(Self::menu_key))
            })
            .on_key_down(cx.listener(Self::key))
            .child(self.balance_events(cx))
            .child(
                ui::panel(palette().panel)
                    .min_h_0()
                    .p_3()
                    .child(body.min_h_0()),
            );
        #[cfg(debug_assertions)]
        if self.model.is_none() {
            return root.child(crate::gallery::examples(self, cx));
        }
        root.child(div().flex_1()).child(self.footer(cx))
    }
}
