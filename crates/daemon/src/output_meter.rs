//! On-demand measurements of a complete negotiated output block. The control
//! reader serializes requests. Only the callback that fulfills one scans PCM.
use anyhow::{Result, bail};
use async_io::Timer;
use std::{
    sync::atomic::{
        AtomicU32, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
    time::{Duration, Instant},
};
use tributary_sdk::mixer::OutputLevels;

#[derive(Default)]
struct Channel {
    peak: AtomicU32,
    mean_square: AtomicU64,
}

pub struct Tap {
    pub spectra: crate::spectrum::Capture<2, { tributary_sdk::spectrum::MAX_FFT_SIZE }>,
    reader: async_lock::Mutex<()>,
    requested: AtomicU64,
    complete: AtomicU64,
    channels: [Channel; 64],
    count: AtomicU32,
    rate: AtomicU32,
    frames: AtomicU32,
    gain: AtomicU32,
}

impl Default for Tap {
    fn default() -> Self {
        Self {
            spectra: Default::default(),
            reader: async_lock::Mutex::new(()),
            requested: AtomicU64::new(0),
            complete: AtomicU64::new(0),
            channels: std::array::from_fn(|_| Channel::default()),
            count: AtomicU32::new(0),
            rate: AtomicU32::new(0),
            frames: AtomicU32::new(0),
            gain: AtomicU32::new(1.0_f32.to_bits()),
        }
    }
}

impl Tap {
    pub async fn next(&self) -> Result<OutputLevels> {
        let deadline = Instant::now() + Duration::from_millis(350);
        let Some(_reader) =
            futures_lite::future::race(async { Some(self.reader.lock().await) }, async {
                Timer::at(deadline).await;
                None
            })
            .await
        else {
            bail!("Output level capture is busy");
        };
        let request = self.requested.fetch_add(1, Release).wrapping_add(1);
        while self.complete.load(Acquire) != request {
            if Instant::now() >= deadline {
                bail!("No PCM block arrived on this output");
            }
            Timer::after(Duration::from_millis(2)).await;
        }
        let channels = &self.channels[..self.count.load(Relaxed) as usize];
        let read = |field: &AtomicU32| f64::from(f32::from_bits(field.load(Relaxed)));
        Ok(OutputLevels {
            sample_rate: self.rate.load(Relaxed),
            frames: self.frames.load(Relaxed),
            peaks: channels.iter().map(|c| read(&c.peak)).collect(),
            rms: channels
                .iter()
                .map(|c| f64::from_bits(c.mean_square.load(Relaxed)).sqrt())
                .collect(),
            limiter_reduction_db: -20. * read(&self.gain).log10(),
        })
    }
}

// PipeWire owns the negotiated planes during this callback. Filter::drop
// disconnects both streams before releasing its Arc<Tap>.
#[unsafe(no_mangle)]
unsafe extern "C" fn tributary_output_levels(
    tap: *const Tap,
    count: u32,
    rate: u32,
    frames: u32,
    planes: *const *const f32,
    minimum_gain: f64,
) {
    let tap = unsafe { &*tap };
    let request = tap.requested.load(Acquire);
    if request == tap.complete.load(Relaxed) || rate == 0 || frames == 0 || count > 64 {
        return;
    }
    let planes = unsafe { std::slice::from_raw_parts(planes, count as usize) };
    for (target, &plane) in tap.channels.iter().zip(planes) {
        let mut peak = 0f32;
        let mut power = 0f64;
        if !plane.is_null() {
            for &sample in unsafe { std::slice::from_raw_parts(plane, frames as usize) } {
                peak = peak.max(sample.abs());
                power += f64::from(sample) * f64::from(sample);
            }
        }
        target.peak.store(peak.to_bits(), Relaxed);
        target
            .mean_square
            .store((power / f64::from(frames)).to_bits(), Relaxed);
    }
    tap.count.store(count, Relaxed);
    tap.rate.store(rate, Relaxed);
    tap.frames.store(frames, Relaxed);
    tap.gain.store((minimum_gain as f32).to_bits(), Relaxed);
    tap.complete.store(request, Release);
}
