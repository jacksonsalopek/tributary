# Tributary desktop audio roadmap

**Status — shared components complete. Desktop controls, recording, alerts and professional audio in progress.** Checked items record completed work. The [README](../../README.md) documents what works today, and the [system audio and DSP specification](system-audio-dsp.md#delivery-record) records the implementation and test evidence.

The everyday goal is simple. Someone joining a call should be able to choose headphones, check that the right microphone is picking up their voice, and turn down music without leaving the call. If a device disconnects, they should know where the audio went and how to get it back.

Use [macOS Control Center](https://support.apple.com/guide/mac-help/quickly-change-settings-mchl50f94f8f/mac) as a reference for quick access and recording indicators, [SoundSource](https://rogueamoeba.com/soundsource/) for app controls, and [Loopback](https://rogueamoeba.com/loopback/) for virtual routing. Keep advanced work in Mixer and Routing.

**Design baseline for every phase** — preserve the current Tributary GUI. Borrow workflow ideas from other apps and use Tributary's own controls, layout, theme and gestures to deliver them. Follow the [UI consistency guide](ui-consistency.md) when designing each surface and complete its [review checklist](ui-consistency.md#review-checklist) alongside the phase's functional acceptance checks.

## Delivery order

| Phase | What the user can do | Build on |
| --- | --- | --- |
| [0. Componentization and design system](#0-componentization-and-design-system) | Keep familiar controls, gestures and saved layouts as features move into shared components | Current Mixer and Routing, shared theme, controls and GUI model |
| [1. Everyday controls](#1-everyday-controls) | Adjust volume from the tray, recognize devices and resolve common failures | Live app and stream controls, shared GUI model, tray launcher |
| [2. Desktop integration](#2-desktop-integration) | Use media keys and predict where audio goes after a device change | Default device selection, app destinations, shortcut backends |
| [3. Microphones and recording](#3-microphones-and-recording) | Check, mute and process a microphone and see who is recording | Input selection, virtual microphones, routing meters |
| [4. Bluetooth, alerts and scenes](#4-bluetooth-alerts-and-scenes) | Understand headset quality changes and switch between saved setups | WirePlumber policy, device preferences and application identity |
| [5. Professional audio](#5-professional-audio) | Align outputs, inspect latency and loudness, process individual apps and route multichannel audio through studio interfaces | Channel mapping, output EQ, limiter, CLI loudness measurements |

## 0. Componentization and design system

Prepare the existing GPUI controls for reuse before building Quick Mixer. Migrate one control family at a time in its current location, comparing each change with the [visual references](ui-consistency.md#visual-references). Keep the current appearance, gestures, saved settings and audio behavior throughout this phase. The desktop volume scale change belongs in phase 1.

### Component boundaries

| Layer | Responsibility | Example |
| --- | --- | --- |
| Layout primitives | Arrange children using shared spacing, alignment, sizing and overflow rules. Keep them independent of audio state and the root `View`. | A labeled row gives spare space to the label and keeps the trailing switch or mute button reachable. |
| Shared UI components | Render values and handle pointer, keyboard, focus and accessibility behavior. Accept typed inputs and callbacks independent of the root `View`. | A slider takes a value, range and orientation and reports edits and cancellation. |
| Audio controls | Bind components to a target, read capabilities and pending values from the [shared model](../../crates/gui/src/service.rs), format units and issue commands. | An app volume control uses the same application key and gain behavior for a horizontal rail or vertical fader. |
| Workspaces | Arrange controls and own local presentation state. | Mixer owns EQ history and fader scrolling. Routing owns cable selection and patching. Quick Mixer will own popover focus and dismissal. |

### Layout primitives and inline styling

Start with the layouts already repeated across the GUI. Extract each pattern together with its existing uses so the first comparison is against a working screen.

- [x] [Capture the current layouts](ui-consistency.md#comparing-layouts). Move the [row, column and text helpers](../../crates/gui/src/ui.rs) into shared modules. Give recurring gaps, insets, corner radii, control heights and text styles names alongside the [theme](../../crates/gui/src/theme/metrics.rs). Preserve the existing values and scaling behavior.
- [x] Share the [Mixer header and master bar](../../crates/gui/src/mixer.rs) layout. Both repeat the same padding, gap and shrinking rules. Let the caller choose the separator edge and supply the controls.
- [x] Extract the repeated app and stream balance rows in the [channel menus](../../crates/gui/src/mixer/console.rs). Reuse their label and trailing control arrangement in [Settings](../../crates/gui/src/appearance_settings.rs), preserving the taller rows and optional description there.
- [x] Apply the [layout guidelines](ui-consistency.md#layout-primitives) to repeated panel frames, section headers, separators and action groups. Keep specialized geometry local. Migrate existing screens before composing Quick Mixer.

**Layout check** — show the compact menu row and the taller settings row side by side in the gallery. Test a long label and a narrow container. The trailing control must stay visible and operable. Compare both screens with their original captures and verify that the shared spacing and alignment rules now have a single definition.

### Controls and workspace state

- [x] Decouple [actions, switches, icons and tooltips](../../crates/gui/src/controls.rs) from `Context<View>` where they depend on it. Reuse the existing menu and focus behavior in the device picker and channel menu.
- [x] Consolidate dial rendering and gestures while keeping balance, gain and Q ranges, sizes and reset values configurable. Share mute buttons, sliders and status indicators across surfaces. Make slider orientation independent of the audio target. Preserve the distinction between native playback commands and saved route edits.
- [x] Move [workspace-specific state](../../crates/gui/src/workspace.rs) out of the [root view](../../crates/gui/src/main.rs). Instantiate EQ and patching resources only in the workspaces that use them. Keep one configuration writer, one live status watcher and one ordered mixer command queue across windows.
- [x] Build a [developer component gallery](ui-consistency.md#component-gallery) using the production controls and repeatable sample data. Show default, hovered, focused, muted, disabled, read-only and disconnected states across the [appearance modes](ui-consistency.md#state-and-feedback).
- [x] Add [visual regression checks](ui-consistency.md#comparing-layouts) for the gallery and representative Mixer and Routing layouts. Fix the viewport, scale, fonts and sample levels for each comparison. Review unexpected differences before updating reference images. Retain interaction tests for keyboard steps, drag cancellation, resets and focus restoration.

**Acceptance** — compose a compact output picker and an app row with a horizontal volume rail, mute button and balance menu in the gallery. They must work without constructing the full editor or copying its drawing, gesture or formatting code. Confirm that the same app control still works vertically in Mixer. Run the [UI review checklist](ui-consistency.md#review-checklist) and the [isolated editor and density checks](../audits/performance-and-state.md#reproduction) against both existing workspaces before starting phase 1.

## 1. Everyday controls

**First user-facing milestone** — open Quick Mixer with a shortcut, adjust the current output, mute an app, and switch to a named device. Confirm each change in the full Mixer and in PipeWire. Include device priority and disconnect handling in the next increment before expanding DSP.

### Quick Mixer

Add a compact popover that opens from the tray or a global shortcut. Keep the shortcut and a launcher action available on desktops without a tray host. Where the host supports it, left-click opens the panel, scrolling changes output volume, and middle-click toggles output mute.

```text
Sound                                  Settings

Output       Headphones                       ▾
Volume       ━━━━━━━━━━━━━━━─────    74%   Mute

Input        Studio microphone                ▾
Level        ▂▃▅▆▃▂                         Mute

Applications
Waterfox     ━━━━━━━━━━━━━━━━────    80%   Mute
Discord      ━━━━━━━━━━━━────────    60%   Mute
Spotify      ━━━━━━━─────────────    35%   Mute

Open Mixer                         Open Routing
```

The sketch shows content order after phase 3. Use the existing device picker, horizontal volume rail, speaker button and channel menu from [Mixer](../screenshots/mixer-inline.png). Start with the input picker. Add the input meter and mute once the daemon exposes them.

- [x] Compose the popover from the controls exercised in phase 0. Keep positioning, row ordering and dismissal local to Quick Mixer. Reuse the shared audio commands, status and value formatting.
- [x] Put pinned and playing apps first. Keep rows stable under the pointer during a drag. Expand a row for destination, balance and individual streams.
- [x] Support keyboard navigation, Escape and dismissal on focus loss. Keep the mixer usable when a second window is already open.
- [x] Verify return of focus to the previous application on Wayland. The [private Mutter test](../../scripts/check-focus.py) checks that typing resumes in the original text field after Escape with Mixer both open and closed. Other compositor policies still need desktop smoke tests.
- [x] Let people assign device aliases and icons, hide unused endpoints and reveal hidden devices again. Keep the original hardware name in device details. Renaming a device must preserve its EQ, routes and shortcuts.

### Consistent volume

Playback controls use the cubic scale supported by [WirePlumber's mixer API](https://pipewire.pages.freedesktop.org/wireplumber/library/c_api/audio_mixer_api.html) and [wpctl 0.5.21](https://raw.githubusercontent.com/PipeWire/wireplumber/0.5.21/src/tools/wpctl.c). On that scale, 50% means a linear gain of 0.125.

- [x] Share one conversion for desktop output, app and stream controls. Display `100 × cbrt(gain)` and convert edits back with `(percent / 100)³`. Keep full precision until display. Preserve the SDK's linear units, saved routing gains and DSP math.
- [x] Provide fine steps, an optional dB readout, an explicit boost region above unity and a configurable maximum. Preserve existing gain limits when changing scales. Opening an updated client must leave playback levels untouched.

### Recovery and diagnostics

- [x] Translate known failures into plain language and an appropriate action. For example, offer **Choose output** when a device disconnects. Say **Reconnecting** only while the service is retrying. Put the underlying D-Bus error in expandable diagnostics.
- [x] Add **Why can't I hear anything?** Trace the selected app through its actual destination, overrides, mute and gain, virtual connections, output and hardware availability. Highlight the first confirmed problem and offer a reversible fix.

**Acceptance** — compare 0%, 25%, 50%, 75% and 100% against `wpctl` on a stereo test sink. Change volume externally while both windows and the popover are open. All views must converge without a jump in playback. Repeat with many streams starting and stopping and verify that a drag never changes another app.

## 2. Desktop integration

- [x] Add separate ordered preferences for inputs and outputs. Allow automatic switching on connect, restoration on disconnect and **Never select automatically**. Respect explicit stream pins and manual desktop selections.
- [x] Save an associated microphone, starting volume and maximum volume per output alongside the existing per-output EQ and limiter. Apply defaults once on a confirmed Tributary switch. Use PipeWire node names to distinguish devices with identical display names.
- [ ] Distinguish ports that share one USB node. Expose a preferred sample rate only where supported.
- [x] Offer pause-on-unplug for compatible players through WirePlumber’s session setting. Use the desktop policy value in Settings and the CLI. The private MPRIS check distinguishes output removal from normal capture handoffs.
- [ ] Offer an optional policy to keep private playback off speakers. Show the active fallback and why it was selected. Verify actual behavior during hot unplug before promising that audio stays private.
- [x] Add shortcuts for output volume, fine adjustment, mute, cycling inputs and outputs, and Quick Mixer.
- [x] Provide a shortcut for muting the selected physical input.
- [ ] Offer focused-app mute only when the desktop can identify the target reliably.
- [ ] Provide an optional on-screen display with device name, volume and mute state. Allow desktop keybindings and overlays to remain in control. Offer opt-in software volume for fixed-level digital outputs when the playback path supports it.

**Acceptance** — unplug and reconnect USB headphones during playback, attach HDMI, suspend and resume, and change the default from another client. Check actual audio at each destination, including a pinned app. One keypress should produce one volume step and one overlay. Test with and without a tray host.

## 3. Microphones and recording

- [x] Show native input gain and mute in both input pickers and a direct mute action in Quick Mixer.
- [x] Add an opt-in peak and clipping meter and a three-second, in-memory recording test to both input pickers. Close the input before playback. Identify each muted hardware source separately from connected virtual mixes.
- [x] Mute all connected physical inputs, report unavailable controls and offer **Unmute all** in the picker once every input reports muted. Keep the global mute shortcut one-way.
- [ ] Add push-to-talk. On lost key release or disconnection, return push-to-talk to its muted state.
- [x] Show active capture clients and the sources they receive. Pair icons and labels with orange for microphone capture, purple for system audio capture, red for mute and gray for inactivity. Show capture and mute independently when both apply. Exclude Tributary's own metering taps and label unidentified clients. PipeWire activity shows observable connections and cannot establish system-wide permission enforcement.
- [ ] Offer **Raw**, **Natural**, **Voice Isolation** and **Broadcast** presets. Expose noise suppression, echo cancellation with a playback reference, gate, compressor, voice EQ and optional sidetone. Keep an unprocessed path available and prevent monitoring feedback.

**Acceptance** — run a call client and recorder simultaneously, with one using a physical microphone and the other a virtual mix. Verify the named clients, measured audio, mute scope and indicator cleanup when either quits. Measure processing delay and confirm that bypass restores the raw signal. Keep microphone tests local and discard temporary audio after use.

Design references include Apple's [Sound settings](https://support.apple.com/guide/mac-help/change-sound-settings-on-mac-mchl9777ee30/mac) and [Mic Modes](https://support.apple.com/guide/mac-help/use-mic-modes-on-your-mac-mchle82b42f0/mac).

## 4. Bluetooth, alerts and scenes

- [ ] Show battery, codec and active headset profile when available. Explain a quality change when an app opens the headset microphone. Offer a separate microphone and restore high-quality playback when the last relevant capture ends. Respect [WirePlumber's Bluetooth and route policies](https://pipewire.pages.freedesktop.org/wireplumber/daemon/configuration/settings.html).
- [x] Group identifiable notifications and event streams under **System Sounds** by default, with an option to turn grouping off. Provide independent level, mute, output, preview and exclusion from application sources. Explain the limitations of mixed playback and whole-output recording.
- [ ] Let users save named scenes, preview which settings will change, activate them manually or by shortcut, and undo the change. Add opt-in triggers for app launch, microphone capture, docking, headset connection and screen sharing where observable.

| Example scene | Output | Input | App and alert behavior |
| --- | --- | --- | --- |
| Music | Desktop DAC | Studio mic | Music EQ, Spotify 80%, alerts 30% |
| Gaming | Headphones | Headset mic | Game EQ, Discord 85%, Spotify 20%, alerts muted |
| Meeting | Headphones | Studio mic | Voice isolation, music and alerts muted |

**Acceptance** — start a call during a game, manually change the music level, then end the call. Restore the game's settings except for the user's newer edit. Repeat with two capture clients and a headset disconnect. Show which rule is active and let the user suspend it.

## 5. Professional audio

- [ ] Add multi-output groups, speaker layout and channel tests, per-output delay adjustment, clock and drift status, sample rate and buffer controls where supported. Distinguish measured hardware latency from the graph's buffer duration. Use [Audio MIDI Setup](https://support.apple.com/guide/audio-midi-setup/set-aggregate-device-settings-ams094c7edb4/mac) as a workflow reference.
- [x] Bring the [CLI loudness measurements](../audits/output-loudness.md) into Mixer with momentary, short-term and integrated LUFS, true peak, reset and an explicit measurement point.
- [ ] Revisit application and stream EQ after resolving the [filter ownership and playback continuity failures](../audits/stream-eq-insertion.md). Preserve filters owned by other clients and keep explicit output pins intact.
- [x] Select individual input channels or stereo pairs and send separate mixes to named PipeWire outputs from Mixer and Routing. The private `--devices` test records independent signals on two pairs before and after a simulated disconnect. Mappings use node names and ordered port indices.
- [ ] Verify **Focusrite**, **RME** and **Universal Audio (UA)** interfaces in Mixer and Routing on physical hardware. Show model-specific controls such as preamp gain, direct monitoring and loopback in device details when Linux exposes them. Clearly distinguish hardware monitoring from listening through Tributary.

**Acceptance** — record independent outputs over a long session and report skew, drift, dropouts and measured latency. Compare the GUI meters with the CLI using the same signal and interval. Exercise effect insertion, bypass, process termination and recovery with concurrent pinned streams.

**Interface acceptance** — verify at least one physical model from each manufacturer. Send distinct signals through each advertised channel, check simultaneous capture and playback, then reconnect the interface and verify the same assignments in both windows. Publish results by model, generation and connection type, listing verified audio paths, hardware controls and known limitations separately.

## Shared state and verification

Keep the [existing synchronization contract](../audits/performance-and-state.md#synchronization-contract) across every phase.

1. **Persist intent in the daemon.** Store aliases, preferences, pins and scenes with revision checks. Keep live PipeWire IDs, meter samples, temporary overrides and drag state out of saved configuration.
2. **Display confirmed state.** Mixer, Routing and Quick Mixer share the GUI model. Tray actions, shortcuts, overlays and CLI clients use the same daemon commands and status. Track pending actions separately from observed routes and levels. Refresh on external changes and reconnects.
3. **Respect ownership.** Let WirePlumber manage the graph. Apply an explicit stream destination ahead of an app preference, then use the device default. An automation should release only settings it still owns. Explain when desktop policy or a locked stream prevents a change.
4. **Protect playback.** Coalesce rapid edits, stop unnecessary meter subscriptions when panels close and keep storage, IPC and analysis off the audio thread. Compare command latency, measured audio continuity and UI responsiveness against the [large-graph baseline](../audits/performance-and-state.md#measurements).
5. **Verify at the output.** Use the [private test suite](../../scripts/test-isolated.sh) for repeatable playback and GUI tests. Also exercise physical USB, Bluetooth and display audio on supported desktops. Include a continuous master pan drag through both stops, a center reset and comparison with hardware readback. A successful command reply alone cannot confirm what the listener hears.
