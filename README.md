<p align="center">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" srcset="assets/icons/brand.png">
    <img src="docs/screenshots/tributary-spin.gif" width="200" height="150" alt="">
  </picture>
</p>
<h1 align="center">Tributary</h1>
<p align="center"><strong>Mix your apps. Route your audio.</strong></p>
<p align="center">
  <a href="#installation">Install</a> ·
  <a href="docs/guide.md">User guide</a> ·
  <a href="docs/equalizer.md">Output EQ</a> ·
  <a href="#contributing">Contribute</a>
</p>

![Tributary Mixer with a six-band headphone EQ, a live spectrum and four app faders](docs/screenshots/mixer-overview.png)

Tributary is a native Linux audio mixer for PipeWire, built with Rust, Zig and GPUI. Turn down a game without lowering voice chat, tune your headphones and send a mix of apps and microphones to a call or recorder.

**Your mix keeps running when you close the windows.** The background audio service remembers your routes, app destinations and a separate [parametric EQ](docs/equalizer.md) for each output.

## Build a mix for a call

In **Routing**, create a virtual device called **Broadcast Mix**. Add your microphone and browser as sources, then choose **Broadcast Mix** as the microphone in your call. Leave the call app out of the mix so callers don’t hear themselves.

![Routing with Desk Mic and Waterfox wired into Broadcast Mix and monitored through headphones](docs/screenshots/routing-overview.png)

**Add Monitor** lets you hear the mix through your headphones. In this example, **Mute direct playback** keeps the browser in the mix and silences its separate path to the headphones. If you turn off the monitor, the call still gets the browser audio.

[Connecting channels](docs/guide.md#wiring-channels) · [Monitoring and levels](docs/guide.md#monitoring-and-levels)

## Quick Mixer

Click the lightning bolt in **Mixer** or open **Quick Mixer** from the tray. Switch devices, mute an app or check your microphone before joining a call. In the input menu, choose **Test microphone** to see the input peak. Click **Record 3 seconds** to hear a preview. Closing the picker discards the clip.

<p align="center">
  <a href="docs/screenshots/quick-mixer.png"><img src="docs/screenshots/quick-mixer.png" width="49%" alt="Quick Mixer with headphone volume, microphone gain and four app levels"></a>
  <a href="docs/screenshots/microphone-test.png"><img src="docs/screenshots/microphone-test.png" width="49%" alt="Desk Mic test showing the input peak and a button to record three seconds"></a>
</p>

## Installation

This development build runs on Linux with PipeWire and WirePlumber. [Clone the repository](docs/installation.md#clone-the-repository) and run the install command from its root.

<details>
<summary>Build and desktop requirements</summary>

- Rust 1.92 or newer, Zig 0.17.1, GNU Make, a C compiler, Clang and pkg-config.
- Development libraries for GLib/GIO, Fontconfig, libxkbcommon with X11 support and PipeWire.
- Wayland or X11, Vulkan and WirePlumber 0.5 with smart filter support for output EQ.
- Optional libebur128 1.2.6 or newer for loudness measurements.

</details>

| Action | Command |
| --- | --- |
| Build and install for your account | `make install-user` |
| Open Mixer | `~/.local/bin/tributary --mixer` |
| Open Routing | `~/.local/bin/tributary --routing` |
| Open Quick Mixer | `~/.local/bin/tributary --quick-mixer` |

The **Tributary** launcher opens Routing. Its desktop actions let you open either window or Quick Mixer. The audio service starts on demand.

[Updates and removal](docs/installation.md#updating) · [Flatpak build](docs/installation.md#flatpak) · [CLI and Rust SDK](docs/reference.md)

## Keyboard and mouse

In Mixer, click an app icon to mute it. Right-click its fader or press <kbd>Shift</kbd> + <kbd>F10</kbd> with the fader focused to change balance, choose an output or adjust individual streams. Tributary remembers an app’s output. A stream override ends with that stream.

Double-click the EQ graph to add a band. Drag it to change frequency and gain, scroll to adjust its width and press <kbd>L</kbd> to listen to that band. In Routing, press <kbd>Ctrl</kbd> + <kbd>B</kbd> to toggle the sidebar.

[Global shortcuts](docs/guide.md#global-shortcuts) · [EQ controls](docs/equalizer.md#editing-bands) · [Appearance](docs/guide.md#appearance)

## Contributing

[Report a bug](https://github.com/jacksonsalopek/tributary/issues/new?title=Bug%20report%20%E2%80%94%20) · [Request a feature](https://github.com/jacksonsalopek/tributary/issues/new?title=Feature%20request%20%E2%80%94%20) · [Contribution guide](CONTRIBUTING.md)

### Verification

Run the [workspace checks](CONTRIBUTING.md#verification) from the repository root. The [isolated test suite](scripts/AGENTS.md) uses a private audio session and synthetic devices.

## Credits and license

- [@sethcottle](https://github.com/sethcottle) created the Tributary app icon, signal mark and animated audio interface.
- [Zed Industries](https://github.com/zed-industries/zed) built GPUI. Tributary adapts its [text input example](crates/gui/src/input.rs) under the [Apache License 2.0](crates/gui/LICENSE-APACHE).

Tributary has no project-wide license yet.
