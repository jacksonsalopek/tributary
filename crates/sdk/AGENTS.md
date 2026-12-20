# Tributary SDK

## Keep clients compatible

- Treat the public Rust API, [D-Bus proxies](src/lib.rs), JSON payloads and saved [configuration](src/model.rs) as separate compatibility surfaces. Check the [daemon implementation](../daemon/src/main.rs), blocking and asynchronous clients, CLI and GUI when changing a contract.
- Prefer additive changes. Preserve serialized field names, enum tags, D-Bus signatures and existing meanings. For new fields choose defaults that reproduce previous behavior when absent. Check public Rust struct literals and exhaustive matches as well as deserialization.
- Keep shared validation in `Config::validate` and the relevant model types. Preserve float round trips for EQ edits. Plan explicit migration and recovery for incompatible schema changes.

## Preserve meaning

- Document units, ranges, channel order and index bases at the API boundary. [Playback gain](src/mixer.rs) is linear amplitude. Balance runs from −1 to +1. Preserve the difference between an unavailable control, zero gain and mute.
- Keep stream keys opaque and scoped to the stream lifetime. Save only supported persistent application identities for output preferences. Keep per-stream overrides out of saved policy.
- Distinguish the saved revision from confirmed live routes. Subscribe before reading initial state and fetch current state after coalesced invalidations. Keep fallbacks for older daemons specific to the unsupported capability.

## Verify

Run `cargo test --locked -p tributary-sdk`. For payload changes, exercise an older payload, a current round trip and invalid inputs. For public API changes run `cargo test --locked --workspace` and build affected consumers. Exercise changed D-Bus calls with the [private integration harness](../../scripts/AGENTS.md).
