//! Shared, mutually exclusive popovers for the mixer and expanded EQ.
use crate::{
    View, column, controls, glyph, heading, icons, palette, row, service::Playback, subdued,
};
use gpui::{
    Context, Div, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point,
    SharedString, Stateful, Window, anchored, canvas, deferred, div, point, prelude::*, px, rgb,
};
use std::{cell::Cell, rc::Rc};

const TRIGGER_HEIGHT: f32 = 30.;

#[derive(Clone, PartialEq)]
pub(crate) enum Menu {
    Output,
    Input,
    Presets,
    Analyzer,
    View,
    Gain,
    Bands,
    BandOptions,
    Shape,
    Channel,
    Help,
    Playback(Playback),
}

pub(crate) struct Popup {
    menu: Menu,
    focus: FocusHandle,
    trigger: Option<FocusHandle>,
    position: Option<Point<Pixels>>,
    rendered: Cell<bool>,
}

impl View {
    pub(crate) fn begin_mixer_layout(&mut self) {
        if self.dialog.is_some() {
            self.popup = None;
        }
        if let Some(popup) = &self.popup {
            popup.rendered.set(false);
        }
    }

    pub(crate) fn end_mixer_layout(&mut self) {
        // A stream or device can disappear without a click.
        if self.popup.as_ref().is_some_and(|p| !p.rendered.get()) {
            self.popup = None;
        }
    }

    pub(crate) fn close_menu(&mut self, window: &mut Window) {
        if let Some(popup) = self.popup.take() {
            window.focus(popup.trigger.as_ref().unwrap_or(&self.focus));
        }
    }

    fn open_menu(
        &mut self,
        menu: Menu,
        position: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        self.popup = Some(Popup {
            menu,
            position,
            trigger: window.focused(cx),
            focus: focus.clone(),
            rendered: Cell::new(true),
        });
        window.focus(&focus);
        cx.notify();
    }

    pub(crate) fn menu_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(popup) = &self.popup else { return };
        match e.keystroke.key.as_str() {
            "escape" if self.balance_drag.is_some() => {
                self.cancel_balance();
            }
            "escape" => self.close_menu(window),
            "tab" | "up" | "down" | "left" | "right" => {
                let backwards = matches!(e.keystroke.key.as_str(), "up" | "left")
                    || (e.keystroke.key == "tab" && e.keystroke.modifiers.shift);
                if backwards {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
                // Deferred children are the last tab stops in the mixer.
                if !popup.focus.contains_focused(window, cx) {
                    window.focus(&popup.focus);
                    if backwards {
                        window.focus(&self.focus);
                        window.focus_prev();
                    } else {
                        window.focus_next();
                    }
                    if !popup.focus.contains_focused(window, cx) {
                        window.focus(&popup.focus);
                    }
                }
            }
            // GPUI activates focused actions on key up.
            "enter" | "space" => return,
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn menu(
        &self,
        id: &'static str,
        menu: Menu,
        cx: &Context<Self>,
        trigger: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
        content: impl FnOnce() -> Div,
    ) -> Div {
        let open = self.popup.as_ref().filter(|p| p.menu == menu);
        let chevron = !matches!(menu, Menu::Help | Menu::BandOptions);
        let action = controls::action(id, cx, move |v, w, cx| {
            if v.popup.as_ref().is_some_and(|p| p.menu == menu) {
                v.close_menu(w);
            } else {
                v.open_menu(menu.clone(), None, w, cx);
            }
        })
        .flex()
        .items_center()
        .min_w_0()
        .gap_1()
        .px_2()
        .h(px(TRIGGER_HEIGHT))
        .rounded_md()
        .when(open.is_none(), |b| b.hover(|s| s.bg(rgb(palette().hover))));
        let trigger = trigger(action)
            .when(open.is_some(), |b| {
                b.bg(rgb(palette().selected))
                    .text_color(rgb(palette().accent_text))
            })
            .when(chevron, |b| {
                b.child(glyph(icons::CHEVRON_DOWN).size(px(13.)))
            });
        let wrapper = div().min_w_0().relative().child(trigger);
        let Some(popup) = open else { return wrapper };
        popup.attach(id, wrapper, content(), cx)
    }

    pub(super) fn channel_menu(
        &self,
        name: &str,
        target: Playback,
        strip: Div,
        cx: &Context<Self>,
        content: impl FnOnce() -> Div,
    ) -> Div {
        let menu = Menu::Playback(target);
        let open = self.popup.as_ref().filter(|p| p.menu == menu);
        let pointer_menu = menu.clone();
        let strip = strip
            .relative()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                    if v.volume_drag.is_none() {
                        v.open_menu(pointer_menu.clone(), Some(e.position), w, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_key_down(cx.listener(move |v, e: &KeyDownEvent, w, cx| {
                let key = &e.keystroke;
                if (key.key == "menu" || (key.key == "f10" && key.modifiers.shift))
                    && v.volume_drag.is_none()
                {
                    v.open_menu(menu.clone(), None, w, cx);
                    cx.stop_propagation();
                }
            }));
        let Some(popup) = open else { return strip };
        let panel = column()
            .w(px(260.))
            .gap_1()
            .child(heading(name.to_owned()).truncate().px_2().pt_1())
            .child(content());
        popup.attach("channel", strip, panel, cx)
    }
}

impl Popup {
    fn attach(&self, id: &'static str, wrapper: Div, content: Div, cx: &Context<View>) -> Div {
        self.rendered.set(true);
        let right = matches!(self.menu, Menu::Gain);
        let context = matches!(self.menu, Menu::Playback(_));
        // Let a click on the trigger toggle on mouse-up. Clicking a different
        // trigger should dismiss this one and open the next in the same click.
        let anchor = Rc::new(Cell::new(None));
        let measured = anchor.clone();
        let panel = column()
            .id(SharedString::from(format!("mixer-menu-{id}")))
            .track_focus(&self.focus)
            .occlude()
            .max_h(px(342.))
            .overflow_y_scroll()
            .rounded_lg()
            .shadow_lg()
            .border_1()
            .border_color(rgb(palette().border))
            .bg(rgb(palette().card))
            .text_color(rgb(palette().text))
            .text_sm()
            .p_1()
            .on_mouse_down_out(cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                if !anchor
                    .get()
                    .is_some_and(|b: gpui::Bounds<_>| b.contains(&e.position))
                {
                    v.popup = None;
                    cx.notify();
                }
            }))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(content.flex_shrink_0());
        let placement = if let Some(position) = self.position {
            anchored().position(position)
        } else if context {
            // A keyboard invocation stays attached to the foot of the strip.
            anchored().anchor(gpui::Corner::BottomLeft)
        } else {
            // A flipped GPUI anchor drops its offset. Anchor above the trigger
            // and add the trigger height only when opening downwards.
            anchored()
                .anchor(if right {
                    gpui::Corner::TopRight
                } else {
                    gpui::Corner::TopLeft
                })
                .offset(point(px(0.), px(TRIGGER_HEIGHT + 8.)))
        };
        wrapper
            .when(!context, |wrapper| {
                wrapper.child(
                    div().absolute().inset_0().child(
                        canvas(
                            move |bounds, _, _| measured.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
                )
            })
            .child(
                deferred(
                    div()
                        .absolute()
                        .when(context, |d| d.bottom(px(super::console::FOOTER)))
                        .when(!context, |d| d.top(-px(4.)))
                        .w_0()
                        .when(right, |d| d.right_0())
                        .when(!right, |d| d.left_0())
                        .child(placement.child(panel)),
                )
                .with_priority(2),
            )
    }
}

pub(crate) fn title(label: &'static str) -> Div {
    subdued(label).text_xs().px_2().pt_1().pb_1()
}

pub(crate) fn choice(
    id: impl Into<gpui::ElementId>,
    label: impl IntoElement,
    selected: bool,
    cx: &Context<View>,
    apply: impl Fn(&mut View) + 'static,
) -> Stateful<Div> {
    controls::action(id, cx, move |v, w, _| {
        v.close_menu(w);
        apply(v);
    })
    .flex()
    .items_center()
    .gap_2()
    .px_2()
    .h(px(31.))
    .rounded_md()
    .hover(|s| s.bg(rgb(palette().hover)))
    .when(selected, |r| {
        r.text_color(rgb(palette().accent_text))
            .bg(rgb(palette().selected))
    })
    .child(div().flex_1().min_w_0().truncate().child(label))
    .when(selected, |r| {
        r.child(glyph(icons::CHECK).text_color(rgb(palette().accent_text)))
    })
}

pub(crate) fn segment(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &Context<View>,
    apply: impl Fn(&mut View) + 'static,
) -> Stateful<Div> {
    controls::action(id, cx, move |v, _, _| apply(v))
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.))
        .min_w(px(27.))
        .px_1()
        .text_xs()
        .rounded(px(4.))
        .text_color(rgb(palette().muted))
        .hover(|s| s.bg(rgb(palette().hover)).text_color(rgb(palette().text)))
        .when(active, |b| {
            b.bg(rgb(palette().selected))
                .text_color(rgb(palette().accent_text))
        })
        .child(label.into())
}

pub(crate) fn segments() -> Div {
    row()
        .gap(px(2.))
        .p(px(2.))
        .rounded_md()
        .bg(rgb(palette().background))
}

pub(crate) fn divider() -> Div {
    div()
        .w(px(1.))
        .h(px(16.))
        .flex_shrink_0()
        .bg(rgb(palette().border))
}
