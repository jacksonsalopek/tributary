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
    ) -> *mut c_void;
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
            )
        };
        Ok(Self(
            NonNull::new(handle).context("Opening the PipeWire output monitor")?,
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
