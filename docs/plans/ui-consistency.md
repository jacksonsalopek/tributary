# Tributary UI consistency guide

Use the current Mixer and Routing windows as the design baseline for every phase of the [desktop audio roadmap](desktop-audio-ux.md). This guide puts the [repository UX rules](../../AGENTS.md#ux-rules) into practice. A person who knows how to mute an app, reset a dial or identify a disconnected monitor should be able to do the same thing in a new view without learning another convention.

## Visual references

| Reference | What to preserve |
| --- | --- |
| [Mixer with inline faders](../screenshots/mixer-compact.png) | A centered app icon toggles mute. A crossed-out speaker marks muted channels. Master controls stay visible. |
| [Narrow Mixer with a channel menu](../screenshots/mixer-compact-menu.png) | A complete channel beside the EQ, navigation above the strip, app name in the anchored menu, flat balance dial and a checkmark on the selected row |
| Narrow Routing with [sources](../screenshots/routing-sources-narrow.png) and [monitors](../screenshots/routing-monitors-narrow.png) | Facing jacks, visible cables and independent scrolling on either side of the connection |
| [Connected monitor](../screenshots/monitor-connected.png) and [disabled monitor](../screenshots/monitor-disabled.png) | Aligned channel labels, jacks and meters, neutral monitor icons, dimmed inactive routes |
| [Custom light appearance](../screenshots/appearance-custom-light.png) and [Minimal color](../screenshots/appearance-minimal.png) | Theme contrast, spacing and control hierarchy across appearances |

Use each image for the details listed. Some older screenshots predate the current dial and connection colors. Resolve differences against the running GUI and the shared controls below.

## What deserves space

Decide what someone needs to see while listening, what changes their next action and what they can inspect on demand. Check the composition with one channel and with the same treatment repeated across a full mixer.

| User need | Treatment |
| --- | --- |
| Adjust something frequently | Keep the control and its value together. The fader handle already carries its percentage. Preserve space for the graph and the signal path. |
| Discover an extra action | Use a recognizable affordance with hover and keyboard focus feedback. Open details beside the control and restore focus on dismissal. |
| Notice a consequential change | Show a concise, persistent cue on the affected item while the condition holds. Keep capture, mute and unexpected destinations apparent even with menus closed. Reserve a window-wide notice for a window-wide problem. |
| Understand or reverse a change | Explain the effect in plain language and offer the relevant action in context. Preserve the user's place when opening another workspace. |

**Example for a future Mixer change** — An app can feed a virtual device while Routing suppresses direct playback. Clicking the app icon still controls the app's own mute. If suppression is confirmed, use a distinct cue on that strip. Opening it could show **Direct playback muted by Broadcast Mix** and **Show in Routing**. Clear the cue when direct playback returns. Avoid adding a permanent status row to every strip or claiming silence when an active monitor could still carry the mix.

## Layout primitives

During [phase 0](desktop-audio-ux.md#layout-primitives-and-inline-styling), use small GPUI helpers that accept children and return composable elements. Start with the existing row and column defaults, including minimum widths. Choose where a rule belongs by asking what should change together.

| Rule | Where it belongs |
| --- | --- |
| Recurring spacing, insets, radii, type and control sizes | Shared theme values. Preserve the difference between font-relative spacing and fixed geometry. |
| Child alignment, gaps, shrinking, truncation and wrapping | The row, column or group that arranges the children. Let a flexible label shrink before a fixed action. Give each gap one owner so nested groups do not double the spacing. |
| Surface fill, border, corners and internal padding | A shared panel or bar when several surfaces use the same treatment. Keep ordinary separators distinct from the [draggable divider](../../crates/gui/src/layout.rs) with its larger hit area. |
| Available width, pane order, breakpoints and scroll position | The containing workspace. Keep EQ coordinates, cable endpoints, fader measurements and off-screen row calculations with the features that use them. |

Use a named compact or standard variant when the same arrangement needs different density. Keep a one-off constraint inline when it explains how a particular child fits. If two callers repeat a chain of overrides, move that combination into the shared helper. Avoid wrapping every individual GPUI style call.

## Reuse existing controls

| Area | Implementation and behavior |
| --- | --- |
| Surfaces and text | Use the [resolved palette](../../crates/gui/src/theme.rs) and existing [row, column, heading and subdued text helpers](../../crates/gui/src/ui.rs). Keep thin borders, flat surfaces, compact spacing and restrained accents. Reserve prominent text for the active workspace or device. |
| Actions and menus | Use [shared controls and SVG icons](../../crates/gui/src/controls.rs) and [Mixer menus](../../crates/gui/src/mixer/menu.rs). Standard icon buttons use a 16 px glyph in a 30 px target. Keep the focus ring, hover treatment, checked selection and short tooltips. Suppress hints during drags. |
| Volume | Use the [volume control](../../crates/gui/src/volume.rs) for horizontal rails and [faders](../../crates/gui/src/volume/fader.rs) for vertical strips. Retain the unity mark, percentage readout, double-click reset to 100%, keyboard steps and Escape cancellation. Use one desktop volume conversion across clients. Label routing gain separately where the scales differ. |
| Dials | Use the [28 px balance dial](../../crates/gui/src/mixer/balance.rs) with a flat arc, center mark and adjacent editable value. Keep 100L through C to 100R, horizontal or vertical drag, Ctrl for fine movement and double-click to center. [EQ band controls](../../crates/gui/src/equalizer/band.rs) reset gain to 0 dB and Q to the filter shape's default on double-click. |
| Layout | Keep the [84 px strips](../../crates/gui/src/mixer/console.rs), horizontal scrolling, automatic stacking and **Keep faders beside EQ** preference. Preserve [divider](../../crates/gui/src/mixer/split.rs) positions for each layout. Extra width goes to the graph before widening strips. |

When a new surface needs a variation, extend the shared component or extract the common behavior first. Keep a single definition of each gesture, status and value formatter. Leave platform-owned tray menus and notifications to the desktop while matching Tributary's labels and actions.

## State and feedback

- **Appearance** — follow Light, Dark, Match, system themes and custom accents. Apply changes to all open surfaces immediately. Minimal color keeps controls neutral, EQ band identities distinct, VU meters solid and warnings legible.
- **Service** — reuse the same label and dot in every view. Waiting is gray, connecting and applying are amber, connected is green and errors are red. Keep these independent of the user's accent.
- **Monitoring** — a confirmed connection has a white speaker even when silent or muted. An unavailable, unwired or disabled monitor has a gray slashed speaker. Keep the contrasting backing on light surfaces. Explain the specific state in the hint.
- **Capture** — keep microphone use, system audio capture and mute distinct from connection status. Pair color with an icon and text. A muted microphone can still have an active recording client.
- **Editing** — show movement immediately, then reconcile with the [shared model](../../crates/gui/src/service.rs). Keep the row, focus and drag target stable through updates. If the target disappears, cancel the gesture. Explain any rejected edit in plain language and keep technical details in Diagnostics.

## Applying the guide to each phase

| Phase | How to apply the shared controls |
| --- | --- |
| [Componentization and design system](desktop-audio-ux.md#0-componentization-and-design-system) | Compare each extracted control with its original in Mixer or Routing. Exercise it independently in the gallery before using it in Quick Mixer. |
| Quick Mixer | Use the existing device picker, master rail and mute action. Keep destinations and balance inside the app menu. Opening either full window preserves its selection and layout. |
| Desktop integration | Put ordering and fallback rules in Settings. The volume overlay echoes the same device icon, name, value and mute state as Mixer without taking keyboard focus. |
| Microphones | Mirror the output picker, level meter and mute action. Place processing controls behind the selected input's details. |
| Bluetooth and scenes | Show the active device or scene by name. Put codecs, rule precedence and individual overrides in details. Use the existing notice pattern for a device change with a recovery action. |
| Professional audio | Keep detailed metering, clock settings and routing tools in the relevant full view. Preserve the space available for the EQ and faders when those tools are closed. |

## Component gallery

Run `cargo run --locked -p tributary -- --gallery` with a debug build. The [gallery](../../crates/gui/src/gallery.rs) uses a fixed in-memory mixer and the [compact playback controls](../../crates/gui/src/compact.rs). It starts independently of the editor. Audio and appearance changes stay in the preview.

Try changing outputs, adjusting a horizontal app slider and muting Browser. Open the Music menu and drag or reset Balance. Use Tab, arrow keys and Escape to check focus and cancellation. The lower panel compares a long menu label and a taller settings row with linked switches. Switch between Dark, Light, Minimal and Violet to check contrast.

## Comparing layouts

Run the following from the repository root before and after a layout change. Choose new capture directories each time. The harness starts a private audio session and Xvfb display with a silent player, a stereo sink and a connected monitor. It also captures the gallery with keyboard focus, hover, an open balance menu and four color treatments. It checks settled window pixels and lists differences for review. Keep the host fonts, display scale and renderer the same for both runs. The [editor test dependencies](../audits/performance-and-state.md#reproduction) include ImageMagick and a working Vulkan renderer.

```sh
cargo build --locked --workspace
scripts/test-isolated.sh --visuals /tmp/tributary-before
# Make the change and rebuild.
cargo build --locked --workspace
scripts/test-isolated.sh --visuals /tmp/tributary-after /tmp/tributary-before
```

Set `GPUI_X11_SCALE_FACTOR=2` for high density and `TRIBUTARY_VISUAL_THEME=light` for a custom violet accent on light surfaces or `minimal` for Minimal color. Use a separate pair of directories for each combination. Inspect both windows and any changed detail before accepting a new reference.

## Review checklist

Use this checklist for each visible change. Record any intentional difference and its user benefit alongside the comparison.

- [ ] Look at the whole window with menus closed. Can someone find the primary control and recognize consequential exceptions? Open the details, resolve the exception and check that the original composition returns without shifting neighboring controls.
- [ ] Check for repeated inline layout rules. Verify the shared primitive in each affected screen, including long labels, trailing actions and nested spacing.
- [ ] Identify the shared component and the audio control that binds it to state, where applicable. For a new variant, add a gallery example and verify that existing uses keep their appearance and behavior.
- [ ] Compare before and after at the same size, theme and audio state. For a new surface, show it alongside the existing control it reuses. Check alignment, density, borders, type, icons and focus.
- [ ] Check the affected layouts at normal and high display scaling. For Mixer, include 820 × 690, 740 × 690 and 480 × 690 with inline mode on and off. For Routing, include 1180 × 760 and a narrow window. Try long names, no streams and an overflowing channel list.
- [ ] Inspect Light, OLED dark, a custom accent and Minimal color. Switch the theme while the surface is open. Verify that active, muted, disabled, idle, read-only and disconnected states remain distinguishable.
- [ ] Use mouse, keyboard and scrolling. Check Tab order, arrow navigation, Enter or Space activation, Escape cancellation, focus restoration, fine adjustments and reset gestures where applicable.
- [ ] Change the same device externally with multiple views open. Disconnect it during a drag and reconnect it. Check the displayed values against PipeWire, including after a rejected edit.
- [ ] Run `cargo test --locked -p tributary`. For changes to gestures or layout, use the [isolated editor and density checks](../audits/performance-and-state.md#reproduction). Add a repeatable check for new behavior and review the visuals separately.
