#!/bin/sh
set -eu

if [ "${1:-}" != --isolated ]; then
    exec dbus-run-session --config-file="$(dirname "$0")/private-session.conf" -- "$0" --isolated "$@"
fi

sandbox=$(mktemp -d)
export XDG_RUNTIME_DIR="$sandbox/run"
export PIPEWIRE_RUNTIME_DIR="$XDG_RUNTIME_DIR"
export XDG_CONFIG_HOME="$sandbox/config"
export XDG_STATE_HOME="$sandbox/state"
export XDG_CACHE_HOME="$sandbox/cache"
mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME"
# Keep the headless audio suite independent of the user's tray and notification host.
mkdir -p "$XDG_CONFIG_HOME/tributary"
echo '{"version":1,"devices":[],"preferences":{"default_channels":2,"start_at_login":false,"show_tray":false}}' >"$XDG_CONFIG_HOME/tributary/config.json"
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
if [ "${2:-}" = --eq-quality ] || [ "${2:-}" = --eq-compare ] || [ "${2:-}" = --eq-rates ] || [ "${2:-}" = --loudness ]; then
    echo 'context.properties = { default.clock.allowed-rates = [ 44100 48000 96000 192000 ] }' >"$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/91-rates.conf"
fi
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
    owner=$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetConnectionUnixProcessID audio.fluid.Tributary.Daemon)
    [ "$owner" = "(uint32 $daemon_pid,)" ] || { echo "Unexpected daemon owner $owner" >&2; exit 1; }
}
start_policy() {
    wireplumber >>"$sandbox/wireplumber.log" 2>&1 &
    policy_pid=$!
}
start_daemon() {
    "${TRIBUTARY_TEST_DAEMON:-target/debug/tributaryd}" >>"$sandbox/tributaryd.log" 2>&1 &
    daemon_pid=$!
}

wait_for_socket
start_policy
start_daemon
wait_for_service
pw-metadata -n settings 0 clock.force-quantum 256 >/dev/null
if [ "${2:-}" = --focus ]; then
    unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET HYPRLAND_INSTANCE_SIGNATURE
    TRIBUTARY_PRIVATE_FOCUS_TEST=1 GSETTINGS_BACKEND=memory GTK_A11Y=none \
        GDK_BACKEND=wayland LIBGL_ALWAYS_SOFTWARE=1 \
        timeout 45s mutter --headless --no-x11 --virtual-monitor 1440x900 \
        --wayland-display tributary-test -- python3 scripts/check-focus.py
    exit
fi
if [ "${2:-}" = --visuals ]; then
    : "${3:?Supply a new capture directory and optionally a reference directory}"
    unset WAYLAND_DISPLAY WAYLAND_SOCKET
    screen='-screen 0 2600x1600x24 -dpi 96'
    # Newer Xvfb can default to a 1280x1024 pointer area even with a larger framebuffer.
    if Xvfb -help 2>&1 | grep -q -- '-crtcs'; then
        screen="$screen -crtcs 1@2600x1600"
    fi
    TRIBUTARY_CAPTURE_DIR=$3 TRIBUTARY_REFERENCE_DIR=${4:-} \
        xvfb-run -a -s "$screen" python3 scripts/check-visuals.py
    exit
fi
if [ "${2:-}" = --devices ]; then
    TRIBUTARY_PRIVATE_DEVICE_TEST=1 python3 scripts/check-device-priority.py
    exit
fi
if [ "${2:-}" = --capture-rebuild ]; then
    TRIBUTARY_PRIVATE_REBUILD_TEST=1 python3 scripts/check-capture-rebuild.py
    exit
fi
if [ "${2:-}" = --density ]; then
    TRIBUTARY_PRIVATE_DENSITY_TEST=1 python3 scripts/check-density.py
    exit
fi
if [ "${2:-}" = --loudness ]; then
    TRIBUTARY_PRIVATE_METER_TEST=1 python3 scripts/check-loudness.py target/debug/tributaryctl
    exit
fi
if [ "${2:-}" = --stream-eq-audit ]; then
    TRIBUTARY_PRIVATE_STREAM_EQ_TEST=1 python3 scripts/check-stream-eq-topology.py
    exit
fi
if [ "${2:-}" = --eq-quality ] || [ "${2:-}" = --eq-compare ]; then
    unset TRIBUTARY_COMPARE_DIR
    if [ "$2" = --eq-compare ]; then
        export TRIBUTARY_COMPARE_DIR="${3:?Supply a new directory for the EQ captures}"
    fi
    TRIBUTARY_PRIVATE_QUALITY_TEST=1 OPENBLAS_NUM_THREADS=1 python3 -B scripts/check-eq-quality.py target/debug/tributaryctl
    exit
fi
if [ "${2:-}" = --eq-rates ]; then
    TRIBUTARY_PRIVATE_RATE_TEST=1 TRIBUTARY_RATE_LOG="$sandbox/tributaryd.log" \
        python3 scripts/check-audio.py target/debug/tributaryctl --eq-rates
    exit
fi
scripts/check-eq-dsp.sh
if [ "${TRIBUTARY_TEST_EDITOR:-0}" = 1 ]; then
    python3 scripts/check-eq-editor.py
fi
python3 scripts/check-audio.py target/debug/tributaryctl --mixer
restored=$(target/debug/tributaryctl create "Restore check")
python3 scripts/check-audio.py target/debug/tributaryctl --service-exit "$daemon_pid"
wait "$daemon_pid" || true
start_daemon
wait_for_service
python3 scripts/check-audio.py target/debug/tributaryctl "$restored"
echo "Daemon restart: restored configuration and stereo pass-through"
python3 scripts/check-audio.py target/debug/tributaryctl --restored-mixer

TRIBUTARY_TEST_QUANTUM=256 python3 scripts/check-audio.py
python3 scripts/check-player-handoff.py
python3 scripts/check-audio.py target/debug/tributaryctl --mono-monitor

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


# Exercise startup recovery in the disposable XDG directory after restoration checks.
kill "$daemon_pid"
wait "$daemon_pid" || true
daemon_pid=
config="$XDG_CONFIG_HOME/tributary/config.json"
echo '{broken' >"$config"
start_daemon
wait_for_service
target/debug/tributaryctl status | python3 -c 'import json, sys; assert "config.invalid-1.json" in json.load(sys.stdin)["error"]'
cmp "$config" "$XDG_CONFIG_HOME/tributary/config.invalid-1.json"
target/debug/tributaryctl create "Recovered session" >/dev/null
python3 -c 'import json, sys; assert json.load(open(sys.argv[1]))["devices"][0]["name"] == "Recovered session"' "$config"
kill "$daemon_pid"
wait "$daemon_pid" || true
daemon_pid=
echo '{"version":2}' >"$config"
if target/debug/tributaryd >"$sandbox/future-schema.log" 2>&1; then exit 1; fi
grep -q "Unsupported configuration version 2" "$sandbox/future-schema.log"
test "$(cat "$config")" = '{"version":2}'
echo "Damaged configuration preserved, safe defaults editable, newer schema preserved"
