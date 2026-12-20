# Output loudness and true peak

`tributaryctl loudness OUTPUT SECONDS` measures the digital monitor of a selected PipeWire sink. Pass an output key from `tributaryctl status` and a duration from 1 to 3,600 seconds. The command taps that sink even when native routing bypasses Tributary's EQ. Monitor samples reflect the sink's monitor gain policy. Hardware amplifier gain and acoustic sound pressure are outside the measurement.

Each JSON line reports the output, channel order, segment number, negotiated sample rate, cumulative frames in the segment and four readings. Values update once per audio second.

| Field | Measurement |
| --- | --- |
| `momentary_lufs` | K-weighted program loudness over the last 400 ms |
| `short_term_lufs` | K-weighted program loudness over the last three seconds |
| `integrated_lufs` | Gated loudness across the current segment using libebur128's bounded histogram |
| `true_peak_dbtp` | Maximum reconstructed peak per channel across the segment, in wire order |

A JSON null represents a window still filling, silence, or integrated loudness below the absolute gate. Start a new invocation to reset the program, windows and peak holds. A reported discontinuity, graph-clock jump, pause or full capture queue starts a new segment. The requested duration counts contiguous samples from the latest segment. The command exits with an error after five seconds of extra wall time if the graph cannot deliver that program. An output disappearance, ambiguous layout or a resampling mismatch ends the measurement.

## Signal and channel handling

A native PipeWire capture stream requests interleaved float PCM at the negotiated rate, targets the named sink's monitor, and disables remixing and fallback. The capture callback copies at most 8,192 frames per invocation into one of 16 preallocated slots. Slow analysis can drop monitor blocks. The daemon, playback clients and their routing continue independently. An ordinary CLI thread drains the slots, validates samples, runs libebur128 and prints reports.

Supported layouts are mono (`MONO` or `FC`), stereo (`FL FR`) and conventional 5.0/5.1. The daemon supplies actual port positions in wire order. Front, center, and surround channels map to libebur128's corresponding roles. The single surround pair in 5.0/5.1 may use `SL SR` or `RL RR`. LFE contributes to its own true peak and is excluded from program loudness. Mono counts once. Unknown positions, duplicate positions and other layouts fail before capture. The command compares the measured rate with the graph clock and verifies the selected output layout before each report.

The optional runtime is libebur128 1.2.6 or later with ABI 1 (MIT). It implements K-weighting, gating and the true-peak interpolator. Version 1.2.6 oversamples 4× below 96 kHz and 2× from 96 kHz to below 192 kHz. At 192 kHz it uses the native samples. The CLI loads the library on demand. The Flatpak bundles the checksummed 1.2.6 release and accompanying license files. Other commands also build when PipeWire development files are absent. [libebur128 1.2.6 API](https://github.com/jiixyj/libebur128/blob/v1.2.6/ebur128/ebur128.h)

## Verification

Run `cargo build -p tributaryctl -p tributaryd`, then `scripts/test-isolated.sh --loudness`. The private PipeWire/WirePlumber graph uses a real stereo sink monitor, a 256-frame quantum and finite playback from `pw-cat`. Results below used libebur128 1.2.6. The fixture exercises digital loopback and leaves physical hardware and broadcast conformance unverified.

| Private graph test | Observed result |
| --- | --- |
| 48 kHz, stereo 1 kHz sine, −20 dBFS peak, four seconds | −19.993 LUFS momentary and short-term, −19.953 LUFS integrated, −20.000 dBTP on both channels |
| 48 kHz, stereo 12 kHz sine at 45°, −23.010 dBFS sample peak | −19.896 dBTP on both channels |
| Three seconds of silence in a fresh session | All three loudness readings and both peak readings were null |
| Capture process stopped for 250 ms and resumed | Segment advanced from 1 to 2 and the command completed after 144,000 contiguous frames in segment 2 |
| New session at a forced 96 kHz graph rate | First report contained 96,000 frames at 96 kHz |

`cargo test -p tributary-monitor -- --include-ignored` includes the runtime-dependent test. It checks LFE exclusion with independent true peak, surround channel weighting, history reset and startup windows at 44.1, 48, 96 and 192 kHz. A separate test verifies reversed stereo wire order and unsupported layout rejection. The existing daemon block measurements remain separate from this sink monitor.

## Mixer comparison

**Output → Measure loudness** starts a worker using the [same meter](../../crates/monitor/src/loudness.rs) as the CLI. Only the latest reading waits for the UI. The panel shows the maximum channel true peak, updates once per second and indicates when a capture gap restarts the measurement. Reset starts a new monitor. Closing the panel or losing the selected output releases it.

The isolated `--visuals` run, when libebur128 is present, plays the 1 kHz stereo fixture and runs both meters together. At four seconds the panel showed −20.0 LUFS for all three windows and −20.0 dBTP. The CLI reported −19.993, −19.993 and −19.953 LUFS, with −20.000 dBTP on both channels. Inspect `live-loudness.png` alongside the printed CLI reference. The elapsed time and live spectrum exclude this frame from exact image comparisons.

The completed GNOME 51 Flatpak also opened the bundled runtime library and captured 48,000 frames in a one-second stereo silence test. The private PipeWire socket was mounted at the standard in-sandbox runtime path.
