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
use tributary_sdk::spectrum::{
    FFT_SIZE, MAX_FFT_SIZE, SpectrumFrame, WindowFunction, analyze_window,
};

const CHANNELS: usize = u64::BITS as usize;
const COUNT_BITS: u32 = 16;
const COUNT_MASK: u64 = (1 << COUNT_BITS) - 1;
const EPOCH_BITS: u32 = COUNT_BITS * 2;
const TIMEOUT: Duration = Duration::from_millis(350);

struct Window<const LANES: usize, const CAP: usize> {
    // One owner can collect a fresh window at a time on this channel.
    reader: async_lock::Mutex<()>,
    // One atomic publishes the generation, requested length and initialized sample count.
    progress: AtomicU64,
    rate: AtomicU32,
    samples: [[AtomicU32; CAP]; LANES],
}

impl<const LANES: usize, const CAP: usize> Default for Window<LANES, CAP> {
    fn default() -> Self {
        Self {
            reader: async_lock::Mutex::new(()),
            progress: AtomicU64::new(0),
            rate: AtomicU32::new(0),
            samples: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
        }
    }
}

pub struct Capture<const LANES: usize = 1, const CAP: usize = FFT_SIZE> {
    active: AtomicU64,
    // The tap allocates PCM storage only for channels clients have requested.
    windows: [OnceLock<Box<Window<LANES, CAP>>>; CHANNELS],
}

impl<const LANES: usize, const CAP: usize> Default for Capture<LANES, CAP> {
    fn default() -> Self {
        Self {
            active: AtomicU64::new(0),
            windows: std::array::from_fn(|_| OnceLock::new()),
        }
    }
}

struct Request<'a, const LANES: usize, const CAP: usize> {
    capture: &'a Capture<LANES, CAP>,
    bit: u64,
}

impl<const LANES: usize, const CAP: usize> Drop for Request<'_, LANES, CAP> {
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
            if channel >= channels {
                break;
            }
            self.write_window(
                channel,
                48_000,
                bytes.chunks_exact(channels * 4).map(|frame| {
                    let index = channel * 4;
                    [u32::from_le_bytes(
                        frame[index..index + 4].try_into().unwrap(),
                    )]
                }),
            );
        }
    }

    pub async fn samples(&self, channel: usize) -> Result<Box<[f32; FFT_SIZE]>> {
        let (_, samples) = self.frame(channel).await?;
        let [samples] = *samples;
        Ok(Box::new(samples))
    }
}

impl<const CAP: usize> Capture<2, CAP> {
    // A plane's pre and post samples belong to the same processing callback.
    pub fn write_pair(&self, channel: usize, rate: u32, input: &[f32], output: &[f32]) {
        if rate != 0 && channel < CHANNELS && self.active.load(Acquire) & (1 << channel) != 0 {
            self.write_window(
                channel,
                rate,
                input
                    .iter()
                    .zip(output)
                    .map(|(a, b)| [a.to_bits(), b.to_bits()]),
            );
        }
    }
}

impl<const LANES: usize, const CAP: usize> Capture<LANES, CAP> {
    fn write_window(&self, channel: usize, rate: u32, frames: impl Iterator<Item = [u32; LANES]>) {
        let Some(window) = self.windows[channel].get() else {
            return;
        };
        let progress = window.progress.load(Acquire);
        let mut count = (progress & COUNT_MASK) as usize;
        let length = ((progress >> COUNT_BITS) & COUNT_MASK) as usize;
        if count >= length {
            return;
        }
        if window.rate.load(Relaxed) != rate {
            count = 0;
            window.rate.store(rate, Relaxed);
        }
        for frame in frames.take(length - count) {
            for (plane, bits) in window.samples.iter().zip(frame) {
                plane[count].store(bits, Relaxed);
            }
            count += 1;
        }
        // A timed-out or cancelled generation may have been replaced while writing.
        let next = (progress & !COUNT_MASK) + count as u64;
        let _ = window
            .progress
            .compare_exchange(progress, next, Release, Relaxed);
    }

    pub async fn frame<const N: usize>(
        &self,
        channel: usize,
    ) -> Result<(u32, Box<[[f32; N]; LANES]>)> {
        const {
            assert!(N > 0 && N <= CAP && CAP <= u16::MAX as usize);
        }
        anyhow::ensure!(channel < CHANNELS, "Channel is outside this capture bank");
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
        let epoch = (window.progress.load(Relaxed) >> EPOCH_BITS).wrapping_add(1);
        let generation = (epoch << EPOCH_BITS) | ((N as u64) << COUNT_BITS);
        window.progress.store(generation, Release);
        let request = Request {
            capture: self,
            bit: 1 << channel,
        };
        self.active.fetch_or(request.bit, Release);
        while window.progress.load(Acquire) != generation + N as u64 {
            if Instant::now() >= deadline {
                bail!("No complete PCM window arrived for this channel")
            }
            Timer::after(Duration::from_millis(2)).await;
        }
        Ok((
            window.rate.load(Relaxed),
            Box::new(std::array::from_fn(|lane| {
                std::array::from_fn(|i| f32::from_bits(window.samples[lane][i].load(Relaxed)))
            })),
        ))
    }
}

impl Capture<2, MAX_FFT_SIZE> {
    pub async fn spectra(
        &self,
        channel: usize,
        size: u32,
        name: &str,
    ) -> Result<(SpectrumFrame, SpectrumFrame)> {
        let window = WindowFunction::parse(name)?;
        match size {
            256 => self.analyzed::<256>(channel, window).await,
            1024 => self.analyzed::<1024>(channel, window).await,
            4096 => self.analyzed::<4096>(channel, window).await,
            _ => bail!("FFT size must be 256, 1024 or 4096"),
        }
    }

    async fn analyzed<const N: usize>(
        &self,
        channel: usize,
        window: WindowFunction,
    ) -> Result<(SpectrumFrame, SpectrumFrame)> {
        let (rate, pcm) = self.frame::<N>(channel).await?;
        Ok(blocking::unblock(move || {
            (
                analyze_window(&pcm[0], rate, 1., window),
                analyze_window(&pcm[1], rate, 1., window),
            )
        })
        .await)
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
    fn paired_capture_starts_a_fresh_window_on_rate_change() {
        let capture = Capture::<2>::default();
        let mut result = Box::pin(capture.frame::<FFT_SIZE>(1));
        assert!(block_on(poll_once(&mut result)).is_none());
        capture.write_pair(1, 44100, &[1.; 128], &[0.5; 128]);
        capture.write_pair(0, 96000, &[1.; FFT_SIZE], &[1.; FFT_SIZE]);
        let dry = std::array::from_fn::<_, FFT_SIZE, _>(|i| i as f32 / 1024. - 0.5);
        let wet = dry.map(|x| x * -0.25);
        capture.write_pair(1, 96000, &dry[..512], &wet[..512]);
        assert!(block_on(poll_once(&mut result)).is_none());
        capture.write_pair(1, 96000, &dry[512..], &wet[512..]);
        let (rate, samples) = block_on(result).unwrap();
        assert_eq!(rate, 96000);
        assert_eq!(*samples, [dry, wet]);
        assert_eq!(capture.active.load(Acquire), 0);
    }

    #[test]
    fn changing_resolution_discards_a_cancelled_requests_samples() {
        let capture = Capture::<2, MAX_FFT_SIZE>::default();
        let mut long = Box::pin(capture.frame::<4096>(0));
        assert!(block_on(poll_once(&mut long)).is_none());
        capture.write_pair(0, 48_000, &[1.; 1024], &[0.5; 1024]);
        drop(long);
        let mut short = Box::pin(capture.frame::<256>(0));
        assert!(block_on(poll_once(&mut short)).is_none());
        capture.write_pair(0, 48_000, &[-0.25; 512], &[-0.125; 512]);
        let (_, frames) = block_on(short).unwrap();
        assert_eq!(*frames, [[-0.25; 256], [-0.125; 256]]);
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
