//! Debug-only preview. No registration, audio service or preference writes.
use crate::{
    column,
    compact::Compact,
    controls, glyph, heading, icons, palette, row,
    service::{Command, Playback, State},
    subdued, theme, ui,
};
use gpui::{
    AppContext, Application, Bounds, Context, Div, WindowBounds, WindowOptions, div, prelude::*,
    px, rgb, size,
};
use std::sync::Arc;
use tributary_sdk::{
    Snapshot, Status,
    mixer::{MixerState, PlaybackApp, PlaybackOutput, PlaybackStream},
};

fn sample() -> State {
    let output = |name: &str| PlaybackOutput {
        key: name.into(),
        name: name.into(),
        gain: Some(0.74),
        muted: Some(false),
        balance: Some(0.),
        stereo_eq: true,
        eq_sample_rate: Some(48000),
        dynamic_gain_db: Default::default(),
    };
    let app = |name: &str, gain, muted| PlaybackApp {
        key: name.into(),
        name: name.into(),
        gain,
        streams: vec![PlaybackStream {
            key: name.into(),
            name: name.into(),
            gain,
            muted: Some(muted),
            balance: Some(0.),
            channels: 2,
            outputs: vec![],
            virtual_links: Vec::new(),
            capture_muted: false,
            can_route: false,
            output_override: None,
        }],
    };
    let mixer = MixerState {
        outputs: vec![output("Studio headphones"), output("Speakers")],
        selected_output: Some("Studio headphones".into()),
        applications: vec![app("Music", 0.8, false), app("Browser", 0.5, true)],
        ..Default::default()
    };
    State {
        snapshot: Some(
            Snapshot {
                revision: 1,
                config: Default::default(),
            }
            .into(),
        ),
        status: Arc::new(Status {
            connected: true,
            mixer: Some(mixer),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(super) fn apply(state: &mut State, command: Command) -> bool {
    let mixer = Arc::make_mut(&mut state.status).mixer.as_mut().unwrap();
    match command {
        Command::Select { key, input: false } => mixer.selected_output = Some(key),
        Command::Gain(Playback::Output(key), gain) => {
            mixer
                .outputs
                .iter_mut()
                .find(|o| o.key == key)
                .unwrap()
                .gain = Some(gain)
        }
        Command::Mute(Playback::Output(key), mute) => {
            mixer
                .outputs
                .iter_mut()
                .find(|o| o.key == key)
                .unwrap()
                .muted = Some(mute)
        }
        Command::Gain(Playback::Application(key), gain) => {
            let app = mixer
                .applications
                .iter_mut()
                .find(|a| a.key == key)
                .unwrap();
            app.gain = gain;
            app.streams[0].gain = gain;
        }
        Command::Mute(Playback::Application(key), mute) => {
            mixer
                .applications
                .iter_mut()
                .find(|a| a.key == key)
                .unwrap()
                .streams[0]
                .muted = Some(mute)
        }
        Command::Balance(Playback::Application(key), value) => {
            mixer
                .applications
                .iter_mut()
                .find(|a| a.key == key)
                .unwrap()
                .streams[0]
                .balance = Some(value)
        }
        _ => return false,
    }
    true
}

pub(super) fn examples(view: &Compact, cx: &Context<Compact>) -> Div {
    let long = "Studio headphones with an unusually long channel label";
    let toggle = |id| {
        controls::switch(
            id,
            view.inline,
            "Keep faders beside EQ",
            true,
            cx,
            |v, _, _| v.inline = !v.inline,
        )
    };
    column()
        .gap_3()
        .pt_2()
        .child(heading("Layout and states"))
        .child(
            row()
                .child(ui::panel(palette().card).flex_1().p_2().child(
                    ui::labeled_row(long, ui::LabelRow::Compact).child(toggle("menu-toggle")),
                ))
                .child(
                    ui::panel(palette().panel).flex_1().p_2().child(
                        ui::labeled_row(
                            "Inline faders",
                            ui::LabelRow::Setting(Some("Keep beside EQ")),
                        )
                        .child(toggle("settings-toggle")),
                    ),
                ),
        )
        .child(
            row()
                .justify_between()
                .child(
                    row()
                        .opacity(0.7)
                        .child(glyph(icons::POWER))
                        .child(subdued("Disabled")),
                )
                .child(row().child(glyph(icons::INPUT)).child(subdued("Read-only")))
                .child(
                    row()
                        .child(glyph(icons::OUTPUT_OFF))
                        .child(subdued("Disconnected")),
                ),
        )
        .child(ui::separator(gpui::Axis::Horizontal))
        .child(
            row()
                .child(heading("Appearance"))
                .child(div().flex_1())
                .children(
                    [
                        ("Dark", false, false),
                        ("Light", true, false),
                        ("Minimal", false, true),
                        ("Violet", false, false),
                    ]
                    .into_iter()
                    .map(|(name, light, minimal)| {
                        controls::button(name, name, cx, move |_, _, cx| {
                            theme::preview(
                                theme::Preferences {
                                    system: false,
                                    mode: if light {
                                        theme::ColorMode::Light
                                    } else {
                                        theme::ColorMode::Dark
                                    },
                                    minimal,
                                    primary: if name == "Violet" { 0x8462ff } else { 0x77dfd3 },
                                    ..Default::default()
                                },
                                cx,
                            )
                        })
                    }),
                ),
        )
        .child(
            subdued("Sample data · Changes stay in this window")
                .text_xs()
                .text_color(rgb(palette().muted)),
        )
}

pub(crate) fn run() {
    Application::new().with_assets(controls::Icons).run(|cx| {
        crate::input::bind_keys(cx);
        theme::start(cx);
        let bounds = Bounds::centered(None, size(px(540.), px(480.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Tributary Gallery");
                let panel = cx.new(|cx| Compact::new(sample(), cx));
                window.focus(&panel.read(cx).focus);
                panel
            },
        )
        .expect("open component gallery");
        cx.on_window_closed(|cx| cx.quit()).detach();
        cx.activate(true);
    });
}
