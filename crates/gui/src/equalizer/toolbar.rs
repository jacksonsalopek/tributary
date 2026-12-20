use super::*;
use crate::controls::{glyph, hint, icon_button};
use crate::mixer::menu::Menus;
use crate::theme::metrics::{CONTROL, GLYPH};
use tributary_sdk::mixer::EqDesign;
use tributary_sdk::spectrum::{FFT_SIZES, WindowFunction};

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
        let preset = EqPreset::ALL
            .into_iter()
            .find(|p| *eq == eq.design.preset(*p));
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
                            if v.write_eq(&key, &expected, expected.design.preset(p)) {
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
        let left = row()
            .gap_2()
            .child(power)
            .child(menu::divider())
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
                    .child(presets)
                    .child(menu::divider())
                    .child(tools),
            )
    }

    fn analyzer(&self, output: &PlaybackOutput, cx: &Context<Self>) -> Div {
        let key = &output.key;
        let channels = self.output_channels(key);
        let settings = self
            .pane
            .eq()
            .sessions
            .get(key)
            .map(|s| s.spectrum_settings)
            .unwrap_or_default();
        let channel = self.spectrum_channel(key);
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
                let traces = row().justify_between().child(heading("Spectrum")).child(
                    row().gap_1().children(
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
                            .h(px(28.))
                            .items_center()
                            .gap_1()
                            .px_2()
                            .rounded_md()
                            .bg(rgb(palette().control))
                            .when(active, |b| b.bg(rgb(colors.surface)).text_color(rgb(tint)))
                            .hover(|s| s.border_color(rgb(palette().muted)))
                            .child(div().rounded_full().size(px(6.)).bg(rgb(if active {
                                tint
                            } else {
                                palette().muted
                            })))
                            .child(label)
                        }),
                    ),
                );
                let sizes = menu::segments().children(FFT_SIZES.into_iter().map(|size| {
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
                    menu::segments().children(WindowFunction::ALL.into_iter().map(|window| {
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
                        .flex_1()
                    }));
                column()
                    .w(px(282.))
                    .p_2()
                    .gap_2()
                    .child(traces)
                    .when(output.eq_sample_rate.is_none(), |c| {
                        c.child(subdued("Pre and Post share the native output monitor.").text_xs())
                    })
                    .child(subdued("FFT size").text_xs())
                    .child(sizes)
                    .child(subdued("Window").text_xs())
                    .child(windows)
                    .when(channels > 1, |c| {
                        c.child(subdued("Channel").text_xs()).child(
                            menu::segments()
                                .flex_wrap()
                                .children((0..channels).map(|n| {
                                    let key = key.clone();
                                    let label = match (output.stereo_eq, n) {
                                        (true, 0) => "1 · Left".into(),
                                        (true, 1) => "2 · Right".into(),
                                        _ => (n + 1).to_string(),
                                    };
                                    menu::segment(
                                        ("spectrum-channel", n as usize),
                                        label,
                                        n == channel,
                                        cx,
                                        move |v| {
                                            v.pane.eq_mut().session(&key).spectrum_channel = n;
                                        },
                                    )
                                    .when(channels <= 4, |b| b.flex_1())
                                })),
                        )
                    })
            },
        )
    }

    fn output_gain(&self, output: &PlaybackOutput, eq: &Equalizer, cx: &Context<Self>) -> Div {
        if let Some(panel) = self.loudness_panel() {
            return panel;
        }
        let key = output.key.clone();
        let expected = eq.clone();
        let preamp = controls::action("eq-preamp", cx, move |v, window, cx| {
            let before = expected.clone();
            let key = key.clone();
            v.text_dialog(
                "Output preamp (−24 to +24 dB)",
                &expected.preamp_db.to_string(),
                move |v, text| {
                    let Some(db) = text.parse::<f64>().ok().filter(|v| PREAMP.contains(v)) else {
                        v.notice("Enter a preamp gain between −24 and +24 dB.", None);
                        return false;
                    };
                    let mut next = before.clone();
                    next.preamp_db = db;
                    v.write_eq(&key, &before, next)
                },
                window,
                cx,
            );
        })
        .rounded_md()
        .bg(rgb(palette().control))
        .px_2()
        .py_1()
        .hover(|s| s.bg(rgb(palette().hover)))
        .child(format!("{:+.1} dB", eq.preamp_db));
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
            .child(heading("Output gain").pb_1())
            .child(row().justify_between().child("Preamp").child(preamp))
            .child(
                row()
                    .child(div().flex_1().child("Auto trim"))
                    .when(eq.auto_headroom && eq.enabled, |r| {
                        r.child(subdued(format!("{:.1} dB", staging.compensation_db)).text_xs())
                    })
                    .child(compensation),
            )
            .child(
                subdued(format!(
                    "Static headroom {:+.1} dB{}",
                    staging.headroom_db,
                    if output.eq_sample_rate.is_some() {
                        ""
                    } else {
                        " · 48 kHz preview"
                    }
                ))
                .text_xs()
                .pb_2(),
            )
            .child(self.output_limiter(&output.key, ceiling, cx))
            .child(self.loudness_button(&output.key, cx))
            .when(output.eq_sample_rate.is_some(), |c| {
                c.child(self.pane.mix().level_details.clone())
            })
    }

    fn processing(&self, output: &PlaybackOutput, eq: &Equalizer, cx: &Context<Self>) -> Div {
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        let hints = self.show_workspace_hints();
        let delay = |design: EqDesign| {
            let frames = design.latency_frames();
            if frames == 0 {
                "0 ms".to_owned()
            } else {
                format!("{:.1} ms", frames as f64 * 1000. / f64::from(rate))
            }
        };
        self.menu(
            "eq-processing",
            Menu::Processing,
            cx,
            |b| {
                b.px_1().child(glyph(icons::PHASE)).when(hints, |b| {
                    b.tooltip(hint(format!(
                        "EQ processing · {} · {}",
                        eq.design.label(),
                        delay(eq.design)
                    )))
                })
            },
            || {
                let choices = [
                    (
                        EqDesign::Matched,
                        "Matched",
                        "Match treble curves across sample rates",
                    ),
                    (EqDesign::Classic, "Classic", "Use the original filters"),
                    (
                        EqDesign::Natural,
                        "Natural Phase",
                        "Follow analog phase with 4× oversampling",
                    ),
                    (
                        EqDesign::Linear,
                        "Linear Phase",
                        "Apply equal delay across frequencies",
                    ),
                    (
                        EqDesign::LinearHigh,
                        "Linear Phase · High",
                        "Use a longer filter for finer bass detail",
                    ),
                ];
                column()
                    .gap_0()
                    .w(px(248.))
                    .child(menu::title("EQ processing"))
                    .children(choices.into_iter().map(|(design, label, description)| {
                        let key = output.key.clone();
                        let expected = eq.clone();
                        let content = row().justify_between().child(label).child(
                            row()
                                .child(subdued(delay(design)).text_xs())
                                .when(eq.design != design, |r| {
                                    r.child(div().w(GLYPH).flex_shrink_0())
                                }),
                        );
                        menu::choice(label, content, eq.design == design, cx, move |v| {
                            let mut next = expected.clone();
                            next.design = design;
                            v.write_eq(&key, &expected, next);
                        })
                        .when(hints, |b| b.tooltip(hint(description)))
                    }))
                    .child(
                        subdued(format!(
                            "Added delay at {:.1} kHz{}",
                            rate as f64 / 1000.,
                            if output.eq_sample_rate.is_none() {
                                " · preview"
                            } else {
                                ""
                            }
                        ))
                        .text_xs()
                        .px_2()
                        .py_1(),
                    )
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
