#!/bin/sh
# Build a private integration fixture against the host's development headers.
set -eu
zig=${ZIG:-zig}
out=$2
headers="$out.h"
case "$1" in
    mpris-player)
        packages=gio-2.0
        printf '%s\n' '#include <gio/gio.h>' '#include <glib-unix.h>' '#include <signal.h>' '#include <stdio.h>' > "$headers"
        ;;
    profile-editor)
        packages="xpresent xdamage xtst x11"
        printf '%s\n' '#include <X11/Xlib.h>' '#include <X11/extensions/XTest.h>' \
            '#include <X11/extensions/Xdamage.h>' '#include <X11/extensions/Xpresent.h>' > "$headers"
        ;;
    *) exit 2 ;;
esac
"$zig" translate-c -lc $(pkg-config --cflags-only-I $packages) "$headers" > "$out.zig"
"$zig" build-exe -lc -O safe -fllvm --dep c "-Mroot=$(dirname "$0")/$1.zig" "-Mc=$out.zig" \
    $(pkg-config --libs $packages) "-femit-bin=$out"
