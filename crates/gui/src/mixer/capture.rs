//! Compact capture indicators and per-source details for both device pickers.
use super::menu;
use crate::{glyph, icons, palette, row, service::State, subdued};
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

pub(super) fn details(state: &State, mixer: &MixerState) -> Div {
    let muted: std::collections::HashSet<_> = mixer
        .inputs
        .iter()
        .filter(|i| i.muted == Some(true))
        .map(|i| i.key.as_str())
        .collect();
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
                .when(muted.contains(link.source.as_str()), |r| {
                    r.child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette().meter_clip))
                            .child("Muted"),
                    )
                })
        }))
}
