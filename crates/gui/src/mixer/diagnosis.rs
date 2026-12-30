//! On-demand explanations use the confirmed stream links. A saved destination
//! or a connected monitor alone cannot establish that a person hears audio.
use super::*;
use crate::{service::State, ui};
use tributary_sdk::{
    metering::route_key,
    mixer::{MixerState, PlaybackStream, desktop_gain, desktop_percent},
    model::{Controls, SourceKind},
};

#[derive(Default)]
struct Trace {
    lines: Vec<String>,
    problem: Option<(&'static str, Option<(&'static str, Command)>)>,
}

impl Trace {
    fn issue(&mut self, message: &'static str) {
        self.problem.get_or_insert((message, None));
    }

    fn level(
        &mut self,
        name: &str,
        target: Playback,
        gain: Option<f32>,
        muted: Option<bool>,
        maximum: u8,
    ) {
        let volume = gain.map_or_else(
            || "Level unavailable".into(),
            |g| format!("{:.0}%", desktop_percent(g)),
        );
        let mute = match muted {
            Some(true) => " · Muted",
            None => " · Mute unknown",
            Some(false) => "",
        };
        self.lines.push(format!("{name} · {volume}{mute}"));
        if muted == Some(true) {
            let (message, action) = match target {
                Playback::Output(_) => ("This output is muted.", "Unmute output"),
                _ => ("This stream is muted.", "Unmute stream"),
            };
            self.problem
                .get_or_insert((message, Some((action, Command::Mute(target, false)))));
        } else if gain == Some(0.) {
            let (message, action) = match target {
                Playback::Output(_) if maximum < 25 => {
                    ("Output volume is zero.", "Set to output limit")
                }
                Playback::Output(_) => ("Output volume is zero.", "Set output to 25%"),
                _ => ("Stream volume is zero.", "Set stream to 25%"),
            };
            self.problem.get_or_insert((
                message,
                Some((
                    action,
                    Command::Gain(target, desktop_gain(f32::from(maximum.min(25)))),
                )),
            ));
        }
    }

    fn route(&mut self, state: &State, name: &str, key: &str, controls: &Controls) -> bool {
        let detail = if !controls.enabled {
            "disabled".into()
        } else if !state.status.live_routes.contains(key) {
            "not connected".into()
        } else if controls.mute {
            "muted".into()
        } else {
            format!("{:.0}% gain", controls.gain * 100.)
        };
        self.lines.push(format!("{name} · {detail}"));
        controls.enabled
            && state.status.live_routes.contains(key)
            && !controls.mute
            && controls.gain > 0.
    }

    fn output(&mut self, state: &State, mixer: &MixerState, key: &str) {
        if let Some(out) = mixer.outputs.iter().find(|o| o.key == key) {
            let name = state.endpoint_name(key, &out.name);
            let maximum = state
                .snapshot
                .as_ref()
                .map_or(0, |doc| doc.config.output_volume(key).maximum_percent);
            self.level(
                name,
                Playback::Output(key.into()),
                out.gain,
                out.muted,
                maximum,
            );
        } else {
            self.lines
                .push(format!("{} · Offline", state.endpoint_name(key, key)));
            self.issue("Output unavailable. Choose a connected output.");
        }
    }

    fn inspect(state: &State, mixer: &MixerState, app: &str, stream: &PlaybackStream) -> Self {
        let mut trace = Self::default();
        let Some(doc) = &state.snapshot else {
            trace.issue("Waiting for the audio service.");
            return trace;
        };
        if !state.status.connected || state.applying() {
            trace.issue("Waiting for the audio graph to update.");
            return trace;
        }
        let cfg = &doc.config;
        let label = if stream.name.is_empty() || stream.name == "-" {
            "Stream"
        } else {
            &stream.name
        };
        trace.level(
            label,
            Playback::Stream(stream.key.clone()),
            Some(stream.gain),
            stream.muted,
            cfg.playback_volume.maximum_percent,
        );
        let preference = cfg.application_outputs.get(app);
        let requested = stream.output_override.as_ref().or(preference);
        if let Some(key) = requested {
            let source = if stream.output_override.is_some() {
                "Stream override"
            } else {
                "App preference"
            };
            let available = mixer.outputs.iter().find(|o| o.key == *key);
            let name = cfg.endpoint_name(key, available.map_or(key.as_str(), |o| &o.name));
            let detail = if available.is_none() {
                " · Offline"
            } else if !stream.linked_to(key) {
                " · No direct link"
            } else {
                ""
            };
            trace.lines.push(format!("{source} · {name}{detail}"));
        }
        for key in &stream.outputs {
            trace.output(state, mixer, key);
        }
        if stream.capture_muted {
            trace
                .lines
                .push("Capture mute · Direct playback redirected".into());
        }
        let mut monitor_path = false;
        for link in &stream.virtual_links {
            let (device, source) = link
                .split_once('/')
                .map_or((link.as_str(), None), |(d, s)| (d, Some(s)));
            let Some(mix) = cfg.device(device) else {
                continue;
            };
            trace.lines.push(format!("Virtual mix · {}", mix.name));
            if source.is_none()
                && let Some(output) = mixer
                    .outputs
                    .iter()
                    .find(|o| tributary_sdk::mixer::virtual_output_id(&o.key) == Some(device))
            {
                trace.output(state, mixer, &output.key);
            }
            let mut routed = false;
            for input in &mix.sources {
                let connected = source.map_or_else(
                    || matches!(input.kind, SourceKind::PassThru),
                    |id| input.id == id,
                );
                if connected {
                    routed |= trace.route(
                        state,
                        &input.name,
                        &route_key(device, &input.id),
                        &input.controls,
                    );
                }
            }
            for monitor in &mix.monitors {
                let label = cfg.endpoint_name(&monitor.node, &monitor.name);
                if trace.route(
                    state,
                    &format!("Monitor → {label}"),
                    &route_key(device, &monitor.id),
                    &monitor.controls,
                ) && routed
                {
                    monitor_path = true;
                    trace.output(state, mixer, &monitor.node);
                }
            }
            if mix.monitors.is_empty() {
                trace.lines.push("No local monitor on this mix".into());
            }
        }
        if stream.outputs.is_empty() && !monitor_path {
            trace.issue(if stream.capture_muted {
                "Direct playback is silenced. Check capture mute in Routing."
            } else if !stream.virtual_links.is_empty() {
                "Check the source and monitor connections in Routing."
            } else if mixer.outputs.is_empty() {
                "Connect an output to play locally."
            } else if stream.can_route {
                "No output link. Choose a destination under Stream output."
            } else {
                "No output link. Check the app’s own device selection."
            });
        }
        trace
    }
}

pub(super) fn toggle<V: PlaybackControls>(cx: &Context<V>, active: bool) -> gpui::Stateful<Div> {
    controls::action("explain-playback", cx, move |v, _, _| {
        if let Some(popup) = v.popup_mut() {
            popup.inspecting = !active;
        }
    })
    .flex()
    .items_center()
    .px_2()
    .h(CONTROL)
    .rounded_md()
    .hover(|d| d.bg(rgb(palette().hover)))
    .child(if active {
        "Back to channel settings"
    } else {
        "Why can’t I hear anything?"
    })
}

pub(super) fn panel<V: PlaybackControls>(
    state: &State,
    mixer: &MixerState,
    app: &str,
    streams: &[PlaybackStream],
    cx: &Context<V>,
) -> Div {
    column()
        .gap_1()
        .child(toggle(cx, true))
        .children(streams.iter().enumerate().map(|(i, stream)| {
            let trace = Trace::inspect(state, mixer, app, stream);
            let (summary, action) = trace.problem.unwrap_or((
                "No confirmed block. Check the app and hardware levels.",
                None,
            ));
            column()
                .gap_1()
                .px_2()
                .py_1()
                .text_xs()
                .child(ui::separator(gpui::Axis::Horizontal))
                .child(heading(summary))
                .children(trace.lines.into_iter().map(subdued))
                .when_some(action, |c, (label, command)| {
                    c.child(controls::button(
                        ("restore-playback", i),
                        label,
                        cx,
                        move |v, _, _| {
                            v.mixer_command(command.clone());
                        },
                    ))
                })
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tributary_sdk::{
        Snapshot, Status,
        model::{Config, Device},
    };

    fn fixture() -> (State, MixerState, PlaybackStream) {
        let mut config = Config::default();
        config
            .application_outputs
            .insert("application.id:a".into(), "missing".into());
        let mixer = serde_json::from_str(r#"{"outputs":[{"key":"speakers","name":"Desk","muted":true,"gain":1.0}],"applications":[]}"#).unwrap();
        let stream = serde_json::from_str(r#"{"key":"s","name":"Music","gain":0.5,"muted":true,"channels":2,"outputs":["speakers"]}"#).unwrap();
        let state = State {
            snapshot: Some(
                Snapshot {
                    revision: 1,
                    config,
                }
                .into(),
            ),
            status: Arc::new(Status {
                connected: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        (state, mixer, stream)
    }

    #[test]
    fn first_confirmed_block_targets_the_stream_then_its_actual_output() {
        let (state, mixer, mut stream) = fixture();
        let report = Trace::inspect(&state, &mixer, "application.id:a", &stream);
        assert!(report.lines.iter().any(|s| s.contains("Offline")));
        let Some((_, Some((_, Command::Mute(Playback::Stream(key), false))))) = report.problem
        else {
            panic!()
        };
        assert_eq!(key, "s");
        stream.muted = Some(false);
        let report = Trace::inspect(&state, &mixer, "application.id:a", &stream);
        let Some((_, Some((_, Command::Mute(Playback::Output(key), false))))) = report.problem
        else {
            panic!()
        };
        assert_eq!(key, "speakers");
    }

    #[test]
    fn zero_volume_recovery_respects_a_quiet_output() {
        let (mut state, mut mixer, mut stream) = fixture();
        Arc::make_mut(&mut state.snapshot.as_mut().unwrap().config)
            .endpoint_preferences
            .entry("speakers".into())
            .or_default()
            .maximum_percent = Some(10);
        stream.muted = Some(false);
        mixer.outputs[0].muted = Some(false);
        mixer.outputs[0].gain = Some(0.);
        let report = Trace::inspect(&state, &mixer, "a", &stream);
        let Some((_, Some((_, Command::Gain(Playback::Output(key), gain))))) = report.problem
        else {
            panic!()
        };
        assert_eq!(key, "speakers");
        assert_eq!(gain, desktop_gain(10.));
    }

    #[test]
    fn capture_mute_and_virtual_monitor_are_independent_of_direct_playback() {
        let (mut state, mixer, mut stream) = fixture();
        let mix = Device::new("Broadcast", 2);
        stream.muted = Some(false);
        stream.outputs.clear();
        stream.virtual_links.push(mix.id.clone());
        stream.capture_muted = true;
        Arc::make_mut(&mut state.snapshot.as_mut().unwrap().config)
            .devices
            .push(mix);
        let report = Trace::inspect(&state, &mixer, "a", &stream);
        assert!(report.lines.iter().any(|line| line.contains("Broadcast")));
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.contains("No local monitor"))
        );
        assert!(report.problem.unwrap().0.contains("capture mute"));
    }
}
