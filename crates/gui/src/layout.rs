//! Desktop splitters share one hit target, focus treatment and save path.
use super::{View, palette};
use gpui::{Axis, Context, CursorStyle, Div, Pixels, Stateful, div, prelude::*, px, rgb};
use serde::{Serialize, de::DeserializeOwned};
use std::fs;

pub(super) fn preferences<T>(file: &str, cx: &Context<View>) -> (T, async_channel::Sender<T>)
where
    T: Default + Serialize + DeserializeOwned + Send + 'static,
{
    let dir = gio::glib::user_config_dir().join("tributary");
    let path = dir.join(file);
    let state = fs::read(&path)
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default();
    let (changes, receiver) = async_channel::unbounded::<T>();
    cx.background_spawn(async move {
        while let Ok(value) = receiver.recv().await {
            let save = || -> anyhow::Result<()> {
                fs::create_dir_all(&dir)?;
                gio::glib::file_set_contents(&path, &serde_json::to_vec(&value)?)?;
                Ok(())
            };
            if let Err(error) = save() {
                eprintln!("Saving {} failed: {error}", path.display());
            }
        }
    })
    .detach();
    (state, changes)
}

pub(super) fn cursor(axis: Axis) -> CursorStyle {
    match axis {
        Axis::Horizontal => CursorStyle::ResizeLeftRight,
        Axis::Vertical => CursorStyle::ResizeUpDown,
    }
}

/// The draggable area straddles the one-pixel seam without using layout space.
pub(super) fn divider(
    id: &'static str,
    axis: Axis,
    position: Pixels,
    active: bool,
) -> Stateful<Div> {
    let across = axis == Axis::Horizontal;
    div()
        .id(id)
        .tab_index(0)
        .group(id)
        .absolute()
        .flex()
        .justify_center()
        .cursor(cursor(axis))
        .when(across, |d| {
            d.left(position - px(4.)).top_0().bottom_0().w(px(8.))
        })
        .when(!across, |d| {
            d.flex_col()
                .top(position - px(4.))
                .left_0()
                .right_0()
                .h(px(8.))
        })
        .focus(|s| s.bg(gpui::Hsla::from(rgb(palette().accent)).opacity(0.22)))
        .child(
            div()
                .when(across, |line| line.w(px(2.)).h_full().border_l_1())
                .when(!across, |line| line.h(px(2.)).w_full().border_t_1())
                .border_color(rgb(palette().border))
                .when(active, |line| {
                    line.bg(rgb(palette().accent))
                        .border_color(rgb(palette().accent))
                })
                .group_hover(id, |line| {
                    line.bg(rgb(palette().accent))
                        .border_color(rgb(palette().accent))
                }),
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Patchbay {
    Full,
    Compact,
    Sources,
    Monitors,
}

impl Patchbay {
    pub(super) fn for_width(width: Pixels, monitors: bool) -> Self {
        if width >= px(840.) {
            Self::Full
        } else if width >= px(700.) {
            Self::Compact
        } else if monitors {
            Self::Monitors
        } else {
            Self::Sources
        }
    }

    pub(super) fn two_columns(self) -> bool {
        matches!(self, Self::Sources | Self::Monitors)
    }

    pub(super) fn shows_sources(self) -> bool {
        self != Self::Monitors
    }

    pub(super) fn shows_monitors(self) -> bool {
        self != Self::Sources
    }

    pub(super) fn compact(self) -> bool {
        self != Self::Full
    }
}

// Cards have variable heights. Measure the real GPUI layout once, then
// preserve the exact space of distant cards without constructing their
// controls, text, cable hitboxes or meters on every drag.
#[derive(Default)]
pub(super) struct RouteColumn {
    measured: std::rc::Rc<std::cell::RefCell<Measurement>>,
    scroll: gpui::ScrollHandle,
}

#[derive(Default)]
struct Measurement {
    width: Pixels,
    offset: Pixels,
    shapes: Vec<(usize, bool, bool)>,
    bounds: Vec<gpui::Bounds<Pixels>>,
}

fn nearby(bounds: &gpui::Bounds<Pixels>, delta: Pixels, height: Pixels) -> bool {
    // Overscan half a window on either side of the visible portion.
    bounds.bottom() + delta >= -height * 0.5 && bounds.top() + delta <= height * 1.5
}

impl RouteColumn {
    pub(super) fn populate<E: IntoElement>(
        &self,
        id: &'static str,
        routes: impl ExactSizeIterator<Item = super::Route>,
        workspace_scroll: Option<&gpui::ScrollHandle>,
        window: &gpui::Window,
        card: impl Fn(super::Route) -> E,
    ) -> Stateful<Div> {
        // In compact layouts scroll just the route list. Its output jacks
        // and both section headers stay within reach even on a long list.
        let scroll = workspace_scroll.unwrap_or(&self.scroll);
        // GPUI stores child bounds in the scroll handle instead of passing
        // them to on_children_prepainted. Measure inside the scroll viewport.
        let list = div().id(id).when(workspace_scroll.is_none(), |viewport| {
            viewport.min_h_0().overflow_y_scroll().track_scroll(scroll)
        });
        let panel = super::column().gap(px(10.));
        if routes.len() < 12 {
            return list.child(panel.children(routes.map(card)));
        }
        let previous = self.measured.borrow();
        let width = scroll.bounds().size.width;
        let height = window.viewport_size().height;
        let delta = scroll.offset().y - previous.offset;
        let mut shapes = Vec::with_capacity(routes.len());
        let mut skipped = Vec::new();
        let mut examples = std::collections::HashMap::new();
        let same_width = width == previous.width;
        let panel = panel.children(routes.enumerate().map(|(slot, route)| {
            let channels = if route.monitor.is_some() {
                route.outputs.len()
            } else {
                route.inputs.len()
            };
            let shape = (
                channels.min(8),
                route.waiting_for_input(),
                route.capture_mute.is_some(),
            );
            shapes.push(shape);
            // Measure one example of each shape and enough rows to fill the screen.
            let old = previous.bounds.get(slot);
            let distant = old.map_or_else(
                || px(slot as f32 * 80.) + scroll.offset().y > height * 1.5,
                |bounds| !nearby(bounds, delta, height),
            );
            if distant {
                if same_width
                    && previous.shapes.get(slot) == Some(&shape)
                    && let Some(bounds) = old
                {
                    skipped.push((slot, slot));
                    return div()
                        .h(bounds.size.height)
                        .flex_shrink_0()
                        .into_any_element();
                }
                if let Some(&example) = examples.get(&shape) {
                    skipped.push((slot, example));
                    return div().h(px(80.)).flex_shrink_0().into_any_element();
                }
            }
            examples.insert(shape, slot);
            card(route).into_any_element()
        }));
        let measured = self.measured.clone();
        let scroll = scroll.clone();
        list.child(panel.on_children_prepainted(move |mut bounds, window, _| {
            // Offset clamping or resizing the panels can move a previously
            // hidden row on screen during layout.
            let mut redraw = false;
            for &(slot, example) in &skipped {
                redraw |= slot != example || nearby(&bounds[slot], px(0.), height);
                bounds[slot].size.height = bounds[example].size.height;
            }
            if redraw {
                window.request_animation_frame();
            }
            *measured.borrow_mut() = Measurement {
                width: scroll.bounds().size.width,
                offset: scroll.offset().y,
                shapes: shapes.clone(),
                bounds,
            };
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_keeps_variable_height_cards_near_the_viewport() {
        let card = gpui::Bounds::new(
            gpui::point(px(0.), px(2200.)),
            gpui::size(px(270.), px(360.)),
        );
        assert!(!nearby(&card, px(0.), px(700.)));
        assert!(nearby(&card, px(-1600.), px(700.)));
        assert!(nearby(&card, px(-2500.), px(700.)));
        assert!(!nearby(&card, px(-3000.), px(700.)));
    }
}
