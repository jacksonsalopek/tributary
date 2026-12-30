# Output EQ implementation and measurements

## Filter contract

Each configured playback output holds up to 24 bands. Classic, Matched and Natural Phase run a cascade of biquads. Linear Phase combines the bands into one FIR per signal path. A linked band runs the same coefficients on every negotiated plane and keeps an independent history per channel. The biquad is a transposed direct-form II implementation in f64. PipeWire input and output planes are f32. A new effect starts with zero history. Bypass converges to exactly the input for finite samples after the selected processing delay. Nonfinite input becomes silence before it can enter the filter history. Finite samples above digital full scale retain their amplitude up to the f32 representation limit. Positive boosts can clip a downstream device.

The normalized transfer function is `(b0 + b1 z⁻¹ + b2 z⁻²) / (1 + a1 z⁻¹ + a2 z⁻²)`. The SDK computes these coefficients for both the plot and the processor. Frequency ranges from 20 Hz to 20 kHz with an effective maximum of 0.49 times the negotiated sample rate. Q ranges from 0.1 to 18. Gain ranges from −18 to +18 dB on shapes that use gain.

| Shape | Gain and Q semantics |
| --- | --- |
| Bell | Gain at the center frequency. Q controls bandwidth. |
| Low shelf, high shelf | Gain of the corresponding analog plateau. Q controls damping at the transition. High Q can produce overshoot. |
| Tilt shelf | A high shelf multiplied by a constant gain so that its analog endpoints are −gain/2 and +gain/2 dB. The pivot has unity magnitude. Q controls damping. |
| Low cut, high cut | Second-order high-pass or low-pass respectively, with 12 dB/octave asymptotic attenuation. Q controls damping. |
| Notch, band pass | A zero or unity magnitude respectively at the center frequency. Q controls bandwidth. |
| All pass | Unity magnitude with frequency-dependent phase. The transfer is −1 at the center. Q controls the rate of phase rotation. |

At 1× the biquad designs introduce zero samples of intentional buffering or lookahead. An all-pass section intentionally rotates phase. Filter group delay and the scheduling delay of the paired PipeWire streams are distinct. Audio continues through the last complete plan while the control loop prepares an edit.

Filter edits and capture format negotiation prepare complete coefficient banks on the PipeWire main loop. A single writer publishes the latest bank or [trim update](#control-side-trim-preparation) to the playback callback over a lock-free three-slot exchange. A same-delay filter change crossfades the two processing plans over approximately 5 ms. A change to output trim alone ramps a single plan over the same interval. A further edit waits for the current transition to finish. Intermediate edits can be coalesced. The next bank takes effect at a block boundary. At the same rate, sections with identical coefficients, channel target and dynamic settings retain their history even when an earlier band changes. An insertion or removal preserves the unchanged prefix and suffix without reusing any history twice. A static gain edit also preserves the same band's unchanged detector envelope. A rate change starts the new bank with empty histories.

The native regression drives a 50 Hz sine into a Q 18 band-pass at 48 kHz. It changes a preceding gain from 1 to 0.999, removes it, then reinserts it. Resetting the later band on every edit produced a maximum absolute sample deviation of 0.958 from the uninterrupted unit sine. Retaining the band's history reduced that deviation to 0.00056, including the intended gain change. The other channel remained silent. This test covers unchanged downstream sections. A retuned resonator still starts from rest in the new bank and can take longer than 5 ms to settle.

## Filter design

The output EQ saves `design` and an optional integer `oversampling` factor with its bands. Fresh outputs use `matched`. A missing design and previously saved preset names resolve to `classic`. A missing factor selects 4× for Natural Phase and 1× otherwise. Applying a preset or drawing a correction keeps these settings. Undo and loading a whole EQ restore them along with the bands. The CLI's `eq-reset` returns to a fresh flat EQ. Use the SDK's `eq.stereo_response(rate, stereo).at(hz)` for the complete static transfer before trim. Use `eq.coefficients(band, rate)` at `eq.processing_rate(rate)` for individual filters and `eq.latency_frames_at(rate)` for the delay at the graph rate. The no-argument `eq.latency_frames()` assumes 48 kHz. The original `band.coefficients(rate)` remains Classic.

**Classic** uses the prewarped bilinear transform from the [Audio EQ Cookbook](https://www.w3.org/TR/audio-eq-cookbook/). It places the center correctly but compresses the upper part of a curve as it approaches half the sample rate. A bell returns to unity at Nyquist even when the analog response is still several dB above it.

**Matched** uses one second-order section per band at the internal processing rate. It fits the squared magnitude and takes minimum-phase spectral factors, drawing on Martin Vicanek's [second-order filters](https://www.vicanek.de/articles/BiquadFits.pdf) and [two-pole shelves](https://www.vicanek.de/articles/2poleShelvingFits.pdf). The matching constraints below are specific to Tributary. Neither resampling nor a separate correction stage is required. All-pass retains the original phase rotation. Dynamic bells use the selected static design and retain the original detector, whose complex gain must be exactly one at center.

- For a bell let `r = f/f₀`, `A = 10^(gain_db/40)`. The analog target is `(1−r² + j r A/Q) / (1−r² + j r/(A Q))`. Write `x = sin²(π f/rate)`, `u = sin²(π f₀/rate)`. Approximate the squared detuning `(r−1/r)²` by `(x−u)² / (x ((1−x) L + x H))`. Match its low-frequency asymptote and its value at 19.5 kHz. Notch and band-pass share this mapping.
- For cuts and shelves approximate `r²` by `x / T(x)` with linear `T` fixed by the pivot and 17 kHz. Both families cap the upper match at 44% of the sample rate. A divided difference keeps the solution continuous when pivot and match coincide. The high-frequency asymptote may lie beyond Nyquist, so a shelf need not reach its full plateau and a high cut need not reach zero at Nyquist. The fit can deviate between anchors, particularly with high Q near Nyquist.
- For both designs a boost and the same cut are reciprocal in magnitude and phase. Changing design can change phase, including crossfeed for mid and side bands. Neither design adds intentional saturation or implements linear phase.

### Delayed processing

The two-wave icon beside View uses the existing per-output design field. The phase modes use `natural`, `linear_low`, `linear_medium`, `linear` (Standard) and `linear_high` in JSON. New outputs still default to Matched. There are no additional runtime libraries.

**Natural Phase** uses Classic biquads with a default of 4× oversampling. At the same explicit multiplier, Classic and Natural Phase have identical responses. Matched, Classic and Natural Phase run their biquads, stereo routing and dynamic detectors at 1×, 2×, 4× or 8× the negotiated rate. The effective frequency still stops at 49% of the graph rate. Each doubling adds one polyphase half-band stage in each direction. For half-lengths 80 and 16, take the odd taps of `sinc(n/2)` multiplied by a Kaiser window with β 10.5 and normalize their sum to one. The even interpolation branch is a pure delay. The first stage adds 80 graph frames round trip. The shorter filter adds 8 more at 4× and another 4 at 8×, for 88 and 92 frames respectively. The plot and trim use the oversampled passband model. The anti-alias filters also roll off very near Nyquist, particularly relevant on devices running below 44.1 kHz.

**Linear Phase** runs at the graph rate and retains the saved oversampling preference for other modes. The designer samples each Matched band’s magnitude, then applies the real channel matrices in saved order. This retains the sign of mid/side crossfeed. A real inverse transform and a centered window produce symmetric coefficients. The last zero is implicit. Linked channels share a kernel. For targeted stereo the four transfers are convolved separately and summed per output.

- Low and Medium sample a grid of 4N points to reduce time aliasing. Keep the central N taps and apply a Tukey window with α = 0.5. Its middle half stays at unity. Compared with a Hann window at the same length, this preserves more of the response to narrow features but can add ripple on either side. The plot and trim use the sum of three shifted half-length Hann windows with 160 grid neighbors per side.
- Standard and High retain the original N-point grid, centered Hann window and 16 interpolation neighbors per side. Existing saved curves and delays stay unchanged.

The thin individual curves are design targets. The composite curve and reported fit error account for finite filter resolution. The SDK checks the signed response against direct sums over the actual coefficients between grid points. The editor keeps dynamics and phase-only all-pass settings dormant in these modes.

| Mode at 48 kHz | N | Symmetry center | Input staging | Total delay |
| --- | ---: | ---: | ---: | ---: |
| Linear Phase · Low | 1,024 | 512 frames | 256 frames | 16 ms |
| Linear Phase · Medium | 2,048 | 1,024 frames | 256 frames | 26.67 ms |
| Linear Phase · Standard | 4,096 | 2,048 frames | 256 frames | 48 ms |
| Linear Phase · High | 16,384 | 8,192 frames | 256 frames | 176 ms |

Low and Medium double N above 64 kHz and quadruple it above 128 kHz. This keeps filter duration consistent within the 44.1 and 48 kHz families while staging stays at 256 frames. Standard and High use fixed lengths, so doubling the rate halves their delay and doubles their grid spacing. For example, at 192 kHz Medium has 8,192 taps and more delay than Standard. The menu tooltip uses the current rate or 48 kHz before negotiation.

**Playback and switching.** The control loop prepares the taps, partition spectra and memory before publishing a bank. The callback uses 512-point overlap-save FFTs with 256-frame hops, independent of callback size. It returns retired plans to the control loop through the bank exchange. Same-delay FIR changes reuse the recent input spectra and start blending at a partition boundary. Trim alone can start at the next accepted block, even partway through a partition. A change in delay primes the new path while the old one continues, then fades out and in separately over about 5 ms per side. A rate change invalidates old history. Switching delay can briefly interrupt or repeat audio. Flat, EQ bypass and global bypass retain the selected delay with a direct dry buffer. To return to native timing select 1× in a biquad design.

The playback node reports the nominal DSP delay in frames through [PipeWire ProcessLatency](https://docs.pipewire.org/page_latency.html). This describes the selected plan after it settles. Physical latency also depends on the driver and the application. The private impulse checks verify the reported values at 44.1, 48, 96 and 192 kHz. The native test drives irregular callback lengths, reversed stereo planes, signal isolation, bypass and switching through zero.

### Digital loopback

Install NumPy for the measurement script. The application has no Python dependency. Run the private test with a debug CLI and a release daemon from the same checkout.

```sh
cargo build --locked --workspace
cargo build --locked --release -p tributaryd
TRIBUTARY_TEST_DAEMON=target/release/tributaryd scripts/test-isolated.sh --eq-quality
```

For a +6 dB bell at 15 kHz with Q 1, the analog target at 20 kHz is +4.434 dB. A one-second FFT of a captured impulse through the release daemon on a private stereo PipeWire sink at 256 frames gave these results. Each run used native-rate f32 playback and recording, no limiter, no dynamics, no trim and no other bands.

| Graph rate | Classic at 20 kHz | Matched at 20 kHz |
| --- | ---: | ---: |
| 44.1 kHz | +0.490 dB | +4.509 dB |
| 48 kHz | +1.160 dB | +4.467 dB |
| 96 kHz | +3.850 dB | +4.434 dB |
| 192 kHz | +4.303 dB | +4.434 dB |

At 48 kHz the RMS magnitude error relative to the analog bell fell from 1.280 to 0.045 dB, uniformly weighted from 20 Hz through 20 kHz at 1 Hz intervals. Raw RMS phase error increased from 4.05° to 6.46°. Removing the best fitting linear phase term through the origin for analysis gave 3.77° and 0.72° residual RMS respectively. This separates a fractional delay from phase curvature, as discussed by [Gunness and Chauhan](https://www.khabdha.org/wp-content/uploads/2008/03/optimizing-the-magnitude-response-of-mzt-filters-mzti-2007.pdf#page=8). Playback applies no delay correction.

A separate +6 dB bell at 997 Hz with Q 1 at 48 kHz produced −0.936 dBFS from a −6.936 dBFS sine. Matched measured −152.0 dBc full-band THD+N over one coherent second, with the f32 source itself at −153.0 dBc. This is a digital measurement near the format's precision limit. It says nothing about a particular DAC, loudspeaker or commercial plug-in.

For the same 15 kHz bell at 48 kHz, Natural Phase measured +4.303 dB at 20 kHz and 0.251° RMS phase error against the analog prototype after removing the known 88-frame delay. All four Linear Phase resolutions measured +4.467 dB and under 0.001° RMS phase error against a real, positive transfer after removing their respective delays. These are different phase targets.

The release daemon ran the 24-band rate test on a stereo sink at 48 kHz with 256-frame blocks. The 95th percentile playback time over 188 cycles per mode was 90.8 µs for Natural Phase, 30.7 µs for Low, 27.2 µs for Medium, 46.2 µs for Standard and 93.1 µs for High. No measured cycle exceeded 5,333 µs and the driver reported no new xruns. These are steady-state digital tests. Larger channel counts, shorter driver blocks and concurrent edits can cost more.

Shorter playback delay can still cost more during edits. In a separate release SDK measurement with 24 bells split across linked, left, mid and right targets, building the response and four kernels at 48 kHz took a median 0.41 ms for Low, 0.93 ms for Medium, 0.51 ms for Standard and 2.44 ms for High. The optional auto trim scan added about 0.80 ms for the short filters and 0.16 ms for the original two. At 192 kHz Medium took 4.23 ms to build and another 0.90 ms to scan. These are control-thread costs over 27 frequency edits after warmup. They exclude partitioning, message delivery and the fade between plans.

### Comparing waveforms

After the builds above, use a new destination for each capture.

```sh
TRIBUTARY_TEST_DAEMON=target/release/tributaryd scripts/test-isolated.sh --eq-compare target/eq-comparison
```

Open `target/eq-comparison/index.html` locally. Choose a bell and toggle the traces to compare the release daemon’s output against Matched at 1×. The left channel carries synchronization impulses and the right carries a cosine burst with a 25 ms exponential decay. Both channels are aligned to the left impulse peak. Play the dry burst or any captured mode using the buttons above the plots. The one-second mono WAV files preserve the relative levels at 24-bit precision. Each has a half-second lead-in. The plots and audio are embedded in the HTML file. Switch to **Impulse without main tap** to see ringing before and after the peak. The horizontal axis removes the common delay reported separately by PipeWire.

Recorded center gain at 48 kHz with 256-frame blocks, in dB, rounded to two decimals.

| Bell | Matched | Low | Medium | Standard | High |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100 Hz, +6 dB, Q 1 | +6.00 | +5.40 | +5.92 | +5.83 | +5.99 |
| 80 Hz, +12 dB, Q 8 | +12.00 | +3.92 | +5.39 | +6.93 | +10.38 |
| 80 Hz, −12 dB, Q 8 | −12.00 | −2.48 | −4.26 | −5.27 | −10.13 |
| 1 kHz, −6 dB, Q 2 | −6.00 | −6.00 | −6.00 | −5.99 | −6.00 |

For the broad 100 Hz bell, Medium’s largest difference from Matched was 0.099 dB across 20 Hz–20 kHz. The narrow 80 Hz boost missed by 6.61 dB and also produced dips beside the peak. Select a biquad mode for narrow bass corrections when matching the requested gain matters most. Earlier ringing depends on the curve as well as filter length.

- `summary.csv` gives the delay in frames, center gain, worst absolute difference from Matched on a 1 Hz grid, early energy and peak burst prediction error. Early energy sums squared impulse samples more than 5 ms before the peak, relative to the squared main tap, with a −180 dB reporting floor. It does not measure perceived loudness.
- Each NumPy archive contains `rate`, the dry right channel (`dry`), and arrays named by JSON design. The normalized `_impulse` has its peak at sample 48,000. The `_burst` and `dry` share the input onset at sample 24,000. Index `_response_db` by integer Hz from DC to Nyquist.
- The comparison independently reconstructs the expected FIR from the captured Matched impulse with NumPy and checks the entire complex spectrum within 10⁻⁶ in linear amplitude. It also predicts the recorded burst from the measured impulse and requires peak sample error below 10⁻⁶. These checks test implementation accuracy separately from the loss of resolution in the table.

## Channel targeting

A band defaults to `linked`, including bands in older files. For an output with exactly one FL and one FR in either order, `left` and `right` filter their corresponding physical front channel. `mid` and `side` filter the sum or difference component respectively. Define `M=(L+R)/2` and `S=(L−R)/2`. Reconstruct with `L=M+S` and `R=M−S`. A unity section reconstructs the input. A muted or empty channel can carry signal from the other channel when mid or side filtering introduces crossfeed. On mono, surround and auxiliary layouts, channel-specific bands sleep until a supported pair returns. Linked bands and preamp still process all planes. The Mixer reports availability using `PlaybackOutput.stereo_eq`.

For one filter's complex response `H`, the linked matrix is `diag(H,H)`, left is `diag(H,1)` and right is `diag(1,H)`. Both mid and side have diagonal entries `(1+H)/2`. Their symmetric off-diagonal entries are `(H−1)/2` for mid and `(1−H)/2` for side. Each band left-multiplies the running matrix in saved order. Mixing left/right and mid/side sections can produce different responses when bands move. The SDK's `stereo_response(rate, stereo).at(hz)` returns all four complex transfers before scalar gain. Rows denote output channels and columns denote input channels.

## Preamp and headroom

Every output stores `preamp_db` (−24 through +24 dB, default 0) and `auto_headroom` (default false) inside its EQ. Built-in presets use those defaults. The headroom estimate evaluates the largest sum of transfer magnitudes in either output row of the composite matrix at DC, Nyquist, each effective band center and a 1/96-octave frequency grid starting at 1 Hz. With automatic compensation enabled, the service subtracts the positive part of that estimated EQ peak in dB. Manual preamp adds to the resulting gain. For example, a +6 dB bell with compensation contributes approximately 0 dB at center. A −3 dB preamp then places the center at −3 dB. The displayed headroom is the negative of the predicted maximum combined response, referenced to a full-scale sine. A sampled response can miss a peak between samples. It makes no guarantee about transient or intersample peaks.

The row sum bounds the output magnitude for independent full-scale tones on both inputs with arbitrary relative phase at each sampled frequency. A linked cascade reduces to its scalar magnitude. The gain stays constant until a configuration or negotiated rate change. The f64 kernel applies one scalar to the output of the linear cascade, which is equivalent to preamplification before its linear filters. A trim ramp follows filtering and decimation, before the sample-peak limiter. Chain bypass ramps both processing and preamp to unity. The calculation uses no incoming level measurements. The optional sample-peak limiter follows this trim. Output block meters measure the post-limiter PCM before native device gain. Physical output still requires a loopback measurement.

## Dynamic bell

Enable a dynamic section in a linked bell on an FL/FR output with the CLI or the SDK. In the command below, band 2 selects a one-based index. Set the static bell's frequency and Q first. `dynamic OUTPUT BAND off` clears its dynamics. SDK and JSON clients set `EqBand.dynamic` to a `DynamicEq` object or omit it. Changing a saved dynamic band's shape, target or output layout keeps the settings dormant until it has a supported linked stereo bell again. Positive ranges expand and negative ranges compress above threshold.

```sh
tributaryctl dynamic "$OUTPUT" 2 -40 -12 1 20
tributaryctl status
```

- A unity-peak second-order band-pass at the band's frequency and Q extracts signals `bL` and `bR` before the band's static filter. The larger absolute band-pass sample drives one stereo-linked envelope. A one-pole attack or release tracks this peak according to the sign of the level change. The configured times are e-folding constants. Threshold spans −80 to 0 dBFS in linear peak-amplitude units, attack spans 0.1–500 ms and release spans 1–5000 ms. The envelope responds to waveform shape and frequency.
- Let `t` be the threshold amplitude and `e` the envelope. Activation is `clamp(e/t − 1, 0, 1)`. At threshold, dynamic gain is unity. At twice threshold (+6.02 dB), the full signed range applies. In between, interpolate linear amplitude from 1 to `10^(range_db/20)`. Range spans −18 to +18 dB.
- Each channel runs `y = x + (g − 1) b`, then its static bell. With fixed gain `g`, the dynamic transfer is `1 + (g − 1) B(z)` for complex band-pass response `B`. The center sees `g`, DC and Nyquist see unity. Static bell gain and dynamic range therefore add in dB at center when fully activated. The filter adds zero intentional buffering or lookahead. The detector, both band-pass filters and gain change run per sample in bounded native code. Transcendental functions run only during preparation and reporting.
- On the most recently processed block, `PlaybackOutput.dynamic_gain_db` gives measured dynamic center gain in dB by **zero-based** band index. The service refreshes status about every 200 ms. During a configuration transition it waits for a block using the new bank. An output that has stopped processing retains its last reading. Static headroom and automatic compensation continue to describe the static EQ curve. Positive dynamic gain may consume additional headroom.

## Reproduction

The [block renderer](../../crates/daemon/src/dsp.zig) is shared by the [PipeWire adapter](../../crates/daemon/src/equalizer.zig) and [native probe](../../crates/daemon/src/dsp_test.zig). See the [refactoring guide](../plans/dsp-refactor.md) for the migration approach. Run from the repository root with Zig 0.17.1. The first command runs the checked tests. Both benchmark commands test their selected mode first.

```sh
scripts/check-eq-dsp.sh
scripts/check-eq-dsp.sh --bench
TRIBUTARY_ZIG_MODE=safe scripts/check-eq-dsp.sh --bench
cargo build --locked --workspace
cargo build --locked --release -p tributaryd
TRIBUTARY_TEST_DAEMON=target/release/tributaryd scripts/test-isolated.sh --eq-rates
TRIBUTARY_TEST_DAEMON=target/release/tributaryd scripts/test-isolated.sh --eq-quality
```

### Zig port

The daemon and monitor now build Zig archives with host PipeWire declarations from `zig translate-c`. Rust still designs the filters. A bank owns its plan and borrows shared FIR input history until stream shutdown. The control loop allocates, touches and retires storage. The render callback accepts bounded, optional planes and keeps live histories across blocks. The monitor publishes its samples through a fixed sixteen-slot queue. A Rust borrow holds each slot until release.

The adapters run with safety checks in all profiles. The Rust and Zig sides assert record sizes and offsets. The adapter bounds planes by the shortest available chunk, checks channel counts and checks returned delays against the plan before publication. Negotiated SPA properties can carry a fixed choice with the original alternatives still present. Only the selected value is read. The rate sweep caught an early parser that skipped these properties and left the EQ at bypass.

The C ABI works in both Zig modes. The release build selects `fast` for the DSP module and its imports because of the difference in oversampling cost. This removes compiler runtime checks in those modules. Neither mode proves the lifetime of pointers borrowed over the ABI. Checked production builds can opt into `TRIBUTARY_ZIG_MODE=safe`. The real-time libraries trap on a failed runtime check without writing to stderr.

**Equivalence.** The reference was the working-tree C renderer just before the port, including the trim and paired-channel changes below. A one-off replay used 39 blocks per case, cycling through 1, 67, 256, 511 and 129 frames, deterministic noise, 24 sections, and alternating filter and trim edits every fourth block. Cases covered 44.1, 48, 96 and 192 kHz at 1× through 8× with 1, 2, 5 and 64 linked channels and reversed stereo with targeting or dynamics. Computing the reference coefficients independently produced six one-ULP f32 differences. Two f64 terms in one test section differed because the probes evaluated a cosine differently. Supplying the same coefficient bytes, as the shared Rust designer does in production, gave **9,220,928 identical f32 samples** in each mode. FIR delay and matrix routing have separate synthetic tests and loopback coverage.

**Kernel timing.** Values are medians of three runs on CPU 10 of a Ryzen 9 9950X3D. Each round rotated the order of GCC 16.2.1 `-O3 -std=c11`, Zig 0.17.1 `-O fast` and Zig `-O safe` with LLVM and baseline CPU features. Each row used 32 warmups and 4,096 timed 256-frame blocks. All rows use stereo at 48 kHz and 24 bands except bypass and the multichannel row. Timings in µs cover bank adoption, rendering and state updates. They exclude coefficient design, plan allocation, limiter, metering and graph scheduling.

| Workload | C p95 | Safe p95 | Fast p50 | Fast p95 | Fast p99 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Bypass | 0.05 | 0.06 | 0.04 | 0.04 | 0.05 |
| 1× linked | 9.73 | 9.26 | 8.70 | 8.79 | 10.64 |
| 1× filter edits | 18.99 | 17.88 | 16.93 | 17.02 | 19.62 |
| 1× trim edits | 9.81 | 9.60 | 9.01 | 9.13 | 11.08 |
| 2× linked | 34.75 | 40.03 | 30.56 | 31.06 | 33.75 |
| 2× filter edits | 69.14 | 77.03 | 59.51 | 64.08 | 66.68 |
| 2× trim edits | 34.88 | 41.38 | 30.90 | 31.44 | 34.38 |
| 4× linked | 60.58 | 61.08 | 51.03 | 53.35 | 55.03 |
| 4× filter edits | 116.10 | 116.65 | 100.36 | 104.48 | 108.13 |
| 4× trim edits | 60.72 | 62.10 | 52.94 | 55.37 | 56.61 |
| 8× linked | 108.50 | 103.75 | 92.58 | 95.84 | 119.21 |
| 8× filter edits | 208.87 | 199.35 | 180.27 | 185.28 | 199.76 |
| 8× trim edits | 111.03 | 104.60 | 92.14 | 94.96 | 99.73 |
| 1× targeted edits | 20.77 | 19.43 | 19.21 | 19.33 | 21.75 |
| 1× dynamic filter edits | 133.12 | 140.48 | 137.72 | 140.43 | 141.29 |
| 1× dynamic trim edits | 69.54 | 73.89 | 71.31 | 73.61 | 74.32 |
| 1× filter edits, 8 channels, 192 kHz | 78.37 | 75.22 | 69.24 | 71.64 | 74.55 |

The 17 printed checksums matched across all runs. The probe retains these C reference sums and checks them after timing with an absolute tolerance of 10⁻⁵. Each implementation met all 208,896 block deadlines. Fast mode reduced settled linked p95 by 10–12%. Dynamic filter edits were 5.5% slower and dynamic trim edits 5.9% slower. The Zig processor occupied 65,784 bytes and resampling used 4,824 bytes per channel, up 64 and 16 bytes respectively from C.

**Private graph.** Each release daemon ran the same rate and mode sweep. In 2,990 observed cycles per daemon there were no late or incomplete callbacks or added driver xruns. At 48 kHz with a 256-frame quantum, 16 persistent D-Bus edits had p95 times of 0.4 ms for acknowledgement, 12.6 ms for post-DSP PCM and 26.8 ms for the sink recorder in C. Zig measured 0.3, 12.2 and 26.8 ms respectively. Both reached the recorder within 20 ms on 9 of 16 edits. This sample provides no evidence of an improvement in sink latency. It does not measure hardware latency or isolate control-side filter preparation.

### Control-side trim preparation

Rebuilding a 16,384-tap Linear Phase High matrix for a preamp change took about half of a 256-frame quantum at 48 kHz on the control loop. The curve determines the automatic headroom correction. Each output now keeps that scalar in dB after successful preparation and latency reporting. A preamp-only edit converts the new preamp plus that correction to amplitude. A change in design, oversampling, automatic headroom or any ordered band field requires full preparation. Format negotiation and failed preparation invalidate reuse.

The control loop briefly withdraws the spare slot. It updates the gain and generation of a waiting plan, preserving any unplayed filter change. If playback has already claimed the plan, the slot carries a trim for the live plan. Only the control loop reclaims retired storage. The callback makes one atomic claim per eligible block and defers a conflicting update to the next block. The existing 5 ms ramp, filter histories and reported delay stay intact.

Repeat the profile on the baseline (`bb8e771`) and the optimized build. The optional timer covers band conversion through publication in `Filter::publish`. It logs on the control loop after timing ends. The normal build omits the timer.

```sh
cargo build --locked --workspace
cargo build --locked --release -p tributaryd --features profile-eq
TRIBUTARY_TEST_DAEMON=target/release/tributaryd scripts/test-isolated.sh --eq-rates
```

The private graph ran 24 bands at 48 kHz with 256-frame blocks. Each run alternated 0 and −6 dB trim 16 times over persistent D-Bus and 16 times through the CLI for each design. The targeted High curve boosted 8 kHz by 6 dB on the left. With automatic headroom the left measured 0 dB and the right −6 dB before trim. Processing delay remained 8,448 frames. Values below are medians of three runs' p50 and p95 values. All rows after Matched use the targeted High curve.

| Interval | Before p50 / p95 | After p50 / p95 |
| --- | ---: | ---: |
| Matched publication, µs | 3.93 / 7.14 | 2.03 / 3.29 |
| High publication, µs | 2,822.26 / 3,129.65 | 2.96 / 3.92 |
| Steady playback awake to finish, µs | 61.6 / 65.0 | 40.7 / 43.4 |
| D-Bus to durable acknowledgement, ms | 0.2 / 0.3 | 0.2 / 0.3 |
| D-Bus to post-DSP PCM, ms | 10.0 / 15.5 | 6.2 / 11.7 |
| D-Bus to sink recorder, ms | 21.9 / 29.8 | 19.5 / 26.7 |
| CLI launch to post-DSP PCM, ms | 12.2 / 17.0 | 9.7 / 15.6 |
| CLI launch to sink recorder, ms | 24.6 / 30.5 | 22.3 / 29.4 |

Two intermediate runs with trim reuse alone gave playback medians of 78.6 and 79.1 µs. Independent left and right curves have exactly zero crossfeed. Skipping the inverse transform, partition storage and convolution for those zero paths brought the median down to 40.7 µs. No amplitude threshold is used. A native test preserves a 10⁻²⁰ tap and distinguishes one silent path from delayed dry bypass.

These are host measurements. Background work varied across runs, with final playback p95 ranging from 41.6 to 71.0 µs. The six full rate sweeps observed 19,068 playback cycles with no missed deadlines, incomplete cycles or additional driver xruns. The [PCM and recorder observers](#control-response-on-an-active-filter) include scheduling and delivery time. Hardware latency was outside this test.

The uninstrumented release build passed the rate sweep and all 30 quality cases. The C replay above remained byte-identical in both Zig modes with gain-only publications. Native tests cover an unplayed FIR edit followed by trim, rate changes, retirement at shutdown and concurrent publication. The private graph also changes the curve together with preamp, then disables automatic headroom, checking both channels after each change.

### Earlier C renderer changes

#### Trim and channel continuity

At a block boundary, compare the candidate bank with the **playing** bank. Intermediate publications may never have been rendered. Reusing the live plan requires matching design, rate, delay, ordered biquads, channel targets and dynamics. Delay alone cannot identify the window. Medium at 96 kHz and Standard both use 4,096 taps but produce different kernels. An unused candidate returns to the control thread through the reader slot. The active detector reports the new generation.

The native trim test feeds settled +0.5 and −0.25 samples at 48 kHz through a filter with unit DC gain. It changes gain from 1 to 0.25 and back, with callbacks of 37, 133 and 211 frames per ramp. The reference is a linear change in amplitude over 240 frames, starting at the block that accepts the edit. Previously the decimator retained the earlier trim, and FIR plans waited for the next 256-frame boundary. Peak absolute errors were 0.06509, 0.07283 and 0.07649 at 2×, 4× and 8×, and 0.23594 for the tested FIR alignment. Applying trim after filtering reduced the maximum error to 1.20 × 10⁻⁸ or less in every tested mode. The regression limit is 10⁻⁷.

Linked planes share coefficient loads in pairs and keep separate histories. An odd trailing plane runs the scalar recurrence. The probe compares five channels sample for sample with five independent mono processors at every factor, including irregular blocks, absent planes, nonfinite input and a filter change queued during trim. The resampler mirrors its odd-branch samples to remove two ring-index operations per tap. Each even delay retains just the samples it needs. Per-channel resampler storage fell from 8,472 to 4,808 bytes. Base processor storage for up to 64 channels rose from 65,704 to 65,720 bytes on this ABI.

A separate before-and-after replay compared 6,934,912 f32 samples byte for byte. It ran 24 sections with periodic coefficient edits, unity output trim and deterministic noise at 44.1, 48, 96 and 192 kHz. It covered 1× through 8× on linked mono, stereo, five and 64 channels, plus reversed stereo with channel targeting and dynamics. All compared samples were identical. The intentional changes to trim timing have their own reference above.

#### Kernel cost

The benchmark uses 256 frames, 32 warmup blocks and 4,096 timed blocks per row. The linked workload has 24 distinct stable second-order all-pass sections. Filter edits change the leading coefficient. Trim edits alternate 1 and 0.25. Both publish every block. The monotonic timer covers adoption, rendering and block updates. It excludes preparation, reclamation, limiter, meters, graph scheduling and IPC.

The comparison used the working tree with selectable oversampling before the renderer changes and the same workload after them. The baseline ran the prior callback dispatch against the new probe. Values are medians of three per-run percentiles in microseconds on CPU 10 of a Ryzen 9 9950X3D, GCC 16.2.1 with `-O3` on Arch Linux 7.3.11. All rows use stereo at 48 kHz except where marked.

| Workload | Prior p95 | New p50 | New p95 | New p99 |
| --- | ---: | ---: | ---: | ---: |
| Settled bypass | 0.05 | 0.04 | 0.05 | 0.05 |
| 1× linked | 15.22 | 9.57 | 9.73 | 10.74 |
| 1× filter edits | 28.30 | 18.82 | 18.95 | 20.99 |
| 1× trim edits | 28.28 | 9.74 | 9.78 | 10.76 |
| 2× linked | 58.45 | 34.10 | 34.27 | 36.80 |
| 2× filter edits | 112.29 | 66.63 | 69.12 | 69.71 |
| 2× trim edits | 112.31 | 34.38 | 34.75 | 37.17 |
| 4× linked | 91.12 | 57.84 | 60.07 | 60.75 |
| 4× filter edits | 175.46 | 112.96 | 115.74 | 117.64 |
| 4× trim edits | 175.26 | 58.52 | 60.28 | 61.32 |
| 8× linked | 157.40 | 105.13 | 107.77 | 108.53 |
| 8× filter edits | 303.56 | 204.00 | 206.93 | 208.78 |
| 8× trim edits | 303.70 | 106.25 | 108.56 | 109.79 |
| 1× all five channel targets, filter edits | 21.36 | 20.55 | 20.66 | 23.01 |
| 1× dynamic, filter edits | 131.08 | 127.54 | 130.07 | 130.67 |
| 1× dynamic, trim edits | 131.23 | 65.98 | 68.20 | 68.79 |
| 1× eight channels at 192 kHz, filter edits | 117.99 | 75.97 | 78.11 | 79.84 |

Neither implementation missed a block deadline in these runs. The new maximum was 509.0 µs for stereo and 329.47 µs for eight channels against budgets of 5,333 and 1,333 µs. The largest gains were in trim edits. Dynamic filter edits still run both detectors.

### Private graph check

The release daemon on PipeWire 1.6.12 and WirePlumber 0.5.21 passed all 30 digital loopback cases in `--eq-quality`. Two `--eq-rates` runs observed 5,980 cycles in total with zero incomplete playback cycles, deadline misses or additional driver xruns. For a stereo Matched output with 24 bands at 48 kHz and 256 frames, 8× playback p95 went from 206.2 µs to 140.2 and 137.5 µs. Linear Phase p95 varied from 24.3 µs before to 29.3 and 24.5 µs after. High went from 42.3 to 45.8 and 44.3 µs. A separate pinned-core check of steady convolution showed less than 0.4 µs change in median p95 for either length.

For 16 persistent D-Bus trim edits at 1×, the two runs measured p95 acknowledgement at 0.3 ms, observed post-DSP PCM at 10.9 and 12.6 ms, and sink recorder delivery at 26.5 and 26.8 ms. The previous sink p95 was 26.8 ms. These short runs establish lower render cost on the tested linked paths. They do not establish faster physical playback.

## Linear-phase feasibility

The original feasibility probe predates the live modes above. It projects the magnitude of the Classic f64 bell biquad onto a symmetric, odd-length FIR. It samples 16,384 frequency points and applies a Hann taper to the truncated impulse response. Symmetry gives a fixed group delay of `(taps−1)/2` samples wherever the transfer is nonzero. Run the numerical assertions and reproduce the table from the repository root.

```sh
cargo run --locked -p tributary-sdk --example linear_phase_probe
```

| Requested bell at 48 kHz | 257 taps, 128 samples (2.67 ms) | 1,025 taps, 512 samples (10.67 ms) |
| --- | ---: | ---: |
| +6 dB at 4 kHz, Q 1 | +5.969 dB | +5.998 dB |
| +12 dB at 80 Hz, Q 8 | +1.155 dB | +2.531 dB |

The probe measures phase slope over a 0.5 Hz interval around each center. The measured group delays agree within 0.000001 samples. The short kernels underfit the narrow bass band by 10.85 and 9.47 dB respectively. Any production resolution selector needs a response plot derived from the realized FIR and a defined supported bandwidth/error at each rate.

A separate live test ran a playback `pw_stream` into a private WirePlumber null sink at 48 kHz on PipeWire 1.6.12. The test published a `SPA_PARAM_ProcessLatency` pod with `rate=128` at connection and changed it to 512 via `pw_stream_update_params` on the main loop. Independent `pw-cli enum-params NODE ProcessLatency` readings returned 128 and 512 while the node remained running. These values represent DSP group delay. Hardware latency needs a separate measurement.

To test the existing 5 ms transition strategy, the left channel carried a 7,812.5 Hz reference tone. The right channel crossfaded between two flat, linear-phase impulses at delays of 128 and 512 samples. The 384-sample difference gives exactly half an odd number of cycles at that frequency. A monitor recording of 96,256 frames had a median R/L ratio of −0.01 dB and a minimum eight-frame RMS ratio of **−36.13 dB** during the switch. The SDK probe also verifies the analytical midpoint cancellation.

This cancellation is why the live modes use separate fades for a delay change. The shorter experimental kernels above remain available only in the offline probe.

## Control response on an active filter

A successful revision-checked save sets a coalescing flag and wakes the PipeWire control loop through its existing channel. The loop reads the committed snapshot and reconciles output EQ before planning virtual routes. The periodic check still handles an update that arrived during a reconnect or while the snapshot was busy. The previous implementation waited for the legacy 25 Hz peak-meter timer before publishing parameter banks.

On the same 48 kHz private graph with a 256-frame quantum, one 24-band output, a 1 kHz right-channel reference and debug binaries, 16 edits alternated the preamp between 0 and −6 dB. Each series measured the following intervals concurrently. Times are median / nearest-rank p95 in milliseconds. With 16 samples, p95 is the maximum.

| Interval | Before wake-up | After wake-up | Updated edits ≤20 ms |
| --- | ---: | ---: | ---: |
| Persistent D-Bus request to durable acknowledgement | 0.8 / 1.2 | 0.8 / 1.3 | 16/16 |
| Persistent D-Bus request to post-DSP PCM | 34.0 / 47.7 | 7.1 / 12.5 | 16/16 |
| Persistent D-Bus request to sink recorder | 45.5 / 61.4 | 20.2 / 26.8 | 8/16 |
| CLI launch to durable acknowledgement | 3.5 / 4.1 | 3.8 / 4.4 | 16/16 |
| CLI launch to post-DSP PCM | 41.9 / 48.6 | 10.0 / 15.5 | 16/16 |
| CLI launch to sink recorder | 52.0 / 60.5 | 23.4 / 29.8 | 4/16 |

The D-Bus series used a persistent client and a prebuilt request payload. The CLI used the normal `tributaryctl import` entry point. The DSP observer requested real output levels continuously and timestamped the reply for the first block whose absolute peak was within 0.005 of the target amplitude. This includes meter polling and reply transport and gives an upper bound on when that PCM was processed. The independent sink observer timestamped delivery of each 256-frame stereo block from the monitor recorder's stdout. It includes downstream graph scheduling and recorder buffering. Neither observer measures the physical device or the time from GUI input.

With the release daemon, a 24-band Matched output and the same 256-frame quantum, the 48 → 44.1 → 96 → 192 → 48 kHz sweep sampled 1,674 cycles. No playback cycle exceeded its deadline and driver xrun counters stayed unchanged. The 16 persistent preamp edits at 48 kHz reached the DSP observer in 6.8 ms median and 11.9 ms maximum, and the sink recorder in 19.4 ms median and 26.8 ms maximum. Switching a single 15 kHz bell from Classic to Matched and back restored the 20 kHz shoulder from +4.467 dB to +1.160 dB without replacing the EQ node.

Reproduce the comparison on the current code with `scripts/test-isolated.sh --eq-rates` after building the debug binaries. The optional rate profile uses Python GObject introspection for its persistent GIO D-Bus client (Arch package `python-gobject`). Startup, creation of a new output processor and long-running stress remain separate workloads.
