//! Finite, restartable measurements of a selected PipeWire sink's monitor.
use anyhow::{Context, Result, bail, ensure};
use libloading::Library;
use serde::Serialize;
use std::{
    ffi::{c_int, c_uint, c_ulong, c_void},
    io::{self, Write},
    time::{Duration, Instant},
};
use tributary_monitor::{Mode, Monitor};
use tributary_sdk::{Client, EndpointKind};

type State = *mut c_void;
type Query = unsafe extern "C" fn(State, *mut f64) -> c_int;

// Public ABI of libebur128.so.1. Owning the library keeps all symbols loaded.
struct Ebu {
    init: unsafe extern "C" fn(c_uint, c_ulong, c_int) -> State,
    destroy: unsafe extern "C" fn(*mut State),
    channel: unsafe extern "C" fn(State, c_uint, c_int) -> c_int,
    add: unsafe extern "C" fn(State, *const f32, usize) -> c_int,
    momentary: Query,
    shortterm: Query,
    integrated: Query,
    peak: unsafe extern "C" fn(State, c_uint, *mut f64) -> c_int,
    _library: Library,
}
impl Ebu {
    fn load() -> Result<Self> {
        unsafe {
            let lib = Library::new("libebur128.so.1")
                .context("Loudness monitoring requires the libebur128.so.1 runtime")?;
            let version: libloading::Symbol<
                unsafe extern "C" fn(*mut c_int, *mut c_int, *mut c_int),
            > = lib.get(b"ebur128_get_version")?;
            let (mut major, mut minor, mut patch) = (0, 0, 0);
            version(&mut major, &mut minor, &mut patch);
            ensure!(
                major == 1 && (minor, patch) >= (2, 6),
                "Loudness monitoring requires libebur128 1.2.6 or later in ABI 1"
            );
            Ok(Self {
                init: *lib.get(b"ebur128_init")?,
                destroy: *lib.get(b"ebur128_destroy")?,
                channel: *lib.get(b"ebur128_set_channel")?,
                add: *lib.get(b"ebur128_add_frames_float")?,
                momentary: *lib.get(b"ebur128_loudness_momentary")?,
                shortterm: *lib.get(b"ebur128_loudness_shortterm")?,
                integrated: *lib.get(b"ebur128_loudness_global")?,
                peak: *lib.get(b"ebur128_true_peak")?,
                _library: lib,
            })
        }
    }
}

fn channel_map(labels: &[String]) -> Result<Vec<c_int>> {
    let mut sorted: Vec<_> = labels.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    ensure!(
        matches!(
            sorted.as_slice(),
            ["MONO"]
                | ["FC"]
                | ["FL", "FR"]
                | ["FC", "FL", "FR", "SL", "SR"]
                | ["FC", "FL", "FR", "LFE", "SL", "SR"]
                | ["FC", "FL", "FR", "RL", "RR"]
                | ["FC", "FL", "FR", "LFE", "RL", "RR"]
        ),
        "Unsupported loudness channel layout {labels:?}. Select mono, FL/FR stereo or positioned 5.0/5.1"
    );
    Ok(labels
        .iter()
        .map(|p| match p.as_str() {
            "LFE" => 0,
            "FL" => 1,
            "FR" => 2,
            "MONO" | "FC" => 3,
            "SL" | "RL" => 4,
            "SR" | "RR" => 5,
            _ => unreachable!(),
        })
        .collect())
}

struct Meter<'a> {
    lib: &'a Ebu,
    state: State,
    channels: usize,
    rate: u32,
    frames: u64,
}
impl Drop for Meter<'_> {
    fn drop(&mut self) {
        unsafe { (self.lib.destroy)(&mut self.state) }
    }
}
impl<'a> Meter<'a> {
    fn new(lib: &'a Ebu, rate: u32, channels: &[c_int]) -> Result<Self> {
        // M | S | I | SAMPLE_PEAK | TRUE_PEAK | HISTOGRAM for bounded gated history.
        let mode = 1 | 2 | 4 | 16 | 32 | 64;
        let state = unsafe { (lib.init)(channels.len() as c_uint, rate.into(), mode) };
        ensure!(
            !state.is_null(),
            "libebur128 could not initialize this meter"
        );
        let meter = Self {
            lib,
            state,
            channels: channels.len(),
            rate,
            frames: 0,
        };
        for (index, ch) in channels.iter().enumerate() {
            ensure!(
                unsafe { (lib.channel)(state, index as c_uint, *ch) } == 0,
                "libebur128 rejected channel {index}"
            );
        }
        Ok(meter)
    }
    fn add(&mut self, samples: &[f32]) -> Result<()> {
        ensure!(
            samples.len().is_multiple_of(self.channels) && samples.iter().all(|s| s.is_finite()),
            "Invalid PCM interrupted the measurement"
        );
        let frames = samples.len() / self.channels;
        ensure!(
            unsafe { (self.lib.add)(self.state, samples.as_ptr(), frames) } == 0,
            "libebur128 could not analyze this audio block"
        );
        self.frames += frames as u64;
        Ok(())
    }
    fn reading(&self) -> Result<Reading> {
        let query = |function: Query, minimum: u64| -> Result<Option<f64>> {
            if self.frames < minimum {
                return Ok(None);
            }
            let mut value = 0.;
            ensure!(
                unsafe { function(self.state, &mut value) } == 0,
                "Loudness query failed"
            );
            Ok(value.is_finite().then_some(value))
        };
        let mut peaks = Vec::with_capacity(self.channels);
        for channel in 0..self.channels {
            let mut value = 0.;
            ensure!(
                unsafe { (self.lib.peak)(self.state, channel as c_uint, &mut value) } == 0,
                "True-peak query failed"
            );
            peaks.push((value > 0.).then(|| 20. * value.log10()));
        }
        Ok(Reading {
            frames: self.frames,
            sample_rate: self.rate,
            momentary_lufs: query(self.lib.momentary, u64::from(self.rate) * 4 / 10)?,
            short_term_lufs: query(self.lib.shortterm, u64::from(self.rate) * 3)?,
            integrated_lufs: query(self.lib.integrated, u64::from(self.rate) * 4 / 10)?,
            true_peak_dbtp: peaks,
        })
    }
}

#[derive(Serialize)]
struct Reading {
    frames: u64,
    sample_rate: u32,
    momentary_lufs: Option<f64>,
    short_term_lufs: Option<f64>,
    integrated_lufs: Option<f64>,
    true_peak_dbtp: Vec<Option<f64>>,
}

fn positions(client: &Client, output: &str) -> Result<Vec<String>> {
    let status = client.status()?;
    ensure!(
        status
            .mixer
            .as_ref()
            .is_some_and(|m| m.outputs.iter().any(|o| o.key == output)),
        "Output {output} is unavailable"
    );
    let ep = status
        .endpoint(EndpointKind::Output, output)
        .context("Output ports unavailable")?;
    ensure!(
        ep.channel_positions.len() == ep.channels,
        "Output channel positions unavailable"
    );
    Ok(ep.channel_positions.clone())
}

pub fn measure(client: &Client, output: &str, seconds: u64) -> Result<()> {
    ensure!(
        (1..=3600).contains(&seconds),
        "Duration must be 1–3600 seconds"
    );
    let labels = positions(client, output)?;
    let mapping = channel_map(&labels)?;
    let lib = Ebu::load()?;
    let mut monitor = Monitor::open(output, &labels, Mode::Loudness)?;
    let deadline = Instant::now() + Duration::from_secs(seconds + 5);
    let mut meter: Option<Meter> = None;
    let mut epoch = 0;
    let mut segment = 0;
    let mut stdout = io::stdout().lock();
    while Instant::now() < deadline {
        let Some(block) = monitor.read()? else {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        let (rate, block_epoch) = (block.rate, block.epoch);
        if meter.is_none() || epoch != block_epoch {
            meter = Some(Meter::new(&lib, rate, &mapping)?);
            epoch = block_epoch;
            segment += 1;
        }
        let meter = meter.as_mut().unwrap();
        let mut samples = block.samples();
        while !samples.is_empty() {
            let until_second = u64::from(rate) - meter.frames % u64::from(rate);
            let count = samples.len().min(until_second as usize * mapping.len());
            meter.add(&samples[..count])?;
            samples = &samples[count..];
            if meter.frames.is_multiple_of(u64::from(rate)) {
                ensure!(
                    positions(client, output)? == labels,
                    "Output channel layout changed. Start a new measurement"
                );
                #[derive(Serialize)]
                struct Report<'a> {
                    output: &'a str,
                    channels: &'a [String],
                    segment: u64,
                    #[serde(flatten)]
                    reading: Reading,
                }
                serde_json::to_writer(
                    &mut stdout,
                    &Report {
                        output,
                        channels: &labels,
                        segment,
                        reading: meter.reading()?,
                    },
                )?;
                writeln!(stdout)?;
                stdout.flush()?;
                if meter.frames == seconds * u64::from(rate) {
                    return Ok(());
                }
            }
        }
    }
    bail!("No continuous {seconds}-second monitor program arrived within the capture timeout")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn labels(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rejects_ambiguous_layouts_and_preserves_wire_order() {
        assert_eq!(channel_map(&labels(&["FR", "FL"])).unwrap(), [2, 1]);
        assert_eq!(
            channel_map(&labels(&["LFE", "RL", "FR", "RR", "FC", "FL"])).unwrap(),
            [0, 4, 2, 5, 3, 1]
        );
        for invalid in [&["AUX0", "AUX1"][..], &["FL", "FL"], &["LFE"], &[]] {
            assert!(channel_map(&labels(invalid)).is_err());
        }
    }

    #[test]
    #[ignore = "requires libebur128.so.1"]
    fn native_meter_windows_weights_and_reset() -> Result<()> {
        let lib = Ebu::load()?;
        for rate in [44100, 48000, 96000, 192000] {
            let map = channel_map(&labels(&["FL", "FR", "FC", "LFE", "SL", "SR"]))?;
            let mut m = Meter::new(&lib, rate, &map)?;
            let mut window = Vec::new();
            for i in 0..rate / 10 {
                let x = (0.1 * (TAU * 1000. * f64::from(i) / f64::from(rate)).sin()) as f32;
                window.extend([0., 0., 0., x, 0., 0.]);
            }
            for _ in 0..30 {
                m.add(&window)?;
            }
            let lfe = m.reading()?;
            assert!(
                lfe.integrated_lufs.is_none()
                    && lfe.momentary_lufs.is_none()
                    && lfe.short_term_lufs.is_none()
            );
            assert!((lfe.true_peak_dbtp[3].unwrap() + 20.).abs() < 0.15);
            assert!(lfe.true_peak_dbtp[0].is_none());
            // Reset the complete program state and use the weighted left surround.
            let mut m = Meter::new(&lib, rate, &map)?;
            for frame in window.chunks_exact_mut(6) {
                frame.swap(3, 4);
            }
            m.add(&window)?;
            assert!(m.reading()?.momentary_lufs.is_none());
            for _ in 0..29 {
                m.add(&window)?;
            }
            let surround = m.reading()?;
            assert!((surround.integrated_lufs.unwrap() + 21.5).abs() < 0.25);
            assert!(surround.true_peak_dbtp[3].is_none());
            assert!(m.add(&[f32::NAN; 6]).is_err());
        }
        Ok(())
    }
}
