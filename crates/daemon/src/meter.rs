use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, spa};
use std::{
    cell::Cell,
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
    seen: Cell<(u64, Instant)>,
}

struct Readings {
    peaks: [AtomicU32; MAX_CHANNELS],
    vu: [AtomicU32; MAX_CHANNELS],
    sequence: AtomicU64,
}

struct Data {
    last_block: Option<Instant>,
    readings: Arc<Readings>,
    channels: usize,
}

impl Meter {
    pub fn new(core: &pw::core::CoreRc, name: &str, channels: usize) -> Result<Self> {
        let positions = super::engine::port_names(channels);
        let stream = pw::stream::StreamRc::new(
            core.clone(),
            "Tributary peak meter",
            properties! {
                "node.name" => name,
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
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            vu: std::array::from_fn(|_| AtomicU32::new(0)),
            sequence: AtomicU64::new(0),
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
                for index in 0..data.channels {
                    data.readings.peaks[index].fetch_max(peaks[index].to_bits(), Relaxed);
                    let target = &data.readings.vu[index];
                    let previous = idle.advance(f32::from_bits(target.load(Relaxed)), 0.);
                    let vu = step.advance(previous, (sums[index] / frames as f64) as f32);
                    target.store(vu.to_bits(), Relaxed);
                }
                data.readings.sequence.fetch_add(1, Release);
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
            seen: Cell::new((0, Instant::now())),
            channels,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn vu_into(&self, values: &mut Vec<f32>, gain: f32, now: Instant) {
        let sequence = self.readings.sequence.load(Acquire);
        let (last, time) = self.seen.get();
        let elapsed = if last == sequence {
            now - time
        } else {
            self.seen.set((sequence, now));
            Duration::ZERO
        };
        let idle = VuBallistics::over(elapsed);
        values.clear();
        values.extend(self.readings.vu[..self.channels].iter().map(|slot| {
            let vu = idle.advance(f32::from_bits(slot.load(Relaxed)), 0.) * gain;
            if vu < 0.00001 { 0. } else { vu.min(f32::MAX) }
        }));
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
