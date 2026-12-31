use super::{palette, row, subdued};
use crate::theme::metrics::{CONTROL, CONTROL_RADIUS, GLYPH};
use gpui::{
    App, Context, Div, ElementId, SharedString, Stateful, Window, div, prelude::*, px, rgb,
};
use std::{
    borrow::Cow,
    sync::{Arc, LazyLock},
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(rust_embed::RustEmbed)]
#[folder = "icons/"]
pub struct Icons;

impl gpui::AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(Self::get(path).map(|asset| asset.data))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Self::iter()
            .filter(|name| name.starts_with(path))
            .map(|name| SharedString::from(name.into_owned()))
            .collect())
    }
}

pub mod icons {
    pub const UNDO: &str = "undo.svg";
    pub const REDO: &str = "redo.svg";
    pub const CHEVRON_DOWN: &str = "chevron-down.svg";
    pub const MORE: &str = "more.svg";
    pub const CHEVRON_LEFT: &str = "chevron-left.svg";
    pub const CHEVRON_RIGHT: &str = "chevron-right.svg";
    pub const CHECK: &str = "check.svg";
    pub const POWER: &str = "power.svg";
    pub const HEADPHONES: &str = "headphones.svg";
    pub const EXPAND: &str = "expand.svg";
    pub const DUPLICATE: &str = "duplicate.svg";
    pub const ANALYZER: &str = "analyzer.svg";
    pub const EQ_DYNAMIC: &str = "eq-dynamic.svg";
    pub const EQ_BELL: &str = "eq-bell.svg";
    pub const EQ_LOW_SHELF: &str = "eq-low-shelf.svg";
    pub const EQ_HIGH_SHELF: &str = "eq-high-shelf.svg";
    pub const EQ_LOW_CUT: &str = "eq-low-cut.svg";
    pub const EQ_HIGH_CUT: &str = "eq-high-cut.svg";
    pub const EQ_NOTCH: &str = "eq-notch.svg";
    pub const EQ_BAND_PASS: &str = "eq-band-pass.svg";
    pub const EQ_ALL_PASS: &str = "eq-all-pass.svg";
    pub const EQ_TILT_SHELF: &str = "eq-tilt-shelf.svg";
    pub const CHANNEL_STEREO: &str = "channel-stereo.svg";
    pub const CHANNEL_LEFT: &str = "channel-left.svg";
    pub const CHANNEL_RIGHT: &str = "channel-right.svg";
    pub const CHANNEL_MID: &str = "channel-mid.svg";
    pub const CHANNEL_SIDE: &str = "channel-side.svg";
    pub const PHASE: &str = "phase.svg";
    pub const LATENCY_NONE: &str = "latency-none.svg";
    pub const LATENCY_LOW: &str = "latency-low.svg";
    pub const LATENCY_MEDIUM: &str = "latency-medium.svg";
    pub const LATENCY_HIGH: &str = "latency-high.svg";
    pub const ZOOM_IN: &str = "zoom-in.svg";
    pub const ZOOM_OUT: &str = "zoom-out.svg";
    pub const LINK: &str = "link.svg";
    pub const RESET: &str = "reset.svg";
    pub const HELP: &str = "help.svg";
    pub const APP: &str = "app.svg";
    pub const INPUT_MUTED: &str = "input-muted.svg";
    pub const INPUT: &str = "input.svg";
    pub const OUTPUT: &str = "output.svg";
    pub const OUTPUT_OFF: &str = "output-off.svg";
    pub const UNPLUGGED: &str = "unplugged.svg";
    pub const PASS_THRU: &str = "pass-thru.svg";
    pub const ADD: &str = "add.svg";
    pub const BACK: &str = "back.svg";
    pub const CLOSE: &str = "close.svg";
    pub const EDIT: &str = "edit.svg";
    pub const KEYBOARD: &str = "keyboard.svg";
    pub const MUTED: &str = "muted.svg";
    pub const SETTINGS: &str = "settings.svg";
    pub const SPEAKER: &str = "speaker.svg";
    pub const TRASH: &str = "trash.svg";
    pub const WIRING: &str = "wiring.svg";
    pub const QUICK_MIXER: &str = "quick-mixer.svg";
}

struct Tip {
    title: SharedString,
    detail: Option<&'static str>,
}

// Keep a device-provided name compact enough for a hover hint, including names
// that contain explicit line breaks or use several code points per character.
fn tooltip_title(title: &str) -> String {
    let mut graphemes = title.graphemes(true);
    let mut title: String = graphemes.by_ref().take(128).collect();
    if graphemes.next().is_some() {
        title.push('…');
    }
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl gpui::Render for Tip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let style = window.text_style();
        let font_size = window.rem_size() * 0.75;
        let padding = px(8.);
        let frame = (padding + px(1.)) * 2.;
        let max_width = px(300.).min(window.viewport_size().width - px(2.));
        let text_width = |text: &str| {
            window
                .text_system()
                .layout_line(text, font_size, &[style.to_run(text.len())], None)
                .width
                .ceil()
        };
        let width = text_width(&self.title)
            .max(self.detail.map(text_width).unwrap_or_default())
            .min((max_width - frame).max(px(1.)));

        // GPUI positions tooltips using min-content layout. Giving the text a
        // definite width lets it include every wrapped line in the measured height.
        let label = |text: SharedString| div().w(width).min_w_0().whitespace_normal().child(text);
        div()
            .flex()
            .flex_col()
            .w(width + frame)
            .px(padding)
            .py_1()
            .bg(rgb(palette().card))
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(rgb(palette().border))
            .text_color(rgb(palette().text))
            .text_size(font_size)
            .overflow_hidden()
            .child(label(self.title.clone()))
            .when_some(self.detail, |tip, detail| {
                tip.child(label(detail.into()).text_color(rgb(palette().muted)))
            })
    }
}

pub fn hint(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    tooltip(text, None)
}

pub fn tooltip(
    title: impl Into<SharedString>,
    detail: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let title = title.into();
    move |_, cx| {
        cx.new(|_| Tip {
            title: tooltip_title(&title).into(),
            detail,
        })
        .into()
    }
}

pub fn action<V: 'static>(
    id: impl Into<ElementId>,
    cx: &Context<V>,
    callback: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus(|style| style.border_color(rgb(palette().accent)))
        .on_click(cx.listener(move |view, _, window, cx| {
            callback(view, window, cx);
            cx.notify();
        }))
}

pub fn glyph(path: &'static str) -> gpui::Svg {
    gpui::svg()
        .path(path)
        .text_color(rgb(palette().muted))
        .size(GLYPH)
        .flex_shrink_0()
}

pub fn tributary_icon() -> gpui::Img {
    static ICON: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("../../../packaging/icons/hicolor/72x72/apps/audio.fluid.Tributary.png")
                .to_vec(),
        ))
    });

    // Center the visible case within the header despite the extra space above it.
    gpui::img(ICON.clone())
        .w(px(47.))
        .h(px(36.))
        .mt(-px(6.))
        .flex_shrink_0()
}

pub fn icon_button<V: 'static>(
    id: impl Into<ElementId>,
    icon: &'static str,
    description: impl Into<SharedString>,
    show_hint: bool,
    cx: &Context<V>,
    callback: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Stateful<Div> {
    action(id, cx, callback)
        .group("icon-button")
        .size(CONTROL)
        .flex_shrink_0()
        .rounded(CONTROL_RADIUS)
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(palette().muted))
        .hover(|style| {
            style
                .bg(rgb(palette().hover))
                .text_color(rgb(palette().text))
        })
        .child(
            glyph(icon).group_hover("icon-button", |style| style.text_color(rgb(palette().text))),
        )
        .when(show_hint && !cx.has_active_drag(), |control| {
            control.tooltip(hint(description))
        })
}

pub fn switch<V: 'static>(
    id: impl Into<ElementId>,
    enabled: bool,
    description: impl Into<SharedString>,
    show_hint: bool,
    cx: &Context<V>,
    callback: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Stateful<Div> {
    switch_with_palette(id, enabled, description, show_hint, palette(), cx, callback)
}

pub fn switch_with_palette<V: 'static>(
    id: impl Into<ElementId>,
    enabled: bool,
    description: impl Into<SharedString>,
    show_hint: bool,
    colors: super::theme::Palette,
    cx: &Context<V>,
    callback: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Stateful<Div> {
    let track = div()
        .flex()
        .items_center()
        .w(px(31.))
        .h(px(18.))
        .px(px(2.))
        .rounded_full()
        .border_1()
        .border_color(rgb(if enabled { colors.accent } else { colors.muted }))
        .bg(rgb(if enabled {
            colors.accent
        } else {
            colors.control
        }))
        .group_hover("switch", move |style| {
            if enabled {
                style
                    .bg(rgb(colors.accent_hover))
                    .border_color(rgb(colors.accent_hover))
            } else {
                style.border_color(rgb(colors.text))
            }
        })
        .when(enabled, |track| track.justify_end())
        .child(div().size(px(12.)).rounded_full().bg(rgb(if enabled {
            colors.on_accent
        } else {
            colors.muted
        })));
    action(id, cx, callback)
        .group("switch")
        .focus(move |style| style.border_color(rgb(colors.accent)))
        .w(px(36.))
        .h(CONTROL)
        .flex_shrink_0()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .child(track)
        .when(show_hint && !cx.has_active_drag(), |control| {
            control.tooltip(hint(description))
        })
}

pub fn button<V: 'static>(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    cx: &Context<V>,
    callback: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    action(id, cx, callback)
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(palette().border))
        .bg(rgb(palette().control))
        .hover(|style| style.bg(rgb(palette().hover)))
        .child(label.into())
}

pub fn primary(button: gpui::Stateful<gpui::Div>) -> gpui::Div {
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

pub fn connection_status(
    state: &crate::service::State,
    concise: bool,
    show_hint: bool,
) -> Stateful<Div> {
    let (status, short, color) = if state.reconnecting {
        (
            "Reconnecting to the audio service…",
            "Reconnecting",
            0xe6a126,
        )
    } else if state.snapshot.is_none() {
        ("Waiting for service", "Waiting", 0x929baa)
    } else if state.status.error.is_some() {
        (
            "Audio needs attention · see Diagnostics",
            "Audio error",
            0xef5350,
        )
    } else if state.applying() {
        ("Applying audio changes…", "Applying…", 0xe6a126)
    } else if state.status.connected {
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
        .when(show_hint, |row| row.tooltip(hint(status.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_titles_collapse_whitespace_and_shorten_on_grapheme_boundaries() {
        assert_eq!(tooltip_title("Studio\r\n Monitor"), "Studio Monitor");
        let cluster = "e\u{301}";
        assert_eq!(tooltip_title(&cluster.repeat(128)), cluster.repeat(128));
        assert_eq!(
            tooltip_title(&cluster.repeat(129)),
            format!("{}…", cluster.repeat(128))
        );
    }
}
