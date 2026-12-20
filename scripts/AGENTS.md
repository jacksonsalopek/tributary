# Tributary test scripts

## Protect the desktop

- Use [test-isolated.sh](test-isolated.sh) for integration tests. Direct calls to `check-audio.py` can affect the live session. Keep work on real devices separate from automated runs and restore any settings changed during an intentional live test.
- Preserve the private [D-Bus configuration](private-session.conf), temporary XDG directories, private PipeWire and WirePlumber instances, disabled hardware discovery and daemon PID check. Let the harness set `--isolated` and `TRIBUTARY_PRIVATE_*` flags. Never bypass these guards to make a failing test run.
- Use synthetic sources and disposable configuration. Capture logs on failure, stop and wait for owned children and clean up only resources created by the run. Preserve cleanup on interruption.

## Choose a run

From the repository root build fresh debug binaries with `cargo build --locked --workspace`. Run `scripts/test-isolated.sh` with one of the following options.

| Option | Coverage |
| --- | --- |
| No option | DSP, playback, routing, service restarts and configuration recovery |
| `--devices` | Default selection, pinned playback, microphone controls, capture clients, independent alert routing and multichannel mixes across reconnects |
| `--capture-rebuild` | Repeated capture mute and restoration with two active streams and a nested mix |
| `--density` | Large graphs, command latency and convergence |
| `--eq-rates` | EQ response and edit timing across sample rates |
| `--eq-quality` | Native-rate impulse, phase, distortion and channel isolation checks for both EQ designs (requires NumPy) |
| `--loudness` | Loudness, true peaks and recovery after a capture dropout |
| `--focus` | Quick Mixer keyboard focus and dismissal in a private Wayland session with Mutter, GTK 4 and PyGObject |
| `--visuals NEW [REFERENCE]` | [Isolated window captures and pixel comparisons](../docs/plans/ui-consistency.md#comparing-layouts) |
| `--stream-eq-audit` | Per-stream EQ topology |

Use the [reproduction commands](../docs/audits/performance-and-state.md#reproduction) for release daemon benchmarks and editor tests on a private X11 display. Keep automated input inside the test display. For Wayland, verify the test compositor owns the virtual keyboard service before sending keys.

## Make failures reproducible

Wait for observable state with a deadline. Report the last observed state on timeout. Check actual links or captured samples for audio claims. Record the build profile, graph size, sample rate and quantum when reporting timings. Run `sh -n scripts/test-isolated.sh` after shell edits and exercise the affected suite.
