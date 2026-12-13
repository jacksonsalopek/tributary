use super::{View, palette};
use gpui::{
    App, Context, Div, ElementId, SharedString, Stateful, Window, div, prelude::*, px, rgb,
};
use std::borrow::Cow;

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
    pub const APP: &str = "app.svg";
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
}

struct Tip {
    title: SharedString,
    detail: Option<&'static str>,
}

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .max_w(px(300.))
            .px_2()
            .py_1()
            .bg(rgb(palette().card))
            .rounded_md()
            .border_1()
            .border_color(rgb(palette().border))
            .text_color(rgb(palette().text))
            .text_xs()
            .child(self.title.clone())
            .when_some(self.detail, |tip, detail| {
                tip.child(div().text_color(rgb(palette().muted)).child(detail))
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
            title: title.clone(),
            detail,
        })
        .into()
    }
}

pub fn action(
    id: impl Into<ElementId>,
    cx: &Context<View>,
    callback: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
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
        .size(px(16.))
        .flex_shrink_0()
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: &'static str,
    description: impl Into<SharedString>,
    show_hint: bool,
    cx: &Context<View>,
    callback: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
) -> Stateful<Div> {
    action(id, cx, callback)
        .group("icon-button")
        .size(px(30.))
        .flex_shrink_0()
        .rounded_md()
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

pub fn switch(
    id: impl Into<ElementId>,
    enabled: bool,
    description: impl Into<SharedString>,
    show_hint: bool,
    cx: &Context<View>,
    callback: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
) -> Stateful<Div> {
    switch_with_palette(id, enabled, description, show_hint, palette(), cx, callback)
}

pub fn switch_with_palette(
    id: impl Into<ElementId>,
    enabled: bool,
    description: impl Into<SharedString>,
    show_hint: bool,
    colors: super::theme::Palette,
    cx: &Context<View>,
    callback: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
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
        .h(px(30.))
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
