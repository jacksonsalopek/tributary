//! Hardware labels are presentation preferences. Keep the original node
//! name in view when two interfaces report the same model.
use super::*;
use crate::{glyph, icons};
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
                                    s.device = Some(Edit {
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
                        .child(edit.editor(default, cx));
                }
                group = group.child(card);
            }
            if empty {
                group = group.child(subdued("No connected devices").text_sm());
            }
            page = page.child(group);
        }
        page.child(subdued("Hidden devices stay connected. Current selections and existing routes remain available.").text_xs())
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

    fn editor(&self, default: &'static str, cx: &Context<View>) -> Div {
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
            .child(
                row()
                    .child(subdued("Hide in pickers").text_sm())
                    .child(hide)
                    .child(div().flex_1())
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
