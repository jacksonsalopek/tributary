"""Check keyboard focus in an isolated Mutter session on Wayland."""
import os
import subprocess
import time
from contextlib import contextmanager

import gi

if (os.getenv("TRIBUTARY_PRIVATE_FOCUS_TEST") != "1" or
        os.getenv("WAYLAND_DISPLAY") != "tributary-test" or "DISPLAY" in os.environ):
    raise SystemExit("Use scripts/test-isolated.sh --focus")
gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, Gtk


def until(description, predicate):
    context = GLib.MainContext.default()
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        context.iteration(False)
        if predicate():
            return
        time.sleep(.01)
    raise AssertionError(description)


@contextmanager
def start(option):
    app = subprocess.Popen(["target/debug/tributary", option])
    try:
        yield app
    finally:
        if app.poll() is None:
            app.terminate()
            app.wait(timeout=3)


def main():
    # Hold the same connection for the lifetime of the synthetic keyboard.
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    name = "org.gnome.Mutter.RemoteDesktop"
    path = "/org/gnome/Mutter/RemoteDesktop"
    owner, = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                           "org.freedesktop.DBus", "GetConnectionUnixProcessID",
                           GLib.Variant("(s)", (name,)), None, Gio.DBusCallFlags.NONE, 3000, None).unpack()
    if owner != os.getppid():
        raise SystemExit("The private compositor must own the virtual keyboard service")

    def call(target, method, arguments=None):
        interface = name if target == path else name + ".Session"
        return bus.call_sync(name, target, interface, method, arguments, None,
                             Gio.DBusCallFlags.NO_AUTO_START, 3000, None).unpack()

    def key(keysym):
        for pressed in (True, False):
            call(session, "NotifyKeyboardKeysym", GLib.Variant("(ub)", (keysym, pressed)))

    def roundtrip(existing=None):
        previous = Gtk.Window(title="Focus target")
        previous.set_default_size(360, 240)
        entry = Gtk.Entry()
        previous.set_child(entry)
        previous.present()
        entry.grab_focus()
        until("Previous application did not receive focus", previous.is_active)
        with start("--quick-mixer") as panel:
            until("Quick Mixer did not take focus", lambda: not previous.is_active())
            key(0xff1b)  # Escape
            exit_code = panel.wait(timeout=6)
            assert exit_code == 0, exit_code
            until("Previous application did not regain focus on Escape", previous.is_active)
            key(ord("x"))
            until("Keyboard input did not return to the original field", lambda: entry.get_text() == "x")
            if existing:
                assert existing.poll() is None, "Escape also closed Mixer"
        print("Focus and typing restored with Mixer", "open" if existing else "closed", flush=True)
        previous.close()

    session, = call(path, "CreateSession")
    try:
        call(session, "Start")
        # A headless compositor has no keyboard until a virtual device sends input.
        key(0xffe1)  # Shift
        roundtrip()
        witness = Gtk.Window(title="Waiting for Mixer")
        witness.present()
        until("No keyboard focus before Mixer launch", witness.is_active)
        with start("--mixer") as mixer:
            until("Mixer did not take focus", lambda: not witness.is_active())
            witness.close()
            roundtrip(mixer)
    finally:
        call(session, "Stop")


if __name__ == "__main__":
    main()
