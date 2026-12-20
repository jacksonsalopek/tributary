# Large graphs and shared audio state

The largest delay in the control path occurred when a mixer command followed a saved routing edit. With 128 stereo sources, the 95th percentile for that command was **53.56 ms** before the changes and **1.02 ms** in the final release build. These timings end at the command reply. Audio samples, status notifications and screen updates have separate delivery paths.

## What changed

| Area | Source of delay or inconsistency | Current behavior |
| --- | --- | --- |
| PipeWire graph | Every route and meter repeatedly scanned nodes and ports. Even a native volume callback could trigger another link pass. | A lazy index resolves names, ordered ports and application properties, including inherited client properties. Registry and identity changes invalidate it. Native gain, balance and mute callbacks refresh the mixer independently when topology is stable. |
| Command handling | Sending a command could wait for a PipeWire callback to finish creating links. | A nonblocking socket wakes the control loop. The queue lock covers only enqueueing or taking a batch. The queue rejects excess requests at 128 pending entries and allows one coalesced refresh. |
| Saving | Validation, many small writes and disk synchronization delayed readers of the shared configuration. | One writer checks the revision, validates and saves on a worker, then publishes an immutable snapshot. Readers keep using the previous snapshot during I/O. The file is buffered, flushed, synced and atomically renamed. |
| Windows | Independent reads and writes could leave one window editing a stale document. | Both windows use the same process-wide model, ordered writer, native mixer command queue and status watcher. Local selection, dialogs and EQ history stay in each window. |
| Meters and rendering | Frequent meter work competed with graph reads and off-screen controls incurred layout work. | Graph reconciliation publishes an immutable bank of taps. Peak buffers are reused. The Routing window consumes the latest unread VU frame. Mixer builds nearby channel strips. Routing measures representative card heights and preserves space for off-screen rows. |
| Stream startup | A node state update without properties could erase an explicit output pin and allow application policy to take over. | Only property changes replace route capabilities. A new pin releases an automatic route. Manual overrides retain precedence. |

## Synchronization contract

1. The daemon owns the saved configuration. Each GUI edit checks the shared local generation, including edits made while another save is pending. The GUI keeps one outstanding save and one latest composite draft. It sends that draft against the revision returned by the daemon. Closing the last window waits for outstanding work.
2. A competing writer or a failed save invalidates dependent drafts. The GUI reloads the daemon's document and displays an error. It does not silently merge competing edits. On a service owner change, the GUI discards queued commands, clears stale state and reconnects. Native commands keep their order. Consecutive unsent changes to the same gain or balance control can replace each other.
3. The engine publishes mixer state, endpoints, live routes and the last configuration revision it tried to reconcile together. A matching revision can still have pending links or unavailable hardware. Check `connected`, `error` and `live_routes` to determine actual availability. During an edit the GUI keeps the last observation and indicates that changes are applying. It rejects incoming status for a different revision.
4. `Changed` invalidates configuration. `AudioStatusChanged` invalidates the graph, including native moves and gain changes. Subscribe before the initial read. Read the newest state on each signal because multiple updates can share a wakeup. The daemon spaces audio notifications by at least 16 ms. The GUI also checks status every two seconds and falls back to 550 ms when the revision field is absent. Meter frames have their own subscription and can be dropped when rendering falls behind.
5. For hardware master controls, a change in the PipeWire `Route` serial triggers an asynchronous read of the device routes. Some devices send only initial values to parameter subscribers. The daemon keeps the last confirmed controls available during the read and combines overlapping changes into one follow-up read. Access loss disables writes immediately. A completed read retires any previously known route missing from the response.

## Measurements

The comparison used release daemons built from the working tree before and after this change on a Ryzen 9 9950X3D with PipeWire 1.6.12 and WirePlumber 0.5.21. The test used private services, synthetic stereo audio, a 256-frame quantum, a persistent Gio D-Bus connection and temporary configuration storage. Each row has 24 alternating gain edits followed immediately by native output volume commands. The table shows median and 95th percentile in milliseconds. The first call includes daemon validation and persistence. The second includes delivery to the PipeWire control loop. The test constructs JSON before starting the timer.

| Stereo sources | Save before | Save after | Next mixer call before | Next mixer call after |
| --- | ---: | ---: | ---: | ---: |
| 16 | 0.58 / 0.68 | 0.09 / 0.25 | 0.60 / 0.72 | 0.05 / 0.15 |
| 64 | 2.10 / 2.38 | 0.16 / 0.47 | 7.76 / 8.22 | 0.22 / 0.28 |
| 128 | 4.07 / 4.98 | 0.22 / 0.47 | 27.56 / 53.56 | 0.53 / 1.02 |

- Growing from 64 to 128 sources took 180.8 ms before and 89.2 ms after, measured from the configuration call until the expected set of live routes was visible. Shrinking back to 16 took 31.8 ms after. These are single observations, sampled by polling every 5 ms.
- Releasing link proxies before retiring nodes and meters removed 672 redundant PipeWire destroy errors during the 128-to-16 transition. The same teardown produced zero daemon log entries with the corrected order.
- Pass-through comparisons across runs measured zero or 256 additional sample frames, within the one-quantum budget of 256.
- The 128 routes shared one stereo input. Summed peaks were 0.128 / 0.064 at unity and 0.064 / 0.032 at half gain. With 48 further gain edits and a 120 Hz VU subscription, the recorded sample counter had zero discontinuities in 42,784 steady frames. The right channel encodes a 251-frame counter, so a dropped or repeated 256-frame block changes the sequence. The test also checks total gain. A separate run started and stopped 32 simultaneous playback applications and verified both the endpoint and mixer inventories.
- An idle native gain change was readable through the notification in 1.47 ms. This single observation excludes drawing and the delay of an already busy notification stream.
- On a USB S/PDIF output, the device subscription returned the initial balance and then only the route serial changed. After switching to explicit reads, five small master balance changes agreed with the channel gains from `pw-dump` to within 0.00001 on the −1 to +1 scale. The original balance was restored. A separate private GUI test held the mouse down through both stops, then double-clicked to center the dial.
- With 24 EQ bands at 44.1, 48, 96 and 192 kHz, the sampled playback callback took 21.3–37.0 µs at the 95th percentile. The rate test saw zero incomplete callbacks, deadline overruns or additional driver xruns. At 48 kHz, 16 persistent D-Bus edits measured 0.3 / 0.5 ms to acknowledgement, 5.7 / 11.0 ms to post-DSP PCM and 19.5 / 26.8 ms to the sink recorder. Nine of the 16 recorder measurements were within 20 ms.
- On a private X11 display using software Vulkan, the editor test changed EQ in Mixer, created a device in Routing, then undid the EQ change while preserving the device. Repeating the sequence after replacing the daemon with both windows open restored the original 3 dB bell and its measured peak of 0.1413. The density test scrolled to the 128th card and muted only that source. With 12 independent test players, scrolling six positions and dragging the application dial to 30R changed only the selected player. The inline layout kept one complete channel beside the EQ at a window width of 480 pixels.

These short synthetic runs cover command latency, software audio delivery and consistency. They do not establish an application limit, long-session stability, hardware round-trip latency, slow-disk behavior or native Wayland frame rates. The large graph still creates actual PipeWire nodes and links per route. Graph changes, configuration validation and serialization still scale with graph size. Measure the target hardware and workload before setting latency guarantees.

### Desktop audio follow-up

The release daemon was retested with the shared Quick Mixer model, device priorities, native microphone controls and capture reporting enabled. The private server used 48 kHz stereo test audio and a 256-frame quantum. Configuration and command times below are in milliseconds. Convergence ends when status reports the full set of live routes.

| Stereo sources | Configuration p50 / p95 | Following mixer call p50 / p95 | Convergence |
| --- | --- | --- | --- |
| 16 | 0.09 / 0.29 | 0.07 / 0.20 | 78.1 |
| 64 | 0.14 / 0.27 | 0.21 / 0.45 | 93.8 |
| 128 | 0.22 / 0.56 | 0.52 / 0.81 | 88.9 |

The 128-route mix retained the expected peaks at unity and half gain. The steady recording contained 42,528 frames with zero counter discontinuities during 48 edits. The subscriber received 127 VU frames at a requested 120 Hz. A separate notification exposed the updated mixer gain in 1.73 ms. All 32 independent players entered and left both inventories. The editor changed only the last of 128 sources, then reversed the edit in the narrow view.

The same workload at `1072a4b`, including System Sounds support and WirePlumber session settings, produced a 1.28 ms p95 mixer reply and 90.6 ms convergence at 128 sources. The recording again had zero counter discontinuities across 42,528 frames and 48 edits. A separate stereo pass-through check measured zero added samples against the 256-frame budget. These are individual runs on a private server. Hardware round-trip latency still needs a physical loopback measurement.

**Capture mute recovery** — Rebuilding a virtual device could leave two playback streams on the physical speakers even though their metadata named the silent sink. PipeWire reported a port configuration change on an already running adapter. With a session manager present, Tributary now waits for it to configure the virtual endpoints and owns the manually wired ports of its internal DSP and meter nodes. The isolated rebuild check passed four consecutive 50-cycle runs. Each run checked both stream paths at every transition and sampled the speaker ports before and after the cycles. This verifies the settled paths. It does not guarantee silence at every sample during a transition.

**Interface scope** — The device test recorded separate left and right signals on pairs 1–2 and 3–4 of a simulated four-channel sink. The assignments survived removal and recreation. The test cannot establish USB or Thunderbolt reconnect behavior, hardware monitoring, inter-device clock drift or support for any particular Focusrite, RME or Universal Audio model.

**Desktop behavior** — The headless Mutter 51.2 check returned focus and keyboard input to a separate GTK text field after Quick Mixer closed, with Mixer both open and closed. WirePlumber pause-on-unplug changes reached the live mixer from the CLI and from `wpctl`. With the policy enabled through Tributary, removing the test output sent an MPRIS pause request. Ordinary capture handoffs kept the player running. This test cannot guarantee that an arbitrary app will stop playing before the desktop selects a fallback.

## Reproduction

Build the GUI and CLI in debug mode and the daemon in release mode. The density test uses Python with PyGObject, PipeWire utilities and WirePlumber. The optional editor runs require an isolated X11 display, xdotool, ImageMagick and a working Vulkan renderer.

```sh
cargo build --locked --workspace
cargo build --locked --release -p tributaryd
export TRIBUTARY_TEST_DAEMON=target/release/tributaryd
scripts/test-isolated.sh --density
scripts/test-isolated.sh --devices
scripts/test-isolated.sh --capture-rebuild
scripts/test-isolated.sh --eq-rates
scripts/test-isolated.sh --loudness
# Optional Wayland focus check with Mutter and GTK 4
scripts/test-isolated.sh --focus
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET TRIBUTARY_TEST_EDITOR=1 \
  xvfb-run -a -s '-screen 0 1440x1000x24' scripts/test-isolated.sh --density
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET TRIBUTARY_TEST_EDITOR=1 \
  xvfb-run -a -s '-screen 0 1440x1000x24' scripts/test-isolated.sh
```

The harness provides private runtime and configuration directories, disables hardware discovery, excludes installed D-Bus activation services and verifies the daemon's PID. The updated density assertions require a daemon that publishes revisioned status. A playback adapter may initially report placeholder stereo controls without links. The mono check waits for the pinned sink before asserting channel count. To observe a device handoff, the test acquires both recorder ports before the device is disabled and samples the same recorder across the transition.
