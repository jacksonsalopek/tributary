use super::*;
use crate::controls::{glyph, icon_button};
use crate::mixer::menu::Menus;
use crate::theme::metrics::CONTROL;

const CARD_WIDTH: f32 = 516.;
const COMPACT_WIDTH: f32 = 458.;
const TALL_HEIGHT: f32 = 114.;

// Fixed silhouettes keep the curve centered and recognizable even at zero gain.
fn shape_icon(shape: FilterShape) -> gpui::Svg {
    glyph(match shape {
        FilterShape::Bell => icons::EQ_BELL,
        FilterShape::LowShelf => icons::EQ_LOW_SHELF,
        FilterShape::HighShelf => icons::EQ_HIGH_SHELF,
        FilterShape::LowCut => icons::EQ_LOW_CUT,
        FilterShape::HighCut => icons::EQ_HIGH_CUT,
        FilterShape::Notch => icons::EQ_NOTCH,
        FilterShape::BandPass => icons::EQ_BAND_PASS,
        FilterShape::AllPass => icons::EQ_ALL_PASS,
        FilterShape::TiltShelf => icons::EQ_TILT_SHELF,
    })
    .size(px(24.))
}

fn channel_icon(channel: EqChannel) -> gpui::Svg {
    glyph(match channel {
        EqChannel::Linked => icons::CHANNEL_STEREO,
        EqChannel::Left => icons::CHANNEL_LEFT,
        EqChannel::Right => icons::CHANNEL_RIGHT,
        EqChannel::Mid => icons::CHANNEL_MID,
        EqChannel::Side => icons::CHANNEL_SIDE,
    })
    .size(px(20.))
}

fn editor_bounds(size: gpui::Size<Pixels>) -> gpui::Bounds<Pixels> {
    // A stable target for repeat edits, even while dragging or switching bands.
    let width = (size.width - px(96.))
        .clamp(px(COMPACT_WIDTH), px(CARD_WIDTH))
        .min(size.width - px(12.));
    let tall = size.height >= px(340.) && width >= px(COMPACT_WIDTH);
    let height = px(if tall { TALL_HEIGHT } else { 88. });
    let inset = px(if tall { 14. } else { 6. });
    gpui::Bounds::new(
        gpui::point((size.width - width) * 0.5, size.height - height - inset),
        gpui::size(width, height),
    )
}

impl View {
    fn parameter(
        &self,
        key: &str,
        eq: &Equalizer,
        index: usize,
        param: Parameter,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = key.to_owned();
        let expected = eq.clone();
        let value = param.value(&eq.bands[index]);
        let display = param.display(&eq.bands[index]);
        let group = self.pane.eq().selection(&key);
        let dial_key = key.clone();
        let fraction = param.fraction(&eq.bands[index]) as f32;
        let tint = if eq.enabled && eq.bands[index].enabled {
            plot::color(index)
        } else {
            0x89909a
        };
        let compact = self.pane.eq().graph_width < px(COMPACT_WIDTH + 12.);
        let tall = self.pane.eq().graph_height.is_some_and(|h| h >= px(340.));
        let diameter = if compact {
            30.
        } else if tall {
            58.
        } else {
            42.
        };
        let resettable = matches!(param, Parameter::Gain | Parameter::Q);
        let dial = crate::dial::Dial::Band {
            fraction,
            tint,
            bipolar: matches!(param, Parameter::Gain),
        }
        .element(
            ("dial", param as usize),
            diameter,
            resettable,
            cx,
            move |v, position, reset, cx| {
                if reset {
                    if v.pane.eq().drag.as_ref().is_some_and(|d| d.finishing) {
                        v.preview_eq();
                    }
                    if let Some(before) = v.current_eq(&dial_key) {
                        let mut next = before.clone();
                        v.pane.eq().selection(&dial_key).reset(param, &mut next);
                        if before != next {
                            v.write_eq(&dial_key, &before, next);
                        }
                    }
                } else {
                    v.start_eq_drag(&dial_key, index, Gesture::Dial(param), position, cx);
                }
            },
        )
        .when(self.show_workspace_hints(), |d| {
            d.tooltip(controls::tooltip(
                format!("Drag to adjust {}", param.label()),
                resettable.then_some("Double-click to reset."),
            ))
        });
        let entry = controls::action(param.label(), cx, move |v, window, cx| {
            let key = key.clone();
            let expected = expected.clone();
            let group = group.clone();
            v.text_dialog(
                param.title(),
                format!("{:.5}", value)
                    .trim_end_matches('0')
                    .trim_end_matches('.'),
                move |v, text| {
                    let mut next = expected.clone();
                    if let Ok(n) = text.parse()
                        && group.adjust(param, &expected, &mut next, n)
                    {
                        return v.write_eq(&key, &expected, next);
                    }
                    v.notice(
                        format!("Enter a value in the range shown for {}.", param.label()),
                        None,
                    );
                    false
                },
                window,
                cx,
            );
        })
        .min_w_0()
        .rounded_md()
        .hover(|s| s.bg(rgb(palette().hover)))
        .when(compact, |d| {
            d.child(subdued(param.label()).text_xs().mb(px(3.)))
        })
        .when(!compact, |d| d.px_1())
        .child(
            heading(display)
                .text_size(px(if compact {
                    12.
                } else if tall {
                    15.
                } else {
                    13.
                }))
                .line_height(px(if tall && !compact { 20. } else { 16. })),
        );

        row()
            .flex_1()
            .justify_center()
            .gap(px(if compact { 4. } else { 0. }))
            .when(!compact, |d| {
                d.flex_col().child(
                    subdued(param.label())
                        .text_xs()
                        .line_height(px(14.))
                        .mb(px(5.)),
                )
            })
            .child(dial)
            .child(entry)
    }

    fn band_options(
        &self,
        output: &PlaybackOutput,
        eq: &Equalizer,
        i: usize,
        group: &Selection,
        cx: &Context<Self>,
    ) -> Div {
        let key = output.key.as_str();
        let band = eq.bands[i];
        let multiple = group.members.len() > 1;
        let dynamic = !multiple
            && ((eq.design.linear_len().is_none()
                && output.stereo_eq
                && band.channel == EqChannel::Linked
                && band.shape == FilterShape::Bell)
                || band.dynamic.is_some());
        let listen = !multiple
            && output.eq_sample_rate.is_some()
            && eq.enabled
            && !self
                .state
                .snapshot
                .as_ref()
                .is_some_and(|s| s.config.bypass_output_processing);

        let item =
            |button: gpui::Stateful<Div>, icon, label: &'static str, shortcut: &'static str| {
                button
                    .flex()
                    .h(CONTROL)
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded_md()
                    .hover(|s| s.bg(rgb(palette().hover)))
                    .child(row().w(px(20.)).justify_center().child(glyph(icon)))
                    .child(div().flex_1().child(label))
                    .child(subdued(shortcut).text_xs())
            };
        column()
            .gap_0()
            .w(px(223.))
            .when(listen, |c| {
                let label = if self.pane.eq().audition.is_some() {
                    "Stop audition"
                } else {
                    "Audition"
                };
                c.child(item(
                    controls::action("band-audition", cx, |v, w, cx| {
                        v.close_menu(w);
                        v.toggle_audition(cx);
                    }),
                    icons::HEADPHONES,
                    label,
                    "L",
                ))
            })
            .when(dynamic, |c| {
                let expected = eq.clone();
                let k = key.to_owned();
                c.child(item(
                    controls::action("dynamic-toggle", cx, move |v, _, _| {
                        v.toggle_dynamics(&k, &expected, i)
                    }),
                    if band.dynamic.is_some() {
                        icons::CHECK
                    } else {
                        icons::EQ_DYNAMIC
                    },
                    "Dynamic",
                    "Shift+D",
                ))
                .when(band.dynamic.is_some(), |c| {
                    c.child(self.dynamic_controls(output, eq, i, cx))
                })
            })
            .when(eq.bands.len() + group.members.len() <= MAX_BANDS, |c| {
                let k = key.to_owned();
                c.child(item(
                    controls::action("duplicate-band", cx, move |v, w, _| {
                        v.close_menu(w);
                        v.duplicate_band(&k);
                    }),
                    icons::DUPLICATE,
                    "Duplicate",
                    "Ctrl+D",
                ))
            })
            .child({
                let k = key.to_owned();
                let expected = eq.clone();
                item(
                    controls::action("remove-band", cx, move |v, w, _| {
                        v.close_menu(w);
                        v.remove_bands(&k, &expected);
                    }),
                    icons::TRASH,
                    "Delete",
                    "Del",
                )
            })
            .child(crate::ui::separator(gpui::Axis::Horizontal).my_1())
            .child(menu::title("Select band"))
            .children(eq.bands.iter().enumerate().map(|(n, b)| {
                let key = key.to_owned();
                let badge = div()
                    .size(px(20.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(if b.enabled { plot::color(n) } else { 0x909499 }))
                    .text_color(rgb(crate::theme::analyzer().surface))
                    .text_xs()
                    .child((n + 1).to_string());
                menu::choice(
                    ("band", n),
                    row()
                        .child(badge)
                        .child(b.shape.label())
                        .child(subdued(Parameter::Frequency.display(b)).text_xs()),
                    group.members.contains(&n),
                    cx,
                    move |v| v.pane.eq_mut().select_band(&key, n),
                )
            }))
    }

    pub(super) fn band_editor(
        &self,
        output: &PlaybackOutput,
        eq: &Equalizer,
        i: usize,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let key = output.key.as_str();
        let group = self.pane.eq().selection(key);
        if !group.visible || eq.bands.is_empty() {
            return None;
        }
        if matches!(&self.pane.eq().drag, Some(d) if matches!(d.gesture, Gesture::Graph(_))) {
            return None;
        }
        let bounds = editor_bounds(gpui::size(
            self.pane.eq().graph_width,
            self.pane.eq().graph_height?,
        ));
        let compact = bounds.size.width < px(COMPACT_WIDTH);
        let hints = self.show_workspace_hints();
        let band = eq.bands[i];
        let multiple = group.members.len() > 1;

        let picker = |b: gpui::Stateful<Div>, width| {
            b.min_w(px(width))
                .px(px(3.))
                .gap(px(5.))
                .justify_center()
                .border_color(rgb(palette().border))
        };
        let shape = self.menu(
            "shape",
            Menu::Shape,
            cx,
            |b| {
                picker(b, 68.)
                    .pl(px(14.))
                    .child(shape_icon(band.shape))
                    .when(!eq.design.supports(&band), |b| b.text_xs().child("Off"))
                    .when(hints, |b| b.tooltip(controls::hint("EQ Shape")))
            },
            || {
                column()
                    .w(px(170.))
                    .gap_0()
                    .child(menu::title("Filter shape"))
                    .children(
                        FilterShape::ALL
                            .into_iter()
                            .filter(|shape| {
                                *shape != FilterShape::AllPass || eq.design.linear_len().is_none()
                            })
                            .map(|shape| {
                                let key = key.to_owned();
                                let before = eq.clone();
                                let members = group.members.clone();
                                menu::choice(
                                    shape.label(),
                                    row().child(shape_icon(shape)).child(shape.label()),
                                    shape == band.shape,
                                    cx,
                                    move |v| {
                                        let mut next = before.clone();
                                        for &member in &members {
                                            next.bands[member].shape = shape;
                                        }
                                        v.write_eq(&key, &before, next);
                                    },
                                )
                            }),
                    )
            },
        );
        let unavailable = !output.stereo_eq
            && group
                .members
                .iter()
                .any(|&n| eq.bands[n].channel != EqChannel::Linked);
        let channel = self.menu(
            "band-channel",
            Menu::Channel,
            cx,
            |b| {
                picker(b, 46.)
                    .child(channel_icon(band.channel))
                    .when(unavailable, |b| b.text_xs().child("N/A"))
                    .when(hints, |b| {
                        b.tooltip(controls::hint(format!(
                            "Band channel · {}",
                            band.channel.label()
                        )))
                    })
            },
            || {
                column()
                    .w(px(186.))
                    .gap_0()
                    .child(menu::title("Band channel"))
                    .when(!output.stereo_eq, |c| {
                        c.child(
                            subdued("This output processes all channels together.")
                                .text_xs()
                                .px_2()
                                .pb_1(),
                        )
                    })
                    .children(
                        EqChannel::ALL
                            .into_iter()
                            .filter(|&channel| output.stereo_eq || channel == EqChannel::Linked)
                            .map(|channel| {
                                let key = key.to_owned();
                                let before = eq.clone();
                                let members = group.members.clone();
                                menu::choice(
                                    channel.label(),
                                    row().child(channel_icon(channel)).child(channel.label()),
                                    channel == band.channel && !unavailable,
                                    cx,
                                    move |v| {
                                        let mut next = before.clone();
                                        for &member in &members {
                                            next.bands[member].channel = channel;
                                        }
                                        v.write_eq(&key, &before, next);
                                    },
                                )
                            }),
                    )
            },
        );

        let k = key.to_owned();
        let before = eq.clone();
        let enable_members = group.members.clone();
        let power = controls::action("band-enabled", cx, move |v, _, _| {
            let mut next = before.clone();
            for &member in &enable_members {
                next.bands[member].enabled = !band.enabled;
            }
            v.write_eq(&k, &before, next);
        })
        .size(CONTROL)
        .flex_shrink_0()
        .flex()
        .justify_center()
        .items_center()
        .rounded_md()
        .hover(|s| s.bg(rgb(palette().hover)))
        .when(hints, |b| {
            b.tooltip(controls::hint(if band.enabled {
                "Bypass selected bands"
            } else {
                "Enable selected bands"
            }))
        })
        .child(
            glyph(icons::POWER)
                .size(px(18.))
                .when(band.enabled, |g| g.text_color(rgb(palette().accent_text))),
        );
        let audition = self.pane.eq().audition.as_ref();
        let options = self.menu(
            "band-options",
            Menu::BandOptions,
            cx,
            |b| {
                b.size(CONTROL)
                    .justify_center()
                    .px_0()
                    .when(hints, |b| b.tooltip(controls::hint("Band options")))
                    .child(glyph(icons::MORE).when(band.dynamic.is_some(), |g| {
                        g.text_color(rgb(palette().accent_text))
                    }))
            },
            || self.band_options(output, eq, i, &group, cx),
        );
        let dismiss = key.to_owned();
        let stop = audition.map(|listen| {
            icon_button(
                "stop-audition",
                icons::HEADPHONES,
                if listen.active {
                    "Stop audition (L)"
                } else {
                    "Cancel audition (L)"
                },
                hints,
                cx,
                |v, _, cx| v.toggle_audition(cx),
            )
            .bg(rgb(palette().selected))
        });
        let close = icon_button(
            "close-band",
            icons::CLOSE,
            "Close band controls (Esc)",
            hints,
            cx,
            move |v, _, _| v.pane.eq_mut().dismiss_band(&dismiss),
        );
        let activation = row().gap_1().child(power).when(multiple, |r| {
            r.child(subdued(format!("{} bands", group.members.len())).text_xs())
        });
        let knobs = row()
            .flex_1()
            .gap_0()
            .child(self.parameter(key, eq, i, Parameter::Frequency, cx))
            .when(band.shape.has_gain(), |r| {
                r.child(self.parameter(key, eq, i, Parameter::Gain, cx))
            })
            .child(self.parameter(key, eq, i, Parameter::Q, cx));
        let panel = row()
            .absolute()
            // Occlusion protects the graph underneath, but it also blocks
            // the root's move handler. Keep the same drag active on both sides.
            .occlude()
            .on_mouse_move(cx.listener(Self::move_eq))
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .rounded_xl()
            .shadow_lg()
            .border_1()
            .border_color(rgb(palette().border))
            .bg(rgb(palette().card))
            .gap_0()
            .px_1();
        if compact {
            return Some(
                panel
                    .flex_col()
                    .py_1()
                    .child(
                        row()
                            .w_full()
                            .gap_1()
                            .child(activation)
                            .child(shape)
                            .child(div().flex_1())
                            .children(stop)
                            .child(channel)
                            .child(options)
                            .child(close),
                    )
                    .child(knobs.w_full()),
            );
        }
        let side = || {
            column()
                .w(px(106.))
                .h_full()
                .items_center()
                .py_1()
                .when(bounds.size.height == px(TALL_HEIGHT), |c| c.gap_3())
                .when(bounds.size.height < px(TALL_HEIGHT), |c| c.gap_1())
        };
        let separator = || {
            div()
                .w(px(1.))
                .h(bounds.size.height - px(28.))
                .bg(rgb(palette().border))
        };
        Some(
            panel
                .child(side().child(activation.w_full()).child(shape))
                .child(separator())
                .child(knobs)
                .child(separator())
                .child(
                    side()
                        .child(
                            row()
                                .w_full()
                                .gap_1()
                                .justify_end()
                                .child(options)
                                .child(close),
                        )
                        // Keep the channel selector under More, even during audition.
                        .child(
                            row()
                                .w_full()
                                .pl(px(2.))
                                .gap(px(2.))
                                .child(div().w(CONTROL).children(stop))
                                .child(channel),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_stays_at_bottom_center_across_console_and_expanded_layouts() {
        for (w, h) in [(334., 224.), (578., 493.), (794., 245.), (1420., 760.)] {
            let graph = gpui::size(px(w), px(h));
            let editor = editor_bounds(graph);
            assert_eq!(editor.center().x, graph.width * 0.5);
            assert!(editor.left() >= px(6.));
            assert!((px(6.)..=px(14.)).contains(&(graph.height - editor.bottom())));
            assert!(editor.top() > graph.height * 0.5 + px(12.));
        }
    }
}
