//! Native PipeWire monitoring and local microphone tests.
pub mod loudness;
use anyhow::Result;

#[cfg(pipewire_monitor)]
mod native;
#[cfg(pipewire_monitor)]
pub use native::{Monitor, play_notification, play_stereo};

#[derive(Clone, Copy)]
pub enum Mode {
    Loudness,
    Passive,
    /// Explicitly record a named physical input. Never follow the default.
    Microphone,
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
pub fn play_notification(_: &[f32], _: u32, _: impl Fn() -> bool) -> Result<()> {
    anyhow::bail!("Rebuild with PipeWire development headers for playback")
}
#[cfg(not(pipewire_monitor))]
pub fn play_stereo(_: &str, _: &[f32], _: u32, _: impl Fn() -> bool) -> Result<()> {
    anyhow::bail!("Rebuild with PipeWire development headers for playback")
}
#[cfg(not(pipewire_monitor))]
impl Monitor {
    pub fn open(_: &str, _: &[String], _: Mode) -> Result<Self> {
        anyhow::bail!("Rebuild with PipeWire development headers for output monitoring")
    }
    pub fn read(&mut self) -> Result<Option<Block<'_>>> {
        match *self {}
    }
}
