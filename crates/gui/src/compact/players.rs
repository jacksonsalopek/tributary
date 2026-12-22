//! Quick Mixer owns ordering and scroll. The full and compact workspaces
//! share channel menus, overrides and configuration writes.
use super::*;
use crate::mixer::menu;
use std::collections::HashMap;
use tributary_sdk::{
    mixer::{MixerState, PlaybackApp, persistent_app_key},
    model::Config,
};

#[derive(Default)]
pub(super) struct Players {
    order: Vec<String>,
    expanded: Option<String>,
    scroll: gpui::ScrollHandle,
}

impl Players {
    pub(super) fn refresh<'a>(
        &mut self,
        state: &'a State,
        desktop: &'a [running::App],
        games: Option<&crate::steam::Games>,
        dragging: bool,
    ) -> Vec<Option<Channel<'a>>> {
        let Some(mixer) = &state.status.mixer else {
            self.order.clear();
            return Vec::new();
        };
        let pinned = state
            .snapshot
            .as_ref()
            .map(|d| &d.config.pinned_applications);
        let channels = running::channels(
            mixer,
            &state.status.endpoints,
            desktop,
            games,
            self.expanded.as_deref(),
            pinned,
        );
        if dragging {
            // Keep gaps for vanished rows until release. A newly playing app
            // must never replace a control under the pressed pointer.
            let mut current: HashMap<_, _> = channels.into_iter().map(|c| (c.id(), c)).collect();
            return self.order.iter().map(|id| current.remove(id)).collect();
        }
        self.order.clear();
        self.order.extend(channels.iter().map(Channel::id));
        if self
            .expanded
            .as_ref()
            .is_some_and(|key| !mixer.applications.iter().any(|a| &a.key == key))
        {
            self.expanded = None;
        }
        channels.into_iter().map(Some).collect()
    }

    pub(super) fn len(&self) -> usize {
        self.order.len()
    }
}

impl Compact {
    pub(super) fn player_list(
        &self,
        rows: Vec<Option<Channel<'_>>>,
        mixer: &MixerState,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let top = (-self.players.scroll.offset().y / px(38.)).floor() as usize;
        let first = top.min(self.players.len().saturating_sub(6));
        let visible = first.saturating_sub(2)..first + 9;
        column()
            .min_h_0()
            .id("quick-players")
            .overflow_y_scroll()
            .track_scroll(&self.players.scroll)
            .children(rows.into_iter().enumerate().map(|(i, channel)| {
                let slot = div().h(crate::theme::metrics::CONTROL).flex_shrink_0();
                slot.when_some(channel.filter(|_| visible.contains(&i)), |d, channel| {
                    d.child(self.player_row(channel, mixer, cx))
                })
            }))
    }

    fn player_row(
        &self,
        player: Channel<'_>,
        mixer: &MixerState,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = gpui::SharedString::from(player.id());
        let unavailable = |name: &str, status: &'static str| {
            row()
                .id(id.clone())
                .h_full()
                .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                .child(subdued(status).flex_shrink_0().text_xs())
        };
        let (target, name, muted, slider) = match player {
            Channel::Idle { name, .. } => {
                return unavailable(crate::steam::title(name, cx), "Idle");
            }
            Channel::ReadOnly(e) => {
                return unavailable(crate::steam::title(&e.name, cx), "Read-only");
            }
            Channel::App(a, _) => (
                Playback::Application(a.key.clone()),
                crate::steam::title(&a.name, cx).to_owned(),
                a.muted(),
                self.app_slider(a, Axis::Horizontal, cx),
            ),
            Channel::Stream(i, s) => {
                let title = if s.name.is_empty() || s.name == "-" {
                    format!("Stream {}", i + 1)
                } else {
                    s.name.clone()
                };
                (
                    Playback::Stream(s.key.clone()),
                    title,
                    s.muted,
                    self.stream_slider(s, Axis::Horizontal, cx),
                )
            }
        };
        row()
            .id(id)
            .when(matches!(player, Channel::Stream(..)), |r| {
                r.bg(rgb(palette().card)).rounded_md()
            })
            .child(
                div()
                    .w(px(100.))
                    .min_w_0()
                    .truncate()
                    .when(matches!(player, Channel::Stream(..)), |d| d.pl_2())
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
                    Channel::Stream(_, stream) => {
                        self.stream_settings(stream, mixer, cx).w(px(252.))
                    }
                    Channel::App(app, _) => self.quick_app_menu(app, mixer, cx),
                    Channel::Idle { .. } | Channel::ReadOnly(_) => unreachable!(),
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
        if expanded && let Some(i) = self.players.order.iter().position(|id| id == key) {
            self.players.scroll.scroll_to_item(i + 1);
        }
    }
}
