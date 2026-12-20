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

Classic and Matched introduce zero samples of intentional buffering or lookahead. An all-pass section intentionally rotates phase. Filter group delay and the scheduling delay of the paired PipeWire streams are distinct. Audio continues through the last complete plan while the control loop prepares an edit.

Configuration writes and capture format negotiation prepare complete coefficient banks on the PipeWire main loop. A single writer publishes the latest complete bank to the playback callback over a lock-free three-slot exchange. A same-delay change crossfades the two processing plans over approximately 5 ms. A further edit during that fade waits for the fade to finish. Intermediate edits can be coalesced. The next bank takes effect at a block boundary. At the same rate, sections with identical coefficients, channel target and dynamic settings retain their history even when an earlier band changes. An insertion or removal preserves the unchanged prefix and suffix without reusing any history twice. A static gain edit also preserves the same band's unchanged detector envelope. A rate change starts the new bank with empty histories.

The native regression drives a 50 Hz sine into a Q 18 band-pass at 48 kHz. It changes a preceding gain from 1 to 0.999, removes it, then reinserts it. Resetting the later band on every edit produced a maximum absolute sample deviation of 0.958 from the uninterrupted unit sine. Retaining the band's history reduced that deviation to 0.00056, including the intended gain change. The other channel remained silent. This test covers unchanged downstream sections. A retuned resonator still starts from rest in the new bank and can take longer than 5 ms to settle.

## Filter design

The output EQ saves `design` with its bands. Fresh outputs use `matched`. Missing fields and previously saved preset names resolve to `classic`. The editor keeps the selected design when applying a preset, drawing a correction or undoing an edit. Loading a whole EQ replaces the design as well. The CLI's `eq-reset` returns to a fresh flat EQ. Use the SDK's `eq.stereo_response(rate, stereo).at(hz)` for the complete static transfer before trim. Individual design coefficients represent the filter at `eq.design.processing_rate(rate)` before any linear-phase reconstruction. The original `band.coefficients(rate)` remains Classic.

**Classic** uses the prewarped bilinear transform from the [Audio EQ Cookbook](https://www.w3.org/TR/audio-eq-cookbook/). It places the center correctly but compresses the upper part of a curve as it approaches half the sample rate. A bell returns to unity at Nyquist even when the analog response is still several dB above it.

**Matched** uses one second-order section per band at the negotiated rate. It fits the squared magnitude and takes minimum-phase spectral factors, drawing on Martin Vicanek's [second-order filters](https://www.vicanek.de/articles/BiquadFits.pdf) and [two-pole shelves](https://www.vicanek.de/articles/2poleShelvingFits.pdf). The matching constraints below are specific to Tributary. Neither resampling nor a separate correction stage is required. All-pass retains the original phase rotation. Dynamic bells use the selected static design and retain the original detector, whose complex gain must be exactly one at center.

- For a bell let `r = f/f₀`, `A = 10^(gain_db/40)`. The analog target is `(1−r² + j r A/Q) / (1−r² + j r/(A Q))`. Write `x = sin²(π f/rate)`, `u = sin²(π f₀/rate)`. Approximate the squared detuning `(r−1/r)²` by `(x−u)² / (x ((1−x) L + x H))`. Match its low-frequency asymptote and its value at 19.5 kHz. Notch and band-pass share this mapping.
- For cuts and shelves approximate `r²` by `x / T(x)` with linear `T` fixed by the pivot and 17 kHz. Both families cap the upper match at 44% of the sample rate. A divided difference keeps the solution continuous when pivot and match coincide. The high-frequency asymptote may lie beyond Nyquist, so a shelf need not reach its full plateau and a high cut need not reach zero at Nyquist. The fit can deviate between anchors, particularly with high Q near Nyquist.
- For both designs a boost and the same cut are reciprocal in magnitude and phase. Changing design can change phase, including crossfeed for mid and side bands. Neither design adds intentional saturation or implements linear phase.

### Delayed processing

The two-wave icon beside View uses the existing per-output design field. Values are `natural`, `linear` and `linear_high` in JSON. New outputs still default to Matched. There are no additional runtime libraries.

**Natural Phase** runs the Classic biquads, stereo routing and dynamic detectors at four times the negotiated rate. The effective frequency still stops at 49% of the graph rate. Interpolation and decimation use two polyphase half-band stages. For half-lengths 80 and 16, take the odd taps of `sinc(n/2)` multiplied by a Kaiser window with β 10.5 and normalize their sum to one. The even interpolation branch is a pure delay. The round trip adds 80 + 8 = 88 input frames. The plot and trim use the oversampled passband model. The anti-alias filters also roll off very near Nyquist, particularly relevant on devices running below 44.1 kHz.

**Linear Phase** samples each Matched band's magnitude on an N-point frequency grid, then applies the real channel matrices in saved order. This retains the sign of mid/side crossfeed. A real inverse transform and a centered Hann window produce symmetric coefficients. The last zero is implicit. Linked channels share a kernel. For targeted stereo the four transfers are convolved separately and summed per output. The response plot and trim use Hann interpolation of the same grid with 16 neighbors on each side. The thin individual curves are design targets. The composite curve and reported fit error account for finite filter resolution. Dynamics and phase-only all-pass sections would violate a static linear-phase response, so the editor keeps their settings dormant.

| Mode | N | Symmetry center | Input staging | Total delay at 48 kHz |
| --- | ---: | ---: | ---: | ---: |
| Linear Phase | 4,096 | 2,048 frames | 256 frames | 48 ms |
| Linear Phase · High | 16,384 | 8,192 frames | 256 frames | 176 ms |

Time in milliseconds scales inversely with sample rate. Higher rates also increase frequency spacing for the same N. At 48 kHz, a +12 dB bell at 80 Hz and Q 8 reached +6.93 dB and +10.38 dB in the two modes. A short filter may miss a narrow peak. Long symmetric responses can ring before transients. The SDK tests compare the signed response against direct sums over the actual coefficients, including frequencies between grid points.

**Playback and switching.** The control loop prepares the taps, partition spectra and memory before publishing a bank. The callback uses 512-point overlap-save FFTs with 256-frame hops, independent of callback size. It returns retired plans to the control loop through the bank exchange. Same-delay edits reuse the recent input spectra and start blending at a partition boundary. A change in delay primes the new path while the old one continues, then fades out and in separately over about 5 ms per side. A rate change invalidates old history. Switching delay can briefly interrupt or repeat audio. Flat, EQ bypass and global bypass retain the selected delay with a direct dry buffer. To return to native timing select Classic or Matched.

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

For the same 15 kHz bell at 48 kHz, Natural Phase measured +4.303 dB at 20 kHz and 0.251° RMS phase error against the analog prototype after removing the known 88-frame delay. Both Linear Phase resolutions measured +4.467 dB and under 0.001° RMS phase error against a real, positive transfer after removing their respective delays. These are different phase targets.

The release daemon ran the 24-band rate test on a stereo sink at 48 kHz with 256-frame blocks. The 95th percentile playback time over 188 cycles per mode was 94.3 µs for Natural Phase, 62.0 µs for Linear Phase and 69.3 µs for High. No measured cycle exceeded 5,333 µs and the driver reported no new xruns. These are steady-state digital tests. Larger channel counts, shorter driver blocks and concurrent edits can cost more.

## Channel targeting

A band defaults to `linked`, including bands in older files. For an output with exactly one FL and one FR in either order, `left` and `right` filter their corresponding physical front channel. `mid` and `side` filter the sum or difference component respectively. Define `M=(L+R)/2` and `S=(L−R)/2`. Reconstruct with `L=M+S` and `R=M−S`. A unity section reconstructs the input. A muted or empty channel can carry signal from the other channel when mid or side filtering introduces crossfeed. On mono, surround and auxiliary layouts, channel-specific bands sleep until a supported pair returns. Linked bands and preamp still process all planes. The Mixer reports availability using `PlaybackOutput.stereo_eq`.

For one filter's complex response `H`, the linked matrix is `diag(H,H)`, left is `diag(H,1)` and right is `diag(1,H)`. Both mid and side have diagonal entries `(1+H)/2`. Their symmetric off-diagonal entries are `(H−1)/2` for mid and `(1−H)/2` for side. Each band left-multiplies the running matrix in saved order. Mixing left/right and mid/side sections can produce different responses when bands move. The SDK's `stereo_response(rate, stereo).at(hz)` returns all four complex transfers before scalar gain. Rows denote output channels and columns denote input channels.

## Preamp and headroom

Every output stores `preamp_db` (−24 through +24 dB, default 0) and `auto_headroom` (default false) inside its EQ. Built-in presets use those defaults. The headroom estimate evaluates the largest sum of transfer magnitudes in either output row of the composite matrix at DC, Nyquist, each effective band center and a 1/96-octave frequency grid starting at 1 Hz. With automatic compensation enabled, the service subtracts the positive part of that estimated EQ peak in dB. Manual preamp adds to the resulting gain. For example, a +6 dB bell with compensation contributes approximately 0 dB at center. A −3 dB preamp then places the center at −3 dB. The displayed headroom is the negative of the predicted maximum combined response, referenced to a full-scale sine. A sampled response can miss a peak between samples. It makes no guarantee about transient or intersample peaks.

The row sum bounds the output magnitude for independent full-scale tones on both inputs with arbitrary relative phase at each sampled frequency. A linked cascade reduces to its scalar magnitude. The gain stays constant until a configuration or negotiated rate change. The f64 kernel applies one scalar to the output of the linear cascade, which is equivalent to preamplification before its linear filters. Smoothing uses the same per-sample crossfade as shape changes. Chain bypass ramps both processing and preamp to unity. The calculation uses no incoming level measurements. The optional sample-peak limiter follows this trim. Output block meters measure the post-limiter PCM before native device gain. Physical output still requires a loopback measurement.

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

From the repository root, build and run the probe on Linux with a C11 compiler and libm.

```sh
cc -O2 -std=c11 scripts/check-eq-dsp.c -lm -o /tmp/check-eq-dsp
/tmp/check-eq-dsp --bench
```

The default invocation runs the native kernel assertions. The benchmark additionally times the same plane-processing functions the daemon calls. It uses 256 frames per plane, 32 warmup blocks and 4,096 timed blocks per row. The band workload consists of 24 distinct stable second-order all-pass sections. The edit workload publishes a coefficient change every block, exercising two cascades during transitions. Intervals use the monotonic clock and include plane processing and block updates. They exclude PipeWire callbacks around the kernel, coefficient design, IPC, GUI and filesystem work.

| Rate and channels | Workload | p50 µs | p95 µs | p99 µs | Max µs | Blocks over deadline |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 48 kHz stereo | Settled bypass | 0.21 | 0.21 | 0.22 | 3.29 | 0/4096 |
| 48 kHz stereo | 24 bands | 15.91 | 16.16 | 18.39 | 39.77 | 0/4096 |
| 48 kHz stereo | 24 bands with edits | 29.48 | 30.68 | 32.98 | 48.85 | 0/4096 |
| 48 kHz stereo | 24 bands cycling all five targets with edits | 21.44 | 21.57 | 23.92 | 36.87 | 0/4096 |
| 48 kHz stereo | 24 linked dynamic sections with edits | 133.74 | 136.08 | 137.29 | 141.25 | 0/4096 |
| 192 kHz, eight channels | 24 bands with edits | 119.78 | 122.67 | 123.49 | 241.27 | 0/4096 |

Measured on an AMD Ryzen 9 9950X3D with x86-64 Arch Linux kernel 7.3.5-arch1-1 and GCC 16.2.1 using the command above. The base processor state, including storage for 64 channels, occupies 65,704 bytes per output on this ABI. Delayed processing also uses per-channel resampler or convolution history and plan storage. The stereo block deadline was 5,333 µs and the 192 kHz deadline was 1,333 µs. PipeWire xruns, physical loopback latency, long-running behavior and UI-to-audio response require their own measurements.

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
