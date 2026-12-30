//! A smart filter pair for each output with an active EQ. WirePlumber brings desktop
//! playback to the sink and connects our DSP stream to the matching output.
use super::{Graph, prop};
use anyhow::{Context, Result, ensure};
use pipewire as pw;
use std::{
    collections::{BTreeMap, HashMap},
    ffi::{CString, c_char, c_void},
    ptr::NonNull,
    sync::Arc,
    time::{Duration, Instant},
};
use tributary_sdk::{
    mixer::{
        Biquad, DynamicEq, EqBand, EqChannel, EqDesign, Equalizer, FilterShape, MAX_BANDS,
        Oversampling,
    },
    model::Config,
};

#[repr(C)]
struct Band {
    shape: FilterShape,
    channel: EqChannel,
    index: u32,
    frequency: f64,
    gain_db: f64,
    q: f64,
    dynamic: DynamicEq,
}

impl Band {
    fn parameters(&self) -> EqBand {
        EqBand {
            shape: self.shape,
            dynamic: None,
            channel: self.channel,
            frequency: self.frequency,
            gain_db: self.gain_db,
            q: self.q,
            enabled: true,
        }
    }
}

#[repr(C)]
struct PreparedDetector {
    bandpass: Biquad,
    inverse_threshold: f64,
    range_delta: f64,
    attack_step: f64,
    release_step: f64,
}

// Mirror the native boundary checks in equalizer.zig. The callback writes
// consecutive records into storage allocated by the other language.
const _: () = {
    assert!(size_of::<Band>() == 72);
    assert!(std::mem::offset_of!(Band, dynamic) == 40);
    assert!(size_of::<Biquad>() == 40);
    assert!(size_of::<PreparedDetector>() == 72);
    assert!(std::mem::offset_of!(PreparedDetector, inverse_threshold) == 40);
};

#[unsafe(no_mangle)]
unsafe extern "C" fn tributary_eq_prepare(
    bands: *const Band,
    count: u32,
    rate: u32,
    design: EqDesign,
    oversampling: Oversampling,
    auto_headroom: bool,
    filters: *mut Biquad,
    dynamics: *mut PreparedDetector,
    handle: *mut c_void,
    plan: *mut *mut c_void,
    delay: *mut u32,
) -> f64 {
    // Both arrays have 'count' initialized or writable slots respectively.
    // This runs on the main loop on edits and capture format negotiation.
    let bands = unsafe { std::slice::from_raw_parts(bands, count as usize) };
    let mut eq = Equalizer {
        design,
        oversampling: Some(oversampling),
        enabled: true,
        bands: Vec::new(),
        preamp_db: 0.,
        auto_headroom,
    };
    for (i, band) in bands.iter().enumerate() {
        let parameters = band.parameters();
        unsafe { filters.add(i).write(eq.coefficients(&parameters, rate)) };
        if band.dynamic.range_db != 0. {
            let d = band.dynamic;
            let pivot = parameters.frequency.min(0.49 * f64::from(rate));
            let rate = eq.processing_rate(rate);
            // The additive dynamic path depends on B(center) = 1 + 0i.
            // Keep this detector in phase with the dry input in both designs.
            let bandpass = EqBand {
                shape: FilterShape::BandPass,
                frequency: pivot,
                ..parameters
            }
            .coefficients(rate);
            let step = |ms| -f64::exp_m1(-1000. / (ms * f64::from(rate)));
            let detector = PreparedDetector {
                bandpass,
                inverse_threshold: 10f64.powf(-d.threshold_db / 20.),
                range_delta: 10f64.powf(d.range_db / 20.) - 1.,
                attack_step: step(d.attack_ms),
                release_step: step(d.release_ms),
            };
            unsafe { dynamics.add(i).write(detector) };
        }
    }
    let linear_len = design.linear_len_at(rate);
    let compensation = if let Some(n) = linear_len.filter(|_| bands.is_empty()) {
        // Exact delayed dry samples, including silence. No FFT roundoff on bypass.
        unsafe {
            plan.write(tributary_phase_plan(
                handle,
                std::ptr::null(),
                n as u32,
                0,
                tributary_sdk::mixer::FIR_HOP as u32,
            ));
        }
        0.
    } else if auto_headroom || linear_len.is_some() {
        eq.bands = bands.iter().map(Band::parameters).collect();
        let response = eq.stereo_response(rate, true);
        if let Some(n) = linear_len
            && let Some(kernels) = response.linear_kernels()
        {
            let paths: Vec<_> = kernels.iter().map(|path| path.as_ptr()).collect();
            unsafe {
                plan.write(tributary_phase_plan(
                    handle,
                    paths.as_ptr(),
                    n as u32,
                    paths.len() as u32,
                    tributary_sdk::mixer::FIR_HOP as u32,
                ));
            }
        }
        if auto_headroom {
            response.gain_staging(0., true).compensation_db
        } else {
            0.
        }
    } else {
        0.
    };
    unsafe {
        delay.write(eq.latency_frames_at(rate) as u32);
        if oversampling != Oversampling::X1 {
            plan.write(tributary_phase_plan(handle, std::ptr::null(), 0, 0, 0));
        }
    }
    // Only the curve contributes to compensation. Zig adds the current
    // preamp after design, including on subsequent gain-only publications.
    compensation
}

// The filter owns this Arc until both streams have disconnected. The callback
// borrows negotiated F32 planes only for the duration of this call.
#[unsafe(no_mangle)]
unsafe extern "C" fn tributary_eq_capture(
    tap: *const c_void,
    channel: u32,
    rate: u32,
    input: *const f32,
    output: *const f32,
    count: u32,
) {
    unsafe {
        let capture = &*tap.cast::<crate::output_meter::Tap>();
        capture.spectra.write_pair(
            channel as usize,
            rate,
            std::slice::from_raw_parts(input, count as usize),
            std::slice::from_raw_parts(output, count as usize),
        );
    }
}

unsafe extern "C" {
    fn tributary_phase_plan(
        handle: *mut c_void,
        taps: *const *const f64,
        length: u32,
        paths: u32,
        hop: u32,
    ) -> *mut c_void;
    fn tributary_eq_create(
        core: *mut c_void,
        input: *const c_char,
        playback: *const c_char,
        group: *const c_char,
        target: *const c_char,
        channels: u32,
        positions: *const *const c_char,
        tap: *const c_void,
    ) -> *mut c_void;
    fn tributary_eq_set(
        handle: *mut c_void,
        bands: *const Band,
        count: u32,
        design: EqDesign,
        oversampling: Oversampling,
        preamp_db: f64,
        auto_headroom: bool,
    );
    fn tributary_eq_limit(handle: *mut c_void, ceiling: f32);
    fn tributary_eq_activity(handle: *mut c_void, linear: *mut f32) -> u32;
    fn tributary_eq_rate(handle: *mut c_void) -> u32;
    fn tributary_eq_destroy(handle: *mut c_void);
}

fn output_positions(graph: &Graph, id: u32) -> Vec<String> {
    graph
        .ports(id, "in")
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let position = prop(&graph.ports[id], "audio.channel");
            if position.is_empty() {
                format!("AUX{i}")
            } else {
                position.to_owned()
            }
        })
        .collect()
}

pub(super) fn is_stereo<'a>(positions: impl IntoIterator<Item = &'a str>) -> bool {
    let mut positions = positions.into_iter();
    matches!(
        (positions.next(), positions.next(), positions.next()),
        (Some("FL"), Some("FR"), None) | (Some("FR"), Some("FL"), None)
    )
}

pub(super) fn input_name(output: &str) -> String {
    format!("tributary.eq.{output}.input")
}

struct Filter {
    dsp: NonNull<c_void>,
    _core: pw::core::CoreRc,
    positions: Vec<String>,
    tap: Arc<crate::output_meter::Tap>,
    // The configured bank is retained across transient monitor leases.
    applied: Option<Equalizer>,
    audition: Option<Audition>,
    reported_rate: u32,
    ceiling: Option<f32>,
    has_dynamics: bool,
}

struct Audition {
    owner: String,
    index: usize,
    expires: Instant,
}

impl Drop for Filter {
    fn drop(&mut self) {
        unsafe { tributary_eq_destroy(self.dsp.as_ptr()) };
    }
}

impl Filter {
    fn new(core: &pw::core::CoreRc, output: &str, positions: Vec<String>) -> Result<Self> {
        let group = CString::new(format!("tributary.eq.{output}"))?;
        let input = CString::new(input_name(output))?;
        let playback = CString::new(format!("tributary.eq.{output}.playback"))?;
        let target = CString::new(serde_json::json!({"node.name":output}).to_string())?;
        let names: Vec<_> = positions
            .iter()
            .map(|s| CString::new(s.as_str()))
            .collect::<Result<_, _>>()?;
        let pointers: Vec<_> = names.iter().map(|s| s.as_ptr()).collect();
        // PipeWire copies all properties at creation; the core outlives the DSP node.
        let tap = Arc::new(crate::output_meter::Tap::default());
        let ptr = unsafe {
            tributary_eq_create(
                core.as_raw_ptr().cast(),
                input.as_ptr(),
                playback.as_ptr(),
                group.as_ptr(),
                target.as_ptr(),
                pointers.len() as u32,
                pointers.as_ptr(),
                Arc::as_ptr(&tap).cast(),
            )
        };
        Ok(Self {
            dsp: NonNull::new(ptr).context("Could not start the output equalizer")?,
            _core: core.clone(),
            positions,
            tap,
            applied: None,
            audition: None,
            reported_rate: 0,
            ceiling: None,
            has_dynamics: false,
        })
    }

    fn set(&mut self, eq: Equalizer) {
        if self.applied.as_ref() == Some(&eq) {
            return;
        }
        self.audition = None;
        self.publish(&eq);
        self.applied = Some(eq);
    }

    fn publish(&mut self, eq: &Equalizer) {
        #[cfg(feature = "profile-eq")]
        let started = Instant::now();
        let stereo = is_stereo(self.positions.iter().map(String::as_str));
        let bands: Vec<_> = eq
            .bands
            .iter()
            .enumerate()
            .filter(|(_, b)| eq.enabled && eq.design.supports(b) && b.active_for_layout(stereo))
            .map(|(index, b)| Band {
                dynamic: b
                    .dynamics_for_layout(stereo && eq.design.linear_len().is_none())
                    .unwrap_or_default(),
                index: index as u32,
                shape: b.shape,
                channel: b.channel,
                frequency: b.frequency,
                gain_db: b.gain_db,
                q: b.q,
            })
            .collect();
        unsafe {
            tributary_eq_set(
                self.dsp.as_ptr(),
                bands.as_ptr(),
                bands.len() as u32,
                eq.design,
                eq.effective_oversampling(),
                if eq.enabled { eq.preamp_db } else { 0. },
                eq.enabled && eq.auto_headroom,
            );
        }
        self.has_dynamics = bands.iter().any(|b| b.dynamic.range_db != 0.);
        // Only time publication on the PipeWire control loop. The real-time
        // callback never reads the clock or writes profiling output.
        #[cfg(feature = "profile-eq")]
        {
            let elapsed = started.elapsed().as_nanos();
            if self.applied.as_ref().is_some_and(|old| {
                old.preamp_db != eq.preamp_db
                    && old.design == eq.design
                    && old.enabled == eq.enabled
                    && old.oversampling == eq.oversampling
                    && old.auto_headroom == eq.auto_headroom
                    && old.bands == eq.bands
            }) {
                eprintln!("eq-trim {:?} {} {elapsed}", eq.design, bands.len());
            }
        }
    }

    fn stop_audition(&mut self) {
        if self.audition.take().is_some()
            && let Some(eq) = self.applied.take()
        {
            self.publish(&eq);
            self.applied = Some(eq);
        }
    }

    fn audition(&mut self, owner: String, expected: Option<(usize, EqBand)>) -> Result<()> {
        let now = Instant::now();
        if self.audition.as_ref().is_some_and(|a| a.expires <= now) {
            self.stop_audition();
        }
        ensure!(
            self.audition.as_ref().is_none_or(|a| a.owner == owner),
            "Another client is auditioning this output"
        );
        let Some((index, band)) = expected else {
            self.stop_audition();
            return Ok(());
        };
        let rate = self.rate();
        let eq = self
            .applied
            .as_ref()
            .filter(|eq| rate > 0 && eq.enabled && eq.bands.get(index) == Some(&band))
            .context("The band's output processor has changed")?;
        let expires = now + Duration::from_millis(500);
        if let Some(active) = &mut self.audition
            && active.index == index
        {
            active.expires = expires;
            return Ok(());
        }
        // Audition the dry input through a unity-at-center bandpass on all channels.
        // Preserve the configured output trim, including static compensation.
        // The independent output limiter and native sink gain remain downstream.
        let compensation = if eq.auto_headroom {
            let stereo = is_stereo(self.positions.iter().map(String::as_str));
            eq.gain_staging_for_layout(rate, stereo).compensation_db
        } else {
            0.
        };
        self.publish(&Equalizer {
            design: eq.design,
            oversampling: eq.oversampling,
            enabled: true,
            preamp_db: eq.preamp_db + compensation,
            bands: vec![EqBand {
                q: band.q,
                ..EqBand::new(FilterShape::BandPass, band.frequency, 0.)
            }],
            auto_headroom: false,
        });
        self.audition = Some(Audition {
            owner,
            index,
            expires,
        });
        Ok(())
    }

    fn limit(&mut self, dbfs: Option<f32>) {
        if self.ceiling != dbfs {
            let linear = dbfs.map_or(0.0, |db| 10.0_f32.powf(db / 20.0));
            unsafe { tributary_eq_limit(self.dsp.as_ptr(), linear) };
            self.ceiling = dbfs;
        }
    }
    fn rate(&self) -> u32 {
        unsafe { tributary_eq_rate(self.dsp.as_ptr()) }
    }
}

#[derive(Default)]
pub(super) struct Equalizers(HashMap<String, Filter>);

impl Equalizers {
    pub(super) fn audition(
        &mut self,
        output: &str,
        owner: String,
        expected: Option<(usize, EqBand)>,
    ) -> Result<()> {
        self.0
            .get_mut(output)
            .context("No negotiated processor on this output")?
            .audition(owner, expected)
    }

    pub(super) fn expire_auditions(&mut self, now: Instant) {
        for filter in self.0.values_mut() {
            if filter.audition.as_ref().is_some_and(|a| a.expires <= now) {
                filter.stop_audition();
            }
        }
    }

    pub(super) fn taps(
        &self,
    ) -> impl Iterator<Item = (&String, usize, &Arc<crate::output_meter::Tap>)> {
        self.0
            .iter()
            .filter(|(_, filter)| filter.reported_rate > 0)
            .map(|(key, filter)| (key, filter.positions.len(), &filter.tap))
    }

    pub(super) fn has_dynamics(&self) -> bool {
        self.0.values().any(|f| f.has_dynamics)
    }

    pub(super) fn activity(&self, output: &str) -> BTreeMap<usize, f32> {
        let mut result = BTreeMap::new();
        if let Some(filter) = self.0.get(output).filter(|f| f.has_dynamics) {
            let mut gains = [1f32; MAX_BANDS];
            let mask = unsafe { tributary_eq_activity(filter.dsp.as_ptr(), gains.as_mut_ptr()) };
            for (index, linear) in gains.into_iter().enumerate() {
                if mask & (1 << index) != 0 {
                    result.insert(index, 20. * linear.log10());
                }
            }
        }
        result
    }

    pub(super) fn rates_changed(&self) -> bool {
        self.0
            .values()
            .any(|filter| filter.rate() != filter.reported_rate)
    }
    pub(super) fn sample_rate(&self, output: &str) -> Option<u32> {
        self.0
            .get(output)
            .map(|f| f.reported_rate)
            .filter(|rate| *rate > 0)
    }
    pub(super) fn reconcile(
        &mut self,
        core: &pw::core::CoreRc,
        graph: &Graph,
        config: &Config,
    ) -> Result<()> {
        // Keep an in-use filter as a bit-exact bypass when switching back to Flat.
        // Removing a player's current sink can make the media session pause it.
        self.0.retain(|output, f| {
            graph.node(output).is_some_and(|id| {
                graph.mixer_output(id) && output_positions(graph, id) == f.positions
            }) && (config.limiter_ceiling(output).is_some()
                || config
                    .effective_output_equalizer(output)
                    .needs_processor(is_stereo(f.positions.iter().map(String::as_str)))
                || graph
                    .node(&input_name(output))
                    .is_some_and(|sink| graph.linked_nodes().any(|(_, to)| to == sink)))
        });
        for output in config
            .output_equalizers
            .keys()
            .chain(config.output_presets.keys())
            .chain(config.output_limiters.keys())
        {
            let Some(id) = graph.node(output).filter(|&id| graph.mixer_output(id)) else {
                continue;
            };
            let positions = output_positions(graph, id);
            if config.limiter_ceiling(output).is_none()
                && !config
                    .effective_output_equalizer(output)
                    .needs_processor(is_stereo(positions.iter().map(String::as_str)))
            {
                continue;
            }
            if positions.is_empty() || positions.len() > 64 {
                continue;
            }
            if !self.0.contains_key(output) {
                self.0
                    .insert(output.clone(), Filter::new(core, output, positions)?);
            }
        }
        for (output, filter) in &mut self.0 {
            filter.set(config.effective_output_equalizer(output));
            filter.limit(config.limiter_ceiling(output));
            filter.reported_rate = filter.rate();
        }
        Ok(())
    }
}
