//! Window-local sidebar geometry and saved desktop layout.
use super::{View, controls, icon_button, palette};
use gpui::{
    Context, CursorStyle, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Window,
    div, prelude::*, px, rgb,
};
use std::fs;

const MIN_WIDTH: f32 = 200.;
const DEFAULT_WIDTH: f32 = 240.;
const MAX_WIDTH: f32 = 400.;
const MIN_WORKSPACE: f32 = 520.;

pub(super) fn compact(window: Pixels) -> bool {
    window < px(820.)
}

fn fit(width: Pixels, window: Pixels) -> Pixels {
    width.round().clamp(
        px(MIN_WIDTH),
        (window - px(MIN_WORKSPACE)).clamp(px(MIN_WIDTH), px(MAX_WIDTH)),
    )
}

struct Resize {
    offset: Pixels,
    original: Pixels,
}

pub(super) struct Sidebar {
    pub(super) collapsed: bool,
    width: Pixels,
    drag: Option<Resize>,
    changes: async_channel::Sender<(f32, bool)>,
}

impl Sidebar {
    pub(super) fn new(cx: &Context<View>) -> Self {
        let dir = gio::glib::user_config_dir().join("tributary");
        let path = dir.join("sidebar.json");
        let state: serde_json::Value = fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let width = state["width"]
            .as_f64()
            .map_or(DEFAULT_WIDTH, |n| n as f32)
            .clamp(MIN_WIDTH, MAX_WIDTH);
        let collapsed = state["collapsed"].as_bool().unwrap_or(false);
        let (changes, receiver) = async_channel::unbounded();
        cx.background_spawn(async move {
            while let Ok((width, collapsed)) = receiver.recv().await {
                let data = serde_json::json!({"width": width, "collapsed": collapsed}).to_string();
                if let Err(error) = fs::create_dir_all(&dir)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| Ok(gio::glib::file_set_contents(&path, data.as_bytes())?))
                {
                    eprintln!("Saving sidebar layout failed: {error}");
                }
            }
        })
        .detach();
        Self {
            width: px(width),
            collapsed,
            drag: None,
            changes,
        }
    }

    pub(super) fn visible_width(&self, window: Pixels) -> Pixels {
        if self.collapsed {
            px(0.)
        } else {
            fit(self.width, window)
        }
    }

    pub(super) fn resizing(&self) -> bool {
        self.drag.is_some()
    }

    fn save(&self) {
        let _ = self.changes.try_send((self.width.into(), self.collapsed));
    }

    pub(super) fn cancel_resize(&mut self) -> bool {
        if let Some(drag) = self.drag.take() {
            self.width = drag.original;
            true
        } else {
            false
        }
    }

    fn move_to(&mut self, pointer: Pixels, window: Pixels) -> bool {
        let Some(drag) = &self.drag else {
            return false;
        };
        let width = fit(pointer - drag.offset, window);
        if width == self.visible_width(window) {
            return false;
        }
        self.width = width;
        true
    }
}

impl View {
    pub(super) fn toggle_sidebar(&mut self, window: &mut Window) {
        self.sidebar.cancel_resize();
        self.cable_drag = None;
        if compact(window.viewport_size().width) {
            self.narrow_editor = !self.narrow_editor;
        } else {
            self.sidebar.collapsed = !self.sidebar.collapsed;
            self.sidebar.save();
        }
        window.focus(&self.focus);
    }

    pub(super) fn sidebar_toggle(
        &self,
        visible: bool,
        narrow: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (icon, label) = if narrow && visible {
            ("sidebar-close.svg", "Show routing editor (Ctrl+B)")
        } else if visible {
            ("sidebar-close.svg", "Hide device sidebar (Ctrl+B)")
        } else if narrow {
            (controls::icons::BACK, "Back to devices (Ctrl+B)")
        } else {
            ("sidebar-open.svg", "Show device sidebar (Ctrl+B)")
        };
        icon_button(
            "sidebar-toggle",
            icon,
            label,
            self.show_workspace_hints(),
            cx,
            |view, window, _| view.toggle_sidebar(window),
        )
        .size(px(32.))
        .bg(rgb(palette().card))
        .border_color(rgb(palette().border))
        .when(!visible, |button| button.shadow_sm())
    }

    pub(super) fn sidebar_divider(&self, width: Pixels, cx: &Context<Self>) -> impl IntoElement {
        let active = self.sidebar.resizing();
        div()
            .id("sidebar-divider")
            .tab_index(0)
            .group("sidebar-divider")
            .absolute()
            .left(width - px(4.))
            .top_0()
            .bottom_0()
            .w(px(8.))
            .flex()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .focus(|style| style.border_l_2().border_color(rgb(palette().accent)))
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .when(active, |line| line.bg(rgb(palette().accent)))
                    .group_hover("sidebar-divider", |line| line.bg(rgb(palette().accent))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    view.sidebar.drag = Some(Resize {
                        original: view.sidebar.width,
                        offset: event.position.x - width,
                    });
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if view.sidebar.resizing() {
                    return;
                }
                let viewport = window.viewport_size().width;
                let width = view.sidebar.visible_width(viewport);
                let next = match event.keystroke.key.as_str() {
                    "left" => width - px(16.),
                    "right" => width + px(16.),
                    "home" => px(MIN_WIDTH),
                    "end" => px(MAX_WIDTH),
                    _ => return,
                };
                view.sidebar.width = fit(next, viewport);
                view.sidebar.save();
                cx.stop_propagation();
                cx.notify();
            }))
            .when(self.show_workspace_hints(), |divider| {
                divider.tooltip(controls::tooltip(
                    "Resize sidebar",
                    Some("Drag the edge or use the arrow keys when focused."),
                ))
            })
    }

    pub(super) fn move_sidebar(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sidebar.resizing() {
            return;
        }
        let changed = if event.pressed_button == Some(MouseButton::Left) {
            self.sidebar
                .move_to(event.position.x, window.viewport_size().width)
        } else {
            self.sidebar.cancel_resize()
        };
        if changed {
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn release_sidebar(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.resizing() {
            self.sidebar
                .move_to(event.position.x, window.viewport_size().width);
            self.sidebar.drag = None;
            self.sidebar.save();
            cx.notify();
            cx.stop_propagation();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_drag_restores_the_preferred_width_even_after_a_window_clamp() {
        let (changes, _) = async_channel::unbounded();
        let mut sidebar = Sidebar {
            width: px(375.),
            collapsed: false,
            drag: Some(Resize {
                offset: px(3.),
                original: px(375.),
            }),
            changes,
        };
        assert_eq!(sidebar.visible_width(px(820.)), px(300.));
        assert!(!sidebar.move_to(px(303.), px(820.)));
        assert!(sidebar.move_to(px(263.), px(820.)));
        assert_eq!(sidebar.visible_width(px(820.)), px(260.));
        assert!(sidebar.cancel_resize());
        assert!(!sidebar.resizing());
        sidebar.collapsed = true;
        assert_eq!(sidebar.visible_width(px(1200.)), px(0.));
        sidebar.collapsed = false;
        assert_eq!(sidebar.visible_width(px(1200.)), px(375.));
    }

    #[test]
    fn width_leaves_room_for_the_editor_and_preserves_the_requested_size() {
        assert_eq!(fit(px(400.), px(820.)), px(300.));
        assert_eq!(fit(px(400.), px(1400.)), px(400.));
        assert_eq!(fit(px(-20.), px(1400.)), px(200.));
        assert!(!compact(px(820.)));
        assert!(compact(px(819.)));
    }
}
