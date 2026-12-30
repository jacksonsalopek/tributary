mod audition;
mod band;
mod drawing;
mod dynamics;
mod history;
mod levels;
mod loudness;
mod monitor;
pub(super) use monitor::OutputVu;
mod toolbar;
pub(super) use levels::{LevelDetails, LevelPanel};
mod plot;
mod selection;
mod spectrum;
mod viewport;
use super::{View, button, column, controls, heading, icons, palette, row, subdued};
use crate::dial::DragPointer;
use crate::mixer::menu::{self, Menu};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Window,
    canvas, div, prelude::*, px, rgb,
};
use history::{Direction, Session};
pub(super) use plot::CurveLayer;
use plot::Plot;
use selection::Selection;
pub(super) use spectrum::SpectrumLayer;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};
use tributary_sdk::mixer::{
    EqBand, EqChannel, EqPreset, Equalizer, FREQUENCY, FilterShape, GAIN, GainStaging, MAX_BANDS,
    PREAMP, PlaybackOutput, Q,
};
use tributary_sdk::model::Config;
use viewport::Viewport;

#[derive(Default)]
pub(super) struct Editor {
    sessions: HashMap<String, Session>,
    loudness: Option<loudness::Session>,
    audition: Option<audition::Listen>,
    ranges: HashMap<String, Viewport>,
    pub(super) range_drag: Option<viewport::RangeDrag>,
    expanded: bool,
    entered_fullscreen: bool,
    graph_height: Option<Pixels>,
    graph_width: Pixels,
    compact: bool,
    narrow: bool,
    drawing: Option<drawing::Drawing>,
    gain_cache: RefCell<Option<(Equalizer, u32, bool, GainStaging)>>,
    wheel: Option<(String, usize, Instant)>,
    band_prefix: Option<(String, usize, Instant)>,
    drag: Option<Drag>,
}

impl Editor {
    pub(super) fn toolbar_extra_height(&self) -> Pixels {
        if self.narrow { px(34.) } else { px(0.) }
    }

    pub(super) fn set_graph_size(&mut self, width: Pixels, height: Pixels) {
        self.graph_width = width;
        self.graph_height = Some(height);
    }

    fn gain_staging(&self, eq: &Equalizer, rate: u32, stereo: bool) -> GainStaging {
        let mut cache = self.gain_cache.borrow_mut();
        if let Some((saved, sample_rate, saved_stereo, staging)) = cache.as_ref()
            && saved == eq
            && *sample_rate == rate
            && *saved_stereo == stereo
        {
            return *staging;
        }
        let staging = eq.gain_staging_for_layout(rate, stereo);
        *cache = Some((eq.clone(), rate, stereo, staging));
        staging
    }

    // A manual trim is constant during a drag. Only auto trim needs
    // a full response scan for every new pointer position.
    fn trim_db(&self, eq: &Equalizer, rate: u32, stereo: bool) -> f64 {
        if !eq.enabled {
            return 0.;
        }
        if eq.auto_headroom {
            eq.preamp_db + self.gain_staging(eq, rate, stereo).compensation_db
        } else {
            eq.preamp_db
        }
    }

    fn selected(&self, key: &str) -> usize {
        self.sessions
            .get(key)
            .map_or(0, |s| s.history.selection.primary)
    }

    fn session(&mut self, key: &str) -> &mut Session {
        self.sessions.entry(key.to_owned()).or_default()
    }

    // Select single digits immediately. A second digit can extend 1 or 2
    // to a two-digit number on outputs with more than nine bands.
    fn select_number(&mut self, key: &str, digit: usize, count: usize, now: Instant) -> bool {
        let number = self
            .band_prefix
            .take()
            .filter(|(output, _, at)| {
                output == key && now.duration_since(*at) < Duration::from_millis(650)
            })
            .map(|(_, first, _)| 10 * first + digit)
            .filter(|&n| n <= count)
            .unwrap_or(digit);
        if !(1..=count).contains(&number) {
            return false;
        }
        self.select_band(key, number - 1);
        if 10 * number <= count {
            self.band_prefix = Some((key.to_owned(), number, now));
        }
        true
    }

    fn select_band(&mut self, key: &str, index: usize) {
        self.band_prefix = None;
        self.audition = None;
        self.session(key).history.selection = Selection::single(index);
        self.wheel = None;
    }

    fn dismiss_band(&mut self, key: &str) {
        self.band_prefix = None;
        self.audition = None;
        self.wheel = None;
        let selection = &mut self.session(key).history.selection;
        *selection = Selection::hidden(selection.primary);
    }

    fn selection(&self, key: &str) -> Selection {
        self.sessions
            .get(key)
            .map(|s| s.history.selection.clone())
            .unwrap_or_default()
    }

    fn focus_band(&mut self, key: &str, index: usize) {
        self.band_prefix = None;
        self.audition = None;
        let selected = &mut self.session(key).history.selection;
        selected.visible = true;
        if selected.members.contains(&index) {
            selected.primary = index;
        } else {
            *selected = Selection::single(index);
        }
        self.wheel = None;
    }

    fn toggle_band(&mut self, key: &str, index: usize) {
        self.audition = None;
        self.session(key).history.selection.toggle(index);
        self.wheel = None;
    }

    // An external configuration change starts a new editing session only for
    // the affected output. An update to another device can leave a drag alive.
    pub(super) fn configuration_changed(&mut self, old: &Config, new: &Config) {
        self.audition = None;
        if self
            .drawing
            .as_ref()
            .is_some_and(|d| new.output_equalizer(&d.output) != d.expected)
        {
            self.drawing = None;
        }
        self.sessions.retain(|key, _| {
            let next = new.output_equalizer(key);
            old.output_equalizer(key) == next
        });
        if self
            .drag
            .as_ref()
            .is_some_and(|d| !self.sessions.contains_key(&d.output))
        {
            self.drag = None;
        }
        if self
            .wheel
            .as_ref()
            .is_some_and(|(key, _, _)| !self.sessions.contains_key(key))
        {
            self.wheel = None;
        }
    }

    pub(super) fn target_changed(&mut self) {
        self.range_drag = None;
        self.audition = None;
        self.drawing = None;
        // Keep the most recent preview actually heard on the old output.
        if let Some(drag) = &mut self.drag {
            drag.value = drag.applied.clone();
            drag.finishing = true;
            let _ = drag.wake.try_send(());
        }
        self.wheel = None;
    }

    fn record(&mut self, key: &str, previous: Equalizer, applied: &Equalizer) {
        if previous != *applied {
            self.session(key).history.record(previous);
        }
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}

struct Drag {
    output: String,
    selection: Selection,
    horizontal_lock: Option<bool>,
    gesture: Gesture,
    pointer: DragPointer,
    original: Equalizer,
    applied: Equalizer,
    value: Equalizer,
    finishing: bool,
    undo_on_finish: bool,
    wake: async_channel::Sender<()>,
    _preview: gpui::Task<()>,
}

enum Gesture {
    Graph(Plot),
    Dial(Parameter),
}

impl Drag {
    fn move_to(&mut self, position: Point<Pixels>, modifiers: gpui::Modifiers) {
        let mut movement = self.pointer.advance(position, modifiers.control);
        let primary = &self.original.bands[self.selection.primary];
        match self.gesture {
            Gesture::Graph(plot) => {
                if !modifiers.alt {
                    self.horizontal_lock = None;
                } else if self.horizontal_lock.is_none() && movement.magnitude() >= 2. {
                    self.horizontal_lock = Some(movement.x.abs() >= movement.y.abs());
                }
                if self.horizontal_lock == Some(true) {
                    movement.y = px(0.);
                }
                if self.horizontal_lock == Some(false) {
                    movement.x = px(0.);
                }
                let (hz, db) = plot.drag_values(primary, movement);
                let db = db.clamp(*GAIN.start(), *GAIN.end());
                self.selection
                    .adjust(Parameter::Frequency, &self.original, &mut self.value, hz);
                self.selection
                    .adjust(Parameter::Gain, &self.original, &mut self.value, db);
            }
            Gesture::Dial(parameter) => {
                let origin = parameter.fraction(primary);
                let value = if movement.y == px(0.) {
                    parameter.value(primary)
                } else {
                    parameter
                        .scaled((origin - f64::from(f32::from(movement.y)) / 180.).clamp(0., 1.))
                };
                self.selection
                    .adjust(parameter, &self.original, &mut self.value, value);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Parameter {
    Frequency,
    Gain,
    Q,
}

impl Parameter {
    fn label(self) -> &'static str {
        match self {
            Self::Frequency => "Frequency",
            Self::Gain => "Gain",
            Self::Q => "Q",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Frequency => "Frequency (20–20,000 Hz)",
            Self::Gain => "Gain (−18 to +18 dB)",
            Self::Q => "Q (0.1–18)",
        }
    }
    fn value(self, b: &EqBand) -> f64 {
        match self {
            Self::Frequency => b.frequency,
            Self::Gain => b.gain_db,
            Self::Q => b.q,
        }
    }
    fn fraction(self, band: &EqBand) -> f64 {
        match self {
            Self::Frequency => (band.frequency / 20.).log10() / 3.,
            Self::Gain => (band.gain_db + 18.) / 36.,
            Self::Q => (band.q / 0.1).ln() / 180f64.ln(),
        }
    }
    fn scaled(self, fraction: f64) -> f64 {
        match self {
            Self::Frequency => 20. * 1000f64.powf(fraction),
            Self::Gain => fraction * 36. - 18.,
            Self::Q => 0.1 * 180f64.powf(fraction),
        }
    }
    fn display(self, b: &EqBand) -> String {
        match self {
            Self::Frequency if b.frequency >= 1000. => format!("{:.2} kHz", b.frequency / 1000.),
            Self::Frequency => format!("{:.0} Hz", b.frequency),
            Self::Gain => format!("{:+.1} dB", b.gain_db),
            Self::Q => format!("{:.2}", b.q),
        }
    }
    fn set(self, band: &mut EqBand, n: f64) -> bool {
        let (field, range) = match self {
            Self::Frequency => (&mut band.frequency, FREQUENCY),
            Self::Gain => (&mut band.gain_db, GAIN),
            Self::Q => (&mut band.q, Q),
        };
        if !range.contains(&n) {
            return false;
        }
        *field = n;
        true
    }
}

impl View {
    fn output_channels(&self, key: &str) -> u32 {
        self.state
            .status
            .endpoint(tributary_sdk::EndpointKind::Output, key)
            .map_or(1, |e| e.channels.clamp(1, 64) as u32)
    }

    fn spectrum_channel(&self, key: &str) -> u32 {
        self.pane
            .eq()
            .sessions
            .get(key)
            .map_or(0, |s| s.spectrum_channel)
            .min(self.output_channels(key) - 1)
    }

    pub(super) fn follow_spectrum(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.pane.kind() != super::Workspace::Mixer {
            return;
        }
        if self.pane.eq().drawing.as_ref().is_some_and(|d| {
            self.state
                .status
                .mixer
                .as_ref()
                .and_then(|mixer| mixer.outputs.iter().find(|o| o.key == d.output))
                .is_none_or(|o| o.eq_sample_rate.unwrap_or(48_000) != d.rate)
        }) {
            self.pane.eq_mut().drawing = None;
        }
        if !window.is_window_active() || self.dialog.is_some() {
            self.pane.eq_mut().audition = None;
        }
        let mut traces = spectrum::Traces::default();
        let target = self
            .dialog
            .is_none()
            .then(|| {
                let mixer = self.state.status.mixer.as_ref()?;
                let key = mixer.selected_output.as_deref()?;
                let output = mixer.outputs.iter().find(|output| output.key == key)?;
                let settings = self
                    .pane
                    .eq()
                    .sessions
                    .get(key)
                    .map(|s| s.spectrum_settings)
                    .unwrap_or_default();
                traces = settings.traces;
                Some(spectrum::Target {
                    size: settings.size as u32,
                    window: settings.window,
                    output: key.to_owned(),
                    rate: output.eq_sample_rate,
                    positions: self
                        .state
                        .status
                        .endpoint(tributary_sdk::EndpointKind::Output, key)
                        .filter(|ep| ep.channel_positions.len() == ep.channels)
                        .map(|ep| ep.channel_positions.clone())
                        .unwrap_or_default(),
                    channel: self.spectrum_channel(key),
                })
            })
            .flatten();
        let limiter = target
            .as_ref()
            .zip(self.state.snapshot.as_ref())
            .is_some_and(|(target, s)| s.config.limiter_ceiling(&target.output).is_some());
        self.pane.mix().output_levels.update(cx, |levels, cx| {
            levels.follow(target.clone().filter(|t| t.rate.is_some()), limiter, cx)
        });
        self.pane.mix().output_vu.update(cx, |vu, cx| {
            vu.follow(target.clone(), &self.pane.mix().output_spectrum, cx)
        });
        self.pane
            .mix()
            .output_spectrum
            .update(cx, |s, cx| s.follow(target, traces, cx));
    }

    fn current_eq(&self, key: &str) -> Option<Equalizer> {
        if self.state.status.mixer.as_ref()?.selected_output.as_deref() != Some(key) {
            return None;
        }
        Some(self.state.snapshot.as_ref()?.config.output_equalizer(key))
    }

    fn apply_eq(&mut self, key: &str, expected: &Equalizer, next: &Equalizer) -> bool {
        if self.pane.eq().dragging() || self.current_eq(key).as_ref() != Some(expected) {
            self.notice("The output or its EQ changed. Select the band again.", None);
            return false;
        }
        if expected == next {
            return true;
        }
        self.commit(
            |cfg| {
                // Removing the saved curve means a fresh, matched Flat EQ.
                // Keep an explicit Classic choice even with all gains at zero.
                if next == &Equalizer::default() {
                    cfg.set_output_preset(key, EqPreset::Flat);
                } else {
                    cfg.set_output_equalizer(key, next.clone());
                }
            },
            None,
        )
    }

    fn write_eq(&mut self, key: &str, expected: &Equalizer, next: Equalizer) -> bool {
        self.pane.eq_mut().wheel = None;
        if !self.apply_eq(key, expected, &next) {
            return false;
        }
        self.pane.eq_mut().record(key, expected.clone(), &next);
        true
    }

    fn navigate_eq(&mut self, key: &str, direction: Direction) {
        if self.pane.eq().dragging() {
            return;
        }
        let Some(previous) = self.current_eq(key) else {
            return;
        };
        let Some(next) = self
            .pane
            .eq()
            .sessions
            .get(key)
            .and_then(|s| s.history.destination(direction))
            .map(|edit| edit.eq.clone())
        else {
            return;
        };
        if self.apply_eq(key, &previous, &next) {
            self.pane
                .eq_mut()
                .session(key)
                .history
                .moved(direction, previous);
            self.pane.eq_mut().wheel = None;
        }
    }

    fn compare_eq(&mut self, key: &str, editing_b: bool) {
        if self.pane.eq().dragging() {
            return;
        }
        let Some(previous) = self.current_eq(key) else {
            return;
        };
        let session = self.pane.eq_mut().session(key);
        if session.editing_b == editing_b {
            return;
        }
        let next = session.alternate(&previous).clone();
        if self.apply_eq(key, &previous, &next) {
            self.pane.eq_mut().session(key).switched(previous);
            self.pane.eq_mut().wheel = None;
        }
    }

    fn duplicate_band(&mut self, key: &str) {
        let Some(eq) = self.current_eq(key) else {
            return;
        };
        let selection = self.pane.eq().selection(key);
        if eq.bands.len() + selection.members.len() > MAX_BANDS || eq.bands.is_empty() {
            return;
        }
        let mut next = eq.clone();
        let mut copies = Selection::single(eq.bands.len());
        for &index in &selection.members {
            let Some(band) = eq.bands.get(index) else {
                return;
            };
            let copy = next.bands.len();
            copies.members.insert(copy);
            if index == selection.primary {
                copies.primary = copy;
            }
            next.bands.push(*band);
        }
        if self.write_eq(key, &eq, next) {
            self.pane.eq_mut().session(key).history.selection = copies;
        }
    }

    fn remove_bands(&mut self, key: &str, before: &Equalizer) {
        let selection = self.pane.eq().selection(key);
        if before.bands.is_empty() {
            return;
        }
        let mut next = before.clone();
        next.bands = before
            .bands
            .iter()
            .enumerate()
            .filter(|(i, _)| !selection.members.contains(i))
            .map(|(_, band)| *band)
            .collect();
        let index = selection
            .primary
            .saturating_sub(selection.members.range(..selection.primary).count())
            .min(next.bands.len().saturating_sub(1));
        if self.write_eq(key, before, next) {
            self.pane.eq_mut().session(key).history.selection = Selection::hidden(index);
        }
    }

    pub(crate) fn band_number_key(&mut self, event: &gpui::KeyDownEvent) -> bool {
        let key = &event.keystroke;
        if event.is_held
            || key.modifiers != Default::default()
            || self.dialog.is_some()
            || self.pane.eq().dragging()
            || self.pane.eq().drawing.is_some()
        {
            return false;
        }
        let [digit @ b'0'..=b'9'] = key.key.as_bytes() else {
            self.pane.eq_mut().band_prefix = None;
            return false;
        };
        let Some(output) = self
            .state
            .status
            .mixer
            .as_ref()
            .and_then(|m| m.selected_output.clone())
        else {
            return false;
        };
        let Some(eq) = self.current_eq(&output) else {
            return false;
        };
        self.pane.eq_mut().select_number(
            &output,
            usize::from(*digit - b'0'),
            eq.bands.len(),
            Instant::now(),
        )
    }

    pub(super) fn eq_shortcut(
        &mut self,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.band_number_key(event) {
            return true;
        }
        let modifiers = event.keystroke.modifiers;
        if self.pane.eq().audition.is_some() && event.keystroke.key == "escape" {
            self.pane.eq_mut().audition = None;
            return true;
        }
        if let Some(drawing) = &self.pane.eq().drawing {
            match event.keystroke.key.as_str() {
                "escape" => self.pane.eq_mut().drawing = None,
                "enter" if modifiers == Default::default() => {
                    if drawing.ready() {
                        self.apply_drawing();
                    } else {
                        self.fit_drawing(cx);
                    }
                }
                _ => return false,
            }
            return true;
        }
        // The pointer may have been released before the last asynchronous
        // preview reply. Undo still belongs to that single gesture.
        if let Some(drag) = self.pane.eq_mut().drag.as_mut()
            && drag.finishing
            && modifiers.control
            && !modifiers.shift
            && !modifiers.alt
            && !modifiers.platform
            && event.keystroke.key == "z"
        {
            drag.undo_on_finish = true;
            return true;
        }
        if modifiers.alt || modifiers.platform || self.pane.eq().dragging() {
            return false;
        }
        let Some(key) = self
            .state
            .status
            .mixer
            .as_ref()
            .and_then(|m| m.selected_output.clone())
        else {
            return false;
        };
        match (
            event.keystroke.key.as_str(),
            modifiers.control,
            modifiers.shift,
        ) {
            ("left" | "right", true, extend) => {
                let Some(eq) = self.current_eq(&key) else {
                    return false;
                };
                if eq.bands.is_empty() {
                    return false;
                }
                let index = self.pane.eq().selected(&key);
                let next = if event.keystroke.key == "right" {
                    (index + 1).min(eq.bands.len() - 1)
                } else {
                    index.saturating_sub(1)
                };
                if extend {
                    self.pane.eq_mut().audition = None;
                    let group = &mut self.pane.eq_mut().session(&key).history.selection;
                    group.visible = true;
                    group.members.insert(next);
                    group.primary = next;
                    self.pane.eq_mut().wheel = None;
                } else {
                    self.pane.eq_mut().select_band(&key, next);
                }
            }
            ("a", true, false) => {
                let Some(eq) = self.current_eq(&key) else {
                    return false;
                };
                if !eq.bands.is_empty() {
                    self.pane.eq_mut().audition = None;
                    let group = &mut self.pane.eq_mut().session(&key).history.selection;
                    group.visible = true;
                    group.members = (0..eq.bands.len()).collect();
                    self.pane.eq_mut().wheel = None;
                }
            }
            ("escape", false, false) if self.pane.eq().selection(&key).visible => {
                self.pane.eq_mut().dismiss_band(&key);
            }
            ("delete", false, false) if self.pane.eq().selection(&key).visible => {
                if let Some(eq) = self.current_eq(&key) {
                    self.remove_bands(&key, &eq);
                }
            }
            ("l", false, false) => {
                if !event.is_held {
                    self.toggle_audition(cx);
                }
            }
            ("a", false, false) => self.compare_eq(&key, false),
            ("b", false, false) => self.compare_eq(&key, true),
            ("z", true, false) => self.navigate_eq(&key, Direction::Undo),
            ("z", true, true) | ("y", true, false) => self.navigate_eq(&key, Direction::Redo),
            ("d", true, false) => self.duplicate_band(&key),
            ("d", false, true) if self.pane.eq().selection(&key).members.len() == 1 => {
                if let Some(eq) = self.current_eq(&key) {
                    self.toggle_dynamics(&key, &eq, self.pane.eq().selected(&key));
                }
            }
            ("d", false, false) => {
                let rate = self
                    .state
                    .status
                    .mixer
                    .as_ref()
                    .and_then(|m| m.outputs.iter().find(|o| o.key == key))
                    .and_then(|o| o.eq_sample_rate)
                    .unwrap_or(48_000);
                self.start_drawing(&key, rate);
            }
            _ => return false,
        }
        true
    }

    fn add_band(&mut self, key: &str, mut band: EqBand) {
        let Some(eq) = self.current_eq(key) else {
            return;
        };
        if eq.bands.len() >= MAX_BANDS {
            return;
        }
        // Keep a keyboard-added band reachable when a handle already occupies its frequency.
        while eq
            .bands
            .iter()
            .any(|b| b.frequency == band.frequency && b.gain_db == band.gain_db)
        {
            band.frequency = if band.frequency >= 19500. {
                20.
            } else {
                (band.frequency * 1.3).round().min(20000.)
            };
        }
        let mut next = eq.clone();
        next.bands.push(band);
        if self.write_eq(key, &eq, next) {
            self.pane.eq_mut().select_band(key, eq.bands.len());
        }
    }

    pub(super) fn cancel_eq_drag(&mut self) -> bool {
        let Some(d) = self.pane.eq_mut().drag.as_mut().filter(|d| !d.finishing) else {
            return false;
        };
        d.value = d.original.clone();
        d.finishing = true;
        let _ = d.wake.try_send(());
        true
    }

    fn preview_eq(&mut self) {
        let Some(d) = self.pane.eq().drag.as_ref() else {
            return;
        };
        if d.value != d.applied {
            let output = d.output.clone();
            let value = d.value.clone();
            let expected = d.applied.clone();
            if !self.try_commit(
                |config| {
                    if config.output_equalizer(&output) != expected {
                        return Err("The output EQ changed in another client.");
                    }
                    config.set_output_equalizer(&output, value.clone());
                    Ok(())
                },
                None,
            ) {
                self.pane.eq_mut().drag = None;
                return;
            }
            self.pane.eq_mut().drag.as_mut().unwrap().applied = value;
        }
        if self.pane.eq().drag.as_ref().is_some_and(|d| d.finishing) {
            self.finish_gesture();
        }
    }

    fn finish_gesture(&mut self) {
        if let Some(d) = self.pane.eq_mut().drag.take() {
            let undo = d.undo_on_finish && d.original != d.applied;
            self.pane.eq_mut().record(&d.output, d.original, &d.applied);
            if undo {
                self.navigate_eq(&d.output, Direction::Undo);
            }
        }
    }

    pub(super) fn move_eq(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self
            .pane
            .eq_mut()
            .drawing
            .as_mut()
            .is_some_and(|d| d.move_to(e.position, e.pressed_button == Some(MouseButton::Left)))
        {
            cx.notify();
            return;
        }
        if let Some(d) = self.pane.eq_mut().drag.as_mut().filter(|d| !d.finishing) {
            if e.pressed_button == Some(MouseButton::Left) {
                d.move_to(e.position, e.modifiers);
                let _ = d.wake.try_send(());
            } else {
                self.cancel_eq_drag();
            }
            cx.notify();
        }
    }
    pub(super) fn release_eq(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self
            .pane
            .eq_mut()
            .drawing
            .as_mut()
            .is_some_and(|d| d.move_to(e.position, false))
        {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if let Some(d) = self.pane.eq_mut().drag.as_mut().filter(|d| !d.finishing) {
            d.move_to(e.position, e.modifiers);
            d.finishing = true;
            let _ = d.wake.try_send(());
            cx.notify();
            cx.stop_propagation();
        }
    }

    fn eq_press(&mut self, key: &str, plot: Plot, e: &MouseDownEvent, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.pane.eq_mut().drawing {
            d.press(plot, e.position);
            return;
        }
        let Some(eq) = self.current_eq(key) else {
            return;
        };
        let Some(index) = plot.hit(e.position, &eq, self.pane.eq().selected(key)) else {
            self.pane.eq_mut().dismiss_band(key);
            if e.click_count == 2 && plot.contains(e.position) {
                let (hz, gain) = plot.values(e.position);
                self.add_band(
                    key,
                    EqBand::new(
                        FilterShape::Bell,
                        hz,
                        gain.clamp(*GAIN.start(), *GAIN.end()),
                    ),
                );
            }
            return;
        };
        if e.modifiers.shift {
            self.pane.eq_mut().toggle_band(key, index);
            return;
        }
        self.start_eq_drag(key, index, Gesture::Graph(plot), e.position, cx);
    }

    fn start_eq_drag(
        &mut self,
        key: &str,
        index: usize,
        gesture: Gesture,
        pressed: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(eq) = self.current_eq(key) else {
            return;
        };
        if self.pane.eq().dragging() || index >= eq.bands.len() {
            return;
        }
        self.pane.eq_mut().focus_band(key, index);
        let selection = self.pane.eq().selection(key);
        let (wake, changes) = async_channel::bounded(1);
        let preview = cx.spawn(async move |view, cx| {
            while changes.recv().await.is_ok() {
                if view
                    .update(cx, |v, cx| {
                        v.preview_eq();
                        if !v.pane.eq().dragging() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                gpui::Timer::after(Duration::from_millis(8)).await;
            }
        });
        self.pane.eq_mut().drag = Some(Drag {
            output: key.to_owned(),
            selection,
            horizontal_lock: None,
            gesture,
            pointer: DragPointer::new(pressed),
            original: eq.clone(),
            applied: eq.clone(),
            value: eq,
            finishing: false,
            undo_on_finish: false,
            wake,
            _preview: preview,
        });
    }

    fn eq_graph(
        &self,
        output: &PlaybackOutput,
        eq: &Equalizer,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let measured = Rc::new(Cell::new(None));
        let paint = measured.clone();
        let wheel = measured.clone();
        let mut displayed = eq.clone();
        let bypassed = self
            .state
            .snapshot
            .as_ref()
            .is_some_and(|s| s.config.bypass_output_processing);
        displayed.enabled &= !bypassed;
        let profile = self.pane.eq().drawing.as_ref().map(|d| d.profile());
        let group = self.pane.eq().selection(&output.key);
        let key = output.key.clone();
        let wheel_key = key.clone();
        let key_edit = key.clone();
        let rate = output.eq_sample_rate.unwrap_or(48000);
        let viewport = self.graph_range(&key, rate);
        self.pane
            .mix()
            .output_spectrum
            .update(cx, |s, cx| s.set_viewport(viewport, displayed.enabled, cx));
        let trim_db = self.pane.eq().trim_db(&displayed, rate, output.stereo_eq);
        let menu_open = self.popup.is_some();
        let interactive = !menu_open && self.dialog.is_none() && profile.is_none();
        let dragging = matches!(
            self.pane.eq().drag.as_ref().map(|d| &d.gesture),
            Some(Gesture::Graph(_))
        );
        let readout = interactive && (!group.visible || dragging);
        let active = if group.visible { selected } else { usize::MAX };
        let response = plot::Response {
            bypassed,
            preview: output.eq_sample_rate.is_none(),
            rate,
            trim_db,
            group: if group.visible {
                group.members
            } else {
                Default::default()
            },
            dynamic: output.dynamic_gain_db.clone(),
            stereo: output.stereo_eq,
            input: usize::from(
                self.pane
                    .eq()
                    .sessions
                    .get(&key)
                    .is_some_and(|s| s.right_input),
            ),
        };
        let curves = CurveLayer {
            viewport,
            selected: active,
            response,
            eq: displayed.clone(),
        };
        if *self.pane.mix().eq_curves.read(cx) != curves {
            self.pane.mix().eq_curves.update(cx, |layer, cx| {
                *layer = curves;
                cx.notify();
            });
        }
        div()
            .id("eq-graph")
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus({
                let focus = if displayed.enabled {
                    palette().accent
                } else {
                    palette().muted
                };
                move |style| style.border_color(rgb(focus))
            })
            .on_key_down(cx.listener(move |view, e: &gpui::KeyDownEvent, _, cx| {
                let modifiers = e.keystroke.modifiers;
                if modifiers.control
                    || modifiers.alt
                    || modifiers.platform
                    || view.pane.eq().dragging()
                    || view.pane.eq().drawing.is_some()
                {
                    return;
                }
                let Some(before) = view.current_eq(&key_edit) else {
                    return;
                };
                let group = view.pane.eq().selection(&key_edit);
                if !group.visible {
                    return;
                }
                let Some(band) = before.bands.get(group.primary) else {
                    return;
                };
                let step = if modifiers.shift { 0.1 } else { 1.0 };
                let (parameter, value) = match e.keystroke.key.as_str() {
                    "left" | "right" => {
                        let direction = if e.keystroke.key == "right" {
                            step
                        } else {
                            -step
                        };
                        (
                            Parameter::Frequency,
                            (band.frequency * 2f64.powf(direction / 12.))
                                .clamp(*FREQUENCY.start(), *FREQUENCY.end()),
                        )
                    }
                    "up" | "down" if band.shape.has_gain() => {
                        let direction = if e.keystroke.key == "up" { step } else { -step };
                        (
                            Parameter::Gain,
                            (band.gain_db + direction).clamp(*GAIN.start(), *GAIN.end()),
                        )
                    }
                    _ => return,
                };
                let mut next = before.clone();
                group.adjust(parameter, &before, &mut next, value);
                view.write_eq(&key_edit, &before, next);
                cx.notify();
                cx.stop_propagation();
            }))
            .w_full()
            .h(self.pane.eq().graph_height.unwrap_or(px(260.)))
            .flex_shrink_0()
            .bg(rgb(crate::theme::eq_analyzer(displayed.enabled).surface))
            .cursor_crosshair()
            .when(readout && !dragging, |graph| {
                graph
                    .on_mouse_move(|_, window, _| window.refresh())
                    .on_hover(|_, window, _| window.refresh())
            })
            .relative()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(self.pane.mix().output_spectrum.clone()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, e, _, cx| {
                    if !menu_open && let Some(plot) = measured.get() {
                        view.eq_press(&key, plot, e, cx);
                        cx.notify();
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(move |view, e: &gpui::ScrollWheelEvent, _, cx| {
                if menu_open {
                    return;
                }
                if !view.pane.eq().dragging()
                    && let Some(plot) = wheel.get()
                    && plot.contains(e.position)
                    && (e.modifiers.control || e.modifiers.shift)
                {
                    let delta = e.delta.pixel_delta(px(20.));
                    let next = if e.modifiers.control {
                        viewport.zoom(
                            plot.values(e.position).0,
                            2f64.powf(-f64::from(f32::from(delta.y)) / 120.),
                            rate,
                        )
                    } else {
                        let movement = if delta.x == px(0.) { delta.y } else { delta.x };
                        viewport.pan(-f64::from(f32::from(movement)) / 360., rate)
                    };
                    view.pane.eq_mut().ranges.insert(wheel_key.clone(), next);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if view.pane.eq().drawing.is_none()
                    && let Some(plot) = wheel.get()
                    && let Some(eq) = view.current_eq(&wheel_key)
                    && let Some(i) = plot.hit(e.position, &eq, view.pane.eq().selected(&wheel_key))
                {
                    let motion = f32::from(e.delta.pixel_delta(px(20.)).y);
                    let mut next = eq.clone();
                    let mut group = view.pane.eq().selection(&wheel_key);
                    if group.members.contains(&i) {
                        group.primary = i;
                    } else {
                        group = Selection::single(i);
                    }
                    let q = (eq.bands[i].q * 2f64.powf(f64::from(motion) / 120.))
                        .clamp(*Q.start(), *Q.end());
                    group.adjust(Parameter::Q, &eq, &mut next, q);
                    if eq != next && view.apply_eq(&wheel_key, &eq, &next) {
                        let now = Instant::now();
                        let continuing =
                            view.pane
                                .eq()
                                .wheel
                                .as_ref()
                                .is_some_and(|(key, index, last)| {
                                    key == &wheel_key
                                        && *index == i
                                        && now.duration_since(*last) <= Duration::from_millis(350)
                                });
                        view.pane.eq_mut().focus_band(&wheel_key, i);
                        if !continuing {
                            view.pane.eq_mut().record(&wheel_key, eq, &next);
                        }
                        view.pane.eq_mut().wheel = Some((wheel_key.clone(), i, now));
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div().absolute().inset_0().child(
                    gpui::AnyView::from(self.pane.mix().eq_curves.clone())
                        .cached(gpui::StyleRefinement::default().size_full()),
                ),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let plot = Plot::new(bounds, viewport);
                        paint.set(Some(plot));
                        if readout {
                            plot.readout(&displayed, selected, dragging, window, cx);
                        }
                        if let Some(target) = &profile {
                            plot::draw_target(plot, &target.points, window);
                        }
                    },
                )
                .size_full(),
            )
    }

    pub(super) fn equalizer_panel(
        &self,
        output: &PlaybackOutput,
        saved: Equalizer,
        compose: impl FnOnce(Div) -> Div,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(d) = self
            .pane
            .eq()
            .drawing
            .as_ref()
            .filter(|d| d.output == output.key)
        {
            return self.drawing_panel(output, &saved, d, compose, cx);
        }
        let eq = self
            .pane
            .eq()
            .drag
            .as_ref()
            .filter(|d| d.output == output.key)
            .map_or(&saved, |d| &d.value);
        let i = self
            .pane
            .eq()
            .selected(&output.key)
            .min(eq.bands.len().saturating_sub(1));
        crate::ui::panel(palette().panel)
            .flex_shrink_0()
            .overflow_hidden()
            .child(self.eq_toolbar(output, eq, cx))
            .child(compose(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(self.eq_graph(output, eq, i, cx))
                    .when_some(self.band_editor(output, eq, i, cx), |g, editor| {
                        let key = output.key.clone();
                        g.child(editor).on_mouse_down_out(cx.listener(
                            move |v, e: &MouseDownEvent, _, cx| {
                                if v.dialog.is_none()
                                    && !v.pane.eq().dragging()
                                    && !v
                                        .popup
                                        .as_ref()
                                        .is_some_and(|p| p.contains_band_control(e.position))
                                {
                                    v.pane.eq_mut().dismiss_band(&key);
                                    cx.notify();
                                }
                            },
                        ))
                    }),
            ))
            .child(self.eq_footer(output, eq, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_numbers_are_one_based_and_scoped_to_the_current_output() {
        let mut editor = Editor::default();
        let now = Instant::now();
        assert!(!editor.select_number("desk", 0, 3, now));
        assert!(!editor.select_number("desk", 4, 3, now));
        for n in 1..=3 {
            assert!(editor.select_number("desk", n, 3, now));
            assert_eq!(editor.selected("desk"), n - 1);
        }
        for n in 10..=MAX_BANDS {
            editor.select_number("desk", n / 10, MAX_BANDS, now);
            assert!(editor.select_number("desk", n % 10, MAX_BANDS, now));
            assert_eq!(editor.selected("desk"), n - 1);
        }
        editor.select_number("desk", 2, MAX_BANDS, now);
        editor.select_number("phones", 1, MAX_BANDS, now);
        assert_eq!(editor.selected("phones"), 0);
        editor.select_number("phones", 3, MAX_BANDS, now + Duration::from_secs(1));
        assert_eq!(editor.selected("phones"), 2);
    }

    #[test]
    fn fine_mode_changes_only_subsequent_motion_and_never_jumps_on_release() {
        let point = |x, y| gpui::point(px(x), px(y));
        let mut pointer = DragPointer::new(point(50., 100.));
        assert_eq!(pointer.advance(point(60., 80.), false), point(10., -20.));
        assert_eq!(pointer.advance(point(60., 80.), true), point(10., -20.));
        assert_eq!(pointer.advance(point(61., 79.), true), point(10.1, -20.1));
        assert_eq!(pointer.advance(point(61., 79.), false), point(10.1, -20.1));
        assert_eq!(pointer.advance(point(60., 80.), false), point(9.1, -19.1));
    }

    #[test]
    fn small_dial_moves_are_continuous_and_survive_preview_round_trips() {
        for param in [Parameter::Frequency, Parameter::Gain, Parameter::Q] {
            let mut previous = param.scaled(0.);
            for step in 1..=1800 {
                let value = param.scaled(f64::from(step) / 1800.);
                assert!(value > previous);
                let json = serde_json::to_string(&value).unwrap();
                assert_eq!(serde_json::from_str::<f64>(&json).unwrap(), value);
                previous = value;
            }
        }
    }

    #[test]
    fn analyzer_settings_follow_the_output_across_comparisons() {
        let mut editor = Editor::default();
        let phones = editor.session("phones");
        phones.spectrum_channel = 1;
        phones.spectrum_settings.size = 1024;
        phones.spectrum_settings.window = tributary_sdk::spectrum::WindowFunction::Blackman;
        phones.spectrum_settings.traces.pre = false;
        phones.switched(EqPreset::Warm.into());
        assert!(phones.spectrum_settings.traces.visible());
        phones.spectrum_settings.traces.post = false;
        editor.target_changed();

        let speakers = editor.session("speakers");
        assert_eq!(speakers.spectrum_channel, 0);
        assert!(speakers.spectrum_settings.traces.pre && speakers.spectrum_settings.traces.post);
        assert_eq!(
            speakers.spectrum_settings.size,
            tributary_sdk::spectrum::MAX_FFT_SIZE
        );

        editor.target_changed();
        let phones = editor.session("phones");
        assert!(!phones.spectrum_settings.traces.visible());
        assert_eq!(phones.spectrum_channel, 1);
        assert_eq!(phones.spectrum_settings.size, 1024);
        assert_eq!(
            phones.spectrum_settings.window,
            tributary_sdk::spectrum::WindowFunction::Blackman
        );
        assert!(phones.history.destination(Direction::Undo).is_none());
    }

    #[test]
    fn target_change_and_external_edits_only_invalidate_affected_history() {
        let mut editor = Editor::default();
        let mut old = Config::default();
        old.set_output_preset("phones", EqPreset::Warm);
        editor.select_band("phones", 2);
        editor.record("phones", EqPreset::Flat.into(), &EqPreset::Warm.into());
        editor.target_changed();
        editor.select_band("speakers", 1);
        editor.target_changed();
        assert_eq!(editor.selected("phones"), 2);
        assert_eq!(editor.selected("speakers"), 1);
        let mut new = old.clone();
        new.set_output_preset("speakers", EqPreset::Bright);
        editor.configuration_changed(&old, &new);
        assert_eq!(editor.selected("speakers"), 0);
        assert!(
            editor.sessions["phones"]
                .history
                .destination(Direction::Undo)
                .is_some()
        );
        let old = new.clone();
        new.set_output_preset("phones", EqPreset::Voice);
        editor.configuration_changed(&old, &new);
        assert!(editor.sessions.is_empty());
    }
}
