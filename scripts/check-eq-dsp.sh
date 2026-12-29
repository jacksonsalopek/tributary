#!/bin/sh
# Same optimizer, architecture baseline and renderer as the native archives.
set -eu
cd "$(dirname "$0")/.."
zig=${ZIG:-zig}
src=crates/daemon/src/dsp_test.zig
case "${1:-}" in
    "") mode=${TRIBUTARY_ZIG_MODE:-safe} ;;
    --bench) mode=${TRIBUTARY_ZIG_MODE:-fast} ;;
    *) echo "Usage: $0 [--bench]" >&2; exit 2 ;;
esac
case "$mode" in
    fast|safe) ;;
    *) echo 'TRIBUTARY_ZIG_MODE must be safe or fast' >&2; exit 2 ;;
esac
"$zig" test -lc -O "$mode" -mcpu=baseline -fllvm "$src"
if [ "${1:-}" = --bench ]; then
    "$zig" run -lc -O "$mode" -mcpu=baseline -fllvm "$src"
fi
