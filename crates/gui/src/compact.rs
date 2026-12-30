//! Compact playback controls shared by the gallery and desktop popover.
use crate::{
    TextInput, Workspace, column, controls, glyph, heading, icons,
    mixer::{
        BalanceDrag, ChannelMenu, MuteIcon, PlaybackControls,
        balance::{self, BalanceControl},
        menu::{Menu, Menus, Popup},
        running::{self, Channel, Desktop},
    },
    palette, row,
    service::{Command, Model, Playback, State},
    subdued, ui,
    volume::{self, Target, Volume},
    windows,
};
use gpui::{
    Axis, Context, Div, Entity, FocusHandle, Focusable, KeyDownEvent, Window, div, prelude::*, px,
    rgb,
};
mod players;

pub(crate) const BASE_HEIGHT: f32 = 248.;

pub(crate) struct Compact {
    extra_rows: usize,
    players: players::Players,
    desktop: Option<Entity<Desktop>>,
    pub state: State,
    pub focus: FocusHandle,
    popup: Option<Popup>,
    volume: Option<volume::Drag>,
    volume_wheel: volume::Wheel,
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
            players: Default::default(),
            desktop: None,
            state,
            focus: cx.focus_handle(),
            popup: None,
            volume: None,
            volume_wheel: Default::default(),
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
        panel.desktop = Some(Desktop::subscribe(cx));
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
            || (self.inspecting() && self.state.status.live_routes != state.status.live_routes)
            || self.state.status.endpoints != state.status.endpoints
            || self.state.status.connected != state.status.connected
            || self.state.status.error != state.status.error
            || self.state.generation != state.generation
            || self.state.applying() != state.applying();
        if self
            .volume
            .as_ref()
            .is_some_and(|d| !d.available(&state) || !d.input_selected(&state))
        {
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
        if let Some(error) = error {
            self.error = Some(error.into());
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

    fn selected_input(&self) -> Option<&tributary_sdk::mixer::CaptureInput> {
        let mixer = self.state.status.mixer.as_ref()?;
        let selected = mixer.selected_input.as_ref()?;
        mixer.inputs.iter().find(|mic| &mic.key == selected)
    }

    // Reserve the first player row even when idle. Longer lists scroll in place.
    fn fit_panel(&mut self, window: &mut Window) {
        if self.model.is_none() || self.dragging_control() || self.popup.is_some() {
            return;
        }
        let apps = self.players.len();
        let rows = apps.saturating_sub(1).min(5)
            + usize::from(self.state.show_input_picker())
            + usize::from(self.selected_input().is_some())
            + usize::from(self.entry.is_some())
            + usize::from(self.error.is_some());
        if self.extra_rows != rows {
            self.extra_rows = rows;
            window.resize(gpui::size(
                window.viewport_size().width,
                px(BASE_HEIGHT + rows as f32 * 38.),
            ));
        }
    }

    fn playback(&self, rows: Vec<Option<Channel<'_>>>, cx: &Context<Self>) -> Div {
        let status = &self.state.status;
        let Some(mixer) = status.mixer.as_ref() else {
            return subdued(if self.state.reconnecting {
                "Reconnecting to the audio service…"
            } else {
                "Waiting for audio…"
            });
        };
        let selected = mixer
            .outputs
            .iter()
            .find(|o| Some(&o.key) == mixer.selected_output.as_ref());
        column()
            .child(
                row()
                    .child(heading("Output").w(px(46.)).flex_shrink_0())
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
                                self.state.endpoint_name(&out.key, &out.name),
                                muted,
                                MuteIcon::Speaker,
                                cx,
                            ))
                        }),
                )
            })
            .when(self.state.show_input_picker(), |c| {
                c.child(
                    row()
                        .child(heading("Input").w(px(46.)).flex_shrink_0())
                        .child(self.device_picker(true, mixer, &status.endpoints, false, cx)),
                )
            })
            .when_some(self.selected_input(), |c, mic| {
                let hardware = status
                    .endpoint(tributary_sdk::EndpointKind::Input, &mic.key)
                    .map_or("Input", |ep| ep.name.as_str());
                let name = self.state.endpoint_name(&mic.key, hardware);
                c.child(
                    row()
                        .id("quick-input")
                        .when_some(mic.gain, |r, gain| {
                            r.child(self.input_slider(mic, name, gain, cx))
                        })
                        .when(mic.gain.is_none(), |r| {
                            r.child(
                                subdued(if mic.muted.is_some() {
                                    "Fixed level"
                                } else {
                                    "Read-only"
                                })
                                .flex_1(),
                            )
                        })
                        .when_some(mic.muted, |r, muted| {
                            r.child(self.mute_button(
                                Playback::Input(mic.key.clone()),
                                name,
                                muted,
                                MuteIcon::Microphone,
                                cx,
                            ))
                        }),
                )
            })
            .child(ui::separator(Axis::Horizontal))
            .child(heading("Applications"))
            .when(rows.is_empty(), |c| {
                c.child(subdued("No open apps or playback"))
            })
            .child(self.player_list(rows, mixer, cx))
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
        self.cancel_balance() || self.cancel_volume()
    }
}

impl PlaybackControls for Compact {
    const QUICK: bool = true;
    fn playback_state(&self) -> &crate::service::State {
        &self.state
    }
    fn control_hints(&self) -> bool {
        self.popup.is_none() && !self.dragging_control()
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
    fn volume_wheel(&self) -> &volume::Wheel {
        &self.volume_wheel
    }

    fn volume_wheel_mut(&mut self) -> &mut volume::Wheel {
        &mut self.volume_wheel
    }

    fn dragging_control(&self) -> bool {
        self.volume.is_some() || self.balance.is_some()
    }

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
        self.reconcile_input_test();
        self.begin_popovers();
        let desktop = self
            .desktop
            .as_ref()
            .map_or(&[][..], |d| d.read(cx).apps.as_slice());
        let rows = self.players.refresh(
            &self.state,
            desktop,
            cx.try_global(),
            self.dragging_control(),
        );
        let body = self.playback(rows, cx);
        self.fit_panel(window);
        self.end_popovers();
        let root = column()
            .size_full()
            .p_3()
            .text_sm()
            .track_focus(&self.focus)
            .text_color(rgb(palette().text))
            .bg(rgb(palette().background))
            .child(self.volume_events(cx))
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
