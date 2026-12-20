use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, spa};
use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{
            AtomicU32, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    time::{Duration, Instant},
};

use tributary_sdk::metering::VuBallistics;

const MAX_CHANNELS: usize = 64;
const RATE: u32 = 48000;

pub struct Meter {
    _listener: pw::stream::StreamListener<Data>,
    pub stream: pw::stream::StreamRc,
    readings: Arc<Readings>,
    pub vu_gain: Option<f32>,
    channels: usize,
}

/// A non-realtime reader for one PipeWire tap. Cloning it does not touch the stream.
#[derive(Clone)]
pub struct Tap {
    readings: Arc<Readings>,
    pub gain: f32,
    channels: usize,
}

struct Readings {
    clock: Instant,
    block_end_ns: AtomicU64,
    block_span_ns: AtomicU64,
    block_peaks: [AtomicU32; MAX_CHANNELS],
    peaks: [AtomicU32; MAX_CHANNELS],
    vu: [AtomicU32; MAX_CHANNELS],
    sequence: AtomicU64,
    spectrum: crate::spectrum::Capture,
}

struct Data {
    last_block: Option<Instant>,
    readings: Arc<Readings>,
    channels: usize,
}

impl Meter {
    pub fn new(core: &pw::core::CoreRc, name: &str, channels: usize) -> Result<Self> {
        let positions = super::engine::port_names(channels);
        // These taps own their ports and links. Advertising a capture
        // stream makes policy try to reconfigure a running adapter and can
        // stall unrelated stream moves during a graph rebuild.
        let stream = pw::stream::StreamRc::new(
            core.clone(),
            "Tributary peak meter",
            properties! {
                "node.name" => name,
                "media.class" => "DSP/Audio",
                "media.type" => "Audio",
                "media.category" => "Capture",
                "node.autoconnect" => "false",
                "node.passive" => "true",
                "node.dont-reconnect" => "true",
                "audio.position" => positions,
                "stream.dont-remix" => "true",
                "adapter.auto-port-config" => "{ mode = dsp monitor = false position = preserve }",
            },
        )?;
        let readings = Arc::new(Readings {
            clock: Instant::now(),
            block_end_ns: AtomicU64::new(0),
            block_span_ns: AtomicU64::new(0),
            block_peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            vu: std::array::from_fn(|_| AtomicU32::new(0)),
            sequence: AtomicU64::new(0),
            spectrum: crate::spectrum::Capture::default(),
        });
        let listener = stream
            .add_local_listener_with_user_data(Data {
                readings: readings.clone(),
                last_block: None,
                channels,
            })
            .process(|stream, data| {
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let Some(input) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let start = input.chunk().offset() as usize;
                let end = start.saturating_add(input.chunk().size() as usize);
                let Some(samples) = input.data().and_then(|bytes| bytes.get(start..end)) else {
                    return;
                };
                let frames = samples.len() / (data.channels * 4);
                if frames == 0 {
                    return;
                }
                let mut peaks = [0f32; MAX_CHANNELS];
                let mut sums = [0f64; MAX_CHANNELS];
                for frame in samples.chunks_exact(data.channels * 4) {
                    for (index, bytes) in frame.chunks_exact(4).enumerate() {
                        let sample =
                            f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).abs();
                        if sample.is_finite() {
                            peaks[index] = peaks[index].max(sample);
                            sums[index] += f64::from(sample);
                        }
                    }
                }
                let now = Instant::now();
                let duration = Duration::from_secs_f64(frames as f64 / f64::from(RATE));
                let elapsed = data
                    .last_block
                    .replace(now)
                    .map_or(duration, |last| now - last);
                let step = VuBallistics::over(duration);
                // A passive stream may stop receiving callbacks while the graph is idle.
                let idle = VuBallistics::over(if elapsed > duration * 3 {
                    elapsed - duration
                } else {
                    Duration::ZERO
                });
                // Odd while publishing, even once every channel belongs to the same block.
                data.readings
                    .sequence
                    .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                for index in 0..data.channels {
                    data.readings.block_peaks[index].store(peaks[index].to_bits(), Relaxed);
                    data.readings.peaks[index].fetch_max(peaks[index].to_bits(), Relaxed);
                    let target = &data.readings.vu[index];
                    let previous = idle.advance(f32::from_bits(target.load(Relaxed)), 0.);
                    let vu = step.advance(previous, (sums[index] / frames as f64) as f32);
                    target.store(vu.to_bits(), Relaxed);
                }
                data.readings
                    .block_end_ns
                    .store((now - data.readings.clock).as_nanos() as u64, Relaxed);
                data.readings
                    .block_span_ns
                    .store(duration.as_nanos() as u64, Relaxed);
                data.readings.sequence.fetch_add(1, Release);
                data.readings.spectrum.write(samples, data.channels);
            })
            .register()?;
        let mut format = spa::param::audio::AudioInfoRaw::new();
        format.set_format(spa::param::audio::AudioFormat::F32LE);
        format.set_channels(channels as u32);
        format.set_rate(RATE);
        let mut positions = [0u32; MAX_CHANNELS];
        if channels == 2 {
            positions[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
            positions[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
        } else {
            for (index, position) in positions.iter_mut().take(channels).enumerate() {
                *position = spa::sys::SPA_AUDIO_CHANNEL_AUX0 + index as u32;
            }
        }
        format.set_position(positions);
        let format = spa::pod::Value::Object(spa::pod::Object {
            type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: spa::param::ParamType::EnumFormat.as_raw(),
            properties: format.into(),
        });
        let (bytes, _) =
            spa::pod::serialize::PodSerializer::serialize(Cursor::new(Vec::new()), &format)
                .map_err(|error| anyhow!("Serializing meter format: {error:?}"))?;
        let bytes = bytes.into_inner();
        let param =
            spa::pod::Pod::from_bytes(&bytes).ok_or_else(|| anyhow!("Invalid meter format"))?;
        stream.connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
            &mut [param],
        )?;
        Ok(Self {
            _listener: listener,
            stream,
            readings,
            vu_gain: None,
            channels,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn tap(&self, gain: f32) -> Tap {
        Tap {
            readings: self.readings.clone(),
            channels: self.channels,
            gain,
        }
    }

    pub fn read_into(&self, values: &mut Vec<f32>) {
        values.clear();
        values.extend(
            self.readings.peaks[..self.channels]
                .iter()
                .map(|peak| f32::from_bits(peak.swap(0, Relaxed))),
        );
    }
}

impl Tap {
    pub async fn spectrum(&self, channel: usize) -> Result<tributary_sdk::spectrum::SpectrumFrame> {
        anyhow::ensure!(
            channel < self.channels,
            "Channel is outside this meter's channel bank"
        );
        let samples = self.readings.spectrum.samples(channel).await?;
        let gain = self.gain;
        Ok(blocking::unblock(move || tributary_sdk::spectrum::analyze(&samples, RATE, gain)).await)
    }

    pub fn block_span_ns(&self) -> u64 {
        self.readings.block_span_ns.load(Relaxed)
    }

    fn idle(&self) -> Duration {
        let r = &self.readings;
        let age = r
            .clock
            .elapsed()
            .saturating_sub(Duration::from_nanos(r.block_end_ns.load(Relaxed)));
        let span = Duration::from_nanos(self.block_span_ns());
        // Hold through the expected next callback, including ordinary scheduling jitter.
        if age > span * 2 {
            age.saturating_sub(span)
        } else {
            Duration::ZERO
        }
    }

    pub fn vu_into(&self, values: &mut Vec<f32>) {
        let idle = VuBallistics::over(self.idle());
        values.clear();
        values.extend(self.readings.vu[..self.channels].iter().map(|slot| {
            let vu = idle.advance(f32::from_bits(slot.load(Relaxed)), 0.) * self.gain;
            if vu < 0.00001 { 0. } else { vu.min(f32::MAX) }
        }));
    }

    pub fn latest(&self) -> (u64, Vec<f64>, Vec<f64>) {
        let mut peaks = Vec::with_capacity(self.channels);
        let mut levels = Vec::with_capacity(self.channels);
        loop {
            let sequence = self.readings.sequence.load(Acquire);
            if sequence.is_multiple_of(2) {
                self.vu_into(&mut levels);
                let active = self.idle().is_zero();
                peaks.clear();
                peaks.extend(
                    self.readings.block_peaks[..self.channels]
                        .iter()
                        .map(|peak| {
                            if active {
                                f64::from(f32::from_bits(peak.load(Relaxed))) * f64::from(self.gain)
                            } else {
                                0.
                            }
                        }),
                );
                std::sync::atomic::fence(Acquire);
                if sequence == self.readings.sequence.load(Relaxed) {
                    return (
                        sequence / 2,
                        peaks,
                        levels.into_iter().map(f64::from).collect(),
                    );
                }
            }
            std::thread::yield_now();
        }
    }
}
