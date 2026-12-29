# Running a large DSP refactor with an LLM

Give the model an observable destination, a working example and a way to reject its own changes. Keep those in the repository so a fresh session can continue the migration. A release number alone leaves the model to guess which behaviors matter.

## What to borrow from Angular

Suppose the goal is to build a successor to AngularJS. Pick an example application whose observable behavior must survive, such as a searchable list with a detail view, a shared service and an editable form. Record what happens on input, navigation, failed saves, cancellation and teardown. Specify a replacement component model with explicit inputs, outputs, service ownership and lifecycle. Ask for the smallest runtime and compiler path that can run the detail view. Test the old and new views against the same scenarios.

Now migrate the parent view and the service. Make each boundary explicit. Who owns each element, which injector supplies the singleton, and when does each listener go away? Angular's [UpgradeModule](https://angular.dev/api/upgrade/static/UpgradeModule) illustrates how both frameworks can coexist while that work proceeds. After several examples reveal a repeatable transformation, turn it into a migration with fixtures and a second-run check. [Angular 6's update tooling](https://blog.angular.dev/version-6-of-angular-now-available-cc56b0efa7a4) illustrates this later step. A tool that updates dependencies and runs migrations needs a target architecture to migrate to.

That is a way to reproduce capabilities. Reproducing every historical design decision would need historical specifications, source and compatibility tests for each release.

## The loop for each change

1. **Map ownership.** Trace one real input from the public API to the observable result. Identify mutable state, lifetime, timing and the smallest boundary behind which two implementations can run.
2. **Choose the architecture.** Ask for competing designs, including one that moves responsibility across an existing boundary. Evaluate each against the same workloads, compatibility requirements and failure cases. Draw the dependency order and pick a first change that can disprove the chosen design cheaply.
3. **Write the acceptance test first.** For behavior to preserve, replay identical inputs against both implementations. For a deliberate correction, derive the expected output independently and show where the original fails. Fix workloads, units and tolerances before tuning.
4. **Replace one path.** Make the production caller and the test use the same entry point. Keep a working fallback until every affected layout is covered. Separate structural changes, intentional behavior changes and mechanical conversions in review.
5. **Try to falsify the result.** Exercise transitions, partial input, low and high rates, and failures. Compare tail cost, deadlines and resource use on equivalent builds. Investigate any unexpected change even if the average improved.
6. **Cut over and leave evidence.** Remove redundant dispatch once both paths agree. Retain the smallest useful reference, the failing fixture, the commands and results. Record any unresolved limit and the next independently testable step.

Use separate prompts for design, implementation and review. Give the reviewer the original acceptance criteria, the diff and the raw measurements. Ask which requirements lack evidence and which counterexample would invalidate the design. Feed that counterexample back into the next test.

## Applying it to Tributary

The [SDK](../../crates/sdk/src/mixer/equalizer.rs) defines the response and processing delay. The [Rust designer](../../crates/daemon/src/engine/equalizer.rs) prepares coefficients and taps. The [PipeWire adapter](../../crates/daemon/src/equalizer.zig) negotiates and bounds planes, then sends them through [one block renderer](../../crates/daemon/src/dsp.zig), the limiter and metering. The control loop owns preparation and reclamation. The audio callback owns live histories. No allocation, locks, file access or graph queries belong in the renderer.

| Change | Independent check | Decision |
| --- | --- | --- |
| Share the block renderer with the [native probe](../../crates/daemon/src/dsp_test.zig) | Keep callback size, sample order, rate, channel positions and publication schedule fixed | Both call sites use `Processor.render`. PipeWire buffer handling stays in the adapter. |
| Apply output trim at graph rate | Compare every frame to a 5 ms linear amplitude ramp, including a partial FFT hop | One live plan for trim. A changed filter still needs a transition between plans. |
| Pair linked channels and compact the resampler | Compare five linked planes to independent mono processors at 1× through 8×. Verify actual delay, response and distortion through private loopback. | Keep scalar rendering for odd or incomplete pairs. Preserve the existing f64 arithmetic and half-band taps. |
| Port the native audio code to Zig | Replay the same inputs and coefficients, then compare C and both Zig optimization modes in the [benchmark](../audits/output-eq.md#zig-port). Check the graph separately. | Keep the C ABI and checked adapters. Select fast mode for the release renderer. Leave filter preparation with the existing control loop. |
| Reuse the prepared curve on preamp edits | Time publication separately from callback and sink response. Change the curve during a fade, then change trim before playback claims it. | Retain the compensation in dB. Update gain on the waiting plan or ramp the playing plan. Skip exactly silent matrix paths. |

The [measurements and reproduction commands](../audits/output-eq.md#reproduction) separate the native render cost from graph scheduling and control latency. A faster block does not establish a shorter hardware round trip.

One useful counterexample came from the 192 kHz run. A 5 ms fade lasts 960 frames, so several 256-frame publications can arrive before it ends. Skipping a repeated bank changed the block on which a later filter edit took effect. Restricting reuse to actual trim changes restored the reference output.

## Example prompt for control-side preparation

> Investigate the cost of preparing Linear Phase · High during trim edits. Trace a single preamp edit from the saved configuration to the first changed PCM. Benchmark 24 bands at 48 kHz with 256-frame blocks, including a targeted stereo curve and automatic headroom. Separate plan construction, durable acknowledgement, callback cost and sink response. Keep the serialized settings, reported delay, exact delayed bypass and post-filter 5 ms trim ramp. Demonstrate a measurable bottleneck before changing ownership. If preparation dominates, prototype reuse on the control side. Show that a pending filter edit followed by trim, a rate change and a shutdown cannot drop the filter, reuse freed storage or publish stale telemetry. Run the native test and private rate and quality suites. Report the comparison, any regression and the smallest rollback.

The [control-side measurements](../audits/output-eq.md#control-side-trim-preparation) showed why each interval matters. Trim reuse removed almost all publication cost, but steady playback got slower in the first two trials. Skipping matrix paths with zero crossfeed brought playback back below the baseline. A test with a tiny nonzero tap guards against discarding quiet signals.

The ownership decision was to keep the plan in its existing slot. A published plan can still be waiting behind a fade. The writer can withdraw that slot and change its gain before playback claims it. Once claimed, only the audio thread touches the live plan. To isolate a future regression, disable the gain-only branch in `tributary_eq_set` to force full preparation and repeat the same profile with the FIR implementation held fixed.
