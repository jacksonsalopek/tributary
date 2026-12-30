//! A visible output graph requests one pair of synchronized PCM spectra at a time.
use super::plot::{self, Plot};
use crate::meter_motion::Motion;
use gpui::{Context, Render, Task, Timer, Window, canvas, prelude::*};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tributary_sdk::{
    AsyncRouterProxy, connect_router,
    spectrum::{SpectrumFrame, WindowFunction},
};

#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub traces: Traces,
    pub size: usize,
    pub window: WindowFunction,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            traces: Traces::default(),
            // At 48 kHz this places measured bins on both sides of 20 Hz.
            size: tributary_sdk::spectrum::MAX_FFT_SIZE,
            window: WindowFunction::default(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Traces {
    pub pre: bool,
    pub post: bool,
}

impl Default for Traces {
    fn default() -> Self {
        Self {
            pre: true,
            post: true,
        }
    }
}

impl Traces {
    pub fn visible(self) -> bool {
        self.pre || self.post
    }
}

pub(super) type Frames = (SpectrumFrame, SpectrumFrame);

#[derive(Clone, PartialEq)]
pub(crate) struct Target {
    pub output: String,
    pub channel: u32,
    pub rate: Option<u32>,
    pub positions: Vec<String>,
    pub size: u32,
    pub window: WindowFunction,
}

/// Each visible display owns one reader and reuses its connection between
/// successful measurements. Hidden readers sleep without requesting PCM.
pub(super) async fn poll_output<T, F: Future<Output = Option<T>>>(
    visible: Arc<AtomicBool>,
    sender: async_channel::Sender<Option<T>>,
    interval: Duration,
    read: impl Fn(AsyncRouterProxy<'static>) -> F,
) {
    let mut proxy = None;
    while !sender.is_closed() {
        if !visible.load(Ordering::Relaxed) {
            Timer::after(Duration::from_millis(200)).await;
            continue;
        }
        if proxy.is_none() {
            proxy = connect_router().await.ok();
        }
        let start = Instant::now();
        let value = match &proxy {
            Some(p) => read(p.clone()).await,
            None => None,
        };
        let pause = if value.is_some() {
            interval
                .saturating_sub(start.elapsed())
                .max(Duration::from_millis(1))
        } else {
            proxy = None;
            Duration::from_millis(150)
        };
        if sender.send(value).await.is_err() {
            break;
        }
        Timer::after(pause).await;
    }
}

pub(super) const CADENCE: Duration = Duration::from_millis(20);
const RELEASE: Duration = Duration::from_millis(155);
// Retain the full analyzer range so a view change can redraw the current
// frame without waiting for another FFT or restarting the envelope.
pub(super) const FLOOR: f64 = -120.;

pub(super) fn fraction(amplitude: f64) -> f32 {
    let db = 20. * amplitude.max(1e-12).log10();
    (1. - db.clamp(FLOOR, 0.) / FLOOR) as f32
}

// The FFT clock and the display clock are independent. Retarget from the
// currently painted dB value so a new block never causes a jump mid-frame.
#[derive(Default)]
pub(super) struct Envelope {
    pub step_hz: f64,
    pub bins: [Vec<Motion>; 2],
    last: Option<Instant>,
}

impl Envelope {
    fn update(&mut self, frames: Option<Frames>, now: Instant) -> bool {
        let mut changed = false;
        let Some((pre, post)) = frames else {
            for bin in self.bins.iter_mut().flatten() {
                changed |= bin.change_target(now, 0., RELEASE);
            }
            self.last = None;
            return changed;
        };
        let step = f64::from(pre.sample_rate) / f64::from(pre.fft_size);
        if self.step_hz != step {
            self.step_hz = step;
            self.bins = Default::default();
            changed = true;
        }
        let attack = self
            .last
            .replace(now)
            .map_or(CADENCE, |prev| now.saturating_duration_since(prev))
            .clamp(Duration::from_millis(28), Duration::from_millis(96));
        for (bins, frame) in self.bins.iter_mut().zip([pre, post]) {
            bins.resize(frame.magnitudes.len(), Motion::new(0., now));
            for (bin, amplitude) in bins.iter_mut().zip(frame.magnitudes) {
                let value = fraction(amplitude);
                let duration = if value < bin.sample(now) {
                    RELEASE
                } else {
                    attack
                };
                changed |= bin.change_target(now, value, duration);
            }
        }
        changed
    }
}

#[derive(Default)]
pub(crate) struct SpectrumLayer {
    target: Option<Target>,
    traces: Traces,
    viewport: super::Viewport,
    enabled: bool,
    task: Option<Task<()>>,
    frames: Rc<RefCell<Envelope>>,
    pub(super) visible: Arc<AtomicBool>,
}

impl SpectrumLayer {
    pub(super) fn receive(&mut self, frames: Option<Frames>, cx: &mut Context<Self>) {
        if self.target.is_some() && self.frames.borrow_mut().update(frames, Instant::now()) {
            cx.notify();
        }
    }

    pub(super) fn set_viewport(
        &mut self,
        viewport: super::Viewport,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.viewport != viewport || self.enabled != enabled {
            self.enabled = enabled;
            self.viewport = viewport;
            cx.notify();
        }
    }

    pub(super) fn follow(
        &mut self,
        target: Option<Target>,
        traces: Traces,
        cx: &mut Context<Self>,
    ) {
        // Pre and post arrive as a pair. Switching between them can reuse the
        // current frames and reader. Hiding both releases the reader entirely.
        if self.traces != traces {
            self.traces = traces;
            cx.notify();
        }
        let target = target.filter(|_| traces.visible());
        if self.target == target {
            return;
        }
        self.target = target.clone();
        self.task = None;
        self.frames = Default::default();
        self.visible.store(false, Ordering::Relaxed);
        cx.notify();
        // The passive output meter supplies spectra when no DSP tap exists.
        let Some(target) = target.filter(|t| t.rate.is_some()) else {
            return;
        };
        let (sender, receiver) = async_channel::bounded(1);
        let visible = self.visible.clone();
        let worker = cx.background_spawn(async move {
            poll_output(visible, sender, CADENCE, |proxy| {
                let target = target.clone();
                async move {
                    let frames = proxy
                        .analyze_output(
                            &target.output,
                            target.channel,
                            target.size,
                            target.window.name(),
                        )
                        .await
                        .ok()?;
                    [&frames.0, &frames.1]
                        .iter()
                        .all(|frame| {
                            Some(frame.sample_rate) == target.rate
                                && frame.fft_size == target.size
                                && frame.magnitudes.len() == target.size as usize / 2 + 1
                        })
                        .then_some(frames)
                }
            })
            .await;
        });
        self.task = Some(cx.spawn(async move |layer, cx| {
            let _worker = worker;
            while let Ok(frames) = receiver.recv().await {
                if layer
                    .update(cx, |layer, cx| layer.receive(frames, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}

impl Render for SpectrumLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let frames = self.frames.clone();
        let traces = self.traces;
        let enabled = self.enabled;
        let viewport = self.viewport;
        let visible = self.visible.clone();
        let channel = self.target.as_ref().map_or(0, |target| target.channel);
        canvas(
            move |bounds, window, _| {
                let showing = !bounds.intersect(&window.content_mask().bounds).is_empty();
                visible.store(showing && traces.visible(), Ordering::Relaxed);
                showing
            },
            move |bounds, showing, window, cx| {
                let frames = frames.borrow();
                if showing && frames.step_hz > 0. {
                    let now = Instant::now();
                    let colors = crate::theme::eq_analyzer(enabled);
                    plot::spectrum(
                        Plot::new(bounds, viewport),
                        channel,
                        [
                            traces.pre.then_some(colors.pre),
                            traces.post.then_some(colors.post),
                        ],
                        &frames,
                        now,
                        window,
                        cx,
                    );
                    if frames.bins.iter().flatten().any(|bin| bin.animating(now)) {
                        window.request_animation_frame();
                    }
                }
            },
        )
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_motion_retargets_and_releases_on_missing_pcm() {
        let start = Instant::now();
        let frame = SpectrumFrame {
            sample_rate: 48000,
            fft_size: 256,
            magnitudes: vec![0., 1.],
        };
        let mut env = Envelope::default();
        assert!(env.update(Some((frame.clone(), frame)), start));
        let mid = start + Duration::from_millis(14);
        assert_eq!(env.bins[0][1].sample(mid), 0.5);
        assert!(env.update(None, mid));
        assert_eq!(env.bins[0][1].sample(mid), 0.5);
        assert!(env.bins[0][1].animating(mid + CADENCE));
        assert_eq!(env.bins[0][1].sample(mid + RELEASE), 0.);
        assert!(!env.update(None, mid + RELEASE));
    }
}
