use super::split::Limits;
use super::*;
use crate::theme::metrics::CONTROL;
use crate::{app_icons::Identity, volume::fader};
use gpui::Axis;
use running::Channel;
use tributary_sdk::{
    mixer::{MixerState, PlaybackApp, PlaybackStream},
    model::Config,
};

// Leave 15 px on either side of the 54 px handle.
pub(super) const STRIP: f32 = 84.;
const SCALE: f32 = 44.;
pub(super) const FOOTER: f32 = 38.;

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
        // Omit the ruler in the single-strip layout to preserve the smallest EQ.
        let minimum = natural.min(px(SCALE + STRIP));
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
        let slots = ((target - px(SCALE)) / px(STRIP)).floor().max(1.);
        let bank = natural.min(px(SCALE + slots * STRIP));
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

fn visible_channels(
    count: usize,
    visible: usize,
    offset: Pixels,
    step: Pixels,
) -> std::ops::Range<usize> {
    // Only the strips intersecting the viewport belong in the tab order.
    let first = (offset / step).min(count.saturating_sub(visible) as f32);
    first.floor() as usize..(first.ceil() as usize + visible).min(count)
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
        let target = Playback::Application(app.key.clone());
        let name = crate::steam::title(&app.name, cx);
        let icon = self.channel_icon(name, icon.mixer_icon(true), &target, app.muted(), cx);
        let strip = strip(self.app_slider(app, Axis::Vertical, cx), icon)
            .when(expanded, |s| s.bg(rgb(palette().card)));
        self.channel_menu(name, target, strip, cx, || {
            self.app_settings(app, expanded, output, mixer, cx)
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
        let strip = strip(self.stream_slider(s, Axis::Vertical, cx), icon).bg(rgb(palette().card));
        self.channel_menu(&media, target, strip, cx, || {
            self.stream_settings(s, mixer, cx)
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
        strip(fader::idle(self.state.volume_preferences(), status), icon)
    }

    pub(super) fn console(
        &mut self,
        mixer: &MixerState,
        config: &Config,
        width: Pixels,
        height: Pixels,
        has_graph: bool,
        cx: &Context<Self>,
    ) -> (Layout, Div) {
        let channels = running::channels(
            mixer,
            &self.state.status.endpoints,
            &self.pane.mix().desktop.read(cx).apps,
            cx.try_global(),
            self.pane.mix().expanded_playback_app.as_deref(),
            None,
        );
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
            self.pane.mix_mut().console_scroll.layout(&[], 1);
            return (
                layout,
                bank.justify_center()
                    .child(subdued("Open an app or start playback to see its fader.").text_xs()),
            );
        }
        // Keep whole channels visible. On the smallest displays the handle
        // itself supplies the scale.
        let compact = layout.beside && layout.width == px(STRIP);
        let scale = !compact && (layout.width >= px(2. * STRIP + SCALE) || layout.beside);
        let span = layout.width - px(if scale { SCALE } else { 0. });
        let overflow = span < px(STRIP * count as f32);
        let step = px(STRIP);
        let visible = (span / step).floor().max(1.) as usize;
        let offset = self
            .pane
            .mix_mut()
            .console_scroll
            .layout(&channels, visible);
        let range = visible_channels(count, visible, offset, step);
        let start = step * range.start as f32 - offset;
        let strips = channels
            .into_iter()
            .enumerate()
            .take(range.end)
            .skip(range.start)
            .map(|(i, channel)| {
                let id = SharedString::from(channel.id());
                let strip = match channel {
                    Channel::App(app, endpoint) => {
                        let icon = Identity::playback(&app.name, endpoint);
                        let output = config.application_outputs.get(&app.key).map(String::as_str);
                        self.app_strip(app, icon, output, mixer, cx)
                    }
                    Channel::Stream(index, s) => self.stream_strip(s, index, mixer, cx),
                    Channel::ReadOnly(e) => self.idle_strip(
                        crate::steam::title(&e.name, cx),
                        Identity::playback(&e.name, Some(e)),
                        "Read-only",
                    ),
                    Channel::Idle { id, name } => {
                        let mut icon = Identity::playback(name, None);
                        icon.set_hints(Some(id.to_owned()), None);
                        self.idle_strip(crate::steam::title(name, cx), icon, "Idle")
                    }
                };
                strip
                    .id(id)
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
                .child(fader::scale(layout.beside, config.playback_volume))
        };
        let bank = bank
            .when(overflow, |r| r.justify_center())
            .when(scale && !layout.beside, |r| r.child(ruler()))
            .child(
                row()
                    .id("console")
                    .gap_0()
                    .w(step * visible as f32)
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(
                        row()
                            .relative()
                            .left(start)
                            .gap_0()
                            .h_full()
                            .flex_shrink_0()
                            .children(strips),
                    ),
            )
            .when(scale && layout.beside, |r| r.child(ruler()));
        let bank = if overflow {
            let bar = self.channel_scrollbar(layout.width, cx);
            let bank = bank.h(layout.height - px(scroll::BAR));
            let group = column()
                .id("channel-bank")
                .gap_0()
                .flex_shrink_0()
                .w(layout.width)
                .h(layout.height)
                .bg(rgb(palette().panel))
                .on_scroll_wheel(cx.listener(Self::scroll_channels));
            let group = if compact {
                group.child(bar).child(bank)
            } else {
                group.child(bank).child(bar)
            };
            div().flex_shrink_0().child(group)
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
        assert_eq!(visible_channels(500, 4, px(0.), px(84.)), 0..4);
        assert_eq!(visible_channels(500, 4, px(841.), px(84.)), 10..15);
        assert_eq!(visible_channels(8, 4, px(841.), px(84.)), 4..8);
        assert_eq!(visible_channels(1, 1, px(0.), px(84.)), 0..1);
    }

    #[test]
    fn inline_mode_preserves_the_eq_and_a_scrollable_bank_at_every_size() {
        for width in [360., 480., 540., 620., 820., 1200., 1920.] {
            let l = Layout::new(px(width), px(690.), 128, true);
            assert!(l.beside && l.graph_width >= px(334.));
            assert!(l.width == px(STRIP) || l.width >= px(SCALE + STRIP));
            assert_eq!(l.scroll_row, l.graph_width + l.width > px(width - 26.));
        }
    }

    #[test]
    fn inline_layout_reserves_whole_strips() {
        let narrow = Layout::new(px(480.), px(690.), 12, true);
        assert_eq!(narrow.width, px(84.));
        assert!(!narrow.scroll_row);

        let regular = Layout::new(px(740.), px(690.), 12, true);
        let channels = regular.width - px(SCALE);
        assert_eq!(channels, narrow.width * 3.);
        assert!(!regular.scroll_row);

        let desktop = Layout::new(px(820.), px(690.), 12, true);
        assert_eq!(desktop.width - px(SCALE), narrow.width * 3.);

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
