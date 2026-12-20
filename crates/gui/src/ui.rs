//! Layout primitives shared by the workspaces and their popovers.
//! The parent owns spacing and available width. Controls own their hit targets.
use crate::theme::{metrics::*, palette};
use gpui::{Axis, Div, SharedString, div, prelude::*, px, rgb};

pub(crate) fn column() -> Div {
    div().flex().flex_col().gap(GAP).min_w_0()
}

pub(crate) fn row() -> Div {
    div().flex().items_center().gap(GAP).min_w_0()
}

pub(crate) fn heading(label: impl Into<SharedString>) -> Div {
    div().font_weight(HEADING).child(label.into())
}

pub(crate) fn subdued(label: impl Into<SharedString>) -> Div {
    div().text_color(rgb(palette().muted)).child(label.into())
}

pub(crate) fn setting_label(label: impl Into<SharedString>) -> Div {
    div().font_weight(LABEL).child(label.into())
}

pub(crate) enum Edge {
    Top,
    Bottom,
}

pub(crate) fn bar(separator: Edge) -> Div {
    let bar = row()
        .px(INSET)
        .py(GAP)
        .gap(TIGHT)
        .flex_shrink_0()
        .border_color(rgb(palette().border));
    match separator {
        Edge::Top => bar.border_t_1(),
        Edge::Bottom => bar.border_b_1(),
    }
}

// In a menu, truncate the label before displacing the action. A settings row
// can grow vertically to accommodate a description.
pub(crate) enum LabelRow {
    Compact,
    Setting(Option<&'static str>),
}

pub(crate) fn labeled_row(label: impl Into<SharedString>, style: LabelRow) -> Div {
    let base = row().justify_between();
    match style {
        LabelRow::Compact => base.pl(GAP).child(
            subdued(label)
                .flex_1()
                .min_w_0()
                .line_clamp(1)
                .text_ellipsis(),
        ),
        LabelRow::Setting(detail) => base.min_h(px(44.)).gap(INSET).child(
            column()
                .flex_1()
                .gap(TIGHT)
                .child(setting_label(label))
                .when_some(detail, |col, detail| col.child(subdued(detail).text_xs())),
        ),
    }
}

pub(crate) fn panel(fill: u32) -> Div {
    column()
        .gap_0()
        .rounded(PANEL_RADIUS)
        .border_1()
        .border_color(rgb(palette().border))
        .bg(rgb(fill))
}

pub(crate) fn section(title: &'static str) -> Div {
    row()
        .justify_between()
        .h(px(32.))
        .flex_shrink_0()
        .child(heading(title).text_color(rgb(palette().muted)))
}

pub(crate) fn card_header() -> Div {
    row()
        .h(px(42.))
        .px(INSET)
        .border_b_1()
        .border_color(rgb(palette().control))
}

pub(crate) fn separator(axis: Axis) -> Div {
    let line = div().flex_shrink_0().bg(rgb(palette().border));
    match axis {
        Axis::Horizontal => line.h(px(1.)),
        Axis::Vertical => line.w(px(1.)),
    }
}

pub(crate) enum Group {
    Toolbar,
    Settings,
}

pub(crate) fn action_group(style: Group) -> Div {
    let group = row().rounded(CONTROL_RADIUS);
    match style {
        Group::Toolbar => group.gap(px(2.)).p(px(2.)).bg(rgb(palette().background)),
        Group::Settings => group.gap_0().p(px(3.)).bg(rgb(palette().control)),
    }
}
