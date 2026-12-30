use crate::theme::metrics::{CONTROL, GLYPH};
use crate::ui::{Edge, bar, separator};
use crate::volume::Volume;
pub(crate) mod balance;
use balance::BalanceControl;
pub(super) use balance::BalanceDrag;
mod console;
mod scroll;
pub(super) use scroll::ConsoleScroll;
mod split;
pub(super) use split::MixerSplit;
pub(super) mod menu;
pub(super) mod running;
use super::{
    View, Workspace, column, controls, glyph, heading, icon_button, icons, palette, row,
    service::{Command, Playback},
    subdued, windows,
};
use gpui::{Context, Div, Pixels, SharedString, div, prelude::*, px, rgb};
use menu::{Menu, Menus};
use tributary_sdk::mixer::{MixerState, SelectionReason};

mod capture;
mod channel;
mod device_name;
use device_name::DeviceName;
mod diagnosis;
mod input_test;
pub(crate) use channel::{ChannelMenu, Destination};

impl View {
    pub(super) fn output_limiter(
        &self,
        output: &str,
        ceiling: Option<f32>,
        cx: &Context<Self>,
    ) -> Div {
        let key = output.to_owned();
        let toggle = controls::switch(
            "output-limiter",
            ceiling.is_some(),
            "Sample-peak limiter",
            true,
            cx,
            move |view, _, _| {
                view.commit(
                    |cfg| {
                        if cfg.output_limiters.remove(&key).is_none() {
                            cfg.output_limiters.insert(key.clone(), -1.);
                        }
                    },
                    None,
                );
            },
        );
        row()
            .child(div().flex_1().child("Limiter"))
            .when_some(ceiling, |row, db| {
                let key = output.to_owned();
                row.child(menu::value(
                    "limiter-ceiling",
                    format!("{db:.1} dB"),
                    "Limiter ceiling (−24 to 0 dBFS)",
                    db.to_string(),
                    None,
                    cx,
                    move |view, text| {
                        let Some(value) = text
                            .parse::<f32>()
                            .ok()
                            .filter(|v| (-24.0..=0.0).contains(v))
                        else {
                            view.notice("Enter a ceiling between −24 and 0 dBFS.", None);
                            return false;
                        };
                        view.try_commit(
                            |cfg| {
                                let current = cfg
                                    .output_limiters
                                    .get_mut(&key)
                                    .ok_or("The limiter was disabled")?;
                                if *current != db {
                                    return Err("The ceiling changed in another client");
                                }
                                *current = value;
                                Ok(())
                            },
                            None,
                        )
                    },
                ))
            })
            .child(toggle)
    }

    pub(super) fn mixer(&mut self, width: Pixels, height: Pixels, cx: &mut Context<Self>) -> Div {
        let compact = width < px(620.);
        let hints = self.show_workspace_hints();
        let mut header = bar(Edge::Bottom).child(heading("Mixer").text_lg().flex_shrink_0().mr_1());
        let mut body = column()
            .id("mixer-scroll")
            .flex_1()
            .min_h_0()
            .px_3()
            .py_2()
            .gap_2()
            .overflow_y_scroll();
        let mut master = bar(Edge::Top);
        let status = self.state.status.clone();
        let config = self.state.snapshot.as_ref().map(|s| s.config.clone());
        if let Some((mixer, config)) = status.mixer.as_ref().zip(config.as_deref()) {
            if mixer.outputs.is_empty() {
                body = body.child(subdued(
                    "Connect speakers or headphones to choose an output.",
                ));
            } else {
                header = header.child(menu::divider()).child(self.device_picker(
                    false,
                    mixer,
                    &self.state.status.endpoints,
                    compact,
                    cx,
                ));
            }
            if self.state.show_input_picker() {
                header = header.child(self.device_picker(
                    true,
                    mixer,
                    &self.state.status.endpoints,
                    compact,
                    cx,
                ));
            }
            let output = mixer
                .outputs
                .iter()
                .find(|o| Some(&o.key) == mixer.selected_output.as_ref());
            let height = if output.is_some() {
                height - self.pane.eq().toolbar_extra_height()
            } else {
                height
            };
            let (layout, channels) =
                self.console(mixer, config, width, height, output.is_some(), cx);
            self.pane.mix_mut().mixer_split.reconcile(layout.limits);
            if let Some(output) = output {
                if output.gain.is_some() || output.muted.is_some() || output.balance.is_some() {
                    if let Some(muted) = output.muted {
                        master = master.child(self.mute_button(
                            Playback::Output(output.key.clone()),
                            self.state.endpoint_name(&output.key, &output.name),
                            muted,
                            MuteIcon::Speaker,
                            cx,
                        ));
                    }
                    if !compact {
                        master = master.child(heading("Master").flex_shrink_0());
                    }
                    if let Some(gain) = output.gain {
                        master = master.child(self.output_slider(output, gain, cx));
                    } else {
                        master = master.child(div().flex_1());
                    }
                    if let Some(balance) = output.balance {
                        master = master.child(self.balance_control(
                            &output.key,
                            Some(balance),
                            Playback::Output,
                            cx,
                        ));
                    }
                    master = master.child(menu::divider().mx_1());
                }
                self.pane
                    .eq_mut()
                    .set_graph_size(layout.graph_width, layout.graph_height);
                let divider = layout.divider(self, cx);
                body = body.child(self.equalizer_panel(
                    output,
                    config.output_equalizer(&output.key),
                    |graph| layout.compose(graph, channels, divider),
                    cx,
                ));
            } else {
                body = body.child(channels);
            }
        } else {
            self.pane.mix_mut().mixer_split.cancel();
            body = body.child(subdued(if self.state.status.connected {
                "The audio service has no desktop mixer available."
            } else {
                "Waiting for the audio service…"
            }));
        }
        header = header
            .child(div().flex_1())
            .when(!compact, |r| {
                r.child(self.connection_status(true).flex_shrink_0())
                    .child(menu::divider().mx_1())
            })
            .child(icon_button(
                "open-quick-mixer",
                icons::QUICK_MIXER,
                "Open Quick Mixer",
                hints,
                cx,
                |_, _, cx| cx.defer(windows::open_quick_mixer),
            ))
            .child(icon_button(
                "open-routing",
                icons::WIRING,
                "Open Routing",
                hints,
                cx,
                |_, _, cx| cx.defer(|cx| windows::open(Workspace::Routing, cx)),
            ))
            .child(icon_button(
                "settings",
                icons::SETTINGS,
                "Settings",
                hints,
                cx,
                Self::open_settings,
            ));
        if let Some(snapshot) = self.state.snapshot.as_ref() {
            let bypassed = snapshot.config.bypass_output_processing;
            master = master.child(
                controls::action("bypass-all-outputs", cx, |v, _, _| {
                    v.commit(
                        |cfg| cfg.bypass_output_processing = !cfg.bypass_output_processing,
                        None,
                    );
                })
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .gap_1()
                .h(CONTROL)
                .px_1()
                .rounded_md()
                .hover(|s| s.bg(rgb(palette().hover)))
                .when(bypassed, |s| s.bg(rgb(palette().danger_surface)))
                .when(hints, |s| {
                    s.tooltip(controls::hint(if bypassed {
                        "Restore EQ and limiters on all outputs"
                    } else {
                        "Bypass EQ and limiters on all outputs"
                    }))
                })
                .child(
                    glyph(icons::POWER).when(bypassed, |g| g.text_color(rgb(palette().meter_clip))),
                )
                .when(!compact, |s| {
                    s.child(div().text_xs().child(if bypassed {
                        "All bypassed"
                    } else {
                        "Bypass all"
                    }))
                }),
            );
        }
        column()
            .size_full()
            .gap_0()
            .child(header)
            .child(body)
            .when(self.state.snapshot.is_some(), |c| c.child(master))
    }
}

pub(crate) enum MuteIcon {
    Speaker,
    Microphone,
    Channel,
}

fn selection_reason(reason: SelectionReason) -> &'static str {
    match reason {
        SelectionReason::Connected => "Selected on connect by priority",
        SelectionReason::Fallback => "Selected after disconnect by priority",
    }
}

pub(crate) trait PlaybackControls: Menus {
    const QUICK: bool = false;
    fn playback_state(&self) -> &crate::service::State;
    fn reconcile_input_test(&mut self) {
        if self
            .popup()
            .and_then(|popup| popup.test.as_ref())
            .is_some_and(|test| !test.current(self.playback_state()))
            && let Some(popup) = self.popup_mut()
        {
            popup.test = None;
        }
    }
    fn mixer_command(&mut self, command: Command) -> bool;
    fn control_hints(&self) -> bool;
    fn mute_button(
        &self,
        target: Playback,
        name: &str,
        muted: bool,
        presentation: MuteIcon,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let icon = match presentation {
            MuteIcon::Speaker => Some(if muted { icons::MUTED } else { icons::SPEAKER }),
            MuteIcon::Microphone => Some(if muted {
                icons::INPUT_MUTED
            } else {
                icons::INPUT
            }),
            MuteIcon::Channel => None,
        };
        controls::action("mute", cx, move |v, _, _| {
            v.mixer_command(Command::Mute(target.clone(), !muted));
        })
        .flex()
        .items_center()
        .justify_center()
        .size(CONTROL)
        .flex_shrink_0()
        .rounded_md()
        .hover(|s| s.bg(rgb(palette().hover)))
        .when(muted, |b| b.bg(rgb(palette().danger_surface)))
        .when(self.control_hints(), |b| {
            let action = if muted { "Unmute" } else { "Mute" };
            b.tooltip(controls::tooltip(
                format!("{action} {name}"),
                icon.is_none()
                    .then_some("Right-click or press Shift+F10 for settings"),
            ))
        })
        .when_some(icon, |b, icon| {
            b.child(glyph(icon).when(muted, |g| g.text_color(rgb(palette().meter_clip))))
        })
    }

    fn device_row(
        &self,
        mixer: &MixerState,
        input: bool,
        (key, name): (&str, &str),
        device_icon: &'static str,
        input_name_width: Pixels,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div>
    where
        Self: Volume,
    {
        let state = self.playback_state();
        let selected = if input {
            &mixer.selected_input
        } else {
            &mixer.selected_output
        };
        let active = selected.as_deref() == Some(key);
        let mic = mixer.inputs.iter().find(|mic| input && mic.key == key);
        let unavailable = mic.is_some_and(|m| m.unavailable);
        let device_icon = if Self::QUICK && mic.is_some_and(|mic| mic.muted == Some(true)) {
            icons::INPUT_MUTED
        } else {
            device_icon
        };
        let mic = mic.filter(|_| !Self::QUICK && !unavailable);
        let selectable = !input || (mixer.can_select_input && !unavailable);
        let mut item = row()
            .when(mic.is_none() || device_icon != icons::INPUT, |r| {
                r.child(glyph(device_icon))
            })
            .child(div().flex_1().min_w_0().child(DeviceName::new(
                name,
                if active && selectable {
                    palette().selected
                } else {
                    palette().card
                },
            )))
            .when(unavailable, |r| {
                r.child(subdued("Unavailable").text_xs().flex_shrink_0())
            });
        if !input
            && let Some(ep) = state
                .status
                .endpoint(tributary_sdk::EndpointKind::Output, key)
        {
            let channels = match ep.channels {
                0 => None,
                1 => Some("Mono".into()),
                2 if ep.channel_positions == ["FL", "FR"] => Some("Stereo".into()),
                n => Some(format!("{n} ch")),
            };
            item = item.when_some(channels, |r, label| {
                r.child(subdued(label).text_xs().flex_shrink_0())
                    .when(!active, |r| r.child(div().w(GLYPH).flex_shrink_0()))
            });
        }
        let choice = if selectable {
            let target = key.to_owned();
            menu::choice("select", item, active, cx, move |v| {
                v.mixer_command(Command::Select {
                    key: target.clone(),
                    input,
                });
            })
        } else {
            item.id("name")
                .px_2()
                .h(CONTROL)
                .when(active, |r| r.child(glyph(icons::CHECK)))
        };
        let reason = mixer
            .input_reason
            .filter(|_| input && active && self.volume_drag().is_none());
        let choice = choice
            .min_w_0()
            .group("device-choice")
            .when(unavailable && self.volume_drag().is_none(), |b| {
                b.text_color(rgb(palette().muted))
                    .tooltip(controls::tooltip(
                        name.to_owned(),
                        Some("Connect this input to select it"),
                    ))
            })
            .when_some(reason, |b, reason| {
                b.tooltip(controls::hint(selection_reason(reason)))
            });
        let device = row().id(SharedString::from(format!("device-{key}")));
        let Some(mic) = mic else {
            return device.child(choice.flex_1());
        };
        // Only the name selects a device. Gain and mute remain independent tab stops.
        let mut device = device.child(choice.w(input_name_width).h(CONTROL).flex_shrink_0());
        if let Some(gain) = mic.gain {
            device = device.child(self.input_slider(mic, name, gain, cx));
        } else {
            let label = if mic.muted.is_some() {
                "Fixed level"
            } else {
                "Read-only"
            };
            device = device.child(subdued(label).text_xs().flex_1().text_right());
        }
        // Use the menu actions' inset so the icons line up with their chevrons.
        let mute = if let Some(muted) = mic.muted {
            let action = if muted { "Unmute" } else { "Mute" };
            self.mute_button(
                Playback::Input(key.to_owned()),
                name,
                muted,
                MuteIcon::Microphone,
                cx,
            )
            .when(self.volume_drag().is_none(), |b| {
                b.tooltip(controls::hint(format!("{action} {name}")))
            })
        } else {
            div()
                .id("no-mute")
                .border_1()
                .border_color(gpui::transparent_black())
                .child(div().w(GLYPH))
        };
        device.child(mute.w_auto().px_2())
    }

    fn device_picker(
        &self,
        input: bool,
        mixer: &MixerState,
        endpoints: &[tributary_sdk::Endpoint],
        compact: bool,
        cx: &Context<Self>,
    ) -> Div
    where
        Self: Volume,
    {
        let hints = self.control_hints();
        let (id, kind, title, icon, selected, choices) = if input {
            (
                "input-device",
                Menu::Input,
                "Input",
                icons::INPUT,
                mixer.selected_input.as_ref(),
                endpoints
                    .iter()
                    .filter(|e| e.kind == tributary_sdk::EndpointKind::Input)
                    .map(|e| (&e.node, &e.name))
                    .collect::<Vec<_>>(),
            )
        } else {
            (
                "output-device",
                Menu::Output,
                "Output",
                icons::OUTPUT,
                mixer.selected_output.as_ref(),
                mixer
                    .outputs
                    .iter()
                    .map(|o| (&o.key, &o.name))
                    .collect::<Vec<_>>(),
            )
        };
        let state = self.playback_state();
        let selected_icon = |key: &str| {
            let icon = if key.starts_with("tributary.") {
                icons::WIRING
            } else {
                icon
            };
            state
                .snapshot
                .as_ref()
                .and_then(|d| d.config.endpoint_preferences.get(key))
                .map_or(icon, |p| {
                    crate::appearance_settings::endpoint_icon(p.icon, icon)
                })
        };
        let source = mixer
            .inputs
            .iter()
            .find(|i| input && selected == Some(&i.key));
        let muted = source.is_some_and(|i| i.muted == Some(true));
        let icon = if muted {
            icons::INPUT_MUTED
        } else {
            selected.map_or(icon, |key| selected_icon(key))
        };
        let choices: Vec<_> = choices
            .into_iter()
            .filter(|(key, _)| Some(*key) == selected || !state.hidden(key))
            .map(|(key, name)| (key, state.endpoint_name(key, name)))
            .collect();
        let capturing = input && !mixer.capture_links.is_empty();
        let interface = selected
            .filter(|key| !key.starts_with("tributary.") && !state.hidden(key))
            .filter(|_| {
                state
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| !s.config.devices.is_empty())
            })
            .and_then(|key| {
                state.status.endpoint(
                    if input {
                        tributary_sdk::EndpointKind::Input
                    } else {
                        tributary_sdk::EndpointKind::Output
                    },
                    key,
                )
            })
            .filter(|ep| ep.channels > 2 || (input && ep.channels == 2));
        let name = choices
            .iter()
            .find(|(key, _)| Some(*key) == selected)
            .map_or(title, |(_, name)| *name);
        let open = self.popup().is_some_and(|popup| popup.menu == kind);
        let background = if open {
            palette().selected
        } else if Self::QUICK {
            palette().panel
        } else {
            palette().background
        };
        self.menu(
            id,
            kind,
            cx,
            |b| {
                b.gap_2()
                    .child(glyph(icon).when(muted, |g| g.text_color(rgb(palette().meter_clip))))
                    .when(!open, |b| b.group("device-choice"))
                    .when(!input || !compact, |b| {
                        b.child(DeviceName::new(name, background))
                    })
                    .when(capturing, |b| b.child(capture::indicator(mixer, compact)))
                    .when(hints && input && compact, |b| {
                        b.tooltip(controls::hint(format!("{title} · {name}")))
                    })
            },
            || {
                // Allow for a mix icon and checkmark without shortening the gain rail.
                // At 360 px the compact panel still leaves room for padding and borders.
                let input_name_width = px(if compact { 122. } else { 170. });
                let devices = choices.into_iter().map(|(key, name)| {
                    self.device_row(
                        mixer,
                        input,
                        (key, name),
                        selected_icon(key),
                        input_name_width,
                        cx,
                    )
                });
                let panel = if input {
                    let width = if Self::QUICK {
                        px(256.)
                    } else {
                        input_name_width + px(222.)
                    };
                    column().gap_1().w(width)
                } else {
                    column()
                        .gap_0()
                        .w(px(256.))
                        .when_some(mixer.output_reason, |panel, reason| {
                            panel.child(menu::title(selection_reason(reason)))
                        })
                };
                panel
                    .when(input && !mixer.can_select_input, |panel| {
                        panel.child(menu::title("Input selection unavailable"))
                    })
                    .children(devices)
                    .when(input && mixer.physical_inputs().count() > 1, |panel| {
                        panel.child(capture::mute_all(self, mixer, cx))
                    })
                    .when(source.is_some() || interface.is_some(), |panel| {
                        panel.child(
                            separator(gpui::Axis::Horizontal).when(!input, |s| s.mx_1().mt_1()),
                        )
                    })
                    .when_some(source, |panel, mic| {
                        panel.child(input_test::panel(self, &mic.key, cx))
                    })
                    .when_some(interface, |panel, ep| {
                        let endpoint = ep.clone();
                        let title = if input {
                            "Route input channels"
                        } else {
                            "Send a mix to outputs"
                        };
                        let route = menu::detail("route-ports", title, cx, move |v, window, cx| {
                            v.close_menu(window);
                            let ep = endpoint.clone();
                            cx.defer(move |cx| windows::route_ports(&ep, cx));
                        });
                        if input {
                            panel.child(route)
                        } else {
                            panel.child(row().p_1().child(route.flex_1()))
                        }
                    })
                    .when(capturing, |panel| {
                        panel.child(capture::details(self, mixer))
                    })
            },
        )
        .max_w(px(270.))
        .when(input && compact, |b| b.flex_shrink_0())
    }
}

impl PlaybackControls for View {
    fn playback_state(&self) -> &crate::service::State {
        &self.state
    }
    fn control_hints(&self) -> bool {
        self.show_workspace_hints()
    }
    fn mixer_command(&mut self, command: Command) -> bool {
        if let Err(error) = self.model.command(command) {
            self.notice(error, None);
            return false;
        }
        self.notice = None;
        true
    }
}
