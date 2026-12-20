//! Shared channel menu contents. App destinations persist, stream choices expire.
use super::*;
use crate::ui::{LabelRow, labeled_row};
use tributary_sdk::{
    mixer::{MixerState, PlaybackApp, PlaybackOutput, PlaybackStream, persistent_app_key},
    model::Config,
};

pub(crate) enum Destination<'a> {
    Application(&'a str),
    Stream(&'a str),
}

pub(crate) trait ChannelMenu: BalanceControl {
    fn inspecting(&self) -> bool {
        self.popup().is_some_and(|p| p.inspecting)
    }
    fn save_playback(&mut self, edit: impl FnOnce(&mut Config));
    fn expand_app(&mut self, key: &str, expanded: bool);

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
        let title = if app_policy && key == tributary_sdk::mixer::SYSTEM_SOUNDS {
            "System Sounds output"
        } else if app_policy {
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
                            .filter(|o| {
                                current == Some(o.key.as_str())
                                    || !self.playback_state().hidden(&o.key)
                            })
                            .map(|o| {
                                (
                                    Some(o.key.as_str()),
                                    self.playback_state().endpoint_name(&o.key, &o.name),
                                )
                            }),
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
                                    v.save_playback(|cfg| {
                                        if let Some(output) = &value {
                                            cfg.application_outputs
                                                .insert(key.clone(), output.clone());
                                        } else {
                                            cfg.application_outputs.remove(&key);
                                        }
                                    });
                                } else {
                                    v.mixer_command(Command::Route(key.clone(), value.clone()));
                                }
                            },
                        )
                        .tooltip(controls::hint(name.to_owned()))
                    }),
            )
    }

    fn app_settings(
        &self,
        app: &PlaybackApp,
        expanded: bool,
        output: Option<&str>,
        mixer: &MixerState,
        cx: &Context<Self>,
    ) -> Div {
        if self.inspecting() {
            return diagnosis::panel(self.playback_state(), mixer, &app.key, &app.streams, cx);
        }
        let count = app.streams.len();
        let key = app.key.clone();
        let mut balances = app.streams.iter().filter_map(|s| s.balance);
        let balance = balances.next().map(|first| {
            balances
                .all(|v| (v - first).abs() < 0.0001)
                .then_some(first)
        });
        let action = if expanded { "Hide" } else { "Show" };
        let streams = if count == 1 { "stream" } else { "streams" };
        column()
            .gap_0()
            .when(count > 0, |c| {
                c.child(menu::choice(
                    "streams",
                    row()
                        .child(glyph(icons::WIRING))
                        .child(format!("{action} {count} {streams}")),
                    false,
                    cx,
                    move |v| {
                        v.expand_app(&key, !expanded);
                    },
                ))
            })
            .when_some(balance, |c, b| {
                c.child(
                    labeled_row("Balance", LabelRow::Compact).child(self.balance_control(
                        &app.key,
                        b,
                        Playback::Application,
                        cx,
                    )),
                )
            })
            .when(count > 0, |c| c.child(diagnosis::toggle(cx, false)))
            .when(persistent_app_key(&app.key), |c| {
                c.child(self.destination_choices(
                    Destination::Application(&app.key),
                    output,
                    &mixer.outputs,
                    cx,
                ))
            })
    }

    fn stream_settings(&self, s: &PlaybackStream, mixer: &MixerState, cx: &Context<Self>) -> Div {
        if self.inspecting() {
            let key = mixer
                .applications
                .iter()
                .find(|a| a.streams.iter().any(|x| x.key == s.key))
                .map_or("", |a| &a.key);
            return diagnosis::panel(
                self.playback_state(),
                mixer,
                key,
                std::slice::from_ref(s),
                cx,
            );
        }
        let destinations = s
            .outputs
            .iter()
            .filter_map(|key| {
                mixer
                    .outputs
                    .iter()
                    .find(|o| &o.key == key)
                    .map(|o| self.playback_state().endpoint_name(&o.key, &o.name))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut details = format!("{} ch", s.channels);
        if !destinations.is_empty() {
            details.push_str(&format!(" → {destinations}"));
        }
        column()
            .gap_0()
            .child(subdued(details).px_2().pb_1().text_xs())
            .when_some(s.balance, |c, b| {
                c.child(
                    labeled_row("Balance", LabelRow::Compact).child(self.balance_control(
                        &s.key,
                        Some(b),
                        Playback::Stream,
                        cx,
                    )),
                )
            })
            .child(diagnosis::toggle(cx, false))
            .when(s.can_route, |c| {
                c.child(self.destination_choices(
                    Destination::Stream(&s.key),
                    s.output_override.as_deref(),
                    &mixer.outputs,
                    cx,
                ))
            })
    }
}

impl ChannelMenu for View {
    fn save_playback(&mut self, edit: impl FnOnce(&mut Config)) {
        self.commit(edit, None);
    }

    fn expand_app(&mut self, key: &str, expanded: bool) {
        self.pane.mix_mut().expanded_playback_app = expanded.then(|| key.to_owned());
        if expanded
            && let Some(index) = self
                .state
                .status
                .mixer
                .as_ref()
                .and_then(|m| m.applications.iter().position(|a| a.key == key))
        {
            self.pane.mix().console_scroll.scroll_to_item(index + 1);
        }
    }
}
