# Installing Tributary

[User guide](guide.md) · [Native build](#native-build) · [Updates](#updating) · [Removal](#removal) · [Flatpak](#flatpak)

## Clone the repository

Run the build and installation commands from the repository root.

```sh
git clone https://github.com/jacksonsalopek/tributary.git
cd tributary
```

## Native build

You need Rust 1.92 or later, Zig 0.17.1, GNU Make, a C compiler and Clang, pkg-config, GLib and GIO, Fontconfig, libxkbcommon with X11 support, PipeWire, and WirePlumber 0.5 with smart filter policy for output EQ. The editor uses Vulkan and runs on Wayland or X11.

Cargo builds the native audio libraries with Zig and derives the PipeWire bindings from the installed headers. Set `ZIG` to an alternate compiler path if needed. The Zig code at the Rust and PipeWire boundaries keeps runtime checks in every profile. The DSP core uses `safe` in development and `fast` in release builds. Use `TRIBUTARY_ZIG_MODE=safe cargo build --locked --release` for a checked release build. See the [DSP measurements](audits/output-eq.md#zig-port) for the tradeoffs.

Install libebur128 1.2.6 or later (ABI 1) for [loudness measurements](equalizer.md#measuring-loudness).

### Install for your account

Run `make install-user` to build and install Tributary for your account. Search for **Tributary** in your app launcher or run `~/.local/bin/tributary` for Routing and `~/.local/bin/tributary --mixer` for Mixer. The audio service starts on demand. You can close both windows without interrupting your routes.

Use **Settings** to show the system tray icon or enable **Open at Login** on desktops that process XDG autostart.

Executables go under `~/.local/bin`. The desktop entry, icons and activation files go under `$XDG_DATA_HOME`, which defaults to `~/.local/share`.

### Run from a checkout

To run from the checkout without installing, start the development daemon only if no other Tributary service is running.

```sh
cargo build --locked
target/debug/tributaryd &
target/debug/tributary
```

### System-wide installation

On a regular install, `make` builds the release binaries and `make install` installs the binaries, launcher, desktop files, and native user service under `/usr/local`. Set `PREFIX` and `SYSTEMD_USER_DIR` if your distribution uses other paths. D-Bus starts the installed service on demand. For login-time startup on a compositor that doesn't run XDG autostart entries, enable the installed systemd user unit with `systemctl --user enable --now tributaryd.service`.

## Updating

To update the GUI, audio service and CLI together, run `make install-user` again from the updated checkout. Restarting the service briefly interrupts active routes.

After GUI changes, finish any pending edits and run this from the repository root in your desktop session.

```sh
make refresh-gui
```

This builds the release GUI with the locked dependencies, updates the per-user launcher and executable, then opens Routing and Mixer. It restarts the current GUI if it belongs to this checkout or your per-user install. It verifies that the running and installed executables both match `target/release/tributary`. The audio daemon and CLI stay untouched. Use `make install-user` for a full update.

## Troubleshooting

If the window stays on **Waiting**, check the service with `timeout 5 ~/.local/bin/tributaryctl status`. If the request times out on a systemd desktop, run `systemctl --user restart tributaryd.service`. This briefly interrupts Tributary's routes. Close both windows and relaunch if the indicator still says **Waiting**.

An invalid version-1 configuration is preserved beside the original as `config.invalid-N.json`. The service starts with empty routing and output policies and shows the backup path in Diagnostics. A successful edit writes the recovered configuration. A newer numbered schema requires a compatible daemon.

## Removal

To remove a native installation, turn off **Open at Login**, close both windows and stop the user service with `systemctl --user disable --now tributaryd.service`. For a per-user install, run `make uninstall-user`. For a system-wide install, run `make uninstall` with the same installation prefix and privileges as installation, then `systemctl --user daemon-reload`. User configuration stays under the XDG config directory. Flatpak installations use `flatpak uninstall audio.fluid.Tributary`.

## Flatpak

```sh
python3 packaging/prepare-cargo-sources.py
flatpak-builder --user --install-deps-from=flathub build-flatpak packaging/audio.fluid.Tributary.yml
flatpak-builder --run build-flatpak packaging/audio.fluid.Tributary.yml /app/bin/tributary-launch
```

The manifest uses GNOME 51 plus Rust and LLVM SDK extensions. It pins the Zig compiler for x86-64 and AArch64 as a build-only dependency. The source generator derives checksummed vendored dependencies from `Cargo.lock` so Cargo can build offline. A source release should package the checkout and the generated manifest source list. Stop the native daemon before launching the Flatpak against the same D-Bus session.

The Flatpak requests these permissions.

- Wayland and fallback X11 let GPUI display the editor. Direct rendering gives GPUI access to the GPU.
- The PipeWire runtime socket lets the service discover audio endpoints, create virtual devices and links, and control routing. Its scope includes the user's PipeWire graph.
- StatusNotifierWatcher displays the optional tray item. Desktop Notifications provides a fallback when there is no tray host.
- Background, GlobalShortcuts and appearance settings use desktop portals.
- Read-only access to the active Omarchy theme under `~/.config/omarchy/current` or `~/.local/state/omarchy/current` supplies the palette. If a custom theme symlink points outside these directories, reopen the Flatpak after switching its target. In the Flatpak, **Automatic** can use the desktop palette from the Settings portal. **GTK** can use GNOME interface settings when the portal exposes them. Direct Hyprland border colors require the native build.
