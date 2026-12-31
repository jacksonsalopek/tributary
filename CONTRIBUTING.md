# Contributing to Tributary

## Reporting a problem

[Search existing issues](https://github.com/jacksonsalopek/tributary/issues) or [open a bug report](https://github.com/jacksonsalopek/tributary/issues/new?title=Bug%20report%20%E2%80%94%20). Include your Linux distribution, desktop, Wayland or X11 session, Tributary commit and installation method. Describe the steps you took, what you expected and what happened.

For audio issues, describe the path from the app or microphone to the output or recorder. Include relevant details from **Settings → Diagnostics**. Remove private device names, app titles and paths before posting logs or screenshots.

For a [feature request](https://github.com/jacksonsalopek/tributary/issues/new?title=Feature%20request%20%E2%80%94%20), describe the listening or recording setup you want to use and where you get stuck.

## Making changes

Follow the [build instructions](docs/installation.md) and the [repository guide](AGENTS.md). For visible changes, compare the same session before and after using the [visual review checklist](docs/plans/ui-consistency.md#review-checklist). Include the results and any checks you could not run in your pull request.

The [desktop audio roadmap](docs/plans/desktop-audio-ux.md) starts with shared UI components and visual regression checks, followed by Quick Mixer, device switching, microphones, Bluetooth, scenes and professional audio.

For project status, acceptance gates and integration evidence, see the [system audio and DSP specification](docs/plans/system-audio-dsp.md).

## Verification

Run these commands from the repository root. The [isolated test guide](scripts/AGENTS.md) explains the dependencies and coverage of each suite.

```sh
cargo fmt --all --check
zig fmt --check crates/native/*.zig crates/daemon/src/*.zig crates/monitor/src/*.zig scripts/*.zig
scripts/check-eq-dsp.sh
cargo test --locked --workspace
cargo build --locked --workspace
scripts/test-isolated.sh
cargo build --locked --release -p tributaryd
TRIBUTARY_TEST_DAEMON=target/release/tributaryd scripts/test-isolated.sh --density
scripts/test-isolated.sh --devices
scripts/test-isolated.sh --capture-rebuild
scripts/test-isolated.sh --eq-rates
scripts/test-isolated.sh --loudness
scripts/test-isolated.sh --stream-eq-audit
```

With NumPy installed, run `TRIBUTARY_TEST_DAEMON=target/release/tributaryd scripts/test-isolated.sh --eq-compare target/eq-comparison` after the builds above. Use a new directory for each run. Open its `index.html` to listen to the same test burst through each mode and [compare the recorded waveforms](docs/audits/output-eq.md#comparing-waveforms), frequency response and pre-ringing.

With Mutter, GTK 4 and PyGObject installed, run `scripts/test-isolated.sh --focus` to verify that dismissing Quick Mixer returns keyboard input to the previous application. This test starts a private Wayland compositor with a virtual display.

The private test session uses its own D-Bus, PipeWire, and WirePlumber instances. The rate run measures settled response and edit latency at a 256-frame quantum. The optional native editor run and measured results are in the [delivery record](docs/plans/system-audio-dsp.md#delivery-record). It records per-app gain, per-output EQ, output switching, and hot-unplug fallback. It also checks stereo pass-through, dual-mono microphone capture through a stereo monitor, monitor gain and mute, wire mapping, route gain and mute, application matching, live peak and per-channel VU values, swapped stereo channels, signals that cancel at a monitor, 64-channel endpoints, feedback rejection, latency against a one-quantum budget, capture mute and restoration, and recovery after restarting the daemon and audio services.

## Release work

The Flathub submission, domain verification, and GNOME, Plasma, and X11 desktop smoke tests are release tasks. Another Linux audio application already uses the Tributary name, so name and trademark clearance are pending.
