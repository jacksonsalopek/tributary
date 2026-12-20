use super::{Block, Mode, Result};
use anyhow::Context;
use std::{
    ffi::{CString, c_char, c_int, c_void},
    io,
    ptr::NonNull,
};

unsafe extern "C" {
    fn monitor_open(
        target: *const c_char,
        labels: *const *const c_char,
        n: u32,
        passive: bool,
        input: bool,
    ) -> *mut c_void;
    fn preview_open(target: *const c_char, pcm: *const f32, frames: u32, rate: u32) -> *mut c_void;
    fn preview_status(m: *mut c_void) -> c_int;
    fn monitor_close(m: *mut c_void);
    fn monitor_read(m: *mut c_void, pcm: *mut *const f32, rate: *mut u32, epoch: *mut u32)
    -> c_int;
    fn monitor_release(m: *mut c_void);
}

pub struct Monitor(NonNull<c_void>);

// PipeWire callbacks run on the monitor's private loop. The atomic queue has
// exactly one consumer (&mut self), which can move between worker threads.
unsafe impl Send for Monitor {}

impl Monitor {
    pub fn open(output: &str, positions: &[String], mode: Mode) -> Result<Self> {
        let target = CString::new(output)?;
        let names = positions
            .iter()
            .map(|p| CString::new(p.as_str()))
            .collect::<Result<Vec<_>, _>>()?;
        let labels: Vec<_> = names.iter().map(|p| p.as_ptr()).collect();
        // The stream copies its target and channel IDs during construction.
        let handle = unsafe {
            monitor_open(
                target.as_ptr(),
                labels.as_ptr(),
                labels.len().try_into()?,
                matches!(mode, Mode::Passive),
                matches!(mode, Mode::Microphone),
            )
        };
        Ok(Self(
            NonNull::new(handle).context("Opening the PipeWire monitor")?,
        ))
    }

    pub fn read(&mut self) -> Result<Option<Block<'_>>> {
        let (mut pcm, mut rate, mut epoch) = (std::ptr::null(), 0, 0);
        let count = unsafe { monitor_read(self.0.as_ptr(), &mut pcm, &mut rate, &mut epoch) };
        if count < 0 {
            return Err(io::Error::from_raw_os_error(-count))
                .context("The monitor disconnected or its native format changed");
        }
        if count == 0 {
            return Ok(None);
        }
        // A positive count reserves this slot until Block is dropped. Its
        // exclusive borrow prevents the consumer from releasing it twice.
        Ok(Some(Block {
            samples: unsafe { std::slice::from_raw_parts(pcm, count as usize) },
            rate,
            epoch,
            owner: self,
        }))
    }
}

/// Play one interleaved stereo clip from a worker thread. Closing the
/// panel interrupts playback even when the server stops delivering audio.
pub fn play_stereo(
    output: &str,
    samples: &[f32],
    rate: u32,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    play_clip(Some(output), samples, rate, cancelled)
}

pub fn play_notification(samples: &[f32], rate: u32, cancelled: impl Fn() -> bool) -> Result<()> {
    play_clip(None, samples, rate, cancelled)
}

fn play_clip(
    output: Option<&str>,
    samples: &[f32],
    rate: u32,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    use std::time::{Duration, Instant};
    anyhow::ensure!(
        !samples.is_empty() && samples.len().is_multiple_of(2) && (8000..=192000).contains(&rate),
        "Invalid stereo clip"
    );
    if cancelled() {
        return Ok(());
    }
    let target = output.map(CString::new).transpose()?;
    let frames: u32 = (samples.len() / 2).try_into()?;
    // The private stream borrows the immutable samples until its loop
    // stops. Keep the guard local so it always drops before this call ends.
    let stream = Monitor(
        NonNull::new(unsafe {
            preview_open(
                target.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                samples.as_ptr(),
                frames,
                rate,
            )
        })
        .context("Opening test playback")?,
    );
    let timeout = Duration::from_secs(3 + u64::from(frames / rate));
    let start = Instant::now();
    while !cancelled() {
        match unsafe { preview_status(stream.0.as_ptr()) } {
            0 => {}
            1 => break,
            _ => anyhow::bail!("Test playback disconnected"),
        }
        anyhow::ensure!(start.elapsed() < timeout, "Test playback stalled");
        std::thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}

impl Drop for Block<'_> {
    fn drop(&mut self) {
        unsafe { monitor_release(self.owner.0.as_ptr()) }
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        unsafe { monitor_close(self.0.as_ptr()) }
    }
}
