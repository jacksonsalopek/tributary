//! Compact capture indicators and per-source details for both device pickers.
use super::menu;
use crate::{
    column, controls, glyph, icons, palette, row, service::Command, subdued,
    theme::metrics::CONTROL, volume::Volume,
};
use gpui::{Div, div, prelude::*, px, relative, rgb};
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

pub(super) fn mute_all<V: Volume>(view: &V, mixer: &MixerState, cx: &gpui::Context<V>) -> Div {
    let state = view.playback_state();
    let inputs: Vec<_> = mixer.physical_inputs().collect();
    let muted = inputs.iter().filter(|i| i.muted == Some(true)).count();
    let (label, icon, command) = if muted == inputs.len() {
        // Only unmute the inputs confirmed muted when the action was shown.
        let keys = inputs.iter().map(|i| i.key.clone()).collect();
        ("Unmute all", icons::INPUT, Command::UnmuteInputs(keys))
    } else {
        ("Mute all", icons::INPUT_MUTED, Command::MuteAllInputs)
    };
    let label = if inputs.len() == mixer.inputs.len() {
        label
    } else if muted == inputs.len() {
        "Unmute all physical inputs"
    } else {
        "Mute all physical inputs"
    };
    column()
        .gap_1()
        .child(
            menu::action_row("mute-all-inputs", label, cx, move |v, _, _| {
                v.mixer_command(command.clone());
            })
            .child(glyph(icon))
            .when(view.volume_drag().is_none(), |b| {
                b.tooltip(controls::hint(format!(
                    "{muted} of {} physical inputs muted",
                    inputs.len()
                )))
            }),
        )
        .children(inputs.iter().filter(|i| i.muted.is_none()).map(|input| {
            let hardware = state
                .status
                .endpoint(tributary_sdk::EndpointKind::Input, &input.key)
                .map_or(input.key.as_str(), |ep| ep.name.as_str());
            let name = state.endpoint_name(&input.key, hardware);
            subdued(format!("Mute unavailable · {name}"))
                .px_2()
                .text_xs()
        }))
}

pub(super) fn details(view: &impl Volume, mixer: &MixerState) -> Div {
    let state = view.playback_state();
    column()
        .gap_0()
        .child(menu::title("Active capture"))
        .children(mixer.capture_links.iter().enumerate().map(|(index, link)| {
            let muted = matches!(link.kind, CaptureKind::Input | CaptureKind::Virtual)
                && mixer
                    .inputs
                    .iter()
                    .any(|mic| mic.key == link.source && mic.muted == Some(true));
            let selected = matches!(link.kind, CaptureKind::Input | CaptureKind::Virtual)
                && mixer.selected_input.as_ref() == Some(&link.source);
            let (label, icon) = match link.kind {
                CaptureKind::Input if muted => ("Mic", icons::INPUT_MUTED),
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
            let app = link.application.as_deref().unwrap_or("Unidentified app");
            let source = format!("{label} · {name}");
            row()
                .id(("capture", index))
                .h(CONTROL)
                .px_2()
                .when(view.volume_drag().is_none(), |r| {
                    r.tooltip(controls::tooltip(
                        format!("{app} · {source}"),
                        muted.then_some("Muted"),
                    ))
                })
                .child(glyph(icon).text_color(rgb(palette().capture(link.kind))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .line_clamp(1)
                        .text_ellipsis()
                        .child(app.to_owned()),
                )
                .when(!selected, |r| {
                    r.child(
                        subdued(source)
                            .max_w(relative(0.5))
                            .text_xs()
                            .line_clamp(1)
                            .text_ellipsis(),
                    )
                })
        }))
}
