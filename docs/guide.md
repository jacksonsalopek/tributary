# Using Tributary

[Installation](installation.md) · [Mixer](#mixing-applications) · [Devices](#devices) · [Microphones](#microphones) · [Routing](#routing) · [Output EQ](equalizer.md) · [Shortcuts](#global-shortcuts) · [Appearance](#appearance)

Tributary has two workspaces and a Quick Mixer panel that share one background audio service.

- **Mixer** remembers a parametric EQ for each output. Choose the playback and input devices at the top of the window. App faders share the EQ panel. They sit beside the graph when there’s room and below it when more channels are visible. [Mixer window](screenshots/mixer-overview.png)
- **Routing** creates persistent virtual microphones and playback devices. Use it to connect sources, map channels and listen through monitors. Output EQ applies to playback on the chosen speakers or headphones. A virtual device keeps its original mix for recorders.

Open either window from the tray menu or the Tributary launcher’s desktop actions. From a terminal, use `tributary --mixer` or `tributary --routing`. Running `tributary` opens Routing. A second launch brings the requested window forward. New installations enable the tray. Its visibility is saved in **Settings → General → Show system tray icon**. **Settings → Diagnostics** shows the audio backend, endpoint names, and expandable technical details for the last failed operation.

## Quick Mixer

Click the lightning bolt to the left of Routing in Mixer’s titlebar to open **Quick Mixer**. You can also open it from the tray, launcher actions, **Global Shortcuts**, or `tributary --quick-mixer` to select devices and adjust output volume, microphone gain and app levels. Open an app’s **…** menu to pin it to the top while playing, adjust balance, choose a saved destination, or reveal individual streams. A stream’s output choice expires with that stream. Tab moves between controls. Escape cancels a gesture or dismisses a menu before it closes the panel. Switching to another window also closes it.

Choose **Why can’t I hear anything?** in an app or stream menu to compare the current output links with saved preferences or overrides. The report shows mute, gain, direct virtual mix connections, local monitors and capture mute. It can unmute a specific control or raise a zero level to 25% or the device limit, whichever is lower. An observed link doesn’t prove that speakers are audible or an app is recording.

## Mixing applications

Mixer and Quick Mixer show the same PipeWire playback apps and open desktop apps. An open app without a playback stream appears as **Idle**. Its controls become available when it starts a controllable stream. **Read-only** means PipeWire reports a stream without writable volume. Desktop discovery uses X11 window classes or the Wayland foreign toplevel list. On desktops that withhold that list, both mixers still show playback streams.

Drag a fader up to raise the volume. In Mixer and Quick Mixer, scroll up or down over a fader or volume slider to raise or lower it by one percentage point per notch. The handle shows its current percentage. Double-click to reset to 100%. Click the app icon below the fader to mute or unmute. A crossed-out speaker on the icon means the app is muted. Hover over the icon to see the app’s name. If no artwork is available, the icon shows the app’s initial.

Right-click the app icon or anywhere on its fader strip to adjust stereo balance, select an output or show individual streams. With the icon or fader focused, press **Shift+F10** to open the same menu. Each stream has its own fader, icon and settings menu. Available controls depend on the stream. The master output stays at the bottom of the window.

Drag a balance dial right or up toward **100R**, or left or down toward **100L**. Hold Ctrl for fine adjustment. Double-click the dial to center it, or click the value to enter a position such as **25L**, **C** or **75R**.

When Waterfox exposes an active media session, its fader also adjusts the player on the page. Tributary matches the media session to the playback process. If several tabs have streams, the app fader controls the group and the individual faders adjust only their own PipeWire streams. At 0% Tributary silences the stream directly so Waterfox keeps it available to turn back up. Boost above 100% also stays in PipeWire.

### Fader layout

In **Settings → General**, enable [**Keep faders beside EQ**](screenshots/mixer-compact.png) and click **Save** to keep the EQ and channels in one row as apps open. The default layout moves the faders below the EQ when space is limited.

When more apps are open than fit, use **Shift+wheel** over a fader or scroll over the ruler or app icons to move between channels. You can also swipe on a trackpad or drag the scrollbar. The arrows move one channel at a time. Click the track to move a page. With the scrollbar focused, use Left and Right, Page Up and Page Down, or Home and End. In [narrow windows](screenshots/mixer-compact-menu.png) with one inline fader, the scrollbar sits above it.

Drag the divider between the EQ and the faders to give either side more room. Mixer remembers the fader width beside the graph and the fader height below it separately. With the divider focused, use the arrow keys to adjust it. Press Escape to cancel a drag or double-click the divider to reset the current layout.

### Volume and boost

Mixer and Quick Mixer show the same volume percentages as `wpctl`. Desktop volume uses a cubic scale. At 50% the linear gain is 0.125×, at 100% it is 1× (unity), and at 200% it is 8× (about +18 dB). Boost above unity can cause clipping. Routing’s source and monitor sliders retain their linear percentages.

**Settings → Volume** switches the playback readout to dB and limits new adjustments to 100%, 125%, 150%, 175% or 200%. This applies to Mixer, Quick Mixer, the tray, and volume shortcuts. It leaves current playback and other clients’ controls alone. Use 100% to avoid boost. Arrow keys move one percentage point and Shift-arrow moves ten, including with dB readouts.

To change the sound of an entire output, see the [parametric EQ guide](equalizer.md).

## Devices

In **Settings → Devices**, edit a connected input or output to give it an alias, pick an icon or hide it. Open the same tab to reveal it again. Hiding skips the device in new assignments and cycling. Current selections, existing routes and EQ remain attached to the same PipeWire node. The original name and channel positions remain available in device details.

**Auto-switch** in device details ranks inputs and outputs separately. Choose 1 for the highest priority through 9 for the lowest. A newly connected device can take over from a lower-ranked or unranked default. If the active device disappears, Tributary prefers the highest-ranked available alternative. Manual selections hold through unrelated changes. **Never** (the default) and hidden devices are excluded from Tributary’s automatic choices. WirePlumber still applies the desktop’s own fallback policy.

Choose **Defaults** when editing an output to pair a microphone, set a starting volume (0–100%) or limit adjustments (1–200%). The starting level and available, visible microphone apply once when Tributary switches to that output. Saving settings and switching from another desktop tool leave live levels and the microphone alone. The lower of the device and global limits applies to Tributary’s sliders, tray and volume shortcuts. External tools can still set a higher level.

**Pause on unplug** under **Settings → Devices** asks compatible media players to pause when their output disappears. The switch appears when WirePlumber exposes this setting. It changes the current desktop audio session and follows edits from other tools. You can also use `tributaryctl pause-on-unplug true` or `false`. Other audio can still move to speakers, and a player can ignore the pause request.

Each enabled virtual mix appears in Mixer and Quick Mixer with a wiring icon. Choose it under **Output** to send playback to the mix’s Pass-Thru source, or under **Input** to use the mix as the desktop microphone. These are independent choices. To listen locally, connect a monitor in Routing. You can also send just one app or stream to a mix from its channel menu.

## Microphones

The input checkmark follows the active desktop default. **Unavailable** means the device reports no connected port for that input. Check the physical connection and select the input when it becomes available. An app with its own microphone setting may keep using its chosen device.

In Mixer’s [microphone picker](screenshots/mixer-inputs.png), click a device name to select it. Each input has its own gain slider and mute button when available. Drag the slider or click the microphone icon without switching inputs. Double-click the slider to reset gain to 100%. In [Quick Mixer](screenshots/quick-input.png), gain and mute sit below the selected microphone. Open its menu to test the input. Hover over a long input or output name to scroll through it. A slashed microphone means that source is muted. Other sources in a virtual mix can remain audible.

With multiple microphones connected, **Mute all** in either input picker mutes every connected physical input, including hidden ones. Once all inputs report muted, **Unmute all** turns them back on. Hover over the action for the muted count. System audio and other sources in a virtual mix remain independent. The **Mute all physical inputs** shortcut and `tributaryctl mute-all-inputs` always mute.

Choose **Test microphone** or **Test mix** in either picker to see the input peak in dBFS and a clipping warning. Opening the picker alone leaves the mic idle. With a playback device selected, **Record 3 seconds** keeps a local clip in memory. Capture stops before you can play it. Close the picker, end the test or switch devices to discard the clip. The meter checks up to eight named channels. A mono clip plays on both sides and a multichannel clip uses the first two channels.

When capture is active, the input picker lists the apps and sources connected in PipeWire. Orange marks microphone capture, purple marks system audio and a wiring icon identifies a virtual mix. A client can stay connected to a muted microphone. Tributary shows the connections it can observe, which cannot establish whether an app is saving audio or what permissions it has.

## System sounds

Mixer and Quick Mixer group streams marked `Notification` or `Event` under **System Sounds** by default. Turn off **System Sounds** in **Settings → Volume** to keep these streams with their apps. Choose an output, a starting level or **Mute new alerts**. **Preview** plays a short chime through the same policy when new alerts are audible. Adjusting a live alert leaves the starting settings alone.

**Exclude from app sources** omits those identified streams from application sources in virtual mixes. A recording of the entire output still includes its alerts. Some apps mix alerts into their ordinary playback and those sounds stay with the app. Detection and native level changes are asynchronous, so a very short sound may start before a change takes effect.

## Routing

Click **+** beside **Virtual Devices** to create a mix. Keep the default name **Tributary Audio** or choose a name you’ll recognize in your call or recording app, such as **Broadcast Mix**.

To send audio through **Pass-Thru**, choose the mix as the app’s output. You can also use **Add Source** to capture an app without changing its output picker. Choose the mix as the microphone in your call or recorder. Use **Add Monitor** to hear it through headphones, speakers or a virtual output. Sunshine sinks appear here whenever they’re available in Mixer.

**Mute direct playback** silences an app’s normal output while its enabled source is wired to an enabled virtual device. The virtual device still receives the app’s audio. Enable a monitor to hear the mix. With all monitors off, the app stays silent locally even when no recorder is open. Switch off **Mute direct playback**, disable the source or remove its last wire to restore normal playback. If several sources request this for the same app, playback returns when the last one releases it. Tributary reports when a locked stream or manually wired connection keeps direct playback audible. When the system output and monitor are the same device, leave direct playback muted to hear a single copy of the mix.

### Choosing sources

In **Add Source**, **Running Applications** appears directly below **Input Devices**. It includes playback streams and open windows that match installed apps. Other apps appear under **Installed Applications**. Both lists update while you search.

For a Steam game, search by its playback name (such as `MOUSE.exe`) or the title of a matching Steam shortcut. If a game pauses playback when you switch windows but keeps its `.exe` audio client connected, you can add it while it’s **Idle**. The source connects when playback resumes.

Games that share a Wine or Proton launcher get separate controls and capture rules when they report different application names. An existing source saved for the shared launcher still matches all its streams. To capture just one game, replace that source with the game’s own entry.

In Routing, **Add Source** offers single inputs and stereo pairs. **Add Monitor** offers separate ports on outputs with more than two channels. With a virtual device available, the selected device menu in Mixer can open the same picker in Routing. The title shows the direction of the connection. Choose a pair for each mix, then use Channel Mapping to adjust any cables. These are software monitors through PipeWire. An interface’s direct hardware monitoring is controlled separately.

### Wiring channels

Drag from an **Output** port to an **Input** port to connect channels. Click an existing cable to highlight it and both of its ports. Click a replacement port to move that end, or choose **Disconnect** to remove the cable. Delete and Backspace also disconnect the selected cable. Escape clears the selection, and **Undo** restores the previous wiring after a move or disconnect. You can still drag the line near either end to rewire it or drop it on **Drop to disconnect**. The cable icon in a source or monitor header opens **Channel Mapping** at any window width. The adjacent trash icon removes the entire source or monitor. [Selected cable](screenshots/selected-cable.png) · [Cable moved from L to R](screenshots/cable-moved.png)

When the editor is too narrow for all three columns, choose [**Sources**](screenshots/routing-sources-narrow.png) to wire apps and inputs to the output channels, or [**Monitors**](screenshots/routing-monitors-narrow.png) to wire those channels to listening devices. Scroll each list independently to bring the two ports you want to connect into view.

Press **Ctrl+B** to hide or show the sidebar. The sidebar button is in the lower-left corner on the desktop. In a narrow window, use the back arrow beside the device name to return to the device list. Drag the sidebar’s right edge to resize it. With the edge focused, use the arrow keys for smaller adjustments. The editor remembers your layout the next time you open it. [Collapsed sidebar](screenshots/sidebar-collapsed.png)

### Monitoring and levels

Application sources show their installed desktop icons when available. The icon dims while a wired source waits for app audio. In a monitor header, a [white speaker](screenshots/monitor-connected.png) means the output is connected, even during silence or mute. A [gray slashed speaker](screenshots/monitor-disabled.png) means the monitor is disabled, unwired, waiting for an output or still connecting. Hover over the name for details.

Drag a source or monitor’s volume slider or scroll over it to adjust its level during playback. Each wheel notch changes gain by one percentage point. The tick marks 100% gain. Double-click anywhere on the slider to restore it to 100%. With the slider focused, arrow keys adjust by one percentage point and Shift-arrow adjusts by ten. Home and End select 0% and 400%. Escape cancels a drag. Muting the route turns its slider gray. Disabling the source or monitor dims its card and cables. You can still set gain and edit channel mappings before bringing it back. [Muted monitor and disabled source](screenshots/route-states.png) · [Volume slider tooltip](screenshots/volume-tooltip.png)

Each source, virtual output and monitor has a horizontal VU meter for every channel. The line on each meter marks 0 VU, calibrated to a sine wave peaking at −18 dBFS. A steady tone reaches 99% of its settled reading in 300 ms. When a cable moves, the source meter continues to show its own channel and the destination meter follows its new mix. [Routing example](screenshots/routing-overview.png)

For multichannel setups, see the [command-line examples](reference.md#multichannel-interfaces).

## Global shortcuts

On tray hosts that forward these gestures, click to open Quick Mixer, scroll vertically to adjust the selected output, and middle-click to toggle mute. Global Shortcuts also offers 5-point and 1-point volume changes, output and selected input mute, and cycling through outputs or inputs. For desktop keybindings, use `tributaryctl volume-up`, `volume-down`, `volume-up-fine`, `volume-down-fine`, `toggle-output-mute`, `toggle-input-mute`, `next-output`, or `next-input`.

Open **Global Shortcuts** from the sidebar. On a native Hyprland install, **Assign automatically** finds free combinations for all listed actions. To pick your own, select **Set shortcut** or click an existing combination and press the keys. Use the clear button to remove an assignment. Tributary remembers your choices in its own settings and restores them when Hyprland reloads. [Shortcut pane](screenshots/global-shortcuts.png)

On desktops that provide a shortcut chooser, select **Choose shortcuts…** and confirm the assignments there. The Flatpak uses the desktop portal. Hyprland’s portal provides no key chooser, so automatic assignment on Hyprland currently requires the native build. [Global Shortcuts portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html) · [Hyprland global bindings](https://github.com/hyprwm/hyprland-wiki/blob/main/content/configuring/core/binds/globals.md)

## Appearance

Open the sidebar’s **Settings** gear and choose **Appearance**. Changes apply immediately and are saved for the next launch.

- **Use system theming** uses your desktop colors. Choose **Automatic** to combine the Omarchy palette, native Hyprland border colors and desktop preferences. Choose **Hyprland**, **Omarchy** or **GTK** to use that source explicitly. If the source disappears, Tributary uses its built-in colors until it returns.
- With system theming off, choose a **Primary color** from the swatches or enter a six-digit hex value. Tributary remembers it when you switch back to system colors. [Custom color in Light mode](screenshots/appearance-custom-light.png)
- **Color mode** offers **Light**, **Dark** and **Match**. Match follows the selected theme’s appearance or the desktop preference when you use a custom color. Without a scheme preference, the built-in appearance is OLED black.
- **Minimal color** makes switches, volume sliders, cables and the analyzer grayscale. EQ bands keep their individual colors, VU meters keep a solid color, and warnings retain their color. [Appearance settings](screenshots/appearance-settings.png) · [Minimal color during playback](screenshots/appearance-minimal.png)

Omarchy supplies `omarchy/current/theme/colors.toml` from the XDG state or config directory. On native Hyprland, Automatic and Hyprland can display the active border gradient on the meters. The quieter end starts subdued on the left and the full-strength peak appears on the right. Native GTK reads GTK 4 and GTK 3 settings and GNOME interface preferences. Native sources are checked every four seconds. [Quiet and near-peak channels](screenshots/meter-level-gradient.png)
