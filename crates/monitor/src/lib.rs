//! Read-only native PipeWire sink monitor shared by loudness and the live FFT.
pub mod loudness;
use anyhow::Result;

#[cfg(pipewire_monitor)]
mod native;
#[cfg(pipewire_monitor)]
pub use native::Monitor;

#[derive(Clone, Copy)]
pub enum Mode {
    Loudness,
    Passive,
}

/// One uninterrupted block of interleaved native PCM. An epoch change
/// invalidates any partial measurement collected across the gap.
pub struct Block<'a> {
    samples: &'a [f32],
    pub rate: u32,
    pub epoch: u32,
    #[cfg(pipewire_monitor)]
    owner: &'a mut Monitor,
}

impl Block<'_> {
    // Borrow the block itself so no sample reference can outlive its slot.
    pub fn samples(&self) -> &[f32] {
        self.samples
    }
}

// The CLI can also be built on machines without PipeWire development files.
#[cfg(not(pipewire_monitor))]
pub enum Monitor {}
#[cfg(not(pipewire_monitor))]
impl Monitor {
    pub fn open(_: &str, _: &[String], _: Mode) -> Result<Self> {
        anyhow::bail!("Rebuild with PipeWire development headers for output monitoring")
    }
    pub fn read(&mut self) -> Result<Option<Block<'_>>> {
        match *self {}
    }
}
