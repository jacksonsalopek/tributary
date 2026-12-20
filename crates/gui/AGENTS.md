# Tributary GUI

Apply the [shared UX rules](../../AGENTS.md#ux-rules). Use the [visual references](../../docs/plans/ui-consistency.md#visual-references) and the running application to judge changes in context.

## Compose the interface

- Start with the [palette](src/theme.rs), [shared controls](src/controls.rs), [menus](src/mixer/menu.rs) and [dividers](src/layout.rs). Extend existing behavior before introducing a second implementation. Keep audio commands out of general layout helpers.
- Follow the [layout primitives guide](../../docs/plans/ui-consistency.md#layout-primitives). Give each gap one owner. Let long labels shrink before trailing actions. Share repeated styling and keep one-off geometry near its use.
- In [Mixer](src/mixer/console.rs), preserve compact 112 px strips, horizontal scrolling, inline and stacked layouts, saved splits and reachable master controls. In Routing, keep labels, jacks, meters and cable endpoints aligned as rows scroll or resize.
- Give small glyphs generous hit areas and visible keyboard focus. Preserve the [existing gestures and reset values](../../docs/plans/ui-consistency.md#reuse-existing-controls) and [status colors and monitor icons](../../docs/plans/ui-consistency.md#state-and-feedback). Make secondary actions discoverable by keyboard and pointer.

## Bind controls to live audio

- Use [service.rs](src/service.rs) for the shared writer, status watcher and ordered commands. Guard configuration edits with the document generation. Bind a gesture to a stable target key so a stream arriving or leaving cannot redirect the edit.
- Keep blocking work off the UI thread. Consume the newest meter frame and preserve the space occupied by off-screen rows without building every control.

## Verify

Run `cargo test --locked -p tributary` for GUI code. For visible changes use the [review checklist](../../docs/plans/ui-consistency.md#review-checklist). Compare matching captures of the whole window, including a narrow layout. For interaction or layout changes use the [private editor and density checks](../../docs/audits/performance-and-state.md#reproduction).
