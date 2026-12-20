# Linux audio routing and EQ audit

Updated December 13, 2026 · Native GPUI editor, Rust SDK and CLI, D-Bus daemon, and PipeWire graph.

A broadcaster can mix application playback and a mono microphone, expose the mix as a stereo input, and listen on a hardware monitor. That workflow is implemented and has signal-level regression coverage. The dedicated Mixer now controls desktop playback and output EQ alongside the Routing editor.

The table below records the earlier routing and Mixer audit. The [system audio and DSP specification](../plans/system-audio-dsp.md) tracks the subsequent 24-band implementation, routing policies, measurements and remaining release gates.

## Product coverage at the time of this audit

| Workflow | Current outcome | Verification or remaining gap |
| --- | --- | --- |
| Loopback virtual devices | Stereo pass-through, persistent device definitions, custom channel wiring, nested sources and up to 64 output channels | Recorded pass-through and remapped audio. Counted 64 capture and playback ports. Rejected a device cycle. |
| Loopback application capture | Application matching, route gain and mute, and capture-time redirection of default and explicitly selected playback outputs | Recorded the direct output and virtual input independently, including nested devices. An application that locks its playback route can keep direct audio audible. |
| Loopback microphone and monitor mix | A new known-mono hardware source feeds the first stereo pair. Source and monitor each have gain, mute and live meters. | Recorded equal left and right output from a synthetic one-port microphone. Separately recorded its headphone monitor at unity, half gain and mute. |
| eqMac volume mixing | Mixer groups active playback streams by application and adjusts their desktop gain. Routing retains its per-route gain. | Recorded normal playback at unity and half gain and switched between two synthetic outputs. |
| Output EQ | The Mixer saves editable parametric bands for each output. Presets open as editable curves. | Recorded simultaneous bass boost and treble cut, measured a bandwidth edit, toggled band and output bypass, and checked output recall. |

The routing reference covers application sources, automatic channel mapping, capture mute and optional monitoring. The mono microphone default follows Loopback’s dual-mono behavior. [Loopback manual](https://rogueamoeba.com/support/manuals/loopback/?print=true) · [Loopback channel controls](https://rogueamoeba.com/support/knowledgebase/?showArticle=Loopback-VoiceOver)

The EQ reference includes basic tone controls, a ten-band equalizer, parametric filters, application volume and automatic preset switching by output. [eqMac features](https://eqmac.app/)

## Findings and worktree ownership

| Worktree | Finding | Integrated change |
| --- | --- | --- |
| `audio` | The meter publisher woke every 5 ms without listeners. Every 200 ms the engine rebuilt the desired graph, copied configuration and enumerated endpoints even when idle. | Sleep until a subscription deadline or change. Reconcile on configuration, registry and relevant metadata changes, retaining retries for pending operations. Reuse meter buffers and index feedback checks. |
| `state` | The GUI repeatedly fetched peaks and the entire configuration. Polling repainted unchanged state. Invalid edits closed the input dialog. | Subscribe to configuration and meter changes, compare status before repainting, restore subscriptions on service restart and keep invalid drafts focused. |
| `editor` | Gain and mute were buried under route options. Narrow layouts overloaded the wiring columns. Named socket labels collapsed to ellipses during visual testing. | Use an OLED-black canvas, visible per-route controls, named sockets, keyboard-focus indicators and a stacked editor at smaller widths. |
| `mapping` | Clients independently created default channel maps. A one-channel microphone fed a stereo mix only on the left. | Share source defaults through the SDK. Prefer enumerated ports, falling back to advertised channels before ports appear. Apply dual-mono wiring at source creation so saved custom routes retain their maps. |
| `modal` | Removing a wire removed the focused button. Escape stopped working and the Undo action sat behind the dialog. | Keep focus in the wiring dialog and expose its Undo action in the dialog. |

## Measurements and check coverage

- On this host, a two-second sample in a settled private graph with two virtual devices, before opening the GUI, measured **223.5 → 27.0 voluntary daemon thread context switches per second**. This is an idle scheduling measurement. CPU, power and dense-graph performance need separate benchmarks.
- At 48 kHz and a forced 256-sample quantum, the nested pass-through latency comparison measured **0 additional samples** relative to the reference path in the integrated run. Physical input-to-headphone latency still needs a hardware loopback measurement.
- Recorded microphone monitor peaks on both channels were **1.0000, 0.5000 and 0.0000** at unity gain, half gain and mute. The private suite also checks recovery after restarting the daemon and after restarting PipeWire and WirePlumber.
- The native UI smoke test used a private X11 display and synthetic PipeWire devices. It exercised invalid and corrected volume entry, mute, a second client's gain change, daemon reconnection, drag-to-wire, wire removal, keyboard Undo in the dialog, pointer Undo after Escape and the editor at 360 px wide. The GUI renewed its 12 Hz meter subscription after the restart.
- The December 12 workspace passed formatting, Clippy with warnings denied, the locked build and five Rust regression tests. Desktop entry and offline AppStream validation also passed. Run `scripts/test-isolated.sh` against the freshly built debug binaries to repeat the signal-level suite. The private test session keeps WirePlumber state and caches in its temporary directory.

The editor uses switches for enable states and icon buttons for route actions. Stereo jacks display **L** and **R** in both views, including when opening older devices. The labels follow the port order reported by PipeWire. Custom names stay editable. A filled jack marks a connection, and hovering a cable highlights the wire a drag will move. Interactive checks covered connect, move, disconnect, Undo, and cancelled or duplicate drops on a private PipeWire graph. [OLED routing](../screenshots/oled-routing.png) · [Channel wiring](../screenshots/oled-wiring.png) · [Compact editor](../screenshots/oled-compact.png)

## Meter latency and capture verification

The same five-second modulated source and 359.979 Hz Hyprland display were used for each presentation test. Frame times come from compositor presentation feedback for the visible source meter.

| Measurement | Original editor | Updated, 256 frames at 48 kHz | Updated, 1,024 frames at 48 kHz |
| --- | ---: | ---: | ---: |
| Presented meter frames/s | 12.2 | 360.0 | 334.8 |
| 95th-percentile frame interval | 86.12 ms | 2.78 ms | 5.56 ms |

Both updated runs recorded zero meter paints during two seconds of settled silence. At 256 frames the editor received 600 VU publications in five seconds. At 1,024 frames the audio block spans 21.33 ms, so the editor interpolates between measurements on the display clock. [Running editor](../screenshots/active-channel-meters.png) · [Animation sampled at 24 FPS](../screenshots/meter-motion.gif)

Over two seconds on a 256-frame graph, a persistent SDK fast-meter reader measured 376 distinct audio blocks. Its local D-Bus round trip measured 0.36 ms at p95 alone and 0.37 ms with concurrent spectrum requests. Each 1,024-sample FFT request took about 21 ms at the median. These measurements exclude physical input and output latency.

Application capture tests recorded a peak of 0.2500 in the virtual input and 0.0000 on the direct speaker route while capture mute was active. The earlier consumer-activated policy restored the selected output to 0.2500 after the last consumer disconnected. The current switch keeps direct playback muted for the lifetime of the wired source, including when all monitors and recorders are off. The suite covers explicit output targets, nested devices, monitor-only capture and simultaneous recorders. Locked playback can remain audible and surfaces a route warning. The running editor also passed gain-reset checks for Pass-Thru, hardware sources and monitors.

### Direct playback and S/PDIF monitoring

With S/PDIF as both the system output and the monitor, the editor was exercised through all four combinations of **Mute direct playback** and the monitor switch. The test used a 0.18 left / 0.09 right peak signal. With direct playback muted and the monitor off, S/PDIF measured silence while the virtual output delivered 0.18 / 0.09. Enabling the monitor delivered that same signal to S/PDIF. With both paths audible, their aligned copies summed to 0.36 / 0.18 in this fixture. Disabling the monitor returned the physical output to a single copy. No application was recording the virtual device during these checks. [Running editor with local playback muted](../screenshots/direct-playback-muted.png)

Removing Tributary’s temporary mute sink while WirePlumber was still moving the stream sent the media player a pause command. The daemon now waits for target restoration and link removal. A test media player stayed in playback through repeated toggles and received a pause when its simulated hardware output was unplugged. With two browser streams on the same S/PDIF output, continuous PCM captured across the switch had audio in each 50 ms measurement window.

## December 13 follow-up

| Area | Change | Acceptance check |
| --- | --- | --- |
| Global Shortcuts | The installed daemon registers its app identity with the desktop portal. The editor registers combinations directly on native Hyprland and uses the chooser on desktops that provide one. | Reproduced the missing app ID error. Verified registration and activation on an isolated Hyprland session. [Global Shortcuts](../screenshots/global-shortcuts.png) |
| Channel meters and patching | Sources, virtual outputs and monitors show separate horizontal VU meters for every channel. A shared row layout aligns meter, label and jack across the editor and Channel Mapping. | Sent different signals to L and R, swapped them, summed opposite polarities, then tested gain and mute. The two straight stereo cables landed at the same pixel height across all three columns. Desktop and compact drag wiring passed. [Loopback source and output layout](https://rogueamoeba.com/support/manuals/loopback/images/channelmapping-01.png) · [Loopback monitor layout](https://rogueamoeba.com/support/manuals/loopback/images/monitors-01.png) |
| Audio terminology and SDK | Input and Output come from each port’s signal direction. The editor and CLI share endpoint lookup, channel names, route defaults and shortcut actions. The SDK exposes peak and VU streams. | Unit tests exercise valid and invalid port pairs, offline and reordered channels, and VU calibration. A compiled example routes a separate stereo cue mix. |
| Desktop colors | Omarchy, the native Hyprland accent and the Settings portal supply editor colors. | Switched between light and dark palettes in a running editor. Verified the host accent and read-only Omarchy theme access in a GNOME 51 Flatpak sandbox. [Desktop theme example](../screenshots/system-theme.png) |

The integrated workspace passed formatting, Clippy with warnings denied, 15 unit tests, one SDK documentation test and the isolated PipeWire suite. In this run, nested pass-through added 256 samples at 48 kHz, exactly one 256-sample quantum (5.33 ms). The earlier run measured zero additional samples. Physical round-trip latency remains unmeasured.

### Editor control refinements

- The virtual device row uses a single hover background across its name and switch. Clicking the switch on an unselected device changes its enable state and keeps the current mix open.
- Source and monitor volume sliders update audio during a drag. Native interaction checks covered a held slider against the measured signal, release, Escape, edits from another client, mute-on-capture, and keyboard adjustments from 0% through 400%.
- In the 1240-pixel test window, each stereo source meter grew from 86 to 246 pixels. The first output label starts 20 pixels from its input jack, and the three stereo jack banks align vertically. The capture switch shares the header switch’s inset. The editor was also checked at 420 and 360 pixels wide. [Desktop controls](../screenshots/oled-routing.png) · [Compact controls](../screenshots/oled-compact.png)

The header now contains Channel Mapping, Remove and Enable. Volume and mute occupy the full control row. Native screenshots measured an 8–9 pixel gap between stereo labels and meters with matching vertical centers. Source removal, Undo and compact Channel Mapping were verified.

In the integrated shortcut test, an existing desktop binding occupied the first suggested combination. A custom device shortcut was recorded in the pane, and one click assigned the remaining four actions around both existing bindings. All five registrations survived a Hyprland 0.57 reload. A virtual keyboard targeted at the isolated compositor toggled the device while the editor ran on a separate display. A D-Bus portal fixture verified chooser results, canceled changes and activation after daemon restart. Legacy Hyprland registration was exercised against an IPC fixture. [Shortcut pane](../screenshots/global-shortcuts.png)

## Follow-up work identified before the Mixer implementation

| Priority | Owner and deliverable | Acceptance check and dependency |
| --- | --- | --- |
| 1 | DSP and SDK — versioned per-output three-band EQ, headroom and bypass | Measure bass, mid and treble response using test tones at 44.1 and 48 kHz. Check bypass against the original signal and update coefficients without audio-thread allocation. Agree on the preset schema with the editor owner first. |
| 1 | Device policy — follow the chosen output and restore per-device presets | Switch between two sinks and unplug the active sink during playback. Verify fallback, route restoration and absence of feedback. This can start in parallel with the filter implementation. |
| 2 | Editor — EQ and preset controls over the public SDK | Build against preset fixtures, then verify that editing a band changes the recorded output and that bypass survives a daemon restart. A global app mixer also needs the output-policy work above. |
| 2 | Platform and performance QA — physical hot-plug, portals, UI stalls and dense graphs | Exercise USB and Bluetooth on GNOME and Plasma, check Flatpak permissions, and measure p95 UI edit latency on slow storage and 64-channel redraw cost with audio flowing. Configuration writes currently wait for D-Bus and disk persistence on the UI thread. |

Physical hardware, full GNOME and Plasma desktop sessions, and screen-reader semantics still need release testing.
