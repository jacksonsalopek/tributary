# Per-stream EQ insertion on PipeWire

December 13, 2026. Per-application EQ inheritance and live stream overrides remain deferred. Two streams can run different native biquads before the output mix. The tested insertion methods failed release criteria for preserving existing processing or recovering a pinned route after the effect owner exits.

## Reproduce

Build the daemon and CLI with `cargo build --locked -p tributaryd -p tributaryctl`, then run `scripts/test-isolated.sh --stream-eq-audit`. The harness starts private D-Bus, PipeWire and WirePlumber sessions with hardware discovery disabled. The reference run used PipeWire 1.6.12, WirePlumber 0.5.21, 48 kHz and a 256-frame quantum. Two simultaneous streams sharing an application name played 1 kHz tones on opposite channels of a software sink. The recorder connected to the sink's monitor ports. [Audit fixture](../../scripts/check-stream-eq-topology.py)

## In-stream adapter

The native `audioconvert.filter-graph.N` parameter accepts a graph of built-in biquads. It applies the EQ inside the selected stream with its original PipeWire links in place. Each control operation below came from a separate short-lived `pw-cli` process.

| Operation | Left peak, stream A | Right peak, stream B |
| --- | ---: | ---: |
| Direct playback | 0.125000 | 0.125000 |
| Existing controller puts a −6 dB bell on A and exits | 0.062648 | 0.125000 |
| A second controller writes a −12 dB bell at the same order on A | 0.031399 | 0.125000 |
| Put a separate −3 dB bell on B | 0.031399 | 0.088493 |
| Both new settings cleared, existing −6 dB controller's graph already overwritten | 0.125000 | 0.125000 |

On this version, enumerating native `Props` returns an empty unnumbered graph description even while the −6 dB filter is audible. Control ports expose parameters such as frequency and gain, but do not identify the order a controller owns or reproduce its original graph. Writing the same order replaces its occupant. The adapter retains the graph after its writer disconnects. A randomly chosen order reduces the probability of replacement and still leaves an effect in the client after an unclean daemon exit. [PipeWire 1.6.12 adapter enumeration and graph replacement](https://github.com/PipeWire/pipewire/blob/1.6.12/spa/plugins/audioconvert/audioconvert.c)

## Separate filter inlet

Tributary's existing output smart filter matches a destination. Every eligible stream linked to that destination can enter the same chain. Making a smart filter targetable permits explicit entry to that chain. Per-producer isolation requires an additional ownership mechanism. [WirePlumber smart filter policy](https://pipewire.pages.freedesktop.org/wireplumber/policies/smart_filters.html)

The fixture also tested a separate, already-running unity loopback with its playback side connected to the physical test sink. A metadata move sent only stream A to its inlet. The native graph showed exactly one destination for A after the move. Recordings captured runs of 256–512 consecutive near-zero left samples across the move in repeated runs, about 5.3–10.7 ms. Both channels reached 0.125000 after settling. The installed linking policy removes the old link before preparing its replacement. [WirePlumber linking policy](https://pipewire.pages.freedesktop.org/wireplumber/policies/linking.html)

Both producers had pinned the original sink and set `node.dont-fallback=true` and `node.linger=true`. Killing the inlet owner left A alive, unlinked and silent while B continued at 0.125000. Clearing the temporary `target.object` metadata left a legacy `target.node=-1` in this session. Explicitly selecting the original physical destination restored A at 0.125000. Tributary already uses the same target metadata during capture mute, so an independent EQ redirect would also have to participate in that restoration protocol.

## Implementation gate

Evaluate a session-manager-owned insertion with explicit effect ownership, cleanup on owner loss and verified transitions into and out of processing. Exercise foreign graphs, pinned and unpinned streams, capture mute and service or policy loss before exposing app or stream editing. These measurements cover the installed native adapter and a target-metadata loopback on software endpoints. Physical devices, other policy versions and a session-manager-owned implementation remain unverified.
