use super::{View, column, controls, heading, icons, menu, row, subdued};
use crate::dial::DragPointer;
use gpui::{
    Context, CursorStyle, Div, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Window, canvas, prelude::*, px,
};
use tributary_sdk::mixer::PlaybackOutput;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Viewport {
    pub low: f64,
    pub high: f64,
    pub span_db: f64,
    /// Lower limit in dBFS. None links the spectrum to the EQ's vertical scale.
    pub spectrum_floor: Option<i32>,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            low: 20.,
            high: 20_000.,
            span_db: 18.,
            spectrum_floor: Some(-90),
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Low,
    High,
}

const SEMITONE: f64 = 1.059_463_094_359_295_3;

pub(crate) struct RangeDrag {
    key: String,
    rate: u32,
    edge: Edge,
    start: Viewport,
    preview: Viewport,
    pointer: DragPointer,
    pressed: Pixels,
    moved: bool,
    cancelled: bool,
}

impl RangeDrag {
    fn update(&mut self, position: Point<Pixels>, fine: bool) {
        let dx = self.pointer.advance(position, fine).x;
        self.moved |= (position.x - self.pressed).abs() >= px(2.);
        if self.moved && !self.cancelled {
            self.preview = self
                .start
                .drag_edge(self.edge, f64::from(f32::from(dx)), self.rate);
        }
    }
}

impl Viewport {
    pub fn spectrum_floor_dbfs(self) -> f64 {
        // The EQ spans both cuts and boosts. Full scale stays at the top.
        self.spectrum_floor.map_or(-2. * self.span_db, f64::from)
    }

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

    fn drag_edge(mut self, edge: Edge, dx: f64, rate: u32) -> Self {
        // Use the graph's logarithmic scale with enough travel near 20 Hz for whole-Hz steps.
        let (value, min, max) = match edge {
            Edge::Low => (&mut self.low, 20., (self.high / SEMITONE).floor()),
            Edge::High => (
                &mut self.high,
                (self.low * SEMITONE).ceil(),
                Self::upper(rate).floor(),
            ),
        };
        if min <= max {
            *value = ((*value + 120.) * 2f64.powf(dx / 100.) - 120.)
                .round()
                .clamp(min, max);
        }
        self
    }

    fn set_range(&mut self, edge: Edge, text: &str, rate: u32) -> bool {
        // Each field also accepts a pasted pair so disjoint ranges can be set in one edit.
        let mut fields = text
            .split_whitespace()
            .map(|v| v.parse::<f64>().map(f64::round));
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
            || !(high / low >= SEMITONE && low.is_finite() && high.is_finite())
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
        let editor = self.pane.eq();
        if let Some(drag) = &editor.range_drag
            && drag.key == key
            && drag.rate == rate
            && !drag.cancelled
        {
            return drag.preview;
        }
        editor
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
        self.pane.eq_mut().narrow = window.viewport_size().width < px(630.);
        let mixer = self.state.status.mixer.as_ref()?;
        let output = mixer
            .outputs
            .iter()
            .find(|o| Some(&o.key) == mixer.selected_output.as_ref())?;
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        if let Some(drag) = &mut self.pane.eq_mut().range_drag
            && drag.rate != rate
        {
            drag.cancelled = true;
        }
        if !self.pane.eq().expanded {
            return None;
        }
        let eq = self
            .state
            .snapshot
            .as_ref()?
            .config
            .output_equalizer(&output.key);
        let extra = self.pane.eq().toolbar_extra_height();
        self.pane.eq_mut().set_graph_size(
            window.viewport_size().width - px(18.),
            (window.viewport_size().height - px(148.) - extra).max(px(260.)),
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

    pub(super) fn zoom_controls(&self, output: &PlaybackOutput, cx: &Context<Self>) -> Div {
        let key = output.key.clone();
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        let hints = self.show_workspace_hints();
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
                hints,
                cx,
                move |v, _, _| v.scale_graph(&key, rate, factor),
            ));
        }
        zoom.child(controls::icon_button(
            "reset-range",
            icons::RESET,
            "Reset view",
            hints,
            cx,
            move |v, _, _| {
                v.pane.eq_mut().ranges.remove(&key);
            },
        ))
    }

    pub(crate) fn cancel_range_drag(&mut self) -> bool {
        let Some(drag) = self
            .pane
            .eq_mut()
            .range_drag
            .as_mut()
            .filter(|d| !d.cancelled)
        else {
            return false;
        };
        // Consume the pending release so it cannot open the exact-entry dialog.
        drag.cancelled = true;
        true
    }

    // The deferred menu occludes the graph. Track both sides of its edge, even on a quick click.
    fn range_events(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moving = view.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                        let _ = moving.update(cx, |v, cx| {
                            if let Some(drag) = &mut v.pane.eq_mut().range_drag {
                                drag.update(e.position, e.modifiers.control);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        let _ = view.update(cx, |v, cx| {
                            if let Some(mut drag) = v.pane.eq_mut().range_drag.take() {
                                drag.update(e.position, e.modifiers.control);
                                if drag.moved && !drag.cancelled {
                                    v.pane.eq_mut().ranges.insert(drag.key, drag.preview);
                                }
                                if drag.moved || drag.cancelled {
                                    cx.stop_propagation();
                                }
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
    }

    pub(super) fn viewport_controls(&self, output: &PlaybackOutput, cx: &Context<Self>) -> Div {
        let key = output.key.clone();
        let rate = output.eq_sample_rate.unwrap_or(48_000);
        let range = self.graph_range(&key, rate);
        let mut frequencies = row().gap_2();
        for (id, edge, title, hz) in [
            ("eq-low", Edge::Low, "Low frequency (Hz)", range.low),
            ("eq-high", Edge::High, "High frequency (Hz)", range.high),
        ] {
            let key = key.clone();
            if matches!(edge, Edge::High) {
                frequencies = frequencies.child(subdued("–"));
            }
            let target = key.clone();
            let field = menu::value(
                id,
                format!("{hz:.0} Hz"),
                title,
                format!("{hz:.0}"),
                Some("Drag left or right. Hold Ctrl for fine control. Click for exact entry."),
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
            frequencies = frequencies.child(
                field
                    .flex_1()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, _, _| {
                            v.pane.eq_mut().range_drag = Some(RangeDrag {
                                key: target.clone(),
                                rate,
                                edge,
                                start: range,
                                preview: range,
                                pointer: DragPointer::new(e.position),
                                pressed: e.position.x,
                                moved: false,
                                cancelled: false,
                            });
                        }),
                    ),
            );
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
        let mut spectrum = menu::segments();
        let floors = [Some(-30), Some(-60), Some(-90), Some(-120), None];
        for (i, floor) in floors.into_iter().enumerate() {
            let key = key.clone();
            let label = match floor {
                Some(db) => format!("−{}", -db).into_any_element(),
                None => controls::glyph(icons::LINK)
                    .when(range.spectrum_floor.is_none(), |g| {
                        g.text_color(gpui::rgb(crate::palette().accent_text))
                    })
                    .into_any_element(),
            };
            let preset = menu::segment(
                ("spectrum-floor", i),
                label,
                range.spectrum_floor == floor,
                cx,
                move |v| {
                    v.pane
                        .eq_mut()
                        .ranges
                        .entry(key.clone())
                        .or_default()
                        .spectrum_floor = floor;
                },
            )
            .flex_1()
            .when(
                floor.is_none() && self.pane.eq().range_drag.is_none(),
                |b| {
                    b.tooltip(controls::tooltip(
                        "Link spectrum to EQ",
                        Some("Use the same height per dB on both scales."),
                    ))
                },
            );
            spectrum = spectrum.child(preset);
        }
        column()
            .w(px(270.))
            .p_2()
            .child(self.range_events(cx))
            .child(
                column()
                    .gap_1()
                    .child(subdued("Frequency range").text_xs())
                    .child(frequencies),
            )
            .child(
                column()
                    .gap_1()
                    .child(subdued("Response range (dB)").text_xs())
                    .child(spans),
            )
            .child(
                column()
                    .gap_1()
                    .child(
                        row()
                            .justify_between()
                            .child(subdued("Spectrum range (dBFS)").text_xs())
                            .child(
                                subdued(format!("−{} to 0", -range.spectrum_floor_dbfs()))
                                    .text_xs(),
                            ),
                    )
                    .child(spectrum),
            )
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
                low: 33.,
                high: 8000.,
                span_db: 12.,
                ..Default::default()
            }
        );
    }

    #[test]
    fn frequency_drag_uses_whole_hz_and_respects_both_edges() {
        let full = Viewport::default();
        let low = full.drag_edge(Edge::Low, 100., 48_000);
        assert_eq!(low.low, 160.);
        assert_eq!(low.high, full.high);
        let high = low.drag_edge(Edge::High, -37., 48_000);
        assert!(high.high < low.high && high.high.fract() == 0.);
        assert_eq!(high.low, low.low);
        assert_eq!(high.drag_edge(Edge::High, 1000., 22050).high, 10804.);
        assert_eq!(high.drag_edge(Edge::Low, -1000., 48000).low, 20.);
        for (edge, dx) in [(Edge::Low, 2000.), (Edge::High, -2000.)] {
            let limited = high.drag_edge(edge, dx, 48000);
            assert!(limited.high / limited.low >= SEMITONE);
            assert_eq!(limited.span_db, full.span_db);
        }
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
