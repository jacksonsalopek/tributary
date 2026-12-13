# Tributary: Linux Loopback-Style Audio Router — Plan

Nov 23, 2026 · @Jackson Salopek

## Summary

Tributary is a PipeWire-native virtual audio device manager for Linux, modeled on Rogue Amoeba's Loopback and published under fluid.audio. Each virtual device is built from sources (apps, hardware inputs, pass-thru), mapped onto output channels, and optionally monitored on hardware outputs. A headless daemon owns the audio graph. The SDK on top of it is developed in tandem with Tributary and with eqMac-style (system EQ) and djay-style (DJ) apps, so each app's real needs shape the SDK as they are built.

**Name and identifiers.** A tributary is a stream that feeds a larger one, the way each source feeds a virtual device. Identifiers sit under the fluid.audio domain: Flathub app ID `audio.fluid.Tributary`, daemon `tributaryd`, CLI `tributaryctl`. Flathub verifies an app ID's domain, so a verification token must be published on fluid.audio. Check crates.io, Flathub, GitHub and trademark registries for Tributary before committing.

**MVP definition.** A user can install Tributary from Flathub on GNOME, KDE Plasma or a wlroots compositor; create a stereo-to-64-channel virtual device from apps and hardware inputs; wire channels; add monitors; and have the setup survive reboots and app restarts without the GUI running.

## Positioning

Tributary competes on aggressive simplicity, the way Loopback and eqMac do: one focused job, one window, sensible defaults, almost no settings. The tools below overlap in function but are aimed at more technical users.

| Tool | Stack | Focus | Overlap with Tributary |
| --- | --- | --- | --- |
| [Sonusmix](https://codeberg.org/sonusmix/sonusmix) | Rust, GTK 4 | Persistent app-to-virtual-device routing; self-hosted Flatpak, Flathub planned | High in function; exposes more of PipeWire than most end users want |
| [Pipeweaver](https://github.com/pipeweaver/pipeweaver) | Rust, web UI | Streaming and broadcasting mixer | Medium |
| Pulsemeeter | Python | Voicemeeter-style mixer | Medium |
| [Helvum](https://gitlab.freedesktop.org/pipewire/helvum) | Rust, GTK 4 | Full-graph patchbay, no saved wire sets | Low: different audience |
| qpwgraph | C++, Qt | Full-graph patchbay with saved wire sets | Low |
| [coppwr](https://github.com/dimtpap/coppwr) | Rust, egui | Low-level PipeWire inspection | Low |
| EasyEffects | C++, GTK 4 | System-wide effects | Overlaps the eqMac-style app, not Tributary |

Sonusmix is the closest functional match, but its model is too complex for most end users. Tributary's bar is that someone who has never heard of PipeWire can route an app's audio into a call without reading documentation.

## Architecture

A headless daemon owns every virtual device; the GUI, CLI, tray and later apps are all clients of one D-Bus API.

&#91;embedded content: Manifold architecture · clients, D-Bus API, daemon, PipeWire\]

Because the GTK app has no private path into the engine, the SDK is exercised from day one, and a Qt or TUI client can be added later without engine changes.

## Core engine (daemon)

The daemon owns every virtual device and keeps it working whether or not a client is open.

- Create, rename, enable, disable and delete virtual devices with 2 to 64 channels, added in pairs, each with a user-defined channel map.
- Every new device is a stereo pass-thru device: a duplex node that appears as both an output and an input in other apps' device pickers.
- Device inputs can be any mix of application streams, hardware inputs, pass-thru and other Tributary devices.
- Application sources are matched by rule (`application.name`, binary name, Flatpak app ID), never by PipeWire node ID, so they reattach when an app restarts.
- Per-source on/off, gain and mute. “Mute direct playback” defaults on for application sources and silences normal playback while the source is wired to an enabled virtual device. A monitor lets the user hear the mix.
- Channel routing matrix between sources, output channels and monitors. New sources and monitors auto-map one-to-one.
- Monitors send a device's channels to a hardware output, each with on/off, gain and mute.
- Feedback-loop detection: refuse or warn on any route that feeds a device back into itself.
- Persistence across reboots, PipeWire and WirePlumber restarts, and hardware hot-plug. A missing hardware source or monitor is kept and reattaches when the device returns.
- Starts at login through the Background portal and keeps running when every client closes.
- Single source of truth: a versioned, declarative config file that the GUI, CLI and SDK all read and write through the daemon.

**Open decision:** whether devices exist only while the daemon runs, or are also written as PipeWire/WirePlumber config drop-ins that outlive it. Drop-ins are more robust but need write access to `~/.config/pipewire` from inside Flatpak.

## Audio quality and real-time

Audio must never glitch because of Tributary, including while the user edits a device.

- No allocation, locking or I/O inside process callbacks. Control changes reach the audio thread through lock-free queues.
- Real-time scheduling through the Realtime portal, falling back to rtkit.
- Devices follow the graph's quantum and sample rate. Tributary does not force either.
- Latency budget: a pass-thru device adds no more than one quantum. Measure this in CI with a loopback test.
- Hot reconfiguration (adding a source, rewiring, adding a monitor) causes no dropout on other paths of the same device.
- Gain changes are smoothed to avoid zipper noise and clicks.

## GUI

The GUI copies Loopback's model: one window, a device list, and a three-column editor per device. It shows only Tributary's devices, never the whole PipeWire graph.

**Structure**

- `AdwNavigationSplitView`: device list in the sidebar, device editor as content. No other top-level views.
- Device list rows: name, on/off switch, and an activity dot while audio flows. (+) and (-) buttons at the bottom of the sidebar.
- Rename by clicking the pencil in the editor header.
- Editor columns: **Sources → Output Channels → Monitors**, with wires drawn between socket columns. Each column header has a (+) button.
- A small preferences dialog: start at login, show tray icon, default channel count. Nothing else.

**Sources column**

- (+) opens a picker with three sections: Applications, Audio Devices, Pass-Thru.
- Applications include apps that aren't running, taken from installed .desktop entries. Their rows appear dimmed as "waiting" and attach when the app starts.
- Row controls: on/off toggle, small peak meter, and an expandable options area with volume, mute and (apps only) “Mute direct playback”.

**Output Channels column**

- Starts with one stereo pair. (+) adds a pair, up to 64 channels.
- Selecting a pair and pressing Delete removes it and its wires.

**Monitors column**

- (+) lists hardware outputs only.
- Row controls: on/off, peak meter, volume, mute.
- A warning row appears if a monitor would create a feedback loop.

**Wiring**

- Wide layouts: drag from socket to socket. Selecting a wire and pressing Delete removes it.
- Narrow layouts (tiling WMs, small windows) and keyboard users: columns stack vertically and wiring becomes a per-channel dropdown ("Output 3 ← Firefox L"). Both views edit the same model, so nothing is mouse-only.

**Improvements over Loopback**

- Undo: an `AdwToast` with Undo after deleting a device, source, monitor or wire. Loopback's device deletion cannot be undone.
- Peak meters on source and monitor rows, fed by the daemon's metering stream.

**Accessibility and polish**

- Full keyboard operation, screen-reader labels on every socket and wire, and respect for the reduced-motion setting.
- Adaptive layout down to 360 px wide.

## Desktop environment and WM coverage

The daemon/client split is what makes every desktop workable: the GTK app looks native on GNOME and acceptable elsewhere, and users who don't want it never need to open it.

- Wayland first, X11 functional. GTK 4 still supports X11, but treat it as legacy.
- Tray item via StatusNotifierItem (for example the `ksni` crate), with per-device on/off. GTK 4 has no tray API. GNOME needs the AppIndicator extension; without it, the app falls back to a background-running notification.
- Global shortcuts through the GlobalShortcuts portal where the desktop supports it (toggle a device, mute a source).
- `tributaryctl` CLI covering every GUI action, plus the declarative config file, for tiling-WM users.
- No fixed-size dialogs. Every window works at tiling-WM sizes.
- MVP test matrix: GNOME, KDE Plasma, one wlroots compositor (Sway or similar), one X11 WM (i3 or similar).

## SDK

The SDK is developed in tandem with Tributary, the EQ app and the DJ app. Every app is built only on the public SDK, so a feature an app needs lands in the SDK first and is proven by that app as it ships.

- No private paths: Tributary, the EQ app and the DJ app use only the public D-Bus API and Rust crate.
- D-Bus API for device, source, wire and monitor management, plus change signals, with versioned interface names.
- Rust client crate wrapping the D-Bus API.
- Metering stream (peak per channel) that clients subscribe to at a chosen rate. Ships with Tributary's MVP.
- Features land with the app that needs them: the effect host (LV2/CLAP inserts, filter-chain) with the EQ app; cue/master outputs, transport and MIDI controller input with the DJ app.
- Semver policy. An interface is marked stable when the first app ships on it.
- One integration suite: every SDK change runs each app's tests.

**Open decision:** whether the shared daemon and D-Bus name carry the Tributary name or a neutral fluid.audio name (for example `audio.fluid.Engine1`), since the EQ and DJ apps depend on the same service.

## Technology stack

| Layer | Choice | Notes |
| --- | --- | --- |
| UI toolkit | GTK 4.24 + libadwaita 1.9 or later, via gtk4-rs / libadwaita-rs | [GTK 4.24](https://www.phoronix.com/news/GTK-4.24-Released) shipped with GNOME 51 in September 2026. Track the newest GNOME runtime on Flathub. |
| Language | Rust (2024 edition) | Daemon, CLI, GUI and SDK crate in one Cargo workspace. |
| Audio | PipeWire via the `pipewire` crate ([0.10](https://docs.rs/crate/pipewire/latest/source/src/lib.rs)) | PipeWire objects are not `Send`/`Sync`: run PipeWire on a dedicated thread and talk to it over `pipewire::channel`. Keep the binding behind an internal trait so the pure-Rust [`pipewire-native`](https://docs.rs/crate/pipewire-native/0.1.0) (0.1, early) can replace it later. |
| Session policy | WirePlumber | Tributary sets link targets and metadata. It does not replace the session manager. |
| JACK | Through pipewire-jack | JACK apps appear as ordinary graph nodes and can be sources. |
| IPC | D-Bus via `zbus` | Shared by GUI, CLI and SDK. |
| Tray | StatusNotifierItem via `ksni` |  |

## Distribution

Flathub is the primary channel. Build inside Flatpak from the first week, because PipeWire routing has behaved differently in the sandbox for other apps: one developer setting `PW_KEY_TARGET_OBJECT` metadata found it [worked in AppImage and AUR builds but failed in Flatpak](https://discourse.flathub.org/t/virtual-surround-manager-please-help-with-setting-pipewire-metadata/12336).

- GNOME runtime plus the Rust SDK extension. Cargo sources vendored with flatpak-cargo-generator, with no network access at build time.
- AppStream metainfo with screenshots, release notes and OARS rating. Desktop file and icon.
- Minimal finish-args: the PipeWire socket, the Background portal, the Realtime portal, the tray D-Bus name, and (if drop-ins are chosen) `xdg-config/pipewire`. Justify each one in the README.
- Expect an "unsafe" badge: GNOME Software treats PipeWire socket access as [unsandboxed device access](https://gitlab.gnome.org/GNOME/gnome-software/-/merge_requests/1797), since a PipeWire client can reach every device PipeWire can.
- A native path too: `cargo install`, a systemd user unit, and community packages (AUR, Fedora COPR), since routing daemons are often wanted outside the sandbox.

## Out of scope for MVP

Everything here is deferred from Tributary's MVP, not rejected. SDK items tied to the EQ or DJ app are built with that app, in parallel. Each item can return after MVP without changing the daemon's public API.

| Area | Deferred item | Why it waits |
| --- | --- | --- |
| Audio backends | Standalone `jackd` backend | JACK apps already work through pipewire-jack; a second backend doubles the engine work. |
| Audio backends | PulseAudio-only systems | Most major desktop distros now default to PipeWire. |
| Media types | Video and MIDI routing | Not part of Loopback's model; MIDI returns with the djay-style app. |
| Networking | Network audio (AES67, ROC, RTP) | Separate transport and clocking problem. |
| GUI | Full-graph patchbay view, nodes from other apps | Helvum, qpwgraph and coppwr cover it; it would dilute the simple model. |
| GUI | Per-wire gain, effects inserts, DSP | Belongs to the SDK's effect host and the eqMac-style app. |
| GUI | Sample-rate and quantum controls | Devices follow the graph. |
| GUI | Theming beyond libadwaita light/dark/accent | libadwaita does not support it. |
| GUI | Presets or scenes (switching whole device sets) | Useful, but needs the config format to settle first. |
| Desktop | Qt/Kirigami or TUI client | The D-Bus API makes these possible later. |
| SDK | Effect host (LV2/CLAP inserts, filter-chain) | Built with the EQ app; Tributary does not need it. |
| SDK | C ABI and non-Rust bindings | Stabilize the Rust and D-Bus surface first. |
| SDK | Cue/master outputs, transport, MIDI controller input | Built with the DJ app; Tributary does not need them. |
| SDK | Analysis streams beyond peak (RMS, FFT) | Peak meters cover the MVP GUI. |

## Risks and open questions

| Risk or question | Impact | Mitigation or next step |
| --- | --- | --- |
| Flatpak sandbox blocks link targeting or metadata writes | Core routing fails on Flathub | Prototype in Flatpak first; confirm required PipeWire permissions early. |
| Feature requests erode the simple model | Tributary drifts toward patchbay-level complexity | A new feature must fit the one-window, three-column model or go on the out-of-scope list. |
| Rust PipeWire bindings change between releases | Churn in the engine | Pin versions; isolate behind an internal trait. |
| WirePlumber policy fights Tributary's links | Routes reset on restart or hot-plug | Use WirePlumber metadata and target properties rather than raw links where possible; test restarts in CI. |
| "Unsafe" badge on Flathub deters users | Lower adoption | Document each permission and why. |
| Daemon-only vs. config drop-in persistence | Robustness vs. sandbox permissions | Decide before engine work begins. |
| Name availability | Rebrand cost later | Check registries and trademarks now. |
