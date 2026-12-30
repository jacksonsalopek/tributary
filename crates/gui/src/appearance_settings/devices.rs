//! Hardware labels are presentation preferences. Keep the original node
//! name in view when two interfaces report the same model.
use super::*;
use crate::{glyph, icons, mixer::PlaybackControls, service::Command};
use gpui::Focusable;
use tributary_sdk::{
    EndpointKind,
    model::{EndpointIcon, EndpointPreferences},
};

pub(crate) fn endpoint_icon(icon: EndpointIcon, default: &'static str) -> &'static str {
    match icon {
        EndpointIcon::Automatic => default,
        EndpointIcon::Headphones => icons::HEADPHONES,
        EndpointIcon::Speaker => icons::SPEAKER,
        EndpointIcon::Microphone => icons::INPUT,
        EndpointIcon::Interface => icons::WIRING,
    }
}

pub(super) struct Edit {
    key: String,
    alias: Entity<TextInput>,
    original: EndpointPreferences,
    draft: EndpointPreferences,
    output: Option<OutputDefaults>,
}

impl Settings {
    pub(super) fn devices(&self, view: &View, cx: &Context<View>) -> Div {
        let Some(doc) = &view.state.snapshot else {
            return subdued("Reconnect to manage devices.");
        };
        let mut page = column().gap_2();
        let endpoints = &view.state.status.endpoints;
        for (kind, title, default) in [
            (EndpointKind::Output, "Outputs", icons::OUTPUT),
            (EndpointKind::Input, "Inputs", icons::INPUT),
        ] {
            let mut group = column().gap_1().child(heading(title));
            let mut empty = true;
            for endpoint in endpoints.iter().filter(|e| e.kind == kind) {
                empty = false;
                let key = endpoint.node.clone();
                let default = if key.starts_with("tributary.") {
                    icons::WIRING
                } else {
                    default
                };
                let prefs = doc
                    .config
                    .endpoint_preferences
                    .get(&key)
                    .cloned()
                    .unwrap_or_default();
                let title = doc.config.endpoint_name(&key, &endpoint.name).to_owned();
                let editing = self.device.as_ref().filter(|d| d.key == key);
                let id = gpui::SharedString::from(format!("device-{key}"));
                let detail = if prefs.alias.is_empty() {
                    &endpoint.node
                } else {
                    &endpoint.name
                };
                let info = format!("{} ch · {}", endpoint.channels, detail);
                let mut card = column()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(palette().control))
                    .child(
                        row()
                            .child(glyph(endpoint_icon(prefs.icon, default)))
                            .child(
                                column()
                                    .gap_0()
                                    .flex_1()
                                    .child(setting_label(title).truncate())
                                    .child(subdued(info).truncate().text_xs()),
                            )
                            .when(prefs.hidden, |r| r.child(subdued("Hidden").text_xs()))
                            .when_some(prefs.priority.filter(|_| !prefs.hidden), |r, n| {
                                r.child(subdued(format!("#{n}")).text_xs())
                            })
                            .child(controls::icon_button(
                                id,
                                if editing.is_some() {
                                    icons::CLOSE
                                } else {
                                    icons::EDIT
                                },
                                if editing.is_some() {
                                    "Cancel edits"
                                } else {
                                    "Edit device"
                                },
                                true,
                                cx,
                                move |v, w, cx| {
                                    let Some(Dialog::Settings(s)) = v.dialog.as_mut() else {
                                        return;
                                    };
                                    if s.device.as_ref().is_some_and(|d| d.key == key) {
                                        s.device = None;
                                        w.focus(&v.dialog_focus);
                                        return;
                                    }
                                    let alias = cx
                                        .new(|cx| TextInput::new(&prefs.alias, "Device alias", cx));
                                    w.focus(&alias.focus_handle(cx));
                                    let output = (kind == EndpointKind::Output)
                                        .then(|| OutputDefaults::new(&prefs, cx));
                                    s.device = Some(Edit {
                                        output,
                                        key: key.clone(),
                                        alias,
                                        original: prefs.clone(),
                                        draft: prefs.clone(),
                                    });
                                },
                            )),
                    );
                if let Some(edit) = editing {
                    card = card
                        .when(!edit.original.alias.is_empty(), |c| {
                            c.child(subdued(endpoint.node.clone()).text_xs())
                        })
                        .when(!endpoint.channel_positions.is_empty(), |c| {
                            c.child(subdued(endpoint.channel_positions.join(" · ")).text_xs())
                        })
                        .child(edit.editor(default, view, cx));
                }
                group = group.child(card);
            }
            if empty {
                group = group.child(subdued("No connected devices").text_sm());
            }
            page = page.child(group);
        }
        page = page.child(subdued("Hidden devices stay connected. Current selections and existing routes remain available.").text_xs());
        if let Some(mixer) = &view.state.status.mixer
            && let Some(enabled) = mixer.pause_on_unplug
        {
            let policy = if mixer.can_set_pause_on_unplug {
                setting_row("Pause on unplug", Some("Compatible players · This session")).child(switch(
                    "pause-on-unplug",
                    enabled,
                    "Ask compatible players to pause if their output disconnects. Other audio may move to speakers.",
                    true,
                    cx,
                    move |v, _, _| {
                        v.mixer_command(Command::PauseOnUnplug(!enabled));
                    },
                ))
            } else {
                setting_row(
                    "Pause on unplug",
                    Some("Managed by the desktop · Read-only"),
                )
                .child(subdued(if enabled { "On" } else { "Off" }))
            };
            page = page.child(divider()).child(policy);
        }
        page
    }
}

impl Edit {
    fn priority(&self, cx: &Context<View>) -> Div {
        let value = self.draft.priority.unwrap_or_default();
        let step = |more: bool| {
            let (id, icon, tip, next) = if more {
                (
                    "priority-next",
                    icons::CHEVRON_RIGHT,
                    "Next priority",
                    (value + 1) % 10,
                )
            } else {
                (
                    "priority-prev",
                    icons::CHEVRON_LEFT,
                    "Previous priority",
                    (value + 9) % 10,
                )
            };
            controls::icon_button(id, icon, tip, true, cx, move |v, _, _| {
                if let Some(d) = v.device_draft() {
                    d.priority = (next != 0).then_some(next);
                }
            })
        };
        let help = if self.draft.hidden {
            "Paused while hidden."
        } else {
            "1 is the highest priority."
        };
        setting_row("Auto-switch", Some(help)).child(
            row()
                .gap_0()
                .child(step(false))
                .child(div().w(px(56.)).text_center().child(if value == 0 {
                    "Never".into()
                } else {
                    format!("#{value}")
                }))
                .child(step(true)),
        )
    }

    fn editor(&self, default: &'static str, view: &View, cx: &Context<View>) -> Div {
        use EndpointIcon::*;
        let icons = [
            (Automatic, "Automatic"),
            (Headphones, "Headphones"),
            (Speaker, "Speaker"),
            (Microphone, "Microphone"),
            (Interface, "Interface"),
        ];
        let choices = icons.into_iter().enumerate().map(|(i, (icon, name))| {
            controls::icon_button(
                ("icon", i),
                endpoint_icon(icon, default),
                name,
                true,
                cx,
                move |v, _, _| {
                    if let Some(d) = v.device_draft() {
                        d.icon = icon;
                    }
                },
            )
            .when(self.draft.icon == icon, |b| {
                b.bg(rgb(palette().selected))
                    .text_color(rgb(palette().accent_text))
            })
        });
        let hide = switch(
            "hide-endpoint",
            self.draft.hidden,
            "Hide in pickers",
            true,
            cx,
            |v, _, _| {
                if let Some(d) = v.device_draft() {
                    d.hidden = !d.hidden;
                }
            },
        );
        let save =
            controls::action("save-device", cx, |v, w, cx| v.save_device(w, cx)).child("Save");
        column()
            .pt_1()
            .child(self.alias.clone())
            .child(row().gap_1().children(choices))
            .child(self.priority(cx))
            .when_some(self.output.as_ref().filter(|o| o.expanded), |c, o| {
                c.child(o.panel(view, &self.draft, cx))
            })
            .child(
                row()
                    .child(subdued("Hide in pickers").text_sm())
                    .child(hide)
                    .child(div().flex_1())
                    .when_some(self.output.as_ref(), |r, output| {
                        r.child(
                            controls::action("device-defaults", cx, |v, _, _| {
                                if let Some(Dialog::Settings(s)) = &mut v.dialog
                                    && let Some(o) =
                                        s.device.as_mut().and_then(|d| d.output.as_mut())
                                {
                                    o.expanded = !o.expanded;
                                }
                            })
                            .flex()
                            .items_center()
                            .min_w_0()
                            .h(px(30.))
                            .rounded_md()
                            .px_1()
                            .hover(|s| s.bg(rgb(palette().hover)))
                            .child(div().text_xs().truncate().child("Defaults"))
                            .child(glyph(if output.expanded {
                                icons::CHEVRON_DOWN
                            } else {
                                icons::CHEVRON_RIGHT
                            }))
                            .tooltip(crate::controls::hint(
                                "Starting level, maximum and paired microphone",
                            )),
                        )
                    })
                    .child(primary(save)),
            )
    }
}

impl View {
    fn save_device(&mut self, window: &mut Window, cx: &Context<Self>) {
        let Some(Dialog::Settings(settings)) = &self.dialog else {
            return;
        };
        let Some(edit) = &settings.device else { return };
        let mut update = edit.draft.clone();
        update.alias = edit.alias.read(cx).value().trim().to_owned();
        if let Some(out) = &edit.output {
            let Ok(preferred) = percent(out.preferred.read(cx).value(), 0..=100) else {
                self.notice(
                    "Enter a starting volume from 0 to 100%, or leave it empty.",
                    None,
                );
                return;
            };
            let Ok(maximum) = percent(out.maximum.read(cx).value(), 1..=MAX_PLAYBACK_PERCENT)
            else {
                self.notice(
                    format!("Enter a limit from 1 to {MAX_PLAYBACK_PERCENT}%, or leave it empty."),
                    None,
                );
                return;
            };
            update.preferred_percent = preferred;
            update.maximum_percent = maximum;
        }
        let key = edit.key.clone();
        let original = edit.original.clone();
        if self.try_commit(
            |cfg| {
                if cfg
                    .endpoint_preferences
                    .get(&key)
                    .cloned()
                    .unwrap_or_default()
                    != original
                {
                    return Err(
                        "Device settings changed. Reopen the device to see the new settings.",
                    );
                }
                if update == EndpointPreferences::default() {
                    cfg.endpoint_preferences.remove(&key);
                } else {
                    cfg.endpoint_preferences.insert(key, update);
                }
                Ok(())
            },
            None,
        ) {
            if let Some(Dialog::Settings(s)) = self.dialog.as_mut() {
                s.device = None;
            }
            window.focus(&self.dialog_focus);
        }
    }

    fn device_draft(&mut self) -> Option<&mut EndpointPreferences> {
        let Dialog::Settings(s) = self.dialog.as_mut()? else {
            return None;
        };
        Some(&mut s.device.as_mut()?.draft)
    }
}

struct OutputDefaults {
    expanded: bool,
    preferred: Entity<TextInput>,
    maximum: Entity<TextInput>,
}

fn percent(value: &str, range: std::ops::RangeInclusive<u8>) -> Result<Option<u8>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let number = value
        .strip_suffix('%')
        .unwrap_or(value)
        .trim_end()
        .parse::<u8>()
        .map_err(|_| ())?;
    range.contains(&number).then_some(Some(number)).ok_or(())
}

impl OutputDefaults {
    fn new(prefs: &EndpointPreferences, cx: &mut Context<View>) -> Self {
        let mut field = |value: Option<u8>, hint: &str| {
            cx.new(|cx| TextInput::new(&value.map(|p| p.to_string()).unwrap_or_default(), hint, cx))
        };
        Self {
            expanded: false,
            preferred: field(prefs.preferred_percent, "Keep level"),
            maximum: field(prefs.maximum_percent, "Global"),
        }
    }

    fn panel(&self, view: &View, draft: &EndpointPreferences, cx: &Context<View>) -> Div {
        let inputs: Vec<_> = view
            .state
            .status
            .endpoints
            .iter()
            .filter(|ep| ep.kind == EndpointKind::Input && !view.state.hidden(&ep.node))
            .collect();
        let selected = draft.paired_input.as_ref();
        let index = inputs.iter().position(|e| Some(&e.node) == selected);
        let name = index.map_or_else(
            || selected.map_or("Keep input", |_| "Unavailable"),
            |i| view.state.endpoint_name(&inputs[i].node, &inputs[i].name),
        );
        let options = inputs.len() + 1;
        let step = |forward: bool| {
            let current = index.map_or(0, |i| i + 1);
            let next = if selected.is_some() && index.is_none() {
                0
            } else if forward {
                (current + 1) % options
            } else {
                (current + options - 1) % options
            };
            let key = next.checked_sub(1).map(|i| inputs[i].node.clone());
            let (id, icon, label) = if forward {
                ("input-next", icons::CHEVRON_RIGHT, "Next microphone")
            } else {
                ("input-prev", icons::CHEVRON_LEFT, "Previous microphone")
            };
            controls::icon_button(id, icon, label, true, cx, move |v, _, _| {
                if let Some(d) = v.device_draft() {
                    d.paired_input = key.clone();
                }
            })
        };
        column().gap_2()
            .child(setting_row("Starting volume", Some("On switching here · 0–100%"))
                .child(div().w(px(106.)).child(self.preferred.clone())))
            .child(setting_row("Maximum", Some("Also limited by Volume settings"))
                .child(div().w(px(106.)).child(self.maximum.clone())))
            .child(setting_row("Paired input", None)
                .child(row().min_w_0().gap_0().child(step(false))
                    .child(div().w(px(114.)).truncate().text_sm().text_center().child(name.to_owned()))
                    .child(step(true))))
            .child(subdued("Tributary applies these defaults when it switches outputs. Leave a level empty to keep the current setting.").text_xs())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_PLAYBACK_PERCENT, percent};
    #[test]
    fn empty_fields_retain_the_level_and_zero_requires_an_explicit_value() {
        assert_eq!(percent("", 0..=100), Ok(None));
        assert_eq!(percent(" 0% ", 0..=100), Ok(Some(0)));
        assert_eq!(percent("50 %", 1..=MAX_PLAYBACK_PERCENT), Ok(Some(50)));
        assert_eq!(percent("200%", 1..=MAX_PLAYBACK_PERCENT), Ok(Some(200)));
        for input in ["0", "201", "abc", "%", "-1", "100%%"] {
            assert!(percent(input, 1..=MAX_PLAYBACK_PERCENT).is_err());
        }
    }
}
