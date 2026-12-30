use super::*;
use crate::controls::{glyph, hint, icon_button};
use crate::mixer::menu::Menus;
use crate::theme::metrics::{CONTROL, GLYPH};
use tributary_sdk::channels::{channel_label, endpoint_labels};
use tributary_sdk::mixer::{EqDesign, Oversampling};
use tributary_sdk::spectrum::{FFT_SIZES, WindowFunction};

fn analyzer_row(label: &'static str) -> Div {
    row().child(subdued(label).text_xs().w(px(64.)).flex_shrink_0())
}

fn latency(design: EqDesign, preference: Option<Oversampling>, rate: u32) -> (f64, &'static str) {
    let frames = design.latency_frames_at(rate, preference);
    let ms = frames as f64 * 1000. / f64::from(rate);
    let icon = match ms {
        0. => icons::LATENCY_NONE,
        ..20. => icons::LATENCY_LOW,
        ..80. => icons::LATENCY_MEDIUM,
        _ => icons::LATENCY_HIGH,
    };
    (ms, icon)
}

fn delay_label(ms: f64) -> String {
    if ms.fract() == 0. {
        format!("{ms:.0} ms")
    } else {
        format!("{ms:.1} ms")
    }
}

impl View {
    pub(super) fn eq_toolbar(
        &self,
        output: &PlaybackOutput,
        eq: &Equalizer,
        cx: &Context<Self>,
    ) -> Div {
        let key = &output.key;
        let hints = self.show_workspace_hints();
        let session = self.pane.eq().sessions.get(key);
        let mut history = row().gap_0();
        for (id, icon, description, direction) in [
            ("eq-undo", icons::UNDO, "Undo (Ctrl+Z)", Direction::Undo),
            (
                "eq-redo",
                icons::REDO,
                "Redo (Ctrl+Shift+Z)",
                Direction::Redo,
            ),
        ] {
            if session.is_some_and(|s| s.history.destination(direction).is_some()) {
                let key = key.clone();
                history = history.child(icon_button(
                    id,
                    icon,
                    description,
                    hints,
                    cx,
                    move |v, _, _| v.navigate_eq(&key, direction),
                ));
            } else {
                history = history.child(
                    div()
                        .id(id)
                        .size(CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(glyph(icon).opacity(0.35))
                        .when(hints, |b| b.tooltip(hint(description))),
                );
            }
        }
        let editing_b = session.is_some_and(|s| s.editing_b);
        let compare = menu::segments().children(
            [("eq-slot-a", "A", false), ("eq-slot-b", "B", true)]
                .into_iter()
                .map(|(id, label, slot_b)| {
                    let key = key.clone();
                    menu::segment(id, label, editing_b == slot_b, cx, move |v| {
                        v.compare_eq(&key, slot_b)
                    })
                    .when(hints, |b| {
                        b.tooltip(hint(format!("Compare EQ {label} ({label})")))
                    })
                }),
        );
        let bypass = key.clone();
        let before = eq.clone();
        let enabled = eq.enabled;
        let power = controls::action("eq-bypass", cx, move |v, _, _| {
            let mut next = before.clone();
            next.enabled = !next.enabled;
            v.write_eq(&bypass, &before, next);
        })
        .flex()
        .items_center()
        .gap_2()
        .px_1()
        .h(CONTROL)
        .rounded_md()
        .hover(|s| s.bg(rgb(palette().hover)))
        .when(hints, |b| {
            b.tooltip(hint(if enabled {
                "Bypass EQ on this output"
            } else {
                "Enable EQ on this output"
            }))
        })
        .child(
            glyph(icons::POWER)
                .size(px(18.))
                .when(enabled, |g| g.text_color(rgb(palette().accent_text))),
        )
        .child(
            heading(if !enabled {
                "EQ bypassed"
            } else if self.pane.eq().compact {
                "EQ"
            } else {
                "Parametric EQ"
            })
            .when(!enabled, |d| d.text_color(rgb(palette().muted))),
        );
        let preset = EqPreset::ALL.into_iter().find(|p| *eq == eq.preset(*p));
        let presets = self.menu(
            "eq-presets",
            Menu::Presets,
            cx,
            |b| {
                b.bg(rgb(palette().control))
                    .gap_2()
                    .when(!self.pane.eq().compact, |b| {
                        b.child(subdued("Preset").text_xs())
                    })
                    .child(
                        div()
                            .min_w(px(56.))
                            .text_center()
                            .child(preset.map_or("Custom", EqPreset::name)),
                    )
                    .when(hints, |b| b.tooltip(hint("EQ presets")))
            },
            || {
                column()
                    .gap_0()
                    .w(px(175.))
                    .child(menu::title("EQ presets"))
                    .children(EqPreset::ALL.into_iter().map(|p| {
                        let key = key.clone();
                        let expected = eq.clone();
                        menu::choice(p.name(), p.name(), preset == Some(p), cx, move |v| {
                            if v.write_eq(&key, &expected, expected.preset(p)) {
                                v.pane.eq_mut().session(&key).history.selection =
                                    Default::default();
                            }
                        })
                    }))
            },
        );
        let draw = key.clone();
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        let add = key.clone();
        let tools = row()
            .gap_1()
            .when(eq.bands.len() < MAX_BANDS, |r| {
                r.child(icon_button(
                    "add-band",
                    icons::ADD,
                    "Add a bell at 1 kHz",
                    hints,
                    cx,
                    move |v, _, _| v.add_band(&add, EqBand::new(FilterShape::Bell, 1000., 0.)),
                ))
            })
            .child(icon_button(
                "draw-target",
                icons::EDIT,
                "Draw target (D)",
                hints,
                cx,
                move |v, _, _| v.start_drawing(&draw, rate),
            ))
            .when(!self.pane.eq().expanded, |r| {
                r.child(icon_button(
                    "expand-eq",
                    icons::EXPAND,
                    "Expand EQ (Ctrl+E)",
                    hints,
                    cx,
                    |v, _, _| v.pane.eq_mut().expanded = true,
                ))
            });
        let narrow = self.pane.eq().narrow;
        let left = row()
            .gap_2()
            .when(narrow, |r| r.w_full())
            .child(power)
            .when(narrow, |r| r.child(div().flex_1()))
            .when(!narrow, |r| r.child(menu::divider()))
            .child(history)
            .child(compare);
        row()
            .px_2()
            .py_2()
            .gap_1()
            .flex_wrap()
            .justify_between()
            .child(left)
            .child(
                row()
                    .gap_2()
                    .when(narrow, |r| r.w_full().gap_1().justify_between())
                    .child(self.zoom_controls(output, cx))
                    .child(presets)
                    .child(menu::divider())
                    .child(tools),
            )
    }

    fn analyzer(&self, output: &PlaybackOutput, cx: &Context<Self>) -> Div {
        let key = &output.key;
        let settings = self
            .pane
            .eq()
            .sessions
            .get(key)
            .map(|s| s.spectrum_settings)
            .unwrap_or_default();
        let colors = crate::theme::analyzer();
        self.menu(
            "analyzer",
            Menu::Analyzer,
            cx,
            |b| {
                b.child(glyph(icons::ANALYZER).when(settings.traces.visible(), |g| {
                    g.text_color(rgb(palette().accent_text))
                }))
                .when(!self.pane.eq().compact, |b| {
                    b.child(if settings.traces.visible() {
                        "Analyzer"
                    } else {
                        "Analyzer off"
                    })
                })
                .when(self.pane.eq().compact && self.show_workspace_hints(), |b| {
                    b.tooltip(hint("Analyzer"))
                })
            },
            || {
                let traces = analyzer_row("Spectrum").child(
                    row().flex_1().gap_1().children(
                        [
                            ("Pre", colors.pre, settings.traces.pre, true),
                            ("Post", colors.post, settings.traces.post, false),
                        ]
                        .into_iter()
                        .map(|(label, tint, active, pre)| {
                            let key = key.clone();
                            controls::action(label, cx, move |v, _, _| {
                                let traces =
                                    &mut v.pane.eq_mut().session(&key).spectrum_settings.traces;
                                if pre {
                                    traces.pre = !traces.pre;
                                } else {
                                    traces.post = !traces.post;
                                }
                            })
                            .flex()
                            .flex_1()
                            .h(CONTROL)
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .gap_1()
                            .rounded_md()
                            .bg(rgb(palette().background))
                            .text_color(rgb(palette().muted))
                            .when(active, |b| {
                                b.bg(rgb(palette().control)).text_color(rgb(palette().text))
                            })
                            .hover(|s| s.border_color(rgb(palette().muted)))
                            .child(
                                div()
                                    .rounded_full()
                                    .size(px(7.))
                                    .border_1()
                                    .border_color(rgb(if active { tint } else { palette().muted }))
                                    .when(active, |d| d.bg(rgb(tint))),
                            )
                            .child(label)
                        }),
                    ),
                );
                let sizes = menu::segments()
                    .flex_1()
                    .children(FFT_SIZES.into_iter().map(|size| {
                        let key = key.clone();
                        menu::segment(
                            ("fft-size", size),
                            size.to_string(),
                            settings.size == size,
                            cx,
                            move |v| {
                                v.pane.eq_mut().session(&key).spectrum_settings.size = size;
                            },
                        )
                        .flex_1()
                    }));
                let windows =
                    menu::segments()
                        .flex_1()
                        .children(WindowFunction::ALL.into_iter().map(|window| {
                            let key = key.clone();
                            let label = match window {
                                WindowFunction::Hann => "Hann",
                                WindowFunction::Blackman => "Blackman",
                                WindowFunction::Rectangular => "Rectangular",
                            };
                            menu::segment(
                                window.name(),
                                label,
                                settings.window == window,
                                cx,
                                move |v| {
                                    v.pane.eq_mut().session(&key).spectrum_settings.window = window;
                                },
                            )
                            .flex_grow()
                        }));
                column()
                    .w(px(306.))
                    .p_2()
                    .gap_2()
                    .child(traces)
                    .when_some(self.analyzer_channels(output, cx), |c, channels| {
                        c.child(channels)
                    })
                    .child(analyzer_row("FFT size").child(sizes))
                    .child(analyzer_row("Window").child(windows))
            },
        )
    }

    fn analyzer_channels(&self, output: &PlaybackOutput, cx: &Context<Self>) -> Option<Div> {
        let key = &output.key;
        let channels = self.output_channels(key);
        if channels <= 1 {
            return None;
        }
        let active = self.spectrum_channel(key);
        let endpoint = self
            .state
            .status
            .endpoint(tributary_sdk::EndpointKind::Output, key);
        let names = endpoint_labels(endpoint, channels as usize);
        let stereo = output.stereo_eq && channels == 2;
        // Show short speaker positions directly. Keep numbered ports for large
        // interfaces, duplicate labels and names that would crowd the buttons.
        let named = stereo
            || (channels <= 8
                && names
                    .iter()
                    .enumerate()
                    .all(|(i, name)| name.len() <= 4 && !names[..i].contains(name)));
        let columns = if named && channels > 4 {
            channels.div_ceil(2)
        } else {
            channels.min(8)
        };
        let selector =
            menu::segments()
                .grid()
                .grid_cols(columns as u16)
                .children((0..channels).map(|n| {
                    let key = key.clone();
                    let label = match (stereo, n) {
                        (true, 0) => "Left".to_owned(),
                        (true, 1) => "Right".to_owned(),
                        _ if named => names[n as usize].clone(),
                        _ => (n + 1).to_string(),
                    };
                    menu::segment(
                        ("spectrum-channel", n as usize),
                        label,
                        n == active,
                        cx,
                        move |v| {
                            v.pane.eq_mut().session(&key).spectrum_channel = n;
                        },
                    )
                    .when(!stereo, |b| {
                        b.tooltip(hint(channel_label(n as usize, &names[n as usize])))
                    })
                }));
        Some(if named {
            analyzer_row("Channel").child(selector.flex_1())
        } else {
            let name = channel_label(active as usize, &names[active as usize]);
            column()
                .gap_1()
                .child(
                    row()
                        .justify_between()
                        .text_xs()
                        .child(subdued("Channel"))
                        .child(div().min_w_0().truncate().child(name)),
                )
                .child(selector)
        })
    }

    fn output_gain(&self, output: &PlaybackOutput, eq: &Equalizer, cx: &Context<Self>) -> Div {
        if let Some(panel) = self.loudness_panel() {
            return panel;
        }
        let key = output.key.clone();
        let expected = eq.clone();
        let preamp = menu::value(
            "eq-preamp",
            format!("{:+.1} dB", eq.preamp_db),
            "Output preamp (−24 to +24 dB)",
            eq.preamp_db.to_string(),
            None,
            cx,
            move |v, text| {
                let Some(db) = text.parse::<f64>().ok().filter(|v| PREAMP.contains(v)) else {
                    v.notice("Enter a preamp gain between −24 and +24 dB.", None);
                    return false;
                };
                let mut next = expected.clone();
                next.preamp_db = db;
                v.write_eq(&key, &expected, next)
            },
        );
        let key = output.key.clone();
        let before = eq.clone();
        let staging = self.pane.eq().gain_staging(
            eq,
            output.eq_sample_rate.unwrap_or(48_000),
            output.stereo_eq,
        );
        let compensation = controls::switch(
            "eq-compensation",
            eq.auto_headroom,
            "Apply a static trim for positive EQ gain",
            true,
            cx,
            move |v, _, _| {
                let mut next = before.clone();
                next.auto_headroom = !next.auto_headroom;
                v.write_eq(&key, &before, next);
            },
        );
        let ceiling = self
            .state
            .snapshot
            .as_ref()
            .and_then(|s| s.config.output_limiters.get(&output.key))
            .copied();
        column()
            .w(px(274.))
            .p_2()
            .gap_1()
            .child(row().justify_between().child("Preamp").child(preamp))
            .child(self.output_limiter(&output.key, ceiling, cx))
            .child(
                row()
                    .child(div().flex_1().child("Auto trim"))
                    .when(eq.auto_headroom && eq.enabled, |r| {
                        r.child(subdued(format!("{:.1} dB", staging.compensation_db)).text_xs())
                    })
                    .child(compensation),
            )
            .child(
                row()
                    .justify_between()
                    .text_xs()
                    .pb_1()
                    .id("headroom")
                    .tooltip(hint("Estimated headroom after EQ and trim"))
                    .child(subdued("Headroom"))
                    .child(subdued(if staging.headroom_db.abs() < 0.05 {
                        "0.0 dB".to_owned()
                    } else {
                        format!("{:+.1} dB", staging.headroom_db)
                    })),
            )
            .child(crate::ui::separator(gpui::Axis::Horizontal))
            .child(self.loudness_button(&output.key, cx))
            .when(output.eq_sample_rate.is_some(), |c| {
                c.child(self.pane.mix().level_details.clone())
            })
    }

    fn oversampling(&self, output: &PlaybackOutput, eq: &Equalizer, cx: &Context<Self>) -> Div {
        if eq.design.linear_len().is_some() {
            return menu::title("Linear Phase runs at 1×");
        }
        let choices = Oversampling::ALL.into_iter().map(|factor| {
            let key = output.key.clone();
            let expected = eq.clone();
            let active = eq.effective_oversampling() == factor;
            menu::segment(
                ("eq-oversampling", factor as usize),
                format!("{}×", factor as u32),
                active,
                cx,
                move |v| {
                    if active {
                        return;
                    }
                    let mut next = expected.clone();
                    next.oversampling = Some(factor);
                    v.write_eq(&key, &expected, next);
                },
            )
            .flex_1()
            .when(self.show_workspace_hints(), |b| {
                b.tooltip(hint(format!(
                    "{} frames of EQ delay",
                    factor.latency_frames()
                )))
            })
        });
        column()
            .gap_1()
            .p_2()
            .child(
                row()
                    .justify_between()
                    .text_xs()
                    .child(subdued("Oversampling"))
                    .child(subdued(format!("{} frames", eq.latency_frames()))),
            )
            .child(menu::segments().children(choices))
    }

    fn processing(&self, output: &PlaybackOutput, eq: &Equalizer, cx: &Context<Self>) -> Div {
        let hints = self.show_workspace_hints();
        self.menu(
            "eq-processing",
            Menu::Processing,
            cx,
            |b| {
                b.px_1().child(glyph(icons::PHASE)).when(hints, |b| {
                    b.tooltip(hint(format!(
                        "EQ processing · {} · {}×",
                        eq.design.label(),
                        eq.effective_oversampling() as u32
                    )))
                })
            },
            || {
                let rate = output.eq_sample_rate.unwrap_or(48_000);
                let choices = [
                    EqDesign::Matched,
                    EqDesign::Classic,
                    EqDesign::Natural,
                    EqDesign::LinearLow,
                    EqDesign::LinearMedium,
                    EqDesign::Linear,
                    EqDesign::LinearHigh,
                ];
                column()
                    .gap_0()
                    .w(px(232.))
                    .child(menu::title("EQ processing"))
                    .children(choices.into_iter().map(|design| {
                        let key = output.key.clone();
                        let expected = eq.clone();
                        let selected = eq.design == design;
                        let (ms, icon) = latency(design, eq.oversampling, rate);
                        let detail = match design {
                            EqDesign::LinearLow => {
                                Some("Best for broad mid and treble adjustments")
                            }
                            EqDesign::LinearMedium => {
                                Some("Broad curves · Narrow bass can lose detail")
                            }
                            EqDesign::LinearHigh => {
                                Some("Finer bass resolution · Longer pre-ringing")
                            }
                            EqDesign::Linear => Some("Standard resolution"),
                            _ => None,
                        };
                        let content = row()
                            .child(div().flex_1().child(design.label()))
                            .child(glyph(icon))
                            .when(!selected, |r| r.child(div().w(GLYPH).flex_shrink_0()));
                        menu::choice(design.label(), content, selected, cx, move |v| {
                            let mut next = expected.clone();
                            next.design = design;
                            v.write_eq(&key, &expected, next);
                        })
                        .tooltip(crate::controls::tooltip(
                            format!("{} EQ delay at {} Hz", delay_label(ms), rate),
                            detail,
                        ))
                    }))
                    .when(
                        eq.bands
                            .iter()
                            .any(|b| b.dynamic.is_some() || b.shape == FilterShape::AllPass),
                        |c| {
                            c.child(
                                subdued("Linear Phase bypasses dynamics and all-pass bands.")
                                    .text_xs()
                                    .px_2()
                                    .py_1(),
                            )
                        },
                    )
                    .child(crate::ui::separator(gpui::Axis::Horizontal).mt_1())
                    .child(self.oversampling(output, eq, cx))
            },
        )
    }

    pub(super) fn eq_footer(
        &self,
        output: &PlaybackOutput,
        eq: &Equalizer,
        cx: &Context<Self>,
    ) -> Div {
        let key = &output.key;
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        let range = self.graph_range(key, rate);
        let limited = self
            .state
            .snapshot
            .as_ref()
            .is_some_and(|s| s.config.output_limiters.contains_key(key));
        let bypassed = self
            .state
            .snapshot
            .as_ref()
            .is_some_and(|s| s.config.bypass_output_processing);
        let gain = if bypassed {
            0.
        } else {
            self.pane.eq().trim_db(eq, rate, output.stereo_eq)
        };
        let mut left = row()
            .gap_1()
            .child(self.analyzer(output, cx))
            .child(self.menu(
                "eq-view",
                Menu::View,
                cx,
                |b| {
                    b.child(if self.pane.eq().compact {
                        "View".to_owned()
                    } else {
                        format!("View  ±{} dB", range.span_db)
                    })
                },
                || self.viewport_controls(output, cx),
            ))
            .child(self.processing(output, eq, cx));
        let directional = eq.enabled
            && !bypassed
            && output.stereo_eq
            && eq
                .bands
                .iter()
                .any(|b| eq.design.supports(b) && b.active() && b.channel != EqChannel::Linked);
        if directional {
            let right = self
                .pane
                .eq()
                .sessions
                .get(key)
                .is_some_and(|s| s.right_input);
            left = left.flex_wrap().child(menu::segments().children(
                [("L", false), ("R", true)].into_iter().map(|(name, r)| {
                    let key = key.clone();
                    menu::segment(name, name, right == r, cx, move |v| {
                        v.pane.eq_mut().session(&key).right_input = r
                    })
                    .when(self.show_workspace_hints(), |b| {
                        b.tooltip(hint(format!("Response from {name}")))
                    })
                }),
            ));
        }
        let right = row()
            .gap_1()
            .flex_1()
            .justify_end()
            .when(!directional || !self.pane.eq().compact, |r| {
                r.child(self.pane.mix().output_vu.clone())
            })
            .when(output.eq_sample_rate.is_some(), |r| {
                r.child(self.pane.mix().output_levels.clone())
            })
            .child(self.menu(
                "eq-output",
                Menu::Gain,
                cx,
                |b| {
                    b.when(limited && !bypassed, |b| {
                        b.child(div().size(px(6.)).rounded_full().bg(rgb(palette().accent)))
                    })
                    .when(self.show_workspace_hints(), |b| {
                        b.tooltip(hint("Output gain, limiter and levels"))
                    })
                    .child(if self.pane.eq().compact {
                        "Output".to_owned()
                    } else {
                        format!("Output  {gain:+.1} dB")
                    })
                },
                || self.output_gain(output, eq, cx),
            ))
            .child(self.menu(
                "eq-help",
                Menu::Help,
                cx,
                |b| {
                    b.px_1()
                        .child(glyph(icons::HELP))
                        .when(self.show_workspace_hints(), |b| {
                            b.tooltip(hint("EQ shortcuts"))
                        })
                },
                shortcuts,
            ));
        row()
            .flex_wrap()
            .justify_between()
            .gap_1()
            .px_2()
            .py_1()
            .text_xs()
            .border_t_1()
            .border_color(rgb(palette().border))
            .child(left)
            .child(right)
    }
}

fn shortcuts() -> Div {
    column()
        .w(px(274.))
        .p_2()
        .gap_1()
        .child(heading("EQ shortcuts").pb_1())
        .children(
            [
                ("Edit band", "Click handle"),
                ("Close controls", "Esc"),
                ("Add band", "Double-click graph"),
                ("Adjust Q", "Scroll on band"),
                ("Select multiple", "Shift + click"),
                ("Select all", "Ctrl + A"),
                ("Fine adjustment", "Ctrl + drag"),
                ("Lock axis", "Alt + drag"),
                ("Duplicate", "Ctrl + D"),
                ("Audition", "L"),
                ("Dynamics", "Shift + D"),
                ("Draw target", "D"),
                ("Expand EQ", "Ctrl + E"),
                ("Full screen", "F11"),
            ]
            .into_iter()
            .map(|(label, key)| {
                row()
                    .justify_between()
                    .text_xs()
                    .line_height(px(16.))
                    .child(label)
                    .child(subdued(key))
            }),
        )
}
