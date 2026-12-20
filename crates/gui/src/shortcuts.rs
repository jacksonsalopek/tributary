use super::{Dialog, View, button, column, controls, heading, icons, palette, row, subdued};
use gpui::{Context, Div, KeyDownEvent, Window, div, prelude::*, px, rgb};
use std::rc::Rc;
use tributary_sdk::{
    Client,
    model::Config,
    shortcuts::{
        PlaybackAction, ShortcutAction, ShortcutBackend, ShortcutChord, ShortcutSettings, actions,
    },
};

#[derive(Default)]
pub struct Setup {
    settings: Option<ShortcutSettings>,
    recording: Option<String>,
    feedback: Option<String>,
    feedback_action: Option<String>,
    // A request may finish after the user has closed and reopened the pane.
    instance: Rc<()>,
}

enum Request {
    Read,
    Automatic,
    Assign { action: String, chord: String },
    Choose,
}

impl Request {
    fn run(&self) -> anyhow::Result<(ShortcutSettings, anyhow::Result<()>)> {
        let client = Client::connect()?;
        let outcome = match self {
            Self::Read => Ok(()),
            Self::Automatic => client.assign_shortcuts(),
            Self::Assign { action, chord } => client.set_shortcut(action, chord),
            Self::Choose => client.configure_shortcuts(),
        };
        // An automatic assignment can fill some slots before running out of free keys.
        Ok((client.shortcut_settings()?, outcome))
    }

    fn error_message(&self, error: &anyhow::Error) -> &'static str {
        eprintln!("Global Shortcuts: {error:#}");
        if matches!(self, Self::Automatic) {
            return "Some actions still need a shortcut. Choose a combination beside each one.";
        }
        let error = format!("{error:#}").to_ascii_lowercase();
        if error.contains("canceled") || error.contains("cancelled") {
            "Shortcut setup canceled."
        } else if error.contains("in use")
            || error.contains("already")
            || error.contains("conflict")
        {
            "That shortcut is already in use. Choose another combination."
        } else if error.contains("no longer") || error.contains("unknown action") {
            "That action is no longer available."
        } else {
            match self {
                Self::Read => "Couldn’t load global shortcuts from the audio service.",
                Self::Automatic | Self::Assign { .. } => {
                    "Couldn’t save the shortcut. Please try again."
                }
                Self::Choose => "Your desktop couldn’t open its shortcut chooser.",
            }
        }
    }
}

impl Setup {
    pub(super) fn configuration_changed(&mut self, config: &Config) {
        let exists = |id: &str| match ShortcutAction::from_id(id) {
            Some(ShortcutAction::QuickMixer | ShortcutAction::Playback(_)) => true,
            Some(ShortcutAction::ToggleDevice(id)) => config.device(id).is_some(),
            Some(ShortcutAction::ToggleSourceMute { device, source }) => config
                .device(device)
                .is_some_and(|d| d.sources.iter().any(|s| s.id == source)),
            None => false,
        };
        if self.recording.as_deref().is_some_and(|id| !exists(id)) {
            self.recording = None;
            self.feedback_action = None;
            self.feedback = Some("That action is no longer available.".to_owned());
        }
        self.feedback_action = self.feedback_action.take().filter(|id| exists(id));
    }

    pub(super) fn render(&self, view: &View, cx: &Context<View>) -> Div {
        let Some(snapshot) = &view.state.snapshot else {
            return column().child(subdued("Waiting for the audio service…"));
        };
        let mut body = column().gap_3();
        if self.feedback_action.is_none()
            && let Some(feedback) = &self.feedback
        {
            body = body.child(subdued(feedback.clone()));
        }
        let Some(settings) = &self.settings else {
            return if view.shortcut_setup_pending {
                body.child(subdued("Loading shortcuts…"))
            } else {
                body.child(row().child(button(
                    "retry-shortcuts",
                    "Try again",
                    cx,
                    |view, _, cx| {
                        view.request_shortcuts(Request::Read, cx);
                    },
                )))
            };
        };
        match settings.backend {
            ShortcutBackend::Unavailable => {
                return body.child(subdued(
                    "Global shortcuts aren’t available in this session.",
                ));
            }
            ShortcutBackend::Portal => {
                body = body.child(subdued(
                    "Choose key combinations in your desktop’s shortcut chooser.",
                ));
                body = if view.shortcut_setup_pending {
                    body.child(subdued("Waiting for your desktop…"))
                } else {
                    body.child(row().child(button(
                        "choose-shortcuts",
                        "Choose shortcuts…",
                        cx,
                        |view, _, cx| {
                            view.request_shortcuts(Request::Choose, cx);
                        },
                    )))
                };
            }
            ShortcutBackend::Hyprland => {
                let missing = actions(&snapshot.config)
                    .any(|(action, _)| !settings.bindings.contains_key(&action.id()));
                if missing {
                    body = body.child(
                        row()
                            .gap_3()
                            .child(
                                subdued("Assign available keys to unassigned actions.")
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm(),
                            )
                            .child(if view.shortcut_setup_pending {
                                subdued("Assigning…").into_any_element()
                            } else {
                                button(
                                    "automatic-shortcuts",
                                    "Assign automatically",
                                    cx,
                                    |view, _, cx| {
                                        view.request_shortcuts(Request::Automatic, cx);
                                    },
                                )
                                .flex_shrink_0()
                                .into_any_element()
                            }),
                    );
                }
            }
        }
        body = body.child(self.action_row(
            ShortcutAction::QuickMixer,
            "Open Quick Mixer".into(),
            settings,
            view,
            cx,
        ));
        body = body.children(PlaybackAction::ALL.into_iter().map(|action| {
            self.action_row(
                ShortcutAction::Playback(action),
                action.label().into(),
                settings,
                view,
                cx,
            )
        }));
        body.children(snapshot.config.devices.iter().map(|device| {
            let group = column()
                .gap_0()
                .child(
                    heading(device.name.clone())
                        .pb_1()
                        .text_color(rgb(palette().accent_text)),
                )
                .child(self.action_row(
                    ShortcutAction::ToggleDevice(&device.id),
                    "Turn device on or off".to_owned(),
                    settings,
                    view,
                    cx,
                ));
            group.children(device.sources.iter().map(|source| {
                self.action_row(
                    ShortcutAction::ToggleSourceMute {
                        device: &device.id,
                        source: &source.id,
                    },
                    format!("Mute or unmute {}", source.name),
                    settings,
                    view,
                    cx,
                )
            }))
        }))
    }

    fn action_row(
        &self,
        action: ShortcutAction<'_>,
        name: String,
        settings: &ShortcutSettings,
        view: &View,
        cx: &Context<View>,
    ) -> gpui::Stateful<Div> {
        let id = action.id();
        let assigned = settings.bindings.get(&id);
        let recording = self.recording.as_ref() == Some(&id);
        let mut line = row()
            .min_h(px(40.))
            .gap_2()
            .child(div().flex_1().min_w_0().child(name));
        if settings.backend == ShortcutBackend::Hyprland && !view.shortcut_setup_pending {
            let record_id = id.clone();
            let label = if recording {
                "Press keys…"
            } else {
                assigned.map_or("Set shortcut", String::as_str)
            };
            line = line.child(
                button("record", label.to_owned(), cx, move |view, _, _| {
                    if let Some(Dialog::Shortcuts(setup)) = &mut view.dialog {
                        setup.recording = Some(record_id.clone());
                        setup.feedback_action = None;
                        setup.feedback = None;
                    }
                })
                .flex_shrink_0()
                .max_w(gpui::relative(0.58))
                .truncate()
                .when_some(assigned.filter(|_| !recording), |button, binding| {
                    button.tooltip(controls::hint(format!("Change {binding}")))
                })
                .when(recording, |button| {
                    button.border_color(rgb(palette().accent))
                }),
            );
            if assigned.is_some() {
                let clear_id = id.clone();
                line = line.child(controls::icon_button(
                    "clear",
                    icons::CLOSE,
                    "Remove shortcut",
                    true,
                    cx,
                    move |view, _, cx| {
                        view.request_shortcuts(
                            Request::Assign {
                                action: clear_id.clone(),
                                chord: String::new(),
                            },
                            cx,
                        )
                    },
                ));
            }
        } else {
            line = line
                .child(subdued(assigned.map_or("Unassigned", String::as_str).to_owned()).text_sm());
        }
        column()
            .id(gpui::SharedString::from(id.clone()))
            .gap_0()
            .border_t_1()
            .border_color(rgb(palette().border))
            .child(line)
            .when(self.feedback_action.as_ref() == Some(&id), |row| {
                row.when_some(self.feedback.as_ref(), |row, message| {
                    row.child(subdued(message.clone()).pb_2().text_xs())
                })
            })
            .when(
                recording && self.feedback_action.as_ref() != Some(&id),
                |row| {
                    row.child(
                        subdued("Press your key combination. Esc cancels.")
                            .pb_2()
                            .text_xs(),
                    )
                },
            )
            .when_some(settings.issues.get(&id), |row, issue| {
                row.child(subdued(issue.clone()).pb_2().text_xs())
            })
    }
}

impl View {
    pub(super) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        self.dialog = Some(Dialog::Shortcuts(Setup::default()));
        window.focus(&self.dialog_focus);
        self.request_shortcuts(Request::Read, cx);
    }

    pub(super) fn shortcut_window_activation(&mut self, active: bool, cx: &mut Context<Self>) {
        if let Some(Dialog::Shortcuts(setup)) = &mut self.dialog {
            if !active && setup.recording.take().is_some() {
                cx.notify();
            } else if active && setup.settings.is_some() {
                self.request_shortcuts(Request::Read, cx);
            }
        }
    }

    pub(super) fn shortcut_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Dialog::Shortcuts(setup)) = &mut self.dialog else {
            return;
        };
        let Some(action) = setup.recording.clone() else {
            return;
        };
        let key = &event.keystroke.key;
        // GPUI folds Shift into the keysym for punctuation, even when the
        // compositor needs the physical modifier to register the chord.
        let mut mods = event.keystroke.modifiers;
        mods.shift |= window.modifiers().shift;
        if key == "tab" && !mods.control && !mods.alt && !mods.platform && !mods.function {
            setup.recording = None;
            setup.feedback = None;
            setup.feedback_action = None;
            cx.notify();
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        if key == "escape" {
            setup.recording = None;
            setup.feedback_action = None;
            setup.feedback = None;
            cx.notify();
            return;
        }
        let chord = match ShortcutChord::new(mods.control, mods.alt, mods.shift, mods.platform, key)
        {
            Ok(chord) => chord.to_string(),
            Err(error) => {
                setup.feedback_action = Some(action);
                setup.feedback = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        if setup.settings.as_ref().is_some_and(|settings| {
            settings
                .bindings
                .iter()
                .any(|(id, binding)| id != &action && binding == &chord)
        }) {
            setup.feedback_action = Some(action);
            setup.feedback =
                Some("Another action uses that shortcut. Choose another combination.".to_owned());
            cx.notify();
            return;
        }
        self.request_shortcuts(Request::Assign { action, chord }, cx);
    }

    fn request_shortcuts(&mut self, request: Request, cx: &mut Context<Self>) {
        let Some(Dialog::Shortcuts(setup)) = &mut self.dialog else {
            return;
        };
        if self.shortcut_setup_pending {
            return;
        }
        setup.feedback = None;
        setup.feedback_action = None;
        setup.recording = None;
        self.shortcut_setup_pending = true;
        let instance = setup.instance.clone();
        let action_id = match &request {
            Request::Assign { action, .. } => Some(action.clone()),
            _ => None,
        };
        let task = cx.background_spawn(async move {
            match request.run() {
                Ok((settings, outcome)) => (
                    Some(settings),
                    outcome
                        .err()
                        .map(|error| request.error_message(&error).to_owned()),
                ),
                Err(error) => (None, Some(Request::Read.error_message(&error).to_owned())),
            }
        });
        cx.spawn(async move |view, cx| {
            let (settings, feedback) = task.await;
            let _ = view.update(cx, |view, cx| {
                view.shortcut_setup_pending = false;
                if let Some(Dialog::Shortcuts(setup)) = &mut view.dialog {
                    if let Some(settings) = settings {
                        setup.settings = Some(settings);
                    }
                    if Rc::ptr_eq(&instance, &setup.instance) {
                        setup.feedback = feedback;
                        setup.feedback_action = action_id;
                        if let Some(snapshot) = &view.state.snapshot {
                            setup.configuration_changed(&snapshot.config);
                        }
                    } else if setup.settings.is_none() {
                        view.request_shortcuts(Request::Read, cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}
