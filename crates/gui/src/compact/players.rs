//! Quick Mixer owns ordering and scroll. The full and compact workspaces
//! share channel menus, overrides and configuration writes.
use super::*;
use crate::mixer::menu;
use std::collections::HashMap;
use tributary_sdk::{
    mixer::{MixerState, PlaybackApp, PlaybackStream, persistent_app_key},
    model::Config,
};

#[derive(Default)]
pub(super) struct Players {
    order: Vec<Playback>,
    expanded: Option<String>,
    scroll: gpui::ScrollHandle,
}

impl Players {
    pub(super) fn refresh(&mut self, state: &State) {
        self.order.clear();
        let Some(mixer) = &state.status.mixer else {
            return;
        };
        let pinned = |key: &str| {
            state
                .snapshot
                .as_ref()
                .is_some_and(|d| d.config.pinned_applications.contains(key))
        };
        let mut expanded = false;
        for priority in [true, false] {
            for app in mixer
                .applications
                .iter()
                .filter(|a| pinned(&a.key) == priority)
            {
                self.order.push(Playback::Application(app.key.clone()));
                if self.expanded.as_ref() == Some(&app.key) {
                    expanded = true;
                    self.order
                        .extend(app.streams.iter().map(|s| Playback::Stream(s.key.clone())));
                }
            }
        }
        if !expanded {
            self.expanded = None;
        }
    }

    pub(super) fn len(&self) -> usize {
        self.order.len()
    }
}

enum Player<'a> {
    App(&'a PlaybackApp),
    Stream(usize, &'a PlaybackStream),
}

impl Compact {
    pub(super) fn player_list(
        &self,
        mixer: &MixerState,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let apps: HashMap<_, _> = mixer.applications.iter().map(|a| (&a.key, a)).collect();
        let streams: HashMap<_, _> = self
            .players
            .expanded
            .as_ref()
            .and_then(|k| apps.get(k))
            .into_iter()
            .flat_map(|a| a.streams.iter().enumerate())
            .map(|(i, s)| (&s.key, (i, s)))
            .collect();
        let top = (-self.players.scroll.offset().y / px(38.)).floor() as usize;
        let first = top.min(self.players.len().saturating_sub(6));
        let visible = first.saturating_sub(2)..first + 9;
        column()
            .min_h_0()
            .id("quick-players")
            .overflow_y_scroll()
            .track_scroll(&self.players.scroll)
            .children(self.players.order.iter().enumerate().map(|(i, target)| {
                // While dragging, keep empty slots where earlier players have
                // disappeared. Never put a new control under a pressed pointer.
                let player = if visible.contains(&i) {
                    match target {
                        Playback::Application(key) => apps.get(key).map(|a| Player::App(a)),
                        Playback::Stream(key) => {
                            streams.get(key).map(|(i, s)| Player::Stream(*i, s))
                        }
                        Playback::Output(_) | Playback::Input(_) => None,
                    }
                } else {
                    None
                };
                let slot = div().h(crate::theme::metrics::CONTROL).flex_shrink_0();
                slot.when_some(player, |d, player| {
                    d.child(self.player_row(player, target, mixer, cx))
                })
            }))
    }

    fn player_row(
        &self,
        player: Player<'_>,
        target: &Playback,
        mixer: &MixerState,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let (key, name, muted, slider) = match player {
            Player::App(a) => (
                &a.key,
                a.name.clone(),
                a.muted(),
                self.app_slider(a, Axis::Horizontal, cx),
            ),
            Player::Stream(i, s) => {
                let title = if s.name.is_empty() || s.name == "-" {
                    format!("Stream {}", i + 1)
                } else {
                    s.name.clone()
                };
                (
                    &s.key,
                    title,
                    s.muted,
                    self.stream_slider(s, Axis::Horizontal, cx),
                )
            }
        };
        row()
            .id(gpui::SharedString::from(key.clone()))
            .when(matches!(player, Player::Stream(..)), |r| {
                r.bg(rgb(palette().card)).rounded_md()
            })
            .child(
                div()
                    .w(px(100.))
                    .min_w_0()
                    .truncate()
                    .when(matches!(player, Player::Stream(..)), |d| d.pl_2())
                    .child(name.clone()),
            )
            .child(slider)
            .when_some(muted, |r, muted| {
                r.child(self.mute_button(target.clone(), &name, muted, MuteIcon::Speaker, cx))
            })
            .child(self.menu(
                "app-settings",
                Menu::QuickChannel(target.clone()),
                cx,
                |b| {
                    b.child(glyph(icons::MORE)).when(self.control_hints(), |d| {
                        d.tooltip(controls::hint(format!("{name} · Channel settings")))
                    })
                },
                || match player {
                    Player::Stream(_, stream) => {
                        self.stream_settings(stream, mixer, cx).w(px(252.))
                    }
                    Player::App(app) => self.quick_app_menu(app, mixer, cx),
                },
            ))
    }

    fn quick_app_menu(&self, app: &PlaybackApp, mixer: &MixerState, cx: &Context<Self>) -> Div {
        let key = app.key.clone();
        #[cfg(debug_assertions)]
        if self.model.is_none() {
            return ui::labeled_row("Balance", ui::LabelRow::Compact)
                .w(px(210.))
                .child(self.balance_control(
                    &key,
                    app.streams[0].balance,
                    Playback::Application,
                    cx,
                ));
        }
        let cfg = self.state.snapshot.as_ref().map(|d| d.config.as_ref());
        let output = cfg
            .and_then(|c| c.application_outputs.get(&key))
            .map(String::as_str);
        let pinned = cfg.is_some_and(|c| c.pinned_applications.contains(&key));
        let expanded = self.players.expanded.as_ref() == Some(&key);
        column()
            .w(px(252.))
            .gap_0()
            .when(!self.inspecting() && persistent_app_key(&key), |c| {
                c.child(menu::choice(
                    "pin",
                    if pinned {
                        "Unpin from top"
                    } else {
                        "Pin to top"
                    },
                    pinned,
                    cx,
                    move |v| {
                        v.save_playback(|cfg| {
                            if pinned {
                                cfg.pinned_applications.remove(&key);
                            } else {
                                cfg.pinned_applications.insert(key.clone());
                            }
                        });
                    },
                ))
            })
            .child(self.app_settings(app, expanded, output, mixer, cx))
    }
}

impl ChannelMenu for Compact {
    fn save_playback(&mut self, edit: impl FnOnce(&mut Config)) {
        let (Some(model), Some(doc)) = (&self.model, &self.state.snapshot) else {
            self.error = Some("Reconnect to save playback settings.".into());
            return;
        };
        let mut cfg = (*doc.config).clone();
        edit(&mut cfg);
        if let Err(e) = cfg.validate() {
            self.error = Some(e.to_string());
            return;
        }
        match model.replace(self.state.generation, cfg.into()) {
            Ok(state) => {
                self.state = state;
                self.error = None;
            }
            Err(error) => self.error = Some(error.into()),
        }
    }

    fn expand_app(&mut self, key: &str, expanded: bool) {
        self.players.expanded = expanded.then(|| key.to_owned());
        if expanded
            && let Some(i) = self
                .players
                .order
                .iter()
                .position(|t| matches!(t,Playback::Application(k) if k == key))
        {
            self.players.scroll.scroll_to_item(i + 1);
        }
    }
}
