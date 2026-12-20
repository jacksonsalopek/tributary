use super::split::Limits;
use super::*;
use crate::theme::metrics::CONTROL;
use crate::ui::{LabelRow, labeled_row};
use crate::{EndpointKind, app_icons::Identity, volume::fader};
use gpui::Axis;
use std::collections::{HashMap, HashSet};
use tributary_sdk::{
    mixer::{MixerState, PlaybackApp, PlaybackStream},
    model::Config,
};

// Leave 15 px on either side of the 54 px handle.
const STRIP: f32 = 84.;
const SCALE: f32 = 44.;
pub(super) const FOOTER: f32 = 38.;
const ARROW: f32 = 28.;

pub(super) struct Layout {
    pub graph_width: Pixels,
    pub graph_height: Pixels,
    width: Pixels,
    height: Pixels,
    beside: bool,
    scroll_row: bool,
    pub limits: Option<Limits>,
}

impl Layout {
    fn new(width: Pixels, height: Pixels, count: usize, inline: bool) -> Self {
        let inner = width - px(26.);
        let available = height - px(197.);
        let natural = px(SCALE + count as f32 * STRIP);
        // In automatic mode keep the EQ full-width on small windows.
        let beside =
            count > 0 && (inline || (natural <= inner * 0.47 && inner - natural >= px(600.)));
        // Put navigation above the fader and omit the ruler when there
        // isn't space for side buttons. Preserve the smallest EQ layout.
        let minimum = natural.min(px(SCALE + STRIP + 2. * ARROW));
        if beside && inner < px(360.) + minimum {
            let graph_width = (inner - px(STRIP)).max(px(334.));
            let height = available.max(px(240.));
            return Self {
                graph_width,
                graph_height: height,
                width: px(STRIP),
                height,
                beside,
                scroll_row: graph_width + px(STRIP) > inner,
                limits: None,
            };
        }
        let target = (inner * 0.47).max(minimum).min(inner - px(360.));
        let slots = ((target - px(SCALE + 2. * ARROW)) / px(STRIP))
            .floor()
            .max(1.);
        let bank = if natural <= target {
            natural
        } else {
            px(SCALE + 2. * ARROW + slots * STRIP)
        };
        let (graph_width, graph_height, width, height) = if beside {
            let h = available.max(px(240.));
            (inner - bank, h, bank, h)
        } else if count == 0 {
            (inner, (available - px(50.)).max(px(224.)), inner, px(50.))
        } else {
            let graph = (height * 0.38).round().max(px(224.));
            (inner, graph, inner, (available - graph).max(px(192.)))
        };
        Self {
            graph_width,
            graph_height,
            width,
            height,
            beside,
            scroll_row: false,
            limits: if beside {
                Some(Limits {
                    axis: Axis::Horizontal,
                    min: minimum,
                    max: inner - px(360.),
                })
            } else if count > 0 {
                Some(Limits {
                    axis: Axis::Vertical,
                    min: px(160.),
                    max: graph_height + height - px(200.),
                })
            } else {
                None
            },
        }
    }

    fn resize(&mut self, split: &MixerSplit) {
        let Some(limits) = self.limits else { return };
        let (graph, bank) = if self.beside {
            (&mut self.graph_width, &mut self.width)
        } else {
            (&mut self.graph_height, &mut self.height)
        };
        let total = *graph + *bank;
        *bank = split.fit(limits, *bank);
        *graph = total - *bank;
    }

    pub(super) fn divider(&self, view: &View, cx: &Context<View>) -> Option<gpui::Stateful<Div>> {
        let limits = self.limits?;
        let (position, size) = if self.beside {
            (self.graph_width, self.width)
        } else {
            (self.graph_height, self.height)
        };
        Some(view.mixer_divider(limits, position, size, cx))
    }

    pub(super) fn compose(
        self,
        graph: Div,
        channels: Div,
        divider: Option<gpui::Stateful<Div>>,
    ) -> Div {
        let panes = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .when(!self.beside, |d| d.flex_col())
            .child(graph.w(self.graph_width).flex_shrink_0())
            .child(channels)
            .children(divider);
        if self.scroll_row {
            div().w_full().flex_shrink_0().child(
                div()
                    .id("inline-mixer-row")
                    .w_full()
                    .overflow_x_scroll()
                    .child(panes.w(self.graph_width + self.width)),
            )
        } else {
            panes
        }
    }
}

fn strip(fader: Div, icon: impl IntoElement) -> Div {
    column()
        .h_full()
        .pt_2()
        .gap_0()
        .flex_shrink_0()
        .child(fader)
        .child(
            row()
                .h(px(FOOTER))
                // Lift the centered button 3 px without moving the rail or menu anchor.
                .pb(px(6.))
                .justify_center()
                .flex_shrink_0()
                .child(icon),
        )
}

enum Channel<'a> {
    App(&'a PlaybackApp),
    Stream(usize, &'a PlaybackStream),
    ReadOnly(&'a tributary_sdk::Endpoint),
    Idle(&'a running::App),
}

fn visible_channels(
    count: usize,
    visible: usize,
    offset: Pixels,
    step: Pixels,
) -> std::ops::Range<usize> {
    // Keep neighbors ready for wheel motion and expansion. Clamp to the
    // remaining bank when a large group disappears while scrolled right.
    let first = ((-offset / step).floor() as usize).min(count.saturating_sub(visible));
    first.saturating_sub(2)..(first + visible + 3).min(count)
}

impl View {
    fn channel_icon(
        &self,
        name: &str,
        icon: impl IntoElement,
        target: &Playback,
        muted: Option<bool>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let Some(muted) = muted else {
            // A stream may expose gain and routing without writable mute.
            return row()
                .id("channel")
                .size(CONTROL)
                .justify_center()
                .child(icon)
                .when(self.show_workspace_hints(), |b| {
                    b.tooltip(controls::tooltip(
                        name.to_owned(),
                        Some("Right-click for settings"),
                    ))
                });
        };
        self.mute_button(target.clone(), name, muted, MuteIcon::Channel, cx)
            .relative()
            .w(px(36.))
            .child(icon)
            .when(muted, |b| {
                b.child(
                    div()
                        .absolute()
                        .right(-px(3.))
                        .bottom(-px(2.))
                        .rounded_full()
                        .bg(rgb(palette().danger_surface))
                        .p(px(1.))
                        .child(
                            glyph(icons::MUTED)
                                .size(px(14.))
                                .text_color(rgb(palette().meter_clip)),
                        ),
                )
            })
    }

    fn app_strip(
        &self,
        app: &PlaybackApp,
        icon: Identity,
        output: Option<&str>,
        mixer: &MixerState,
        cx: &Context<Self>,
    ) -> Div {
        let expanded = self.pane.mix().expanded_playback_app.as_ref() == Some(&app.key);
        let count = app.streams.len();
        let target = Playback::Application(app.key.clone());
        let icon = self.channel_icon(&app.name, icon.mixer_icon(true), &target, app.muted(), cx);
        let strip = strip(self.app_slider(app, Axis::Vertical, cx), icon)
            .when(expanded, |s| s.bg(rgb(palette().card)));
        self.channel_menu(&app.name, target, strip, cx, || {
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
                            v.pane.mix_mut().expanded_playback_app =
                                (!expanded).then(|| key.clone());
                            if !expanded
                                && let Some(index) =
                                    v.state.status.mixer.as_ref().and_then(|m| {
                                        m.applications.iter().position(|a| a.key == key)
                                    })
                            {
                                v.pane.mix().console_scroll.scroll_to_item(index + 1);
                            }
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
                .when(persistent_app_key(&app.key), |c| {
                    c.child(self.destination_choices(
                        Destination::Application(&app.key),
                        output,
                        &mixer.outputs,
                        cx,
                    ))
                })
        })
    }

    fn stream_strip(
        &self,
        s: &PlaybackStream,
        index: usize,
        mixer: &MixerState,
        cx: &Context<Self>,
    ) -> Div {
        let media = if s.name.is_empty() || s.name == "-" {
            format!("Stream {}", index + 1)
        } else {
            s.name.clone()
        };
        let target = Playback::Stream(s.key.clone());
        let icon = self.channel_icon(&media, glyph(icons::WIRING), &target, s.muted, cx);
        let strip = strip(self.stream_slider(s, cx), icon).bg(rgb(palette().card));
        self.channel_menu(&media, target, strip, cx, || {
            let destinations = s
                .outputs
                .iter()
                .filter_map(|key| {
                    mixer
                        .outputs
                        .iter()
                        .find(|o| &o.key == key)
                        .map(|o| o.name.as_str())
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
                .when(s.can_route, |c| {
                    c.child(self.destination_choices(
                        Destination::Stream(&s.key),
                        s.output_override.as_deref(),
                        &mixer.outputs,
                        cx,
                    ))
                })
        })
    }

    fn idle_strip(&self, name: &str, icon: Identity, status: &'static str) -> Div {
        let icon = row()
            .id("idle-channel")
            .size(CONTROL)
            .justify_center()
            .child(icon.mixer_icon(false))
            .when(self.show_workspace_hints(), |b| {
                b.tooltip(controls::tooltip(name.to_owned(), Some(status)))
            });
        strip(fader::idle(status), icon)
    }

    fn scroll_button(
        &self,
        forward: bool,
        step: Pixels,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let (id, icon, hint) = if forward {
            ("next-apps", icons::CHEVRON_RIGHT, "Next channels")
        } else {
            ("previous-apps", icons::CHEVRON_LEFT, "Previous channels")
        };
        icon_button(
            id,
            icon,
            hint,
            self.show_workspace_hints(),
            cx,
            move |v, _, _| {
                let mut pos = v.pane.mix().console_scroll.offset();
                pos.x = (pos.x + if forward { -step } else { step })
                    .clamp(-v.pane.mix().console_scroll.max_offset().width, px(0.));
                v.pane.mix().console_scroll.set_offset(pos);
            },
        )
        .w(px(ARROW))
        .h_full()
    }

    pub(super) fn console(
        &self,
        mixer: &MixerState,
        config: &Config,
        width: Pixels,
        height: Pixels,
        has_graph: bool,
        cx: &Context<Self>,
    ) -> (Layout, Div) {
        let mut channels = Vec::new();
        let mut represented = HashSet::new();
        let mut playing = running::Playing::default();
        let mut by_name = HashMap::new();
        for app in &mixer.applications {
            represented.insert(app.name.to_lowercase());
            playing.application(app);
            channels.push(Channel::App(app));
            if self.pane.mix().expanded_playback_app.as_ref() == Some(&app.key) {
                channels.extend(
                    app.streams
                        .iter()
                        .enumerate()
                        .map(|(i, s)| Channel::Stream(i, s)),
                );
            }
        }
        for e in self
            .state
            .status
            .endpoints
            .iter()
            .filter(|e| e.kind == EndpointKind::Application)
        {
            by_name.entry(e.name.as_str()).or_insert(e);
            playing.endpoint(e);
            if represented.insert(e.name.to_lowercase()) {
                channels.push(Channel::ReadOnly(e));
            }
        }
        for app in &self.pane.mix().running_apps {
            if !playing.contains(app) {
                channels.push(Channel::Idle(app));
            }
        }
        let count = channels.len();
        let mut layout = Layout::new(width, height, count, config.preferences.inline_faders);
        if has_graph {
            layout.resize(&self.pane.mix().mixer_split);
        } else {
            layout.limits = None;
            layout.beside = false;
            layout.width = width - px(24.);
            layout.height = (height - px(150.)).max(px(200.));
        }
        let bank = row()
            .w(layout.width)
            .h(layout.height)
            .gap_0()
            .flex_shrink_0()
            .bg(rgb(palette().panel));
        if count == 0 {
            return (
                layout,
                bank.justify_center()
                    .child(subdued("Open an app or start playback to see its fader.").text_xs()),
            );
        }
        // Keep whole channels visible. On the smallest displays the handle
        // itself supplies the scale.
        let compact = layout.beside && layout.width == px(STRIP);
        let scale = !compact && (layout.width >= px(2. * (STRIP + ARROW) + SCALE) || layout.beside);
        let span = layout.width - px(if scale { SCALE } else { 0. });
        let overflow = span < px(STRIP * count as f32);
        let side_arrows = overflow && !compact;
        let available = span - px(if side_arrows { ARROW * 2. } else { 0. });
        let step = px(STRIP);
        let visible = (available / step).floor().max(1.);
        let range = visible_channels(
            count,
            visible as usize,
            self.pane.mix().console_scroll.offset().x,
            step,
        );
        let strips = channels.into_iter().enumerate().map(|(i, channel)| {
            // Preserve each child's bounds for scroll_to_item, without building
            // off-screen faders, icons, tooltips, and keyboard handlers.
            if !range.contains(&i) {
                return div().w(step).h_full().flex_shrink_0().into_any_element();
            }
            let strip = match channel {
                Channel::App(app) => {
                    let endpoint = by_name.get(app.name.as_str()).copied();
                    let icon = Identity::playback(&app.name, endpoint);
                    let output = config.application_outputs.get(&app.key).map(String::as_str);
                    self.app_strip(app, icon, output, mixer, cx)
                        .id(SharedString::from(app.key.clone()))
                }
                Channel::Stream(index, s) => self
                    .stream_strip(s, index, mixer, cx)
                    .id(SharedString::from(s.key.clone())),
                Channel::ReadOnly(e) => self
                    .idle_strip(&e.name, Identity::playback(&e.name, Some(e)), "Read-only")
                    .id(SharedString::from(format!("endpoint-{}", e.node))),
                Channel::Idle(app) => {
                    let mut icon = Identity::playback(&app.name, None);
                    icon.set_hints(Some(app.id.clone()), None);
                    self.idle_strip(&app.name, icon, "Idle")
                        .id(SharedString::from(format!("idle-{}", app.id)))
                }
            };
            strip
                .w(step)
                .when(i > 0, |s| {
                    // Keep every channel's center on the same pixel grid.
                    s.relative().child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .w(px(1.))
                            .bg(gpui::Hsla::from(rgb(palette().border)).opacity(0.5)),
                    )
                })
                .into_any_element()
        });
        let ruler = || {
            div()
                .w(px(SCALE))
                .h_full()
                .flex_shrink_0()
                .pt_2()
                .pb(px(FOOTER))
                .child(fader::scale(layout.beside))
        };
        let bank = bank
            .when(side_arrows, |r| {
                r.child(self.scroll_button(false, step, cx).flex_grow())
            })
            .when(scale && !layout.beside, |r| r.child(ruler()))
            .child(
                row()
                    .id("console")
                    .gap_0()
                    .when(side_arrows, |r| r.w(step * visible).flex_shrink_0())
                    .when(!side_arrows, |r| r.flex_1())
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.pane.mix().console_scroll)
                    .map(|mut r| {
                        r.style().restrict_scroll_to_axis = Some(true);
                        r
                    })
                    .when(overflow, |r| {
                        r.on_scroll_wheel(cx.listener(
                            |v, event: &gpui::ScrollWheelEvent, _, cx| {
                                let delta = event.delta.pixel_delta(px(20.));
                                // Native horizontal gestures are handled by GPUI.
                                // A vertical mouse wheel should also page through apps.
                                if delta.x == px(0.) {
                                    let scroll = &v.pane.mix().console_scroll;
                                    let mut pos = scroll.offset();
                                    let amount = if event.delta.precise() {
                                        delta.y
                                    } else {
                                        px(STRIP * f32::from(delta.y).signum())
                                    };
                                    let next =
                                        (pos.x + amount).clamp(-scroll.max_offset().width, px(0.));
                                    if next == pos.x {
                                        return;
                                    }
                                    pos.x = next;
                                    scroll.set_offset(pos);
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            },
                        ))
                    })
                    .children(strips),
            )
            .when(scale && layout.beside, |r| r.child(ruler()))
            .when(side_arrows, |r| {
                r.child(self.scroll_button(true, step, cx).flex_grow())
            });
        let bank = if overflow && compact {
            column()
                .gap_0()
                .flex_shrink_0()
                .w(layout.width)
                .h(layout.height)
                .child(
                    row()
                        .h(px(28.))
                        .flex_shrink_0()
                        .justify_around()
                        .child(self.scroll_button(false, step, cx))
                        .child(self.scroll_button(true, step, cx)),
                )
                .child(bank.h(layout.height - px(28.)))
        } else {
            bank
        };
        (layout, bank)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_banks_build_only_nearby_faders_and_clamp_after_removal() {
        assert_eq!(visible_channels(500, 4, px(0.), px(150.)), 0..7);
        assert_eq!(visible_channels(500, 4, px(-1501.), px(150.)), 8..17);
        assert_eq!(visible_channels(8, 4, px(-1501.), px(150.)), 2..8);
        assert_eq!(visible_channels(1, 1, px(0.), px(150.)), 0..1);
    }

    #[test]
    fn inline_mode_preserves_the_eq_and_a_scrollable_bank_at_every_size() {
        for width in [360., 480., 540., 620., 820., 1200., 1920.] {
            let l = Layout::new(px(width), px(690.), 128, true);
            assert!(l.beside && l.graph_width >= px(334.));
            assert!(l.width == px(STRIP) || l.width >= px(SCALE + STRIP + 2. * ARROW));
            assert_eq!(l.scroll_row, l.graph_width + l.width > px(width - 26.));
        }
    }

    #[test]
    fn inline_layout_reserves_whole_strips() {
        let narrow = Layout::new(px(480.), px(690.), 12, true);
        assert_eq!(narrow.width, px(84.));
        assert!(!narrow.scroll_row);

        let regular = Layout::new(px(740.), px(690.), 12, true);
        let channels = regular.width - px(SCALE + 2. * ARROW);
        assert_eq!(channels, narrow.width * 2.);
        assert!(!regular.scroll_row);

        let desktop = Layout::new(px(820.), px(690.), 12, true);
        assert_eq!(desktop.width - px(SCALE + 2. * ARROW), narrow.width * 3.);

        // Extra room belongs to the EQ when there is only one channel.
        let wide = Layout::new(px(1200.), px(690.), 1, true);
        assert_eq!(wide.width - px(SCALE), narrow.width);
    }

    #[test]
    fn faders_only_share_the_graph_row_when_both_fit() {
        for (width, count, beside) in [
            (740., 1, false),
            (820., 1, true),
            (820., 5, false),
            (1274., 3, true),
            (360., 1, false),
        ] {
            let layout = Layout::new(px(width), px(690.), count, false);
            assert_eq!(layout.beside, beside);
            if beside {
                assert_eq!(layout.graph_height, layout.height);
                assert_eq!(layout.graph_width + layout.width, px(width - 26.));
                assert!(layout.width >= px(SCALE + STRIP * count as f32));
            } else {
                assert_eq!(layout.graph_width, layout.width);
                assert_eq!(layout.graph_height + layout.height, px(493.));
            }
        }
    }

    #[test]
    fn empty_console_leaves_room_for_an_idle_message() {
        let layout = Layout::new(px(820.), px(690.), 0, false);
        assert!(!layout.beside);
        assert!(layout.limits.is_none());
        assert_eq!(layout.width, layout.graph_width);
        assert!(layout.height < px(100.));
    }
}
