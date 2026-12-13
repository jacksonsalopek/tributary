//! One-shot per-channel captures. PipeWire only copies requested signed samples.
//! Allocation, waiting, the Hann window and the FFT run outside the audio callback.
use anyhow::{Result, bail};
use async_io::Timer;
use std::{
    sync::{
        OnceLock,
        atomic::{
            AtomicU32, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    time::{Duration, Instant},
};
use tributary_sdk::spectrum::FFT_SIZE;

const CHANNELS: usize = u64::BITS as usize;
const COUNT_BITS: u32 = 16;
const COUNT_MASK: u64 = (1 << COUNT_BITS) - 1;
const TIMEOUT: Duration = Duration::from_millis(350);

struct Window {
    // One owner can collect a fresh window at a time on this channel.
    reader: async_lock::Mutex<()>,
    // Generation in the high bits and initialized sample count in the low bits.
    progress: AtomicU64,
    samples: [AtomicU32; FFT_SIZE],
}

impl Default for Window {
    fn default() -> Self {
        Self {
            reader: async_lock::Mutex::new(()),
            progress: AtomicU64::new(0),
            samples: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

pub struct Capture {
    active: AtomicU64,
    // The tap allocates PCM storage only for channels clients have requested.
    windows: [OnceLock<Box<Window>>; CHANNELS],
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            active: AtomicU64::new(0),
            windows: std::array::from_fn(|_| OnceLock::new()),
        }
    }
}

struct Request<'a> {
    capture: &'a Capture,
    bit: u64,
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        self.capture.active.fetch_and(!self.bit, Release);
    }
}

impl Capture {
    /// Called by the single PipeWire writer with interleaved F32LE PCM.
    pub fn write(&self, bytes: &[u8], channels: usize) {
        let mut active = self.active.load(Acquire);
        while active != 0 {
            let channel = active.trailing_zeros() as usize;
            active &= active - 1;
            let Some(window) = self.windows[channel].get() else {
                continue;
            };
            let progress = window.progress.load(Acquire);
            let count = (progress & COUNT_MASK) as usize;
            let mut added = 0;
            for (target, frame) in window.samples[count..]
                .iter()
                .zip(bytes.chunks_exact(channels * 4))
            {
                let index = channel * 4;
                let pcm = u32::from_le_bytes(frame[index..index + 4].try_into().unwrap());
                target.store(pcm, Relaxed);
                added += 1;
            }
            if added > 0 {
                // A timed-out/cancelled request may have been replaced while writing.
                let _ =
                    window
                        .progress
                        .compare_exchange(progress, progress + added, Release, Relaxed);
            }
        }
    }

    pub async fn samples(&self, channel: usize) -> Result<Box<[f32; FFT_SIZE]>> {
        let window = self.windows[channel].get_or_init(|| Box::new(Window::default()));
        let deadline = Instant::now() + TIMEOUT;
        let reader =
            futures_lite::future::race(async { Some(window.reader.lock().await) }, async {
                Timer::at(deadline).await;
                None
            })
            .await;
        let Some(_reader) = reader else {
            bail!("Spectrum capture is busy on this channel")
        };
        let generation =
            (window.progress.load(Relaxed) & !COUNT_MASK).wrapping_add(1 << COUNT_BITS);
        window.progress.store(generation, Release);
        let request = Request {
            capture: self,
            bit: 1 << channel,
        };
        self.active.fetch_or(request.bit, Release);
        while window.progress.load(Acquire) != generation + FFT_SIZE as u64 {
            if Instant::now() >= deadline {
                bail!("No complete PCM window arrived for this channel")
            }
            Timer::after(Duration::from_millis(2)).await;
        }
        Ok(Box::new(std::array::from_fn(|i| {
            f32::from_bits(window.samples[i].load(Relaxed))
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::future::{block_on, poll_once, zip};

    #[test]
    fn simultaneous_stereo_requests_read_distinct_signed_pcm_across_blocks() {
        let capture = Capture::default();
        let mut bytes = Vec::new();
        for i in 0..FFT_SIZE {
            let x = i as f32 / FFT_SIZE as f32 - 0.5;
            bytes.extend(x.to_le_bytes());
            bytes.extend((-x).to_le_bytes());
        }
        capture.write(&bytes, 2);
        assert!(capture.windows.iter().all(|s| s.get().is_none()));
        let mut readers = Box::pin(zip(capture.samples(0), capture.samples(1)));
        assert!(block_on(poll_once(&mut readers)).is_none());
        assert_eq!(capture.active.load(Acquire), 3);
        for block in bytes.chunks(128 * 8) {
            capture.write(block, 2);
        }
        let (l, r) = block_on(readers);
        let (l, r) = (l.unwrap(), r.unwrap());
        for i in 0..FFT_SIZE {
            assert_eq!(l[i], i as f32 / FFT_SIZE as f32 - 0.5);
            assert_eq!(r[i], -l[i]);
        }
        assert_eq!(capture.active.load(Acquire), 0);
    }

    #[test]
    fn cancelling_or_timing_out_releases_the_channel_and_discards_partial_audio() {
        let capture = Capture::default();
        let mut previous = Box::pin(capture.samples(0));
        assert!(block_on(poll_once(&mut previous)).is_none());
        capture.write(&1f32.to_le_bytes().repeat(128), 1);
        drop(previous);
        assert_eq!(capture.active.load(Acquire), 0);
        let mut current = Box::pin(capture.samples(0));
        assert!(block_on(poll_once(&mut current)).is_none());
        capture.write(&(-0.5f32).to_le_bytes().repeat(FFT_SIZE), 1);
        assert!(block_on(current).unwrap().iter().all(|x| *x == -0.5));
        assert!(block_on(capture.samples(0)).is_err());
        assert_eq!(capture.active.load(Acquire), 0);
    }
}
