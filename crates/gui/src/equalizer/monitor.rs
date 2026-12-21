//! A passive sink monitor drives the output VU and, when there is no DSP
//! tap, the spectrum. It never changes the playback route or wakes the sink.
use super::SpectrumLayer;
use super::spectrum::{CADENCE, Frames, Target};
use crate::{
    meter_layer::{METER_HEIGHT, paint_meter, presentation_interval},
    meter_motion::{Motion, fraction},
};
use gpui::{
    Bounds, Context, Entity, Render, Task, Timer, Window, canvas, point, prelude::*, px, size,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tributary_monitor::{Mode, Monitor};
use tributary_sdk::metering::{MAX_VU_RATE, VuBallistics};
use tributary_sdk::spectrum::{SpectrumFrame, WindowFunction, analyze_window};

#[derive(Default)]
struct Samples {
    pcm: VecDeque<f32>,
    epoch: u32,
    rate: u32,
}

impl Samples {
    fn append(&mut self, rate: u32, epoch: u32, samples: impl Iterator<Item = f32>, size: usize) {
        if self.rate != rate || self.epoch != epoch {
            self.pcm.clear();
            self.rate = rate;
            self.epoch = epoch;
        }
        self.pcm.extend(samples);
        self.pcm.drain(..self.pcm.len().saturating_sub(size));
    }

    fn frame(&mut self, window: WindowFunction) -> SpectrumFrame {
        let pcm = self.pcm.make_contiguous();
        match pcm.len() {
            256 => analyze_window::<256>((&*pcm).try_into().unwrap(), self.rate, 1., window),
            1024 => analyze_window::<1024>((&*pcm).try_into().unwrap(), self.rate, 1., window),
            4096 => analyze_window::<4096>((&*pcm).try_into().unwrap(), self.rate, 1., window),
            _ => unreachable!("unsupported analyzer resolution"),
        }
    }
}

enum Update {
    Vu([f32; 2], Duration),
    Spectrum(Option<Frames>),
}

const INTERVAL: Duration = Duration::from_micros(1_000_000 / MAX_VU_RATE as u64);

#[derive(Default)]
pub(crate) struct OutputVu {
    target: Option<Target>,
    visible: Arc<AtomicBool>,
    task: Option<Task<()>>,
    tracks: Vec<Motion>,
}

impl OutputVu {
    pub(super) fn follow(
        &mut self,
        target: Option<Target>,
        spectrum: &Entity<SpectrumLayer>,
        cx: &mut Context<Self>,
    ) {
        if self.target == target {
            return;
        }
        self.target = target.clone();
        self.task = None;
        self.tracks.clear();
        cx.notify();
        let Some(target) = target else { return };
        let count = if target.positions.len() == 2 { 2 } else { 1 };
        self.tracks.resize(count, Motion::new(0., Instant::now()));
        let (sender, receiver) = async_channel::bounded(3);
        let graph = spectrum.read(cx).visible.clone();
        let spectrum = spectrum.downgrade();
        let worker = cx.background_spawn(capture(target, self.visible.clone(), graph, sender));
        self.task = Some(cx.spawn(async move |meter, cx| {
            let _worker = worker;
            while let Ok(update) = receiver.recv().await {
                let result = match update {
                    Update::Spectrum(frames) => {
                        spectrum.update(cx, |layer, cx| layer.receive(frames, cx))
                    }
                    Update::Vu(levels, interval) => meter.update(cx, |meter, cx| {
                        let now = Instant::now();
                        for (track, level) in meter.tracks.iter_mut().zip(levels) {
                            if track.change_target(now, fraction(level), interval) {
                                cx.notify();
                            }
                        }
                    }),
                };
                if result.is_err() {
                    break;
                }
            }
        }));
    }
}

impl Render for OutputVu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let visible = self.visible.clone();
        let tracks = self.tracks.clone();
        let pitch = px(METER_HEIGHT + 3.);
        canvas(
            move |bounds, window, _| {
                // Leave the numeric peak and controls readable at minimum width.
                let showing = bounds.size.width >= px(24.)
                    && !bounds.intersect(&window.content_mask().bounds).is_empty();
                visible.store(showing, Ordering::Relaxed);
                showing
            },
            move |bounds, showing, window, cx| {
                if !showing {
                    return;
                }
                let now = Instant::now();
                for (i, track) in tracks.iter().enumerate() {
                    let top = if tracks.len() == 1 {
                        pitch * 0.5
                    } else {
                        pitch * i as f32
                    };
                    let bar = Bounds::new(
                        bounds.origin + point(px(0.), top),
                        size(bounds.size.width, px(METER_HEIGHT)),
                    );
                    paint_meter(bar, track.sample(now), window, cx);
                }
                if tracks.iter().any(|track| track.animating(now)) {
                    window.request_animation_frame();
                }
            },
        )
        .max_w(px(90.))
        .flex_1()
        .min_w_0()
        .h(pitch + px(METER_HEIGHT))
    }
}

#[derive(Default)]
struct Vu {
    levels: [f32; 2],
    duration: Duration,
}

impl Vu {
    fn advance(&mut self, pcm: &[f32], channels: usize, channel: usize, rate: u32) {
        let frames = pcm.len() / channels;
        if frames == 0 {
            return;
        }
        self.duration = Duration::from_secs_f64(frames as f64 / f64::from(rate));
        let step = VuBallistics::over(self.duration);
        // Stereo uses both tracks. Wider layouts follow the analyzer channel.
        let (start, count) = if channels == 2 { (0, 2) } else { (channel, 1) };
        for (index, level) in self.levels[..count].iter_mut().enumerate() {
            let sum = pcm
                .iter()
                .skip(start + index)
                .step_by(channels)
                .filter(|s| s.is_finite())
                .map(|s| f64::from(s.abs()))
                .sum::<f64>();
            *level = step.advance(*level, (sum / frames as f64) as f32);
        }
    }
}

async fn capture(
    target: Target,
    meter: Arc<AtomicBool>,
    graph: Arc<AtomicBool>,
    sender: async_channel::Sender<Update>,
) {
    let channel = target.channel as usize;
    let channels = target.positions.len();
    let size = target.size as usize;
    if channel >= channels {
        return;
    }
    let fft = || target.rate.is_none() && graph.load(Ordering::Relaxed);
    let visible = || meter.load(Ordering::Relaxed) || fft();
    while !sender.is_closed() {
        if !visible() {
            Timer::after(Duration::from_millis(150)).await;
            continue;
        }
        if let Ok(mut monitor) = Monitor::open(&target.output, &target.positions, Mode::Passive) {
            let mut samples = Samples::default();
            let mut last = Instant::now();
            let mut fresh = false;
            let mut vu = Vu::default();
            let mut delivered = last;
            let mut received = last;
            let mut epoch = None;
            'capture: while visible() && !sender.is_closed() {
                // Drain more often than we run FFTs. At low PipeWire
                // quantums the bounded monitor queue fills in under 20 ms.
                loop {
                    let block = match monitor.read() {
                        Ok(Some(block)) => block,
                        Ok(None) => break,
                        Err(_) => break 'capture,
                    };
                    if epoch != Some(block.epoch) {
                        epoch = Some(block.epoch);
                        vu = Vu::default();
                    }
                    received = Instant::now();
                    vu.advance(block.samples(), channels, channel, block.rate);
                    if fft() {
                        samples.append(
                            block.rate,
                            block.epoch,
                            block
                                .samples()
                                .iter()
                                .skip(channel)
                                .step_by(channels)
                                .copied(),
                            size,
                        );
                        fresh = true;
                    }
                }
                if delivered.elapsed() >= INTERVAL && vu.duration != Duration::ZERO {
                    let interval = presentation_interval(INTERVAL, vu.duration);
                    // A passive sink can stop delivering blocks without a silent tail.
                    if received.elapsed() > (vu.duration * 3).max(Duration::from_millis(40)) {
                        let release = VuBallistics::over(delivered.elapsed());
                        vu.levels = vu.levels.map(|level| release.advance(level, 0.));
                        if vu.levels.iter().all(|&v| fraction(v) == 0.) {
                            vu = Vu::default();
                        }
                    }
                    let update = Update::Vu(vu.levels, interval);
                    if vu.duration.is_zero() {
                        // The final idle reading has no subsequent block to replace it.
                        let _ = sender.send(update).await;
                    } else {
                        let _ = sender.try_send(update);
                    }
                    delivered = Instant::now();
                }
                if !fft() {
                    samples.pcm.clear();
                    fresh = false;
                } else if fresh && samples.pcm.len() == size && last.elapsed() >= CADENCE {
                    fresh = false;
                    let frame = samples.frame(target.window);
                    // No processor means pre and post are identical.
                    if sender
                        .send(Update::Spectrum(Some((frame.clone(), frame))))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    last = Instant::now();
                } else if !samples.pcm.is_empty() && last.elapsed() > Duration::from_millis(250) {
                    samples.pcm.clear();
                    fresh = false;
                    let _ = sender.send(Update::Spectrum(None)).await;
                    last = Instant::now();
                }
                let pause = if vu.duration.is_zero() {
                    CADENCE
                } else {
                    Duration::from_millis(5)
                };
                Timer::after(pause).await;
            }
        }
        let _ = sender.send(Update::Vu([0.; 2], INTERVAL)).await;
        if target.rate.is_none() {
            let _ = sender.send(Update::Spectrum(None)).await;
        }
        Timer::after(Duration::from_millis(500)).await;
    }
}

#[test]
fn native_windows_use_only_recent_samples_from_the_same_segment() {
    let mut samples = Samples::default();
    samples.append(48000, 1, (0..512).map(|i| i as f32), 256);
    assert_eq!(samples.pcm.front(), Some(&256.));
    samples.append(48000, 2, std::iter::once(0.), 256);
    assert_eq!(samples.pcm.len(), 1);
    samples.append(44100, 2, std::iter::repeat_n(1., 256), 256);
    let frame = samples.frame(WindowFunction::Hann);
    assert_eq!(frame.sample_rate, 44100);
    assert!((frame.magnitudes[0] - 1.).abs() < 1e-6);
}

#[test]
fn output_vu_uses_router_calibration_and_tracks_the_selected_channels() {
    let mut vu = Vu::default();
    let nominal = 10f32.powf(-18. / 20.);
    let mut stereo = Vec::new();
    for i in 0..480 {
        let sample = (std::f32::consts::TAU * i as f32 / 48.).sin();
        stereo.extend([sample * nominal, sample * 0.01]);
    }
    for _ in 0..100 {
        vu.advance(&stereo, 2, 1, 48000);
    }
    assert!((fraction(vu.levels[0]) - 0.7).abs() < 0.001);
    assert!((fraction(vu.levels[1]) - 1. / 3.).abs() < 0.001);
    let mut surround = Vu::default();
    let mut pcm = vec![0.; 480 * 6];
    for i in 0..480 {
        pcm[i * 6 + 4] = stereo[i * 2];
    }
    for _ in 0..30 {
        surround.advance(&pcm, 6, 4, 48000);
    }
    assert!((surround.levels[0] / nominal - 0.99).abs() < 0.002);
    assert_eq!(surround.levels[1], 0.);
}
