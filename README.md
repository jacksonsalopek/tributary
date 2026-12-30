# Tributary

Tributary has two workspaces and a Quick Mixer panel that share one background audio service.

- **Mixer** remembers a parametric EQ for each output. Choose the playback and input devices at the top of the window. App faders share the EQ panel. They sit beside the graph when there’s room and below it when more channels are visible. [Mixer window](docs/screenshots/mixer-compact.png)
- **Routing** creates persistent virtual microphones and playback devices. Use it to connect sources, map channels and listen through monitors. Output EQ applies to playback on the chosen speakers or headphones. A virtual device keeps its original mix for recorders.

Open either window from the tray menu or the Tributary launcher’s desktop actions. From a terminal, use `tributary --mixer` or `tributary --routing`. Running `tributary` opens Routing. A second launch brings the requested window forward. New installations enable the tray. Its visibility is saved in **Settings → General → Show system tray icon**. **Settings → Diagnostics** shows the audio backend, endpoint names, and expandable technical details for the last failed operation.

Click the lightning bolt to the left of Routing in Mixer’s titlebar to open **Quick Mixer**. You can also open it from the tray, launcher actions, **Global Shortcuts**, or `tributary --quick-mixer` to select devices and adjust output volume, microphone gain and app levels. Open an app’s **…** menu to pin it to the top while playing, adjust balance, choose a saved destination, or reveal individual streams. A stream’s output choice expires with that stream. Tab moves between controls. Escape cancels a gesture or dismisses a menu before it closes the panel. Switching to another window also closes it.

Choose **Why can’t I hear anything?** in an app or stream menu to compare the current output links with saved preferences or overrides. The report shows mute, gain, direct virtual mix connections, local monitors and capture mute. It can unmute a specific control or raise a zero level to 25% or the device limit, whichever is lower. An observed link doesn’t prove that speakers are audible or an app is recording.

In **Settings → Devices**, edit a connected input or output to give it an alias, pick an icon or hide it. Open the same tab to reveal it again. Hiding skips the device in new assignments and cycling. Current selections, existing routes and EQ remain attached to the same PipeWire node. The original name and channel positions remain available in device details.

**Auto-switch** in device details ranks inputs and outputs separately. Choose 1 for the highest priority through 9 for the lowest. A newly connected device can take over from a lower-ranked or unranked default. If the active device disappears, Tributary prefers the highest-ranked available alternative. Manual selections hold through unrelated changes. **Never** (the default) and hidden devices are excluded from Tributary’s automatic choices. WirePlumber still applies the desktop’s own fallback policy.

Choose **Defaults** when editing an output to pair a microphone, set a starting volume (0–100%) or limit adjustments (1–200%). The starting level and available, visible microphone apply once when Tributary switches to that output. Saving settings and switching from another desktop tool leave live levels and the microphone alone. The lower of the device and global limits applies to Tributary’s sliders, tray and volume shortcuts. External tools can still set a higher level.

**Pause on unplug** under **Settings → Devices** asks compatible media players to pause when their output disappears. The switch appears when WirePlumber exposes this setting. It changes the current desktop audio session and follows edits from other tools. You can also use `tributaryctl pause-on-unplug true` or `false`. Other audio can still move to speakers, and a player can ignore the pause request.

Each enabled virtual mix appears in Mixer and Quick Mixer with a wiring icon. Choose it under **Output** to send playback to the mix’s Pass-Thru source, or under **Input** to use the mix as the desktop microphone. These are independent choices. To listen locally, connect a monitor in Routing. You can also send just one app or stream to a mix from its channel menu.

The input checkmark follows the active desktop default. **Unavailable** means the device reports no connected port for that input. Check the physical connection and select the input when it becomes available. An app with its own microphone setting may keep using its chosen device.

In Mixer’s [microphone picker](docs/screenshots/mixer-inputs.png), click a device name to select it. Each input has its own gain slider and mute button when available. Drag the slider or click the microphone icon without switching inputs. Double-click the slider to reset gain to 100%. In [Quick Mixer](docs/screenshots/quick-input.png), gain and mute sit below the selected microphone. Open its menu to test the input. Hover over a long input or output name to scroll through it. A slashed microphone means that source is muted. Other sources in a virtual mix can remain audible.

With multiple microphones connected, **Mute all** in either input picker mutes every connected physical input, including hidden ones. Once all inputs report muted, **Unmute all** turns them back on. Hover over the action for the muted count. System audio and other sources in a virtual mix remain independent. The **Mute all physical inputs** shortcut and `tributaryctl mute-all-inputs` always mute.

Choose **Test microphone** or **Test mix** in either picker to see the input peak in dBFS and a clipping warning. Opening the picker alone leaves the mic idle. With a playback device selected, **Record 3 seconds** keeps a local clip in memory. Capture stops before you can play it. Close the picker, end the test or switch devices to discard the clip. The meter checks up to eight named channels. A mono clip plays on both sides and a multichannel clip uses the first two channels.

When capture is active, the input picker lists the apps and sources connected in PipeWire. Orange marks microphone capture, purple marks system audio and a wiring icon identifies a virtual mix. A client can stay connected to a muted microphone. Tributary shows the connections it can observe, which cannot establish whether an app is saving audio or what permissions it has.

On tray hosts that forward these gestures, click to open Quick Mixer, scroll vertically to adjust the selected output, and middle-click to toggle mute. Global Shortcuts also offers 5-point and 1-point volume changes, output and selected input mute, and cycling through outputs or inputs. For desktop keybindings, use `tributaryctl volume-up`, `volume-down`, `volume-up-fine`, `volume-down-fine`, `toggle-output-mute`, `toggle-input-mute`, `next-output`, or `next-input`.

Mixer and Quick Mixer group streams marked `Notification` or `Event` under **System Sounds** by default. Turn off **System Sounds** in **Settings → Volume** to keep these streams with their apps. Choose an output, a starting level or **Mute new alerts**. **Preview** plays a short chime through the same policy when new alerts are audible. Adjusting a live alert leaves the starting settings alone.

**Exclude from app sources** omits those identified streams from application sources in virtual mixes. A recording of the entire output still includes its alerts. Some apps mix alerts into their ordinary playback and those sounds stay with the app. Detection and native level changes are asynchronous, so a very short sound may start before a change takes effect.

Send an app's audio to **Tributary Audio**, then select **Tributary Audio** as the microphone in a call or recorder. Add an application as a source to capture it without changing that application's output picker. Use **Add Monitor** to send the mix to headphones, speakers or a virtual output. Sunshine sinks appear here whenever they’re available in Mixer.

**Mute direct playback** silences an app’s normal output while its enabled source is wired to an enabled virtual device. The virtual device still receives the app’s audio. Enable a monitor to hear the mix. With all monitors off, the app stays silent locally even when no recorder is open. Switch off **Mute direct playback**, disable the source or remove its last wire to restore normal playback. If several sources request this for the same app, playback returns when the last one releases it. Tributary reports when a locked stream or manually wired connection keeps direct playback audible. When the system output and monitor are the same device, leave direct playback muted to hear a single copy of the mix.

Drag from an **Output** port to an **Input** port to connect channels. Click an existing cable to highlight it and both of its ports. Click a replacement port to move that end, or choose **Disconnect** to remove the cable. Delete and Backspace also disconnect the selected cable. Escape clears the selection, and **Undo** restores the previous wiring after a move or disconnect. You can still drag the line near either end to rewire it or drop it on **Drop to disconnect**. The cable icon in a source or monitor header opens **Channel Mapping** at any window width. The adjacent trash icon removes the entire source or monitor. [Selected cable](docs/screenshots/selected-cable.png) · [Cable moved from L to R](docs/screenshots/cable-moved.png)

When the editor is too narrow for all three columns, choose [**Sources**](docs/screenshots/routing-sources-narrow.png) to wire apps and inputs to the output channels, or [**Monitors**](docs/screenshots/routing-monitors-narrow.png) to wire those channels to listening devices. Scroll each list independently to bring the two ports you want to connect into view.

Press **Ctrl+B** to hide or show the sidebar. The sidebar button is in the lower-left corner on the desktop. In a narrow window, use the back arrow beside the device name to return to the device list. Drag the sidebar’s right edge to resize it. With the edge focused, use the arrow keys for smaller adjustments. The editor remembers your layout the next time you open it. [Collapsed sidebar](docs/screenshots/sidebar-collapsed.png)

Application sources show their installed desktop icons when available. The icon dims while a wired source waits for app audio. In a monitor header, a [white speaker](docs/screenshots/monitor-connected.png) means the output is connected, even during silence or mute. A [gray slashed speaker](docs/screenshots/monitor-disabled.png) means the monitor is disabled, unwired, waiting for an output or still connecting. Hover over the name for details.

Drag a source or monitor’s volume slider or scroll over it to adjust its level during playback. Each wheel notch changes gain by one percentage point. The tick marks 100% gain. Double-click anywhere on the slider to restore it to 100%. With the slider focused, arrow keys adjust by one percentage point and Shift-arrow adjusts by ten. Home and End select 0% and 400%. Escape cancels a drag. Muting the route turns its slider gray. Disabling the source or monitor dims its card and cables. You can still set gain and edit channel mappings before bringing it back. [Muted monitor and disabled source](docs/screenshots/route-states.png) · [Volume slider tooltip](docs/screenshots/volume-tooltip.png)

The GPUI editor, CLI, and Rust SDK use the `audio.fluid.Tributary1` session D-Bus interface. `tributaryd` owns the live PipeWire nodes and links. It restores them from `$XDG_CONFIG_HOME/tributary/config.json` (usually `~/.config/tributary/config.json`). PipeWire and WirePlumber own the graph clock and scheduling. Active paths use passive internal links where possible, and gain filters transfer controls through lock-free atomics and ramp gain on the audio thread.

## Native build

You need Rust 1.92 or later, Zig 0.17.1, a C compiler and Clang, pkg-config, GLib and GIO, Fontconfig, libxkbcommon with X11 support, PipeWire, and WirePlumber 0.5 with smart filter policy for output EQ. The editor uses Vulkan and runs on Wayland or X11.

Cargo builds the native audio libraries with Zig and derives the PipeWire bindings from the installed headers. Set `ZIG` to an alternate compiler path if needed. The Zig code at the Rust and PipeWire boundaries keeps runtime checks in every profile. The DSP core uses `safe` in development and `fast` in release builds. Use `TRIBUTARY_ZIG_MODE=safe cargo build --locked --release` for a checked release build. See the [DSP measurements](docs/audits/output-eq.md#zig-port) for the tradeoffs.

Run `make install-user` to build and install Tributary for your account. Search for **Tributary** in your app launcher or run `~/.local/bin/tributary` for Routing and `~/.local/bin/tributary --mixer` for Mixer. The audio service starts on demand. You can close both windows without interrupting your routes.

After GUI changes, finish any pending edits and run this from the repository root in your desktop session.

```sh
make refresh-gui
```

This builds the release GUI with the locked dependencies, updates the per-user launcher and executable, then opens Routing and Mixer. It restarts the current GUI if it belongs to this checkout or your per-user install. It verifies that the running and installed executables both match `target/release/tributary`. The audio daemon and CLI stay untouched. Use `make install-user` for a full update.

If the window stays on **Waiting**, check the service with `timeout 5 ~/.local/bin/tributaryctl status`. If the request times out on a systemd desktop, run `systemctl --user restart tributaryd.service`. This briefly interrupts Tributary's routes. Close both windows and relaunch if the indicator still says **Waiting**.

To run from the checkout without installing, start the development daemon only if no other Tributary service is running.

```sh
cargo build --locked
target/debug/tributaryd &
target/debug/tributary
```

On a regular install, `make` builds the release binaries and `make install` installs the binaries, launcher, desktop files, and native user service under `/usr/local`. Set `PREFIX` and `SYSTEMD_USER_DIR` if your distribution uses other paths. D-Bus starts the installed service on demand. For login-time startup on a compositor that doesn't run XDG autostart entries, enable the installed systemd user unit with `systemctl --user enable --now tributaryd.service`.

To remove a native installation, turn off **Open at Login**, close both windows and stop the user service with `systemctl --user disable --now tributaryd.service`. For a per-user install, run `make uninstall-user`. For a system-wide install, run `make uninstall` with the same installation prefix and privileges as installation, then `systemctl --user daemon-reload`. User configuration stays under the XDG config directory. Flatpak installations use `flatpak uninstall audio.fluid.Tributary`.

Use **Settings** to show the system tray icon or enable **Open at Login** on desktops that process XDG autostart.

Open **Global Shortcuts** from the sidebar. On a native Hyprland install, **Assign automatically** finds free combinations for all listed actions. To pick your own, select **Set shortcut** or click an existing combination and press the keys. Use the clear button to remove an assignment. Tributary remembers your choices in its own settings and restores them when Hyprland reloads. [Shortcut pane](docs/screenshots/global-shortcuts.png)

On desktops that provide a shortcut chooser, select **Choose shortcuts…** and confirm the assignments there. The Flatpak uses the desktop portal. Hyprland’s portal provides no key chooser, so automatic assignment on Hyprland currently requires the native build. [Global Shortcuts portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html) · [Hyprland global bindings](https://github.com/hyprwm/hyprland-wiki/blob/main/content/configuring/core/binds/globals.md)

```sh
tributaryctl list
tributaryctl create "Call mix"
tributaryctl status
tributaryctl watch-vu 12
tributaryctl export
```

Use `tributaryctl input-volume KEY 50` for 50% native input volume and `tributaryctl input-mute KEY true` to mute that input. Use the node keys from `mixer.inputs` in `tributaryctl status`. The selected-input shortcut affects only the current input, including a selected virtual mix. Other microphones and sources feeding virtual mixes may still be audible.

In Routing, **Add Source** offers single inputs and stereo pairs. **Add Monitor** offers separate ports on outputs with more than two channels. With a virtual device available, the selected device menu in Mixer can open the same picker in Routing. The title shows the direction of the connection. Choose a pair for each mix, then use Channel Mapping to adjust any cables. These are software monitors through PipeWire. An interface’s direct hardware monitoring is controlled separately.

For a multichannel interface, `tributaryctl source MIX hardware INPUT mono 2` sends input 2 to both sides of the mix. `tributaryctl monitor MIX OUTPUT pair 3` sends the mix’s first two channels to outputs 3 and 4. Replace MIX with the virtual device ID and INPUT or OUTPUT with a PipeWire node name. Use `pair FIRST` for consecutive ports or `mono CHANNEL` for one port. A single output receives mix channel 1. These commands save the channel mapping with the route. Check the port order after changing hardware profiles.

Use `tributaryctl help` for channel, source, monitor, and wire commands. PipeWire playback and capture node names are `tributary.<device-id>.sink` and `tributary.<device-id>.source`. Use `tributaryctl export` and `tributaryctl import` to edit or restore a configuration through the daemon.

## Mixing applications

Mixer and Quick Mixer show the same PipeWire playback apps and open desktop apps. An open app without a playback stream appears as **Idle**. Its controls become available when it starts a controllable stream. **Read-only** means PipeWire reports a stream without writable volume. Desktop discovery uses X11 window classes or the Wayland foreign toplevel list. On desktops that withhold that list, both mixers still show playback streams.

In **Add Source**, **Running Applications** appears directly below **Input Devices**. It includes playback streams and open windows that match installed apps. Other apps appear under **Installed Applications**. Both lists update while you search.

For a Steam game, search by its playback name (such as `MOUSE.exe`) or the title of a matching Steam shortcut. If a game pauses playback when you switch windows but keeps its `.exe` audio client connected, you can add it while it’s **Idle**. The source connects when playback resumes.

Games that share a Wine or Proton launcher get separate controls and capture rules when they report different application names. An existing source saved for the shared launcher still matches all its streams. To capture just one game, replace that source with the game’s own entry.

In **Settings → General**, enable [**Keep faders beside EQ**](docs/screenshots/mixer-compact.png) and click **Save** to keep the EQ and channels in one row as apps open. The default layout moves the faders below the EQ when space is limited.

When more apps are open than fit, use **Shift+wheel** over a fader or scroll over the ruler or app icons to move between channels. You can also swipe on a trackpad or drag the scrollbar. The arrows move one channel at a time. Click the track to move a page. With the scrollbar focused, use Left and Right, Page Up and Page Down, or Home and End. In [narrow windows](docs/screenshots/mixer-compact-menu.png) with one inline fader, the scrollbar sits above it.

Drag the divider between the EQ and the faders to give either side more room. Mixer remembers the fader width beside the graph and the fader height below it separately. With the divider focused, use the arrow keys to adjust it. Press Escape to cancel a drag or double-click the divider to reset the current layout.

Mixer and Quick Mixer show the same volume percentages as `wpctl`. Desktop volume uses a cubic scale. At 50% the linear gain is 0.125×, at 100% it is 1× (unity), and at 200% it is 8× (about +18 dB). Boost above unity can cause clipping. Routing’s source and monitor sliders retain their linear percentages.

**Settings → Volume** switches the playback readout to dB and limits new adjustments to 100%, 125%, 150%, 175% or 200%. This applies to Mixer, Quick Mixer, the tray, and volume shortcuts. It leaves current playback and other clients’ controls alone. Use 100% to avoid boost. Arrow keys move one percentage point and Shift-arrow moves ten, including with dB readouts.

Drag a fader up to raise the volume. In Mixer and Quick Mixer, scroll up or down over a fader or volume slider to raise or lower it by one percentage point per notch. The handle shows its current percentage. Double-click to reset to 100%. Click the app icon below the fader to mute or unmute. A crossed-out speaker on the icon means the app is muted. Hover over the icon to see the app’s name. If no artwork is available, the icon shows the app’s initial.

When Waterfox exposes an active media session, its fader also adjusts the player on the page. Tributary matches the media session to the playback process. If several tabs have streams, the app fader controls the group and the individual faders adjust only their own PipeWire streams. At 0% Tributary silences the stream directly so Waterfox keeps it available to turn back up. Boost above 100% also stays in PipeWire.

Right-click the app icon or anywhere on its fader strip to adjust stereo balance, select an output or show individual streams. With the icon or fader focused, press **Shift+F10** to open the same menu. Each stream has its own fader, icon and settings menu. Available controls depend on the stream. The master output stays at the bottom of the window.

Drag a balance dial right or up toward **100R**, or left or down toward **100L**. Hold Ctrl for fine adjustment. Double-click the dial to center it, or click the value to enter a position such as **25L**, **C** or **75R**.

## Working with output EQ

The **EQ** power button bypasses the selected output’s EQ and turns the [analyzer grayscale](docs/screenshots/mixer-eq-bypassed.png). Switch it back on to restore the saved curve. A new bell starts at 0 dB, so adjust its gain to hear a change. Apps recording the output through its PipeWire sink monitor receive the processed mix, including EQ and limiting. A separate virtual device in Routing keeps its own mix.

Click a numbered point on the graph to open its [band controls](docs/screenshots/mixer-band.png) at the bottom center of the graph. The controls stay in place as you switch bands. Drag a knob or click its value for exact entry. Double-click **Gain** to return to 0 dB or **Q** to restore the filter shape’s starting Q. Each reset applies to the selected bands and can be undone. The curve icon opens **EQ Shape**, which lists each filter with its name and preview. The top-left power button bypasses the selected bands. Open **…** to audition, adjust dynamics, duplicate or delete a band. The **Select band** list in this menu lets you choose overlapping bands. Type a band’s number to select it with the menu open or closed. For bands 10–24, type both digits in quick succession. To hide the controls, click outside the analyzer, click empty graph space, use the close button or press **Esc**.

Double-click the graph to add a band, drag a handle to tune it, and scroll over it to adjust Q. Use **Preset** to load an editable starting curve. Click **?** to the right of **Output** for [EQ shortcuts](docs/screenshots/mixer-shortcuts.png). Use the arrow keys to move through a menu, Enter to choose, and Escape to dismiss it.

An output supports 24 causal EQ bands. For stereo outputs, use the overlapping circles on the right to select Stereo, Left, Right, Mid or Side. During an audition, click the headphones beside the menu button to stop listening. The response graph shows the direct and cross-channel paths for the selected input. Other layouts process linked bands across all channels. The active output retains its own EQ when the default device changes.

Click the [waveform icon beside **View**](docs/screenshots/mixer-eq-processing.png) to choose EQ processing for this output. The stopwatch fills as the EQ adds more delay. Hover over a mode to see its delay at the output rate. The examples below show the filter delay at the default oversampling settings. Total latency also depends on your audio system.

| Processing | Added delay at 48 kHz | When to use it |
| --- | ---: | --- |
| Matched | 0 ms | Everyday listening and live monitoring. Keeps treble curves consistent across rates. Default for new outputs. |
| Classic | 0 ms | Reproduce the original response of older files and presets. |
| Natural Phase | 1.83 ms | Follow analog phase more closely using 4× oversampling. |
| Linear Phase · Low | 16 ms | Use equal delay across frequencies for broad midrange and treble adjustments. |
| Linear Phase · Medium | 26.67 ms | Start here for broader curves that extend into the bass. |
| Linear Phase · Standard | 48 ms | Keep the original Linear Phase response. |
| Linear Phase · High | 176 ms | Use a longer filter to improve resolution for narrow bass adjustments. |

Use **Oversampling** in the same menu to run Matched, Classic or Natural Phase at **1×**, **2×**, **4×** or **8×** the device rate. Higher factors use more CPU and can change the treble response. At 48 kHz the added delays are 0, 1.67, 1.83 and 1.92 ms respectively. The selected multiplier follows the output across presets and design changes. All Linear Phase modes run at 1× and retain your previous choice for when you switch back.

Linear Phase can cause ringing before sharp transients. Check the combined curve for narrow bass adjustments. In a [digital loopback test](docs/audits/output-eq.md#comparing-waveforms) at 48 kHz, Medium delivered +5.92 dB for a +6 dB bell at 100 Hz with Q 1, but only +5.39 dB for a +12 dB bell at 80 Hz with Q 8. For a precise narrow boost or cut, try Matched.

The Low and Medium filters grow with higher sample rates to preserve bass resolution. Standard and High keep their original lengths. Dynamics and all-pass bands stay saved and resume when you leave Linear Phase. Changing delay briefly fades playback through silence. Bypass keeps the selected delay for comparisons. For zero added delay, choose Matched, Classic or Natural Phase at 1×.

Switching modes keeps your bands, preamp and trim settings. Undo works across modes. The CLI command is `tributaryctl eq-design "$OUTPUT" natural`. Other choices are `matched`, `classic`, `linear-low`, `linear-medium`, `linear` (Standard) and `linear-high`. Use `tributaryctl eq-oversampling "$OUTPUT" 2` to set 2× or replace `2` with `default` to restore each design’s original rate.

Use **A** and **B** to compare whole EQs, **Ctrl+D** to duplicate a band, **Ctrl+Z** to undo and **Ctrl+Shift+Z** to redo. Use Ctrl+Left or Ctrl+Right to step through bands. Shift-click band handles to select a group. Ctrl+A selects all. Drag or use the arrow keys to adjust the selection together. Alt locks a drag to one axis. Each drag is one undo step. **L** auditions the selected band for up to three seconds. Press L again or Escape to stop. **D** opens response drawing. Sketch the desired correction, fit it, check the error and apply. The daemon continues processing the last applied EQ while a fit is being reviewed. The active A/B slot is saved as the output EQ. The other slot and editing history live in the editor session.

Open [**Output**](docs/screenshots/mixer-output.png) at the bottom of the EQ panel for gain, limiting and per-channel measurements. **Preamp** sets a fixed output trim. **Auto trim** compensates for the predicted positive static EQ response. Each output can also enable a linked sample-peak limiter and set its ceiling from −24 to 0 dBFS. The power icon beside **Parametric EQ** bypasses that EQ and preserves its limiter. **Bypass all** beside the master volume bypasses both across all outputs. Hardware volume, stream routing and the raw virtual recording mix remain under their respective controls. The [DSP audit](docs/audits/output-eq.md) specifies the filters, channel math and measured costs.

Use **Ctrl+E** to expand the EQ. Ctrl-scroll zooms around the pointer and Shift-scroll pans. The zoom buttons sit to the left of **Preset**. In [**View**](docs/screenshots/mixer-view.png), drag either frequency left or right to adjust it in whole Hz. Hold Ctrl for finer control. Click a value for exact entry or paste a low and high frequency separated by a space.

**Response range** sets the right-hand EQ scale from ±6 to ±36 dB. Directly below it, **Spectrum range** sets the bottom of the left-hand scale to −30, −60, −90 or −120 dBFS. The top stays at 0 dBFS. Select the [chain icon](docs/screenshots/mixer-spectrum-range.png) beside the spectrum presets to give each dB the same height on both scales. For example, ±18 dB shows −36 to 0 dBFS. Pick a fixed floor to unlink them. **Reset view** or **Ctrl+0** restores the full frequency range, ±18 dB and an independent −90 dBFS floor for that output.

The graph follows playback on the selected output, even when another window has focus. Open [**Analyzer**](docs/screenshots/mixer-analyzer.png) to show **Pre** and **Post** independently, choose Left or Right on a stereo output, or select a Hann, Blackman or rectangular window. Multichannel outputs show short channel names when available. Hover over a numbered button to see its channel name. The default 4,096-sample FFT gives more detail near 20 Hz. Choose 1,024 or 256 samples for a shorter analysis window. The display smooths the traces and interpolates between measurements at the edges of the graph. The spectrum uses dBFS on the left and the EQ curves use dB gain on the right.

The VU bars beside **Output** use the same scale and timing as Routing. Stereo outputs show both channels. Other layouts show the selected channel. Turning off both analyzer traces leaves the VU bars running. The adjacent dBFS number shows the peak from the output processor when it’s active.

The VU bars use a passive PipeWire monitor. With no output processor, the graph shares that monitor and Pre and Post show the same audio. Playback keeps its normal routing. The 48 kHz preview label refers to the EQ curve. The analyzer uses the monitor’s negotiated sample rate.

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

In Mixer, open **Output → Measure loudness** under the EQ. The panel shows momentary, short-term and integrated LUFS, the highest channel true peak in dBTP, and measured duration. **Reset** clears the history. Closing the panel, switching outputs or changing the speaker layout ends the measurement. The digital sink monitor reflects PipeWire’s monitor gain policy. Hardware amplifier volume and acoustic sound pressure are outside this measurement.

The optional loudness command reads the selected sink monitor for the requested number of seconds. It reports momentary, short-term and integrated LUFS and per-channel dBTP. Native installs use libebur128 1.2.6 or later (ABI 1). The Flatpak includes the library. Channel support, reset behavior and measurements are in the [metering audit](docs/audits/output-loudness.md).

To match material, capture comparable passages on the reference and source routes. A capture averages 16 measured FFT windows by default. Use `pre` or `post` for an active output processor or `route` for a Routing meter key. Supply the intended processing rate in Hz to the fitter. Both fit commands apply the resulting bands and print the fitted EQ, covered frequency interval and residual errors. Export the previous EQ first to keep a copy.

```sh
tributaryctl profile-capture route "$REFERENCE_ROUTE" 1 > reference.json
tributaryctl profile-capture pre "$OUTPUT" 1 > source.json
tributaryctl eq-match "$OUTPUT" 48000 source.json reference.json 8 9
printf '%s\n' '{"points":[[40,0],[100,-4],[400,0],[16000,0]]}' | tributaryctl eq-fit "$OUTPUT" 48000 8 9
```

An invalid version-1 configuration is preserved beside the original as `config.invalid-N.json`. The service starts with empty routing and output policies and shows the backup path in Diagnostics. A successful edit writes the recovered configuration. A newer numbered schema requires a compatible daemon. For project status, acceptance gates and integration evidence, see the [system audio and DSP specification](docs/plans/system-audio-dsp.md).

The [desktop audio roadmap](docs/plans/desktop-audio-ux.md) starts with shared UI components and visual regression checks, followed by Quick Mixer, device switching, microphones, Bluetooth, scenes and professional audio.

## Channel meters and the SDK

Routing and Mixer share a configuration writer and one live graph snapshot. **Applying** means a save or engine update is pending. Clients can subscribe to `Changed` and `AudioStatusChanged` before reading the initial state. Compare `Status.config_revision` with the configuration revision and check `live_routes` and `error` for actual connectivity. The [performance and synchronization audit](docs/audits/performance-and-state.md) covers conflict handling, large graphs and measured latency.

Desktop mixer clients read `Client::status()?.mixer` for playing applications, available outputs and the current desktop output. Pass the reported keys to `Client::set_app_volume` (linear gain, 1.0 for unity) or `Client::select_output`. Read and write an output’s bands with `Config::output_equalizer` and `Config::set_output_equalizer`, then use the usual revision-checked `Client::replace`. The editor opens older Flat, Warm, Voice and Bright settings as editable curves.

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
- **Minimal color** makes switches, volume sliders, cables and the analyzer grayscale. EQ bands keep their individual colors, VU meters keep a solid color, and warnings retain their color. [Appearance settings](docs/screenshots/appearance-settings.png) · [Minimal color during playback](docs/screenshots/appearance-minimal.png)

Omarchy supplies `omarchy/current/theme/colors.toml` from the XDG state or config directory. On native Hyprland, Automatic and Hyprland can display the active border gradient on the meters. The quieter end starts subdued on the left and the full-strength peak appears on the right. Native GTK reads GTK 4 and GTK 3 settings and GNOME interface preferences. Native sources are checked every four seconds. [Quiet and near-peak channels](docs/screenshots/meter-level-gradient.png)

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

## Verification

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

The private test session uses its own D-Bus, PipeWire, and WirePlumber instances. The rate run measures settled response and edit latency at a 256-frame quantum. The optional native editor run and measured results are in the [delivery record](docs/plans/system-audio-dsp.md#delivery-record). It records per-app gain, per-output EQ, output switching, and hot-unplug fallback. It also checks stereo pass-through, dual-mono microphone capture through a stereo monitor, monitor gain and mute, wire mapping, route gain and mute, application matching, live peak and per-channel VU values, swapped stereo channels, signals that cancel at a monitor, 64-channel endpoints, feedback rejection, latency against a one-quantum budget, capture mute and restoration, and recovery after restarting the daemon and audio services. The same routing checks can be run against a live desktop with `python3 scripts/check-audio.py`, which uses temporary virtual devices and synthetic audio.

The Flathub submission, domain verification, and GNOME, Plasma, and X11 desktop smoke tests are release tasks. Another Linux audio application already uses the Tributary name, so name and trademark clearance are pending.
