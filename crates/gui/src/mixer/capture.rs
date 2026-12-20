//! Compact capture indicators and per-source details for both device pickers.
use super::{PlaybackControls, menu};
use crate::{
    column, controls, glyph, icons, palette, row,
    service::{Command, State},
    subdued,
};
use gpui::{Div, div, prelude::*, px, rgb};
use tributary_sdk::mixer::{CaptureKind, MixerState};

pub(super) fn indicator(mixer: &MixerState, compact: bool) -> Div {
    let links = &mixer.capture_links;
    let has = |kind| links.iter().any(|l| l.kind == kind);
    let mut badge = row().gap_1().flex_shrink_0().text_xs();
    for kind in [
        CaptureKind::Input,
        CaptureKind::System,
        CaptureKind::Virtual,
        CaptureKind::Unknown,
    ] {
        if has(kind) {
            badge = badge.child(
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(palette().capture(kind))),
            );
        }
    }
    badge.child(if compact {
        links.len().to_string()
    } else {
        format!("{} active", links.len())
    })
}

pub(super) fn mute_all<V: PlaybackControls>(
    state: &State,
    mixer: &MixerState,
    cx: &gpui::Context<V>,
) -> Div {
    let muted = mixer
        .inputs
        .iter()
        .filter(|i| i.muted == Some(true))
        .count();
    let count = mixer.inputs.len();
    column()
        .gap_1()
        .p_1()
        .child(
            row()
                .justify_between()
                .child(subdued(format!("{muted} of {count} muted")).text_xs())
                .child(
                    controls::action("mute-all-inputs", cx, |v, _, _| {
                        v.mixer_command(Command::MuteAllInputs);
                    })
                    .flex()
                    .items_center()
                    .h(crate::theme::metrics::CONTROL)
                    .gap_2()
                    .px_2()
                    .rounded_md()
                    .hover(|s| s.bg(rgb(palette().hover)))
                    .child(glyph(icons::INPUT_MUTED))
                    .child("Mute all inputs")
                    .tooltip(controls::hint(
                        "Mute every connected physical input, including hidden devices",
                    )),
                ),
        )
        .children(
            mixer
                .inputs
                .iter()
                .filter(|i| i.muted.is_none())
                .map(|input| {
                    let hardware = state
                        .status
                        .endpoint(tributary_sdk::EndpointKind::Input, &input.key)
                        .map_or(input.key.as_str(), |ep| ep.name.as_str());
                    let name = state.endpoint_name(&input.key, hardware);
                    subdued(format!("Mute unavailable · {name}")).text_xs()
                }),
        )
}

pub(super) fn details(state: &State, mixer: &MixerState) -> Div {
    crate::column()
        .gap_0()
        .child(menu::title("Active capture"))
        .children(mixer.capture_links.iter().map(|link| {
            let (label, icon) = match link.kind {
                CaptureKind::Input => ("Mic", icons::INPUT),
                CaptureKind::System => ("System", icons::SPEAKER),
                CaptureKind::Virtual => ("Mix", icons::WIRING),
                CaptureKind::Unknown => ("Source", icons::APP),
            };
            let name = state.endpoint_name(&link.source, &link.name);
            let name = if name.is_empty() {
                "Unknown source"
            } else {
                name
            };
            let color = rgb(palette().capture(link.kind));
            row()
                .px_2()
                .py_1()
                .child(glyph(icon).text_color(color))
                .child(
                    crate::column()
                        .flex_1()
                        .min_w_0()
                        .gap_0()
                        .child(
                            div().truncate().child(
                                link.application
                                    .as_deref()
                                    .unwrap_or("Unidentified app")
                                    .to_owned(),
                            ),
                        )
                        .child(subdued(format!("{label} · {name}")).text_xs().truncate()),
                )
                .when(
                    mixer
                        .inputs
                        .iter()
                        .any(|mic| mic.key == link.source && mic.muted == Some(true)),
                    |r| {
                        r.child(
                            div()
                                .text_xs()
                                .text_color(rgb(palette().meter_clip))
                                .child("Muted"),
                        )
                    },
                )
        }))
}
