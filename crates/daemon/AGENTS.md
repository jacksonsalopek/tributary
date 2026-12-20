# Tributary audio service

Follow the [synchronization contract](../../docs/audits/performance-and-state.md#synchronization-contract) when changing how the engine, service and clients exchange state.

## Protect the audio path

- Keep real-time process callbacks bounded. Prepare buffers and coefficients outside the callback. Avoid allocation, blocking locks, logging, file or bus I/O and graph traversal there. Keep callback data alive until the streams disconnect.
- Keep graph work on the [PipeWire control loop](src/engine.rs). Reuse registry indexes across routes. A gain, mute or balance change on a stable graph should avoid rebuilding links.
- Keep the [mixer queue](src/engine/mixer.rs) bounded and ordered. Release its lock before executing commands. Coalesce refreshes and keep slow subscribers and disk writes off the control path.

## Preserve state through changes

- Publish mixer state, endpoints, live routes and reconciliation revision together through [AudioStatus](src/audio_status.rs). Report pending or failed links accurately. Keep meter traffic separate.
- Preserve manual stream targets and restore only changes Tributary still owns. Test unplug, reconnect and service restart when changing routing.
- For [hardware controls](src/engine/mixer/device.rs), handle Route serial changes with asynchronous readback. Retain confirmed controls during refresh, retire missing routes after completion and revoke writes immediately on permission loss.
- Keep configuration writes serialized, revision-checked and [atomic](src/storage.rs). Preserve damaged files for recovery and leave unsupported versions untouched.

## Verify

Run `cargo test --locked -p tributaryd` for daemon code. Use the [isolated suites](../../scripts/AGENTS.md) for the affected paths. For performance changes compare equivalent release workloads and distinguish command acknowledgement, observed state and measured audio response. Check for missed audio deadlines as well as latency.
