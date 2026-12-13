# Tributary

Tributary creates persistent virtual microphones and playback devices on Linux. Send an app's audio to **Tributary Audio**, then select **Tributary Audio** as the microphone in a call or recorder. Add an application as a source to capture it without changing that application's output picker. Add headphones or speakers as a **Monitor** to hear the virtual device’s output.

**Mute direct playback** silences an app’s normal output while its enabled source is wired to an enabled virtual device. The virtual device still receives the app’s audio. Enable a monitor to hear the mix. With all monitors off, the app stays silent locally even when no recorder is open. Switch off **Mute direct playback**, disable the source or remove its last wire to restore normal playback. If several sources request this for the same app, playback returns when the last one releases it. Tributary reports when a locked stream or manually wired connection keeps direct playback audible. When the system output and monitor are the same device, leave direct playback muted to hear a single copy of the mix.

Drag from an **Output** port to an **Input** port to connect channels. Click an existing cable to highlight it and both of its ports. Click a replacement port to move that end, or choose **Disconnect** to remove the cable. Delete and Backspace also disconnect the selected cable. Escape clears the selection, and **Undo** restores the previous wiring after a move or disconnect. You can still drag the line near either end to rewire it or drop it on **Drop to disconnect**. The cable icon in a source or monitor header opens **Channel Mapping** at any window width. The adjacent trash icon removes the entire source or monitor. [Selected cable](docs/screenshots/selected-cable.png) · [Cable moved from L to R](docs/screenshots/cable-moved.png)

Use the button in the lower-left corner or press **Ctrl+B** to hide or show the sidebar. Drag the sidebar’s right edge to resize it. With the edge focused, use the arrow keys for smaller adjustments. The editor remembers your layout the next time you open it. [Collapsed sidebar](docs/screenshots/sidebar-collapsed.png)

Application sources show their installed desktop icons when available. In a monitor header, an accented speaker means the output is connected, even during silence. An amber broken plug signals an unavailable output or a pending connection. Hover over the icon or name for details. [Disconnected monitor](docs/screenshots/monitor-disconnected.png)

Drag a source or monitor’s volume slider to adjust its level during playback. The tick marks 100% gain. Double-click anywhere on the slider to restore it to 100%. With the slider focused, arrow keys adjust by one percentage point and Shift-arrow adjusts by ten. Home and End select 0% and 400%. Escape cancels a drag. Muting the route turns its slider gray. Disabling the source or monitor dims its card and cables. You can still set gain and edit channel mappings before bringing it back. [Muted monitor and disabled source](docs/screenshots/route-states.png) · [Volume slider tooltip](docs/screenshots/volume-tooltip.png)

The GPUI editor, CLI, and Rust SDK use the `audio.fluid.Tributary1` session D-Bus interface. `tributaryd` owns the live PipeWire nodes and links. It restores them from `$XDG_CONFIG_HOME/tributary/config.json` (usually `~/.config/tributary/config.json`). PipeWire and WirePlumber own the graph clock and scheduling. Active paths use passive internal links where possible, and gain filters transfer controls through lock-free atomics and ramp gain on the audio thread.

## Native build

You need Rust 1.92 or later, a C compiler and Clang, pkg-config, GLib and GIO, Fontconfig, libxkbcommon with X11 support, PipeWire, and WirePlumber. The editor uses Vulkan and runs on Wayland or X11.

```sh
cargo build --locked
target/debug/tributaryd &
target/debug/tributary
```

On a regular install, `make` builds the release binaries and `make install` installs the binaries, launcher, desktop files, and native user service under `/usr/local`. Set `PREFIX` and `SYSTEMD_USER_DIR` if your distribution uses other paths. D-Bus starts the installed service on demand. For login-time startup on a compositor that doesn't run XDG autostart entries, enable the installed systemd user unit with `systemctl --user enable --now tributaryd.service`.

Use **Settings** to show the system tray icon or enable **Open at Login** on desktops that process XDG autostart.

Open **Global Shortcuts** from the sidebar. On a native Hyprland install, **Assign automatically** finds free combinations for the listed devices and sources. To pick your own, select **Set shortcut** or click an existing combination and press the keys. Use the clear button to remove an assignment. Tributary remembers your choices in its own settings and restores them when Hyprland reloads. [Shortcut pane](docs/screenshots/global-shortcuts.png)

On desktops that provide a shortcut chooser, select **Choose shortcuts…** and confirm the assignments there. The Flatpak uses the desktop portal. Hyprland’s portal provides no key chooser, so automatic assignment on Hyprland currently requires the native build. [Global Shortcuts portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html) · [Hyprland global bindings](https://github.com/hyprwm/hyprland-wiki/blob/main/content/configuring/core/binds/globals.md)

```sh
tributaryctl list
tributaryctl create "Call mix"
tributaryctl status
tributaryctl watch-vu 12
tributaryctl export
```

Use `tributaryctl help` for channel, source, monitor, and wire commands. PipeWire playback and capture node names are `tributary.<device-id>.sink` and `tributary.<device-id>.source`. Use `tributaryctl export` and `tributaryctl import` to edit or restore a configuration through the daemon.

## Channel meters and the SDK

Each source, virtual output and monitor has a horizontal VU meter for every channel. The line on each meter marks 0 VU, calibrated to a sine wave peaking at −18 dBFS. A steady tone reaches 99% of its settled reading in 300 ms. When a cable moves, the source meter continues to show its own channel and the destination meter follows its new mix. [Routing example](docs/screenshots/oled-routing.png)

PipeWire updates the channel meters on each audio block. The editor requests fresh VU readings at 120 Hz (25 Hz with an older daemon) and interpolates between them on the display frame clock. For larger PipeWire buffers, the editor uses the measured duration of each tap’s audio block, up to 40 ms. Once the bars settle, their layer stops requesting frames.

For the latest block on one device or route, open a reusable `Client::fast_meter(key)` and call `read()`. It returns the block sequence, per-channel peak amplitudes and calibrated VU values in one typed D-Bus call. The CLI equivalent is `tributaryctl levels KEY`, where a key is a device ID or `device-id/route-id`.

Use `tributaryctl vu` for one reading, `tributaryctl watch-vu 12` for a 12 Hz stream, or `tributaryctl watch-peaks 12` to measure peaks. Rust clients can use `Client::vu_levels` or subscribe with `Client::watch_meters` and `MeterKind::Vu` or `MeterKind::Peak`. The SDK also provides channel labels, endpoint lookup, route constructors and port connection checks. Its four-channel cue example sends channels 3–4 to headphones. [SDK routing example](crates/sdk/src/routing.rs)

For frequency analysis, `tributaryctl spectrum "$DEVICE" 1` captures a fresh spectrum of channel 1. Use `"$DEVICE/$ROUTE"` for a source or monitor. Each request collects 1,024 signed samples at 48 kHz and returns 513 Hann-windowed magnitudes from DC through 24 kHz in 46.875 Hz steps. Magnitudes use linear peak amplitude. A bin-centred sine at 0 dBFS reads 1. An inactive graph with no complete PCM window has a 350 ms capture timeout. The audio thread copies samples only while a client is waiting.

Run spectrum requests on an analysis worker so the UI can keep drawing and reading its fast meters while a window fills. SDK channel indices start at zero.

```rust
let client = tributary_sdk::Client::connect()?;
loop {
    let frame = client.spectrum(&device_id, 0)?;
    spectrum_updates.send(frame)?;
}
```

## Appearance

Open the sidebar’s **Settings** gear and choose **Appearance**. Changes apply immediately and are saved for the next launch.

- **Use system theming** uses your desktop colors. Choose **Automatic** to combine the Omarchy palette, native Hyprland border colors and desktop preferences. Choose **Hyprland**, **Omarchy** or **GTK** to use that source explicitly. If the source disappears, Tributary uses its built-in colors until it returns.
- With system theming off, choose a **Primary color** from the swatches or enter a six-digit hex value. Tributary remembers it when you switch back to system colors. [Custom color in Light mode](docs/screenshots/appearance-custom-light.png)
- **Color mode** offers **Light**, **Dark** and **Match**. Match follows the selected theme’s appearance or the desktop preference when you use a custom color. Without a scheme preference, the built-in appearance is OLED black.
- **Minimal color** makes switches, volume sliders and cables grayscale. VU meters keep a solid color, and warnings retain their color. [Appearance settings](docs/screenshots/appearance-settings.png) · [Minimal color during playback](docs/screenshots/appearance-minimal.png)

Omarchy supplies `omarchy/current/theme/colors.toml` from the XDG state or config directory. On native Hyprland, Automatic and Hyprland can display the active border gradient on the meters. The quieter end starts subdued on the left and the full-strength peak appears on the right. Native GTK reads GTK 4 and GTK 3 settings and GNOME interface preferences. Native sources are checked every four seconds. [Quiet and near-peak channels](docs/screenshots/meter-level-gradient.png)

## Flatpak

```sh
python3 packaging/prepare-cargo-sources.py
flatpak-builder --user --install-deps-from=flathub build-flatpak packaging/audio.fluid.Tributary.yml
flatpak-builder --run build-flatpak packaging/audio.fluid.Tributary.yml /app/bin/tributary-launch
```

The manifest uses GNOME 51 plus Rust and LLVM SDK extensions. The source generator derives checksummed vendored dependencies from `Cargo.lock` so Cargo can build offline. A source release should package the checkout and the generated manifest source list. Stop the native daemon before launching the Flatpak against the same D-Bus session.

The Flatpak requests these permissions.

- Wayland and fallback X11 let GPUI display the editor. Direct rendering gives GPUI access to the GPU.
- The PipeWire runtime socket lets the service discover audio endpoints, create virtual devices and links, and control routing. Its scope includes the user's PipeWire graph.
- StatusNotifierWatcher displays the optional tray item. Desktop Notifications provides a fallback when there is no tray host.
- Background, GlobalShortcuts and appearance settings use desktop portals.
- Read-only access to the active Omarchy theme under `~/.config/omarchy/current` or `~/.local/state/omarchy/current` supplies the palette. If a custom theme symlink points outside these directories, reopen the Flatpak after switching its target. In the Flatpak, **Automatic** can use the desktop palette from the Settings portal. **GTK** can use GNOME interface settings when the portal exposes them. Direct Hyprland border colors require the native build.

## Verification

```sh
cargo fmt --all --check
cargo test --locked --workspace
scripts/test-isolated.sh
```

The private test session uses its own D-Bus, PipeWire, and WirePlumber instances. It checks stereo pass-through, dual-mono microphone capture through a stereo monitor, monitor gain and mute, wire mapping, route gain and mute, application matching, live peak and per-channel VU values, swapped stereo channels, signals that cancel at a monitor, 64-channel endpoints, feedback rejection, latency against a one-quantum budget, capture mute and restoration, and recovery after restarting the daemon and audio services. The same routing checks can be run against a live desktop with `python3 scripts/check-audio.py`, which uses temporary virtual devices and synthetic audio.

The Flathub submission, domain verification, and GNOME, Plasma, and X11 desktop smoke tests are release tasks. Another Linux audio application already uses the Tributary name, so name and trademark clearance are pending.
