use crate::theme::metrics::CONTROL;
use crate::ui::{Edge, bar};
use crate::volume::Volume;
pub(crate) mod balance;
use balance::BalanceControl;
pub(super) use balance::BalanceDrag;
mod console;
mod split;
pub(super) use split::MixerSplit;
pub(super) mod menu;
pub(super) mod running;
use super::{
    View, Workspace, button, column, controls, glyph, heading, icon_button, icons, palette, row,
    service::{Command, Playback},
    subdued, windows,
};
use gpui::{Context, Div, Pixels, SharedString, div, prelude::*, px, rgb};
use menu::{Menu, Menus};
use tributary_sdk::mixer::{PlaybackOutput, persistent_app_key};

enum Destination<'a> {
    Application(&'a str),
    Stream(&'a str),
}

impl View {
    fn destination_choices(
        &self,
        target: Destination<'_>,
        current: Option<&str>,
        outputs: &[PlaybackOutput],
        cx: &Context<Self>,
    ) -> Div {
        let (key, app_policy) = match target {
            Destination::Application(key) => (key, true),
            Destination::Stream(key) => (key, false),
        };
        let clear = if app_policy {
            "No preference"
        } else {
            "Automatic"
        };
        let title = if app_policy {
            "App output"
        } else {
            "Stream output"
        };
        column()
            .gap_0()
            .pt_1()
            .child(menu::title(title))
            .when_some(
                current.filter(|key| !outputs.iter().any(|o| &o.key == key)),
                |c, key| {
                    c.child(
                        subdued(format!("{key} (offline)"))
                            .truncate()
                            .px_2()
                            .text_xs(),
                    )
                },
            )
            .children(
                std::iter::once((None, clear))
                    .chain(
                        outputs
                            .iter()
                            .map(|o| (Some(o.key.as_str()), o.name.as_str())),
                    )
                    .enumerate()
                    .map(|(index, (output, name))| {
                        let key = key.to_owned();
                        let value = output.map(str::to_owned);
                        menu::choice(
                            ("route", index),
                            name.to_owned(),
                            current == output,
                            cx,
                            move |v| {
                                if app_policy {
                                    v.commit(
                                        |cfg| {
                                            if let Some(output) = &value {
                                                cfg.application_outputs
                                                    .insert(key.clone(), output.clone());
                                            } else {
                                                cfg.application_outputs.remove(&key);
                                            }
                                        },
                                        None,
                                    );
                                } else {
                                    v.mixer_command(Command::Route(key.clone(), value.clone()));
                                }
                            },
                        )
                        .tooltip(controls::hint(name.to_owned()))
                    }),
            )
    }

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
        column()
            .border_t_1()
            .border_color(rgb(palette().border))
            .pt_1()
            .gap_1()
            .child(
                row()
                    .justify_between()
                    .child("Sample-peak limiter")
                    .child(toggle),
            )
            .when_some(ceiling, |row, db| {
                let key = output.to_owned();
                row.child(button(
                    "limiter-ceiling",
                    format!("Ceiling {db:.1} dBFS"),
                    cx,
                    move |view, window, cx| {
                        let key = key.clone();
                        view.text_dialog(
                            "Limiter ceiling (−24 to 0 dBFS)",
                            &db.to_string(),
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
                            window,
                            cx,
                        );
                    },
                ))
            })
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
        if let Some((mixer, config)) = self
            .state
            .status
            .mixer
            .as_ref()
            .zip(self.state.snapshot.as_ref().map(|s| &s.config))
        {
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
            if mixer.can_select_input
                && self
                    .state
                    .status
                    .endpoints
                    .iter()
                    .any(|e| e.kind == tributary_sdk::EndpointKind::Input)
            {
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
            let (layout, channels) =
                self.console(mixer, config, width, height, output.is_some(), cx);
            self.pane.mix_mut().mixer_split.reconcile(layout.limits);
            if let Some(output) = output {
                if output.gain.is_some() || output.muted.is_some() || output.balance.is_some() {
                    if let Some(muted) = output.muted {
                        master = master.child(self.mute_button(
                            Playback::Output(output.key.clone()),
                            &output.name,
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
    Channel,
}

pub(crate) trait PlaybackControls: Menus {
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
        let speaker = matches!(presentation, MuteIcon::Speaker);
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
                (!speaker).then_some("Right-click or press Shift+F10 for settings"),
            ))
        })
        .when(speaker, |b| {
            b.child(
                glyph(if muted { icons::MUTED } else { icons::SPEAKER })
                    .when(muted, |g| g.text_color(rgb(palette().meter_clip))),
            )
        })
    }

    fn device_picker(
        &self,
        input: bool,
        mixer: &tributary_sdk::mixer::MixerState,
        endpoints: &[tributary_sdk::Endpoint],
        compact: bool,
        cx: &Context<Self>,
    ) -> Div {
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
        let name = choices
            .iter()
            .find(|(key, _)| Some(*key) == selected)
            .map_or(title, |(_, name)| name.as_str());
        self.menu(
            id,
            kind,
            cx,
            |b| {
                b.gap_2()
                    .child(glyph(icon))
                    .when(!input || !compact, |b| {
                        b.child(
                            div()
                                .min_w_0()
                                .line_clamp(1)
                                .text_ellipsis()
                                .child(name.to_owned()),
                        )
                    })
                    .when(hints, |b| {
                        b.tooltip(controls::hint(format!("{title} · {name}")))
                    })
            },
            || {
                column()
                    .gap_0()
                    .w(px(290.))
                    .child(menu::title(title))
                    .children(choices.into_iter().enumerate().map(|(index, (key, name))| {
                        let active = selected == Some(key);
                        let key = key.clone();
                        menu::choice(("device", index), name.clone(), active, cx, move |v| {
                            v.mixer_command(Command::Select {
                                key: key.clone(),
                                input,
                            });
                        })
                        .tooltip(controls::hint(name.clone()))
                    }))
            },
        )
        .max_w(px(270.))
        .when(input && compact, |b| b.flex_shrink_0())
    }
}

impl PlaybackControls for View {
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
