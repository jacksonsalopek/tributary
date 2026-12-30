//! Shared, mutually exclusive popovers for the mixer and expanded EQ.
use super::PlaybackControls;
use super::balance::BalanceControl;
use crate::theme::metrics::CONTROL;
use crate::{View, column, controls, glyph, heading, icons, palette, service::Playback, subdued};
use crate::{ui, volume::Volume};
use gpui::{
    Context, Div, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point,
    SharedString, Stateful, Window, anchored, canvas, deferred, div, point, prelude::*, px, rgb,
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, PartialEq)]
pub(crate) enum Menu {
    Output,
    QuickChannel(Playback),
    Input,
    Presets,
    Processing,
    Analyzer,
    View,
    Gain,
    BandOptions,
    Shape,
    Channel,
    Help,
    Playback(Playback),
}

pub(crate) struct Popup {
    pub(super) menu: Menu,
    band_bounds: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    pub(super) focus: FocusHandle,
    trigger: Option<FocusHandle>,
    position: Option<Point<Pixels>>,
    rendered: Cell<bool>,
    max_height: Pixels,
    pub(super) inspecting: bool,
    pub(super) test: Option<super::input_test::Session>,
}

impl View {
    pub(crate) fn mixer_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .popup
            .as_ref()
            .is_some_and(|p| p.menu == Menu::BandOptions)
            && self.band_number_key(event)
        {
            self.close_menu(window);
            cx.stop_propagation();
            cx.notify();
        } else {
            self.menu_key(event, window, cx);
        }
    }

    pub(crate) fn begin_mixer_layout(&mut self) {
        if self.dialog.is_some() {
            self.popup = None;
        }
        self.reconcile_loudness(self.popup.as_ref().is_some_and(|p| p.menu == Menu::Gain));
        self.reconcile_input_test();
        self.begin_popovers();
    }

    pub(crate) fn end_mixer_layout(&mut self) {
        // A stream or device can disappear without a click.
        self.end_popovers();
        if !self.popup.as_ref().is_some_and(|p| p.menu == Menu::View) {
            self.pane.eq_mut().range_drag = None;
        }
        if self.popup.is_none() {
            self.reconcile_loudness(false);
        }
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

// A window owns one popover and its focus chain. Playback and EQ actions
// stay in the caller so a compact picker can use the same keyboard behavior.
pub(crate) trait Menus: Sized + 'static {
    fn popup(&self) -> Option<&Popup>;
    fn begin_popovers(&self) {
        if let Some(popup) = self.popup() {
            popup.rendered.set(false);
        }
    }

    fn end_popovers(&mut self) {
        if self.popup().is_some_and(|p| !p.rendered.get()) {
            *self.popup_mut() = None;
        }
    }
    fn popup_mut(&mut self) -> &mut Option<Popup>;
    fn menu_focus(&self) -> &FocusHandle;
    fn cancel_menu_drag(&mut self) -> bool;
    fn close_menu(&mut self, window: &mut Window) {
        if let Some(popup) = self.popup_mut().take() {
            window.focus(popup.trigger.as_ref().unwrap_or(self.menu_focus()));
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
        *self.popup_mut() = Some(Popup {
            menu,
            position,
            trigger: window.focused(cx),
            focus: focus.clone(),
            rendered: Cell::new(true),
            band_bounds: Rc::default(),
            inspecting: false,
            test: None,
            max_height: (window.viewport_size().height - px(24.)).min(px(342.)),
        });
        window.focus(&focus);
        cx.notify();
    }

    fn menu_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup().is_none() {
            return;
        }
        match e.keystroke.key.as_str() {
            "left" | "right" | "home" | "end"
                if self.popup().is_some_and(|p| p.menu == Menu::Input) =>
            {
                return;
            }
            "escape" if self.cancel_menu_drag() => {}
            "escape" => self.close_menu(window),
            "tab" | "up" | "down" | "left" | "right" => {
                let popup = self.popup().unwrap();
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
                        window.focus(self.menu_focus());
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

    fn menu(
        &self,
        id: &'static str,
        menu: Menu,
        cx: &Context<Self>,
        trigger: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
        content: impl FnOnce() -> Div,
    ) -> Div {
        let open = self.popup().filter(|p| p.menu == menu);
        let chevron = !matches!(
            menu,
            Menu::Help | Menu::Processing | Menu::BandOptions | Menu::QuickChannel(_)
        );
        let action = controls::action(id, cx, move |v, w, cx| {
            if v.popup().is_some_and(|p| p.menu == menu) {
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
        .h(CONTROL)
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
}

impl Menus for View {
    fn popup(&self) -> Option<&Popup> {
        self.popup.as_ref()
    }
    fn popup_mut(&mut self) -> &mut Option<Popup> {
        &mut self.popup
    }
    fn menu_focus(&self) -> &FocusHandle {
        &self.focus
    }
    fn cancel_menu_drag(&mut self) -> bool {
        self.cancel_balance() || self.cancel_volume() || self.cancel_range_drag()
    }
}

impl Popup {
    pub(crate) fn contains_band_control(&self, position: Point<Pixels>) -> bool {
        self.band_bounds
            .get()
            .is_some_and(|b| b.contains(&position))
    }

    fn attach<V: Menus>(
        &self,
        id: &'static str,
        wrapper: Div,
        content: Div,
        cx: &Context<V>,
    ) -> Div {
        self.rendered.set(true);
        let right = matches!(self.menu, Menu::Gain | Menu::Help);
        let context = matches!(self.menu, Menu::Playback(_));
        // Let a click on the trigger toggle on mouse-up. Clicking a different
        // trigger should dismiss this one and open the next in the same click.
        let anchor = Rc::new(Cell::new(None));
        let measured = anchor.clone();
        let panel = ui::panel(palette().card)
            .id(SharedString::from(format!("mixer-menu-{id}")))
            .track_focus(&self.focus)
            .occlude()
            .max_h(self.max_height)
            .overflow_y_scroll()
            .shadow_lg()
            .text_color(rgb(palette().text))
            .text_sm()
            .p_1()
            .on_mouse_down_out(cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                if !anchor
                    .get()
                    .is_some_and(|b: gpui::Bounds<_>| b.contains(&e.position))
                {
                    *v.popup_mut() = None;
                    cx.notify();
                }
            }))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            // A band menu can extend beyond the graph, especially in stacked mode.
            .when(
                matches!(self.menu, Menu::Shape | Menu::Channel | Menu::BandOptions),
                |panel| {
                    let bounds = self.band_bounds.clone();
                    panel.child(div().absolute().inset_0().child(
                        canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {}).size_full(),
                    ))
                },
            )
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
                .offset(point(px(0.), CONTROL + px(8.)))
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

// Keep units in the label and pass just the number to the editor.
pub(crate) fn value(
    id: &'static str,
    label: String,
    title: &'static str,
    value: String,
    hint: Option<&'static str>,
    cx: &Context<View>,
    apply: impl Fn(&mut View, String) -> bool + Clone + 'static,
) -> Stateful<Div> {
    controls::action(id, cx, move |v, w, cx| {
        v.text_dialog(title, &value, apply.clone(), w, cx);
    })
    .tooltip(controls::tooltip(title, hint))
    .flex()
    .items_center()
    .justify_center()
    .h(CONTROL)
    .px_2()
    .rounded_md()
    .bg(rgb(palette().control))
    .hover(|s| s.bg(rgb(palette().hover)))
    .child(label)
}

pub(crate) fn detail<V: Menus>(
    id: &'static str,
    label: &'static str,
    cx: &Context<V>,
    open: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Stateful<Div> {
    action_row(id, label, cx, open).child(glyph(icons::CHEVRON_RIGHT))
}

pub(super) fn action_row<V: Menus>(
    id: &'static str,
    label: &'static str,
    cx: &Context<V>,
    apply: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Stateful<Div> {
    controls::action(id, cx, apply)
        .flex()
        .items_center()
        .justify_between()
        .h(CONTROL)
        .px_2()
        .rounded_md()
        .hover(|s| s.bg(rgb(palette().hover)))
        .child(label)
}

pub(crate) fn choice<V: Menus>(
    id: impl Into<gpui::ElementId>,
    label: impl IntoElement,
    selected: bool,
    cx: &Context<V>,
    apply: impl Fn(&mut V) + 'static,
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
    label: impl IntoElement,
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
        .child(label)
}

pub(crate) fn segments() -> Div {
    ui::action_group(ui::Group::Toolbar)
}

pub(crate) fn divider() -> Div {
    ui::separator(gpui::Axis::Vertical).h(px(16.))
}
