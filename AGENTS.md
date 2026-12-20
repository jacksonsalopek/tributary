# Working on Tributary

## Before editing

Before editing, read the guide for each directory the change touches, even when working from the repository root. The local guides supplement the shared rules below.

| Directory | Local guidance |
| --- | --- |
| [crates/gui](crates/gui/AGENTS.md) | GPUI components, layout, gestures and visual review |
| [crates/daemon](crates/daemon/AGENTS.md) | Real-time processing, PipeWire lifecycle and latency |
| [crates/sdk](crates/sdk/AGENTS.md) | Public interfaces, units, serialization and compatibility |
| [scripts](scripts/AGENTS.md) | Private audio sessions, reproducible tests and cleanup |

## Shared architecture and verification

- The daemon owns saved configuration and publishes the observed audio graph. The SDK defines the shared contracts. Mixer and Routing use one GUI model. Keep selection, scroll and dialogs local to each window.
- When changing a contract, follow it from its producer through the affected clients, including the CLI and tray. Check that a change in one client reaches the others without overwriting unrelated edits.
- The verification commands assume the repository root. Use the relevant local checks for focused work and the [workspace checks](README.md#verification) for changes across crates. Use the [isolated harness](scripts/AGENTS.md) for audio integration tests.

## UX rules

Apply these rules to changes that affect what people see, hear or control, including changes in the daemon, SDK and tray. For UI work, use the [UI consistency guide](docs/plans/ui-consistency.md) and its visual references. The [desktop roadmap](docs/plans/desktop-audio-ux.md) describes future work.

### Preserve the visual character

- Treat visual quality as part of correctness. Start from the current Mixer and Routing windows. Keep their compact proportions, aligned labels and controls, thin edges, flat surfaces and restrained accents. Leave breathing room around groups and keep the graph, faders and signal paths visually dominant.
- Put frequent actions on the object they affect. Reveal secondary controls in anchored menus or details. If a route redirects, captures or silences audio, make that clear on the affected item without relying on hover or color alone.
- Prefer the lightest treatment that communicates the effect clearly. Try an existing icon, value or label before adding another row, badge or banner. Give essential information more room when needed, then simplify the surrounding controls to restore balance.
- Keep small controls easy to operate. Give them generous hit areas, visible keyboard focus and clear hover feedback. Preserve contrast in light, dark and Minimal color modes. Use shared layout primitives, controls and theme values. Keep specialized geometry with the EQ, faders and cables.

### Preserve how the app works

- Keep everyday listening controls in Mixer and signal paths in Routing. When an action crosses windows, carry the relevant app or device with it. Keep each window's layout, scroll position and selection stable through live updates.
- Give direct, immediate feedback. Preserve familiar drag, fine adjustment, exact entry, keyboard, reset and cancel behavior where applicable. Keep the same target throughout a gesture. Cancel if it disappears.
- Use the [shared audio model](crates/gui/src/service.rs) and follow the [synchronization contract](docs/audits/performance-and-state.md#synchronization-contract). Reconcile edits with confirmed engine state. Distinguish service connection, wiring, signal activity, local playback and recording. A moving meter alone proves neither audibility nor recording.
- Make the scope and lifetime of edits clear, especially a saved app preference versus an override for one stream. Preserve undo and cancellation. When an edit fails, show the confirmed value, explain the audio impact near the control and offer a useful recovery action. Keep technical errors in Diagnostics.

### Review visible changes

Use the [review checklist](docs/plans/ui-consistency.md#review-checklist). Compare the ordinary view and the affected interaction or exceptional state at matching sizes and themes. Check a narrow window and a busy session. Look for lost alignment, competing emphasis, obscured controls and unexpected movement. Explain intentional visual changes and the benefit to the user. Report any checks you could not perform.
