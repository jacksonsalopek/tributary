#!/bin/sh
set -eu

if [ "${1:-}" != --isolated ]; then
    exec dbus-run-session -- "$0" --isolated
fi

sandbox=$(mktemp -d)
export XDG_RUNTIME_DIR="$sandbox/run"
export PIPEWIRE_RUNTIME_DIR="$XDG_RUNTIME_DIR"
export XDG_CONFIG_HOME="$sandbox/config"
export XDG_STATE_HOME="$sandbox/state"
export XDG_CACHE_HOME="$sandbox/cache"
mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME"
export GIO_USE_VFS=local
mkdir -p "$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d"
cat >"$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d/90-test.conf" <<'CONFIG'
wireplumber.profiles = {
  main = {
    monitor.alsa = disabled
    monitor.alsa-midi = disabled
    monitor.bluez = disabled
    monitor.v4l2 = disabled
    monitor.libcamera = disabled
  }
}
CONFIG
mkdir -p "$XDG_CONFIG_HOME/pipewire/pipewire.conf.d"
echo 'context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }' >"$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/90-test.conf"
pipewire >"$sandbox/pipewire.log" 2>&1 &
pipewire_pid=$!
daemon_pid=
policy_pid=
cleanup() {
    result=$?
    trap - EXIT
    if [ "$result" -ne 0 ]; then
        for log in "$sandbox"/*.log; do cat "$log"; done
    fi
    for pid in "$daemon_pid" "$policy_pid" "$pipewire_pid"; do
        if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || true; fi
    done
    for pid in "$daemon_pid" "$policy_pid" "$pipewire_pid"; do
        if [ -n "$pid" ]; then wait "$pid" 2>/dev/null || true; fi
    done
    rm -rf "$sandbox"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
wait_for_socket() {
    attempts=0
    until [ -S "$XDG_RUNTIME_DIR/pipewire-0" ]; do
        attempts=$((attempts + 1))
        [ "$attempts" -lt 100 ] || exit 1
        sleep 0.05
    done
}
wait_for_service() {
    attempts=0
    until target/debug/tributaryctl status 2>/dev/null | python3 -c 'import json, sys; sys.exit(not json.load(sys.stdin)["connected"])' 2>/dev/null; do
        attempts=$((attempts + 1))
        [ "$attempts" -lt 100 ] || exit 1
        sleep 0.05
    done
}
start_policy() {
    wireplumber >>"$sandbox/wireplumber.log" 2>&1 &
    policy_pid=$!
}
start_daemon() {
    target/debug/tributaryd >>"$sandbox/tributaryd.log" 2>&1 &
    daemon_pid=$!
}

wait_for_socket
start_policy
start_daemon
wait_for_service
pw-metadata -n settings 0 clock.force-quantum 256 >/dev/null
TRIBUTARY_TEST_QUANTUM=256 python3 scripts/check-audio.py
python3 scripts/check-player-handoff.py
python3 scripts/check-audio.py target/debug/tributaryctl --mono-monitor

restored=$(target/debug/tributaryctl create "Restore check")
kill "$daemon_pid"
wait "$daemon_pid" || true
start_daemon
wait_for_service
python3 scripts/check-audio.py target/debug/tributaryctl "$restored"
echo "Daemon restart: restored configuration and stereo pass-through"

kill "$policy_pid" "$pipewire_pid"
wait "$policy_pid" || true
wait "$pipewire_pid" || true
pipewire >>"$sandbox/pipewire.log" 2>&1 &
pipewire_pid=$!
wait_for_socket
start_policy
wait_for_service
python3 scripts/check-audio.py target/debug/tributaryctl "$restored"
echo "PipeWire and WirePlumber restart: restored stereo pass-through"
