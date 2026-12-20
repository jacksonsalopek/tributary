use super::{View, column, controls, heading, icons, menu, row, subdued};
use gpui::{Context, Div, KeyDownEvent, Window, prelude::*, px};
use tributary_sdk::mixer::PlaybackOutput;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Viewport {
    pub low: f64,
    pub high: f64,
    pub span_db: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            low: 20.,
            high: 20_000.,
            span_db: 18.,
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Low,
    High,
}

fn frequency_label(hz: f64) -> String {
    if hz >= 1000. {
        format!("{} kHz", hz.round() / 1000.)
    } else {
        format!("{} Hz", (hz * 100.).round() / 100.)
    }
}

impl Viewport {
    pub fn upper(rate: u32) -> f64 {
        (0.49 * f64::from(rate)).clamp(21., 20_000.)
    }

    pub fn at_rate(mut self, rate: u32) -> Self {
        let high = Self::upper(rate);
        // A range above a newly negotiated Nyquist follows its upper edge.
        if self.high > high {
            self.low = (self.low * high / self.high).max(20.);
            self.high = high;
        }
        self
    }

    pub fn fraction(self, hz: f64) -> f64 {
        (hz / self.low).ln() / (self.high / self.low).ln()
    }
    pub fn frequency(self, fraction: f64) -> f64 {
        self.low * (self.high / self.low).powf(fraction)
    }

    /// Zoom around the pointer, preserving its frequency until an edge is hit.
    pub fn zoom(self, hz: f64, factor: f64, rate: u32) -> Self {
        let upper = Self::upper(rate);
        let anchor = hz.clamp(self.low, self.high);
        let full = (upper / 20.).ln();
        let span = ((self.high / self.low).ln() * factor).clamp((2f64.ln() / 12.).min(full), full);
        if span >= full {
            return Self {
                low: 20.,
                high: upper,
                ..self
            };
        }
        let low = (anchor.ln() - self.fraction(anchor) * span)
            .clamp(20f64.ln(), (upper.ln() - span).max(20f64.ln()));
        Self {
            low: low.exp().max(20.),
            high: (low + span).exp().min(upper),
            ..self
        }
    }

    pub fn pan(self, fraction: f64, rate: u32) -> Self {
        let ratio = self.high / self.low;
        let high_limit = Self::upper(rate);
        let low = (self.low * ratio.powf(fraction)).clamp(20., (high_limit / ratio).max(20.));
        Self {
            low,
            high: (low * ratio).min(high_limit),
            ..self
        }
    }

    fn set_range(&mut self, edge: Edge, text: &str, rate: u32) -> bool {
        // Each field also accepts a pasted pair so disjoint ranges can be set in one edit.
        let mut fields = text.split_whitespace().map(|v| v.parse::<f64>());
        let (low, high) = match (fields.next(), fields.next(), fields.next()) {
            (Some(Ok(low)), Some(Ok(high)), None) => (low, high),
            (Some(Ok(hz)), None, None) => match edge {
                Edge::Low => (hz, self.high),
                Edge::High => (self.low, hz),
            },
            _ => return false,
        };
        if low < 20.
            || high > Self::upper(rate)
            || !(high / low >= 2f64.powf(1. / 12.) && low.is_finite() && high.is_finite())
        {
            return false;
        }
        self.low = low;
        self.high = high;
        true
    }
}

impl View {
    pub(super) fn graph_range(&self, key: &str, rate: u32) -> Viewport {
        self.pane
            .eq()
            .ranges
            .get(key)
            .copied()
            .unwrap_or_default()
            .at_rate(rate)
    }

    fn scale_graph(&mut self, key: &str, rate: u32, factor: f64) {
        let range = self.graph_range(key, rate);
        let anchor = self
            .current_eq(key)
            .and_then(|eq| {
                eq.bands
                    .get(self.pane.eq().selected(key))
                    .map(|b| b.frequency)
            })
            .filter(|hz| (range.low..=range.high).contains(hz))
            .unwrap_or_else(|| range.frequency(0.5));
        self.pane
            .eq_mut()
            .ranges
            .insert(key.into(), range.zoom(anchor, factor, rate));
    }

    fn close_expanded(&mut self, window: &Window) {
        self.pane.eq_mut().expanded = false;
        if self.pane.eq().entered_fullscreen && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        self.pane.eq_mut().entered_fullscreen = false;
    }

    pub(crate) fn graph_view_key(&mut self, e: &KeyDownEvent, window: &Window) -> bool {
        if self.dialog.is_some() || self.pane.eq().dragging() || self.pane.eq().drawing.is_some() {
            return false;
        }
        let Some(mixer) = &self.state.status.mixer else {
            return false;
        };
        let Some(output) = mixer
            .outputs
            .iter()
            .find(|o| Some(&o.key) == mixer.selected_output.as_ref())
        else {
            return false;
        };
        let key = output.key.clone();
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        let modifiers = e.keystroke.modifiers;
        if modifiers.alt || modifiers.platform {
            return false;
        }
        match (e.keystroke.key.as_str(), modifiers.control) {
            ("e", true) => {
                if self.pane.eq().expanded {
                    self.close_expanded(window);
                } else {
                    self.pane.eq_mut().expanded = true;
                }
            }
            ("f11", false) => {
                self.pane.eq_mut().expanded = true;
                self.pane.eq_mut().entered_fullscreen = !window.is_fullscreen();
                window.toggle_fullscreen();
            }
            ("=" | "+" | "equal" | "plus", true) => self.scale_graph(&key, rate, 0.67),
            ("-" | "minus", true) => self.scale_graph(&key, rate, 1.5),
            ("0", true) => {
                self.pane.eq_mut().ranges.remove(&key);
            }
            ("escape", false)
                if self.pane.eq().expanded && !self.pane.eq().selection(&key).visible =>
            {
                self.close_expanded(window)
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn expanded_eq(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        self.pane.eq_mut().compact = window.viewport_size().width < px(730.);
        let mixer = self.state.status.mixer.as_ref()?;
        let output = mixer
            .outputs
            .iter()
            .find(|o| Some(&o.key) == mixer.selected_output.as_ref())?;
        let range = self.graph_range(&output.key, output.eq_sample_rate.unwrap_or(48_000));
        self.pane
            .mix()
            .output_spectrum
            .update(cx, |s, cx| s.set_viewport(range, cx));
        if !self.pane.eq().expanded {
            return None;
        }
        let eq = self
            .state
            .snapshot
            .as_ref()?
            .config
            .output_equalizer(&output.key);
        let compact = self.pane.eq().compact;
        self.pane.eq_mut().set_graph_size(
            window.viewport_size().width - px(18.),
            (window.viewport_size().height - px(if compact { 188. } else { 148. })).max(px(260.)),
        );
        let hints = self.show_workspace_hints();
        let header = row()
            .px_3()
            .py_2()
            .child(controls::icon_button(
                "eq-return",
                icons::BACK,
                "Back to Mixer (Ctrl+E)",
                hints,
                cx,
                |v, w, _| v.close_expanded(w),
            ))
            .child(heading(output.name.clone()).min_w_0().truncate().flex_1())
            .child(controls::icon_button(
                "eq-fullscreen",
                icons::EXPAND,
                if window.is_fullscreen() {
                    "Exit full screen (F11)"
                } else {
                    "Full screen (F11)"
                },
                hints,
                cx,
                |v, w, _| {
                    v.pane.eq_mut().entered_fullscreen = !w.is_fullscreen();
                    w.toggle_fullscreen();
                },
            ));
        Some(
            column().size_full().gap_0().child(header).child(
                column()
                    .id("expanded-eq-scroll")
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .child(self.equalizer_panel(output, eq, |graph| graph, cx)),
            ),
        )
    }

    pub(super) fn viewport_controls(&self, output: &PlaybackOutput, cx: &Context<Self>) -> Div {
        let key = output.key.clone();
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        let range = self.graph_range(&key, rate);
        let mut zoom = row().gap_0();
        for (id, icon, hint, factor) in [
            ("zoom-out", icons::ZOOM_OUT, "Zoom out (Ctrl+−)", 1.5),
            ("zoom-in", icons::ZOOM_IN, "Zoom in (Ctrl++)", 0.67),
        ] {
            let key = key.clone();
            zoom = zoom.child(controls::icon_button(
                id,
                icon,
                hint,
                true,
                cx,
                move |v, _, _| v.scale_graph(&key, rate, factor),
            ));
        }
        let reset = key.clone();
        zoom = zoom
            .child(menu::divider().mx_1())
            .child(controls::icon_button(
                "reset-range",
                icons::RESET,
                "Reset graph (Ctrl+0)",
                true,
                cx,
                move |v, _, _| {
                    v.pane.eq_mut().ranges.remove(&reset);
                },
            ));
        let mut frequencies = row().gap_2();
        for (id, edge, title, hz) in [
            ("eq-low", Edge::Low, "Low frequency (Hz)", range.low),
            ("eq-high", Edge::High, "High frequency (Hz)", range.high),
        ] {
            let key = key.clone();
            if matches!(edge, Edge::High) {
                frequencies = frequencies.child(subdued("–"));
            }
            let field = menu::value(
                id,
                frequency_label(hz),
                title,
                format!("{hz:.2}"),
                cx,
                move |v, text| {
                    let mut next = v.graph_range(&key, rate);
                    if !next.set_range(edge, &text, rate) {
                        let upper = Viewport::upper(rate);
                        v.notice(
                            format!("Keep the range within 20–{upper:.0} Hz and at least a semitone wide."),
                            None,
                        );
                        return false;
                    }
                    v.pane.eq_mut().ranges.insert(key.clone(), next);
                    true
                },
            );
            frequencies = frequencies.child(field.flex_1());
        }
        let spans = menu::segments().children([6, 12, 18, 24, 36].into_iter().map(|db| {
            let key = key.clone();
            let span = f64::from(db);
            menu::segment(
                ("response", db as usize),
                format!("±{db}"),
                range.span_db == span,
                cx,
                move |v| {
                    v.pane
                        .eq_mut()
                        .ranges
                        .entry(key.clone())
                        .or_default()
                        .span_db = span;
                },
            )
            .flex_1()
        }));
        let response = menu::value(
            "eq-db-range",
            format!("±{} dB", range.span_db),
            "Response range (±1 to ±60 dB)",
            range.span_db.to_string(),
            cx,
            move |v, text| {
                let Some(span) = text.parse::<f64>().ok().filter(|v| (1. ..=60.).contains(v))
                else {
                    v.notice("Enter a response range from 1 to 60 dB.", None);
                    return false;
                };
                v.pane
                    .eq_mut()
                    .ranges
                    .entry(key.clone())
                    .or_default()
                    .span_db = span;
                true
            },
        );
        column()
            .w(px(270.))
            .gap_1()
            .p_2()
            .child(
                row()
                    .justify_between()
                    .child(subdued("Frequency").text_xs())
                    .child(zoom),
            )
            .child(frequencies)
            .child(
                row()
                    .justify_between()
                    .child(subdued("Response").text_xs())
                    .child(response),
            )
            .child(spans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_one_frequency_preserves_the_other_and_the_response() {
        let mut range = Viewport {
            span_db: 12.,
            ..Default::default()
        };
        assert!(range.set_range(Edge::High, "8000", 48000));
        assert!(range.set_range(Edge::Low, "32.5", 48000));
        for (edge, text) in [
            (Edge::Low, "19"),
            (Edge::Low, "7999"),
            (Edge::High, "32"),
            (Edge::High, "NaN"),
            (Edge::High, "12000"),
            (Edge::Low, "80 nope"),
        ] {
            assert!(!range.set_range(edge, text, 22050));
        }
        assert_eq!(
            range,
            Viewport {
                low: 32.5,
                high: 8000.,
                span_db: 12.
            }
        );
        assert_eq!(frequency_label(range.low), "32.5 Hz");
        assert_eq!(frequency_label(range.high), "8 kHz");
    }

    #[test]
    fn pointer_zoom_round_trip_pan_and_rate_change() {
        let full = Viewport::default();
        let narrowed = full.zoom(1000., 0.5, 48000);
        assert!((narrowed.fraction(1000.) - full.fraction(1000.)).abs() < 1e-12);
        assert!((narrowed.frequency(narrowed.fraction(800.)) - 800.).abs() < 1e-9);
        let left = narrowed.pan(-1e3, 48000);
        let right = left.pan(1e3, 48000);
        assert!((left.low - 20.).abs() < 1e-8 && (right.high - 20_000.).abs() < 1e-8);
        let changed = right.at_rate(22_050);
        assert!((changed.high - 22_050. * 0.49).abs() < 1e-8 && changed.low < changed.high);
        let mut custom = full;
        assert!(custom.set_range(Edge::Low, "400 4000", 48_000));
        assert!(!custom.set_range(Edge::Low, "nan 200", 48_000));
        assert!(!custom.set_range(Edge::Low, "500 500.1", 48_000));
    }
}
