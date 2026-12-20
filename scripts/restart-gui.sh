#!/bin/sh
# Called by make refresh-gui after the release build and per-user install.
set -eu

app=audio.fluid.Tributary
desktop=${XDG_DATA_HOME:-"$HOME/.local/share"}/applications/$app.desktop
installed=$(realpath "$HOME/.local/bin/tributary")
release=$(realpath target/release/tributary)
unit=tributary-dev-gui.service

fail() { echo "$*" >&2; exit 1; }

bus_query() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method "org.freedesktop.DBus.$1" "$app"
}

gui_pid() {
    reply=$(bus_query GetConnectionUnixProcessID)
    echo "$reply" | sed -n 's/^(uint32 \([0-9][0-9]*\),)$/\1/p'
}

test -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" || fail "Run make refresh-gui from a desktop session."
for tool in gio gdbus gapplication; do
    command -v "$tool" >/dev/null || fail "Install the GLib tool $tool to refresh the GUI."
done
cmp "$release" "$installed"
launcher=$HOME/.local/bin/tributary-launch
test -x "$launcher" && grep -Fxq "Exec=\"$launcher\"" "$desktop" || fail "Check the launcher in $desktop."

# A second launch just activates the existing GApplication. Only stop the
# session bus owner, and only if it is our install or this checkout.
owner=$(bus_query NameHasOwner)
managed=false
if [ "$owner" = '(true,)' ]; then
    pid=$(gui_pid)
    test -n "$pid" || fail "Could not identify the running GUI."
    exe=$(readlink "/proc/$pid/exe")
    # Replacing a running executable adds this suffix to its /proc link.
    exe=${exe%" (deleted)"}
    case "$exe" in
        "$installed"|"$release"|"$(realpath target)/debug/tributary") ;;
        *) fail "Close the other Tributary GUI ($exe) before refreshing this one." ;;
    esac
    if [ "$exe" = "$release" ] &&
        [ "$(systemctl --user show -p MainPID --value "$unit" 2>/dev/null || true)" = "$pid" ]; then
        systemctl --user restart "$unit"
        managed=true
    else
        kill -TERM "$pid"
        attempts=0
        while [ "$owner" = '(true,)' ]; do
            attempts=$((attempts + 1))
            [ "$attempts" -lt 100 ] || fail "GUI PID $pid did not release $app within 5 seconds."
            sleep 0.05
            owner=$(bus_query NameHasOwner)
        done
        [ "$owner" = '(false,)' ] || fail "Could not confirm that the old GUI exited."
    fi
fi

if [ "$managed" = false ]; then
    gio launch "$desktop"
fi
gdbus wait --session --timeout 10 "$app" || fail "Tributary did not start. Check $desktop."
pid=$(gui_pid)
test -n "$pid" && cmp "$release" "/proc/$pid/exe" || fail "Running GUI (PID $pid) does not match $release."
gapplication action "$app" routing
gapplication action "$app" mixer
echo "Verified Tributary GUI (PID $pid) and $installed against $release."
