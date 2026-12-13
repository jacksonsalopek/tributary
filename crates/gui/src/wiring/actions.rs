use crate::{View, controls, palette, row, subdued};
use gpui::{Context, MouseButton, prelude::*, px, rgb};

pub(crate) fn selection_actions(cx: &Context<View>) -> impl IntoElement {
    let colors = palette();
    let disconnect = controls::action("disconnect-selected-cable", cx, |view, window, _| {
        view.disconnect_selected_cable();
        window.focus(if view.dialog.is_some() {
            &view.dialog_focus
        } else {
            &view.focus
        });
    })
    .group("disconnect-cable-button")
    .flex()
    .items_center()
    .flex_shrink_0()
    .h(px(30.))
    .gap(px(6.))
    .px_2()
    .rounded_md()
    .bg(rgb(colors.control))
    .text_color(rgb(colors.text))
    .hover(|style| {
        style
            .bg(rgb(colors.danger_surface))
            .text_color(rgb(colors.meter_clip))
    })
    .child(
        controls::glyph(controls::icons::UNPLUGGED)
            .group_hover("disconnect-cable-button", |style| {
                style.text_color(rgb(colors.meter_clip))
            }),
    )
    .child("Disconnect")
    .tooltip(controls::hint("Disconnect cable (Delete or Backspace)"));

    row()
        .occlude()
        .max_w_full()
        .rounded_lg()
        .shadow_md()
        .border_1()
        .border_color(rgb(colors.border))
        .bg(rgb(colors.card))
        .text_sm()
        .pl_3()
        .pr_1()
        .py_1()
        .gap_3()
        .child(subdued("Click a port to move").text_xs())
        .child(disconnect)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}
