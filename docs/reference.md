# CLI and SDK reference

[Installation](installation.md) · [User guide](guide.md) · [Output EQ](#output-eq) · [Channel meters and the SDK](#channel-meters-and-the-sdk)

The GPUI editor, CLI, and Rust SDK use the `audio.fluid.Tributary1` session D-Bus interface. `tributaryd` owns the live PipeWire nodes and links. It restores them from `$XDG_CONFIG_HOME/tributary/config.json` (usually `~/.config/tributary/config.json`). PipeWire and WirePlumber own the graph clock and scheduling. Active paths use passive internal links where possible, and gain filters transfer controls through lock-free atomics and ramp gain on the audio thread.

## Command line

These examples list your virtual devices, create a new stereo mix, inspect the audio graph, watch the meters and print your saved configuration. Press Ctrl+C to stop watching.

```sh
tributaryctl list
tributaryctl create "Call mix"
tributaryctl status
tributaryctl watch-vu 12
tributaryctl export
```

Use `tributaryctl input-volume KEY 50` for 50% native input volume and `tributaryctl input-mute KEY true` to mute that input. Use the node keys from `mixer.inputs` in `tributaryctl status`. The selected-input shortcut affects only the current input, including a selected virtual mix. Other microphones and sources feeding virtual mixes may still be audible.

Use `tributaryctl help` for channel, source, monitor, and wire commands. PipeWire playback and capture node names are `tributary.<device-id>.sink` and `tributary.<device-id>.source`. Use `tributaryctl export` and `tributaryctl import` to edit or restore a configuration through the daemon.

## Multichannel interfaces

In Routing, **Add Source** offers single inputs and stereo pairs. **Add Monitor** offers separate ports on outputs with more than two channels. With a virtual device available, the selected device menu in Mixer can open the same picker in Routing. The title shows the direction of the connection. Choose a pair for each mix, then use Channel Mapping to adjust any cables. These are software monitors through PipeWire. An interface’s direct hardware monitoring is controlled separately.

For a multichannel interface, `tributaryctl source MIX hardware INPUT mono 2` sends input 2 to both sides of the mix. `tributaryctl monitor MIX OUTPUT pair 3` sends the mix’s first two channels to outputs 3 and 4. Replace MIX with the virtual device ID and INPUT or OUTPUT with a PipeWire node name. Use `pair FIRST` for consecutive ports or `mono CHANNEL` for one port. A single output receives mix channel 1. These commands save the channel mapping with the route. Check the port order after changing hardware profiles.

## Output EQ

The CLI’s output spectrum and level commands require an active output processor. Routing taps remain available independently. Use the CLI to read those measurements or move one output EQ between devices. Output keys appear under `mixer.outputs` in `tributaryctl status`.

```sh
tributaryctl eq-export "$OUTPUT" > headphones.json
tributaryctl eq-import "$OTHER_OUTPUT" < headphones.json
tributaryctl output-spectrum "$OUTPUT" 1 4096 blackman
tributaryctl balance output "$OUTPUT" -0.5
tributaryctl output-levels "$OUTPUT"
tributaryctl loudness "$OUTPUT" 30
tributaryctl dynamic "$OUTPUT" 1 -30 -6 15 160
tributaryctl limit "$OUTPUT" -1
```

See the [EQ guide](equalizer.md) for processing modes, oversampling and metering.

### Matching a reference

To match material, capture comparable passages on the reference and source routes. A capture averages 16 measured FFT windows by default. Use `pre` or `post` for an active output processor or `route` for a Routing meter key. Supply the intended processing rate in Hz to the fitter. Both fit commands apply the resulting bands and print the fitted EQ, covered frequency interval and residual errors. Export the previous EQ first to keep a copy.

```sh
tributaryctl profile-capture route "$REFERENCE_ROUTE" 1 > reference.json
tributaryctl profile-capture pre "$OUTPUT" 1 > source.json
tributaryctl eq-match "$OUTPUT" 48000 source.json reference.json 8 9
printf '%s\n' '{"points":[[40,0],[100,-4],[400,0],[16000,0]]}' | tributaryctl eq-fit "$OUTPUT" 48000 8 9
```

## Channel meters and the SDK

Routing and Mixer share a configuration writer and one live graph snapshot. **Applying** means a save or engine update is pending. Clients can subscribe to `Changed` and `AudioStatusChanged` before reading the initial state. Compare `Status.config_revision` with the configuration revision and check `live_routes` and `error` for actual connectivity. The [performance and synchronization audit](audits/performance-and-state.md) covers conflict handling, large graphs and measured latency.

Desktop mixer clients read `Client::status()?.mixer` for playing applications, available outputs and the current desktop output. Pass the reported keys to `Client::set_app_volume` (linear gain, 1.0 for unity) or `Client::select_output`. Read and write an output’s bands with `Config::output_equalizer` and `Config::set_output_equalizer`, then use the usual revision-checked `Client::replace`. The editor opens older Flat, Warm, Voice and Bright settings as editable curves.

Each source, virtual output and monitor has a horizontal VU meter for every channel. The line on each meter marks 0 VU, calibrated to a sine wave peaking at −18 dBFS. A steady tone reaches 99% of its settled reading in 300 ms. When a cable moves, the source meter continues to show its own channel and the destination meter follows its new mix. [Routing example](screenshots/routing-overview.png)

PipeWire updates the channel meters on each audio block. The editor requests fresh VU readings at 120 Hz (25 Hz with an older daemon) and interpolates between them on the display frame clock. For larger PipeWire buffers, the editor uses the measured duration of each tap’s audio block, up to 40 ms. Once the bars settle, their layer stops requesting frames.

For the latest block on one device or route, open a reusable `Client::fast_meter(key)` and call `read()`. It returns the block sequence, per-channel peak amplitudes and calibrated VU values in one typed D-Bus call. The CLI equivalent is `tributaryctl levels KEY`, where a key is a device ID or `device-id/route-id`.

Use `tributaryctl vu` for one reading, `tributaryctl watch-vu 12` for a 12 Hz stream, or `tributaryctl watch-peaks 12` to measure peaks. Rust clients can use `Client::vu_levels` or subscribe with `Client::watch_meters` and `MeterKind::Vu` or `MeterKind::Peak`. The SDK also provides channel labels, endpoint lookup, route constructors and port connection checks. Its four-channel cue example sends channels 3–4 to headphones. [SDK routing example](../crates/sdk/src/routing.rs)

For frequency analysis, `tributaryctl spectrum "$DEVICE" 1` captures a fresh spectrum of channel 1. Use `"$DEVICE/$ROUTE"` for a source or monitor. Each request collects 1,024 signed samples at 48 kHz and returns 513 Hann-windowed magnitudes from DC through 24 kHz in 46.875 Hz steps. Magnitudes use linear peak amplitude. A bin-centred sine at 0 dBFS reads 1. An inactive graph with no complete PCM window has a 350 ms capture timeout. The audio thread copies samples only while a client is waiting.

Run spectrum requests on an analysis worker so the UI can keep drawing and reading its fast meters while a window fills. SDK channel indices start at zero.

```rust
let client = tributary_sdk::Client::connect()?;
loop {
    let frame = client.spectrum(&device_id, 0)?;
    spectrum_updates.send(frame)?;
}
```
