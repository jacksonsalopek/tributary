mod alerts;
mod devices;
use crate::ui::{self, LabelRow, setting_label};
use crate::{
    Dialog, TextInput, View, column, controls, heading, hint, palette, primary, row, subdued,
    switch,
    theme::{self, ColorMode, ThemeSource},
};
pub(crate) use devices::endpoint_icon;
use gpui::{Context, Div, Entity, FontWeight, Stateful, Window, div, prelude::*, px, rgb};
use tributary_sdk::{mixer::MAX_PLAYBACK_PERCENT, model::Preferences};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    General,
    Appearance,
    Devices,
    Volume,
    Diagnostics,
}

pub(super) struct Settings {
    tab: Tab,
    device: Option<devices::Edit>,
    preview: Option<alerts::Preview>,
    details: bool,
    pub(super) general: Option<Preferences>,
    color_input: Entity<TextInput>,
    color_text: String,
}

const PRESETS: [(&str, u32); 6] = [
    ("Teal", 0x77dfd3),
    ("Blue", 0x78acff),
    ("Violet", 0xb294f5),
    ("Rose", 0xf193b6),
    ("Amber", 0xf3bc70),
    ("Green", 0x9acc8c),
];

fn parse_color(value: &str) -> Option<u32> {
    let value = value.trim();
    let digits = value.strip_prefix('#').unwrap_or(value);
    (digits.len() == 6 && digits.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

fn divider() -> Div {
    ui::separator(gpui::Axis::Horizontal)
}

fn setting_row(label: &'static str, detail: Option<&'static str>) -> Div {
    ui::labeled_row(label, LabelRow::Setting(detail))
}

fn segments() -> Div {
    ui::action_group(ui::Group::Settings)
}

fn segment(
    id: impl Into<gpui::ElementId>,
    label: impl IntoElement,
    active: bool,
    cx: &Context<View>,
    choose: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
) -> Stateful<Div> {
    controls::action(id, cx, choose)
        .flex()
        .items_center()
        .justify_center()
        .flex_1()
        .min_w_0()
        .h(px(29.))
        .px_1()
        .rounded_sm()
        .text_xs()
        .whitespace_nowrap()
        .font_weight(FontWeight::MEDIUM)
        .child(label)
        .when(active, |item| {
            item.bg(rgb(palette().panel))
                .border_color(rgb(palette().border))
                .text_color(rgb(palette().text))
        })
        .when(!active, |item| {
            item.text_color(rgb(palette().muted))
                .hover(|style| style.bg(rgb(palette().hover)))
        })
        .focus(|style| style.border_color(rgb(palette().text)))
}

impl Settings {
    pub(super) fn new(general: Option<Preferences>, cx: &mut Context<View>) -> Self {
        let color_text = format!("#{:06X}", theme::preferences().primary);
        let color_input = cx.new(|cx| TextInput::new(&color_text, "#RRGGBB", cx));
        cx.observe(&color_input, |view, input, cx| {
            let Some(Dialog::Settings(settings)) = &mut view.dialog else {
                return;
            };
            let text = input.read(cx).value();
            if input != settings.color_input || text == settings.color_text {
                return;
            }
            settings.color_text = text.to_owned();
            if settings.tab == Tab::Appearance
                && !theme::preferences().system
                && let Some(color) = parse_color(text)
            {
                view.change_appearance(cx, |prefs| prefs.primary = color);
            }
            cx.notify();
        })
        .detach();
        Self {
            device: None,
            preview: None,
            details: false,
            tab: if general.is_some() {
                Tab::General
            } else {
                Tab::Appearance
            },
            general,
            color_input,
            color_text,
        }
    }

    pub(super) fn render(&self, view: &View, compact: bool, cx: &Context<View>) -> Div {
        let tabs = [
            (Tab::General, "tab-general", "General"),
            (Tab::Appearance, "tab-appearance", "Appearance"),
            (Tab::Devices, "tab-devices", "Devices"),
            (Tab::Volume, "tab-volume", "Volume"),
            (Tab::Diagnostics, "tab-diagnostics", "Diagnostics"),
        ];
        let tab_bar = row()
            .gap_2()
            .flex_wrap()
            .border_b_1()
            .border_color(rgb(palette().border))
            .children(tabs.into_iter().map(|(tab, id, label)| {
                let active = self.tab == tab;
                let underline = div()
                    .h(px(2.))
                    .w_full()
                    .when(active, |line| line.bg(rgb(palette().accent)));
                controls::action(id, cx, move |view, _, _| {
                    if let Some(Dialog::Settings(settings)) = &mut view.dialog {
                        settings.tab = tab;
                        settings.preview = None;
                    }
                })
                .h(px(33.))
                .rounded_sm()
                .px_1()
                .flex()
                .flex_col()
                .justify_between()
                .text_color(rgb(if active {
                    palette().text
                } else {
                    palette().muted
                }))
                .hover(|style| style.text_color(rgb(palette().text)))
                .child(heading(label).mt(px(2.)))
                .child(underline)
            }));
        let page = match self.tab {
            Tab::Devices => self.devices(view, cx),
            Tab::Volume => self.volume_page(view, cx),
            Tab::Diagnostics => column()
                .py_2()
                .gap_2()
                .child(heading(if view.state.reconnecting {
                    "Reconnecting to the audio service…"
                } else if view.state.status.connected {
                    "PipeWire connected"
                } else {
                    "PipeWire disconnected"
                }))
                .when(
                    view.state.status.error.is_some() || view.state.last_failure.is_some(),
                    |col| {
                        let label = if self.details {
                            "Hide technical details"
                        } else {
                            "Show technical details"
                        };
                        col.child(controls::button(
                            "diagnostic-details",
                            label,
                            cx,
                            |v, _, _| {
                                if let Some(Dialog::Settings(s)) = v.dialog.as_mut() {
                                    s.details = !s.details;
                                }
                            },
                        ))
                        .when(self.details, |col| {
                            col.when_some(view.state.status.error.as_ref(), |c, error| {
                                c.child(subdued(error.clone()).text_xs())
                            })
                            .when_some(
                                view.state.last_failure.as_ref(),
                                |c, error| {
                                    c.child(heading("Last failed operation"))
                                        .child(subdued(error.to_string()).text_xs())
                                },
                            )
                        })
                    },
                )
                .children(
                    view.state
                        .status
                        .endpoints
                        .iter()
                        .map(|e| subdued(format!("{} · {}", e.name, e.node)).text_xs()),
                ),
            Tab::Appearance => self.appearance_page(compact, cx),
            Tab::General => match &self.general {
                Some(prefs) if view.state.snapshot.is_some() => self.general_page(prefs, cx),
                _ => subdued("General settings are available when the audio service is connected.")
                    .py_2(),
            },
        };
        column()
            .gap_4()
            .when(compact, |body| body.gap_2())
            .child(tab_bar)
            .child(page)
    }

    fn general_page(&self, prefs: &Preferences, cx: &Context<View>) -> Div {
        let saved = prefs.clone();
        let step = |increase: bool| {
            let (id, label, description, next) = if increase {
                (
                    "more",
                    "+",
                    "More channels",
                    prefs.default_channels.saturating_add(2).min(64),
                )
            } else {
                (
                    "fewer",
                    "−",
                    "Fewer channels",
                    prefs.default_channels.saturating_sub(2).max(2),
                )
            };
            let control = if next != prefs.default_channels {
                controls::action(id, cx, move |view, _, _| {
                    if let Some(prefs) = view.general_draft() {
                        prefs.default_channels = next;
                    }
                })
                .hover(|style| style.bg(rgb(palette().hover)))
                .tooltip(hint(description))
            } else {
                div().id(id).text_color(rgb(palette().muted)).opacity(0.45)
            };
            control
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .child(label)
        };
        column()
            .gap_0()
            .child(setting_row("Open at login", None).child(switch(
                "login",
                prefs.start_at_login,
                "Open at login",
                true,
                cx,
                |view, _, _| {
                    if let Some(p) = view.general_draft() {
                        p.start_at_login = !p.start_at_login;
                    }
                },
            )))
            .child(divider())
            .child(setting_row("Show system tray icon", None).child(switch(
                "tray",
                prefs.show_tray,
                "Show system tray icon",
                true,
                cx,
                |view, _, _| {
                    if let Some(p) = view.general_draft() {
                        p.show_tray = !p.show_tray;
                    }
                },
            )))
            .child(divider())
            .child(setting_row("Keep faders beside EQ", None).child(switch(
                "inline-faders",
                prefs.inline_faders,
                "Keep faders beside EQ and scroll through channels horizontally",
                true,
                cx,
                |view, _, _| {
                    if let Some(p) = view.general_draft() {
                        p.inline_faders = !p.inline_faders;
                    }
                },
            )))
            .child(divider())
            .child(
                setting_row("Default output channels", None).child(
                    row()
                        .gap_0()
                        .rounded_md()
                        .bg(rgb(palette().control))
                        .child(step(false))
                        .child(
                            div()
                                .w(px(26.))
                                .text_center()
                                .child(prefs.default_channels.to_string()),
                        )
                        .child(step(true)),
                ),
            )
            .child(primary(
                controls::action("save-preferences", cx, move |view, window, cx| {
                    if view.save_preferences(saved.clone(), cx) {
                        view.dialog = None;
                        window.focus(&view.focus);
                    }
                })
                .child("Save"),
            ))
    }

    fn volume_page(&self, view: &View, cx: &Context<View>) -> Div {
        let Some(doc) = &view.state.snapshot else {
            return subdued("Reconnect to change playback controls.");
        };
        let prefs = doc.config.playback_volume;
        let mut limits = vec![100, 125, 150, 175, MAX_PLAYBACK_PERCENT];
        // Keep older and imported caps visible until the user picks a preset.
        if let Err(i) = limits.binary_search(&prefs.maximum_percent) {
            limits.insert(i, prefs.maximum_percent);
        }
        let options = limits.into_iter().map(|maximum| {
            segment(
                ("playback-limit", usize::from(maximum)),
                format!("{maximum}%"),
                prefs.maximum_percent == maximum,
                cx,
                move |v, _, _| {
                    v.commit(|cfg| cfg.playback_volume.maximum_percent = maximum, None);
                },
            )
        });
        column()
            .child(setting_row("Show volume in dB",None).child(switch(
                "show-db",prefs.decibels,"Show playback gain in decibels",true,cx,|v,_,_|{
                    v.commit(|cfg| cfg.playback_volume.decibels = !cfg.playback_volume.decibels, None);
                }
            )))
            .child(divider())
            .child(setting_label("Maximum playback volume"))
            .child(segments().children(options))
            .child(subdued("Above 100%, boost can cause clipping. This limit applies to new adjustments in Mixer, Quick Mixer, the tray and shortcuts. Current levels and other apps’ controls stay unchanged.").text_xs())
            .child(divider())
            .child(self.system_sounds(view, &doc.config, cx))
    }

    fn appearance_page(&self, compact: bool, cx: &Context<View>) -> Div {
        let prefs = theme::preferences();
        let sources = [
            (ThemeSource::Auto, "source-auto", "Automatic"),
            (ThemeSource::Hyprland, "source-hyprland", "Hyprland"),
            (ThemeSource::Omarchy, "source-omarchy", "Omarchy"),
            (ThemeSource::Gtk, "source-gtk", "GTK"),
        ];
        let modes = [
            (ColorMode::Light, "mode-light", "Light"),
            (ColorMode::Dark, "mode-dark", "Dark"),
            (ColorMode::Match, "mode-match", "Match"),
        ];
        let color_choice = if prefs.system {
            column()
                .gap_2()
                .child(setting_label("Theme source"))
                .child(
                    segments().children(sources.into_iter().map(|(source, id, label)| {
                        segment(id, label, source == prefs.source, cx, move |view, _, cx| {
                            view.change_appearance(cx, |prefs| prefs.source = source);
                        })
                    })),
                )
                .when(!theme::source_available(prefs.source), |group| {
                    group.child(
                        subdued("Using built-in colors until this source is available.").text_xs(),
                    )
                })
        } else {
            self.primary_color(prefs, cx)
        };
        column()
            .gap_3()
            .when(compact, |page| page.gap_1())
            .child(setting_row("Use system theming", None).child(switch(
                "use-system-theming",
                prefs.system,
                "Use system theming",
                true,
                cx,
                |view, _, cx| {
                    view.change_appearance(cx, |prefs| prefs.system = !prefs.system);
                },
            )))
            .child(color_choice.pb_1())
            .child(divider())
            .child(
                setting_row("Color mode", None).child(segments().w(px(166.)).children(
                    modes.into_iter().map(|(mode, id, label)| {
                        segment(id, label, mode == prefs.mode, cx, move |view, _, cx| {
                            view.change_appearance(cx, |prefs| prefs.mode = mode);
                        })
                        .when(mode == ColorMode::Match, |item| {
                            item.tooltip(hint("Match the system appearance"))
                        })
                    }),
                )),
            )
            .child(divider())
            .child(
                setting_row(
                    "Minimal color",
                    Some("Use grayscale controls and a single color for VU meters."),
                )
                .child(switch(
                    "minimal-color",
                    prefs.minimal,
                    "Minimal color",
                    true,
                    cx,
                    |view, _, cx| {
                        view.change_appearance(cx, |prefs| prefs.minimal = !prefs.minimal);
                    },
                )),
            )
    }

    fn primary_color(&self, prefs: theme::Preferences, cx: &Context<View>) -> Div {
        // Keep the exact color editable in Minimal Color without a row of colored presets.
        let swatches = row()
            .gap_1()
            .children(PRESETS.into_iter().map(|(name, color)| {
                controls::action(name, cx, move |view, _, cx| {
                    if view.change_appearance(cx, |prefs| prefs.primary = color)
                        && let Some(Dialog::Settings(settings)) = &view.dialog
                    {
                        settings.color_input.update(cx, |input, cx| {
                            input.set_value(&format!("#{color:06X}"), cx)
                        });
                    }
                })
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .when(prefs.primary == color, |swatch| {
                    swatch.border_color(rgb(palette().text))
                })
                .child(div().size(px(18.)).rounded_full().bg(rgb(color)))
                .tooltip(hint(name))
            }));
        column()
            .gap_2()
            .child(setting_label("Primary color"))
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .when(!prefs.minimal, |line| line.child(swatches))
                    .child(
                        row()
                            .gap_2()
                            .when(
                                prefs.minimal
                                    || !PRESETS.iter().any(|(_, color)| *color == prefs.primary),
                                |line| {
                                    line.child(
                                        div()
                                            .size(px(16.))
                                            .rounded_full()
                                            .border_1()
                                            .border_color(rgb(palette().muted))
                                            .bg(rgb(prefs.primary)),
                                    )
                                },
                            )
                            .child(div().w(px(106.)).child(self.color_input.clone())),
                    ),
            )
            .when(parse_color(&self.color_text).is_none(), |group| {
                group.child(subdued("Enter six hex digits, such as #77DFD3.").text_xs())
            })
    }
}

impl View {
    fn general_draft(&mut self) -> Option<&mut Preferences> {
        let Dialog::Settings(settings) = self.dialog.as_mut()? else {
            return None;
        };
        settings.general.as_mut()
    }

    fn change_appearance(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut theme::Preferences),
    ) -> bool {
        let mut prefs = theme::preferences();
        change(&mut prefs);
        if let Err(error) = theme::set_preferences(prefs, cx) {
            self.notice(error, None);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::parse_color;

    #[test]
    fn a_custom_primary_color_needs_a_complete_rgb_triplet() {
        assert_eq!(parse_color(" #a1B2c3 "), Some(0xa1b2c3));
        assert_eq!(parse_color("000000"), Some(0));
        for invalid in [
            "#",
            "#abc",
            "+01234",
            "0x123456",
            "#112233ff",
            "12345g",
            "１２３",
        ] {
            assert_eq!(parse_color(invalid), None);
        }
    }
}
