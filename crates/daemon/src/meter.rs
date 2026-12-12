use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, spa};
use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};

const MAX_CHANNELS: usize = 64;

pub struct Meter {
    _listener: pw::stream::StreamListener<Data>,
    pub stream: pw::stream::StreamRc,
    peaks: Arc<[AtomicU32; MAX_CHANNELS]>,
    channels: usize,
}

struct Data {
    peaks: Arc<[AtomicU32; MAX_CHANNELS]>,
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
        let peaks = Arc::new(std::array::from_fn(|_| AtomicU32::new(0)));
        let listener = stream
            .add_local_listener_with_user_data(Data {
                peaks: peaks.clone(),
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
                if data.channels == 0 {
                    return;
                }
                let mut peaks = [0f32; MAX_CHANNELS];
                for frame in samples.chunks_exact(data.channels * 4) {
                    for (peak, bytes) in peaks.iter_mut().zip(frame.chunks_exact(4)) {
                        let sample = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                        if sample.is_finite() {
                            *peak = peak.max(sample.abs());
                        }
                    }
                }
                for (slot, peak) in data.peaks[..data.channels].iter().zip(peaks) {
                    slot.fetch_max(peak.to_bits(), Relaxed);
                }
            })
            .register()?;
        let mut format = spa::param::audio::AudioInfoRaw::new();
        format.set_format(spa::param::audio::AudioFormat::F32LE);
        format.set_channels(channels as u32);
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
            peaks,
            channels,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn read_into(&self, values: &mut Vec<f32>) {
        values.clear();
        values.extend(
            self.peaks[..self.channels]
                .iter()
                .map(|peak| f32::from_bits(peak.swap(0, Relaxed))),
        );
    }
}
