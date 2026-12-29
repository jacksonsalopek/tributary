use anyhow::{Result, anyhow};
use pipewire as pw;
use std::{
    ffi::{CString, c_void},
    ptr::NonNull,
};

unsafe extern "C" {
    fn tributary_gain_create(
        core: *mut c_void,
        name: *const std::ffi::c_char,
        channels: u32,
        gain: f32,
    ) -> *mut c_void;
    fn tributary_gain_set(filter: *mut c_void, gain: f32);
    fn tributary_gain_destroy(filter: *mut c_void);
}

pub struct GainFilter {
    filter: NonNull<c_void>,
    _core: pw::core::CoreRc,
}

impl GainFilter {
    pub fn new(core: &pw::core::CoreRc, name: &str, channels: usize, gain: f32) -> Result<Self> {
        let c_name = CString::new(name)?;
        // PipeWire copies the name and owns its port buffers. The core stays alive through Drop.
        let filter = unsafe {
            tributary_gain_create(
                core.as_raw_ptr().cast(),
                c_name.as_ptr(),
                channels as u32,
                gain,
            )
        };
        let filter = NonNull::new(filter)
            .ok_or_else(|| anyhow!("Could not create PipeWire gain filter {name}"))?;
        Ok(Self {
            filter,
            _core: core.clone(),
        })
    }

    pub fn set(&self, gain: f32) {
        // The Zig filter publishes the new coefficient using a lock-free atomic.
        unsafe { tributary_gain_set(self.filter.as_ptr(), gain) };
    }
}

impl Drop for GainFilter {
    fn drop(&mut self) {
        unsafe { tributary_gain_destroy(self.filter.as_ptr()) };
    }
}
