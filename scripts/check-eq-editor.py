#!/usr/bin/env python3
"""Run inside test-isolated.sh with a private X11 display and Vulkan renderer."""
import json
from contextlib import ExitStack
import math
import os
from pathlib import Path
import runpy
import statistics
import struct
import subprocess
import tempfile
import time

audio = runpy.run_path(str(Path(__file__).with_name("check-audio.py")))
call = audio["call"]
running = audio["running"]
OUTPUT = "editor-history-speakers"


def run(*args):
    return subprocess.check_output(list(map(str, args)), timeout=10, text=True).strip()


def until(message, predicate):
    for _ in range(100):
        if result := predicate():
            return result
        time.sleep(.1)
    raise AssertionError(message)


def window(workspace="Mixer"):
    result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", f"^Tributary {workspace}$"],
                            capture_output=True, text=True, timeout=2)
    return result.stdout.splitlines()[0] if result.returncode == 0 else None


def configuration(config):
    subprocess.run([audio["CLI"], "import"], text=True, input=json.dumps(config), check=True, timeout=5)


def current():
    return json.loads(call("export"))["output_equalizers"][OUTPUT]


def key(combo):
    run("xdotool", "key", combo)
    time.sleep(.25)


def band_handle(win):
    # Our input fixture has a single teal handle; find its disk on the rendered
    # canvas. Decorations, font metrics and screen scaling change its position.
    geometry = dict(line.split("=", 1) for line in run("xdotool", "getwindowgeometry", "--shell", win).splitlines())
    width, height = int(geometry["WIDTH"]), int(geometry["HEIGHT"])
    image = subprocess.check_output(["import", "-window", win, "-depth", "8", "rgb:-"], timeout=5)
    # A hover outline can add an isolated row above the disk. Use its
    # central rows so the drag starts at the same place after a resize.
    rows = []
    for y in range(80, height):
        if rows and y > rows[0][1] + 15:
            break
        xs = []
        for x in range(width // 4, 3 * width // 4):
            offset = 3 * (y * width + x)
            r, g, b = image[offset:offset + 3]
            if abs(r - 0x5b) + abs(g - 0xd8) + abs(b - 0xc1) < 18:
                xs.append(x)
        if 10 <= len(xs) <= 24 and max(xs) - min(xs) < 25:
            rows.append((statistics.median(xs), y))
    if rows:
        return tuple(round(statistics.median(axis)) for axis in zip(*rows))
    raise AssertionError("Could not locate the single selected EQ band")


def profile_drag(win):
    with tempfile.TemporaryDirectory() as directory:
        binary = Path(directory) / "profile-editor"
        subprocess.run(["scripts/build-probe.sh", "profile-editor", binary], check=True)
        x, y = band_handle(win)
        samples = {"present": [], "damage": []}
        for line in run(binary, win, x, y).splitlines():
            kind, stamp = line.split()
            values = samples[kind]
            if not values or int(stamp) > values[-1]:
                values.append(int(stamp))
        timestamps, label = samples["present"], "X11 presentations"
        if len(timestamps) < 2:
            timestamps, label = samples["damage"], "X11 window updates"
        assert len(timestamps) >= 2, "No presented pixmaps or damage updates on the editor window"
        intervals = sorted((b - a) / 1000 for a, b in zip(timestamps, timestamps[1:]))
        fps = (len(timestamps) - 1) * 1e6 / (timestamps[-1] - timestamps[0])
        print(f"{label} during one-band drag: {len(timestamps)} events, {fps:.1f} updates/s, "
              f"p50/p95/max {statistics.median(intervals):.2f}/"
              f"{intervals[math.ceil(.95*len(intervals))-1]:.2f}/{intervals[-1]:.2f} ms", flush=True)


def check_narrow_routing(win):
    def device():
        return json.loads(call("export"))["devices"][0]

    def wires(side):
        return sorted((w["from"], w["to"]) for w in device()[side][0]["wires"])

    def click(x, y):
        run("xdotool", "mousemove", "--window", win, x, y, "click", 1)
        time.sleep(.15)

    call("monitor", device()["id"], OUTPUT)
    run("xdotool", "windowsize", win, 360, 690)
    time.sleep(.4)
    # On the minimum-width patchbay the first stereo pair faces the
    # sources on one page and the monitors on the other.
    stereo = [(0, 0), (1, 1)]
    for side, left, right in [("sources", 196, 254), ("monitors", 106, 164)]:
        if side == "monitors":
            click(140, 66)
        click((left + right) // 2, 206)
        key("Delete")
        until(f"Could not disconnect {side} cable", lambda: wires(side) == [(1, 1)])
        run("xdotool", "mousemove", "--window", win, left, 206, "mousedown", 1)
        try:
            time.sleep(.1)
            run("xdotool", "mousemove", "--window", win, right, 206)
            time.sleep(.15)
        finally:
            run("xdotool", "mouseup", 1)
        until(f"Could not reconnect {side} cable", lambda: wires(side) == stereo)
    assert wires("sources") == wires("monitors") == stereo
    print("Disconnected and reconnected source and monitor cables at 360 pixels", flush=True)


def check_shared_windows(win, initial):
    # Request the second workspace through the same GApplication instance.
    # A Routing edit must preserve the Mixer's latest edit, and EQ undo
    # must not undo the device that was subsequently added in Routing.
    original = json.loads(call("export"))
    assert not original["devices"]
    run("target/debug/tributary", "--routing")
    router = until("Routing window missing", lambda: window("Routing"))

    def focus(target):
        run("xdotool", "windowraise", target, "windowfocus", target)
        time.sleep(.25)

    focus(win)
    key("ctrl+d")
    until("Mixer edit missing", lambda: len(current()["bands"]) == 2)
    focus(router)
    run("xdotool", "mousemove", "--window", router, 211, 95, "click", 1)
    time.sleep(.2)
    key("Return")
    until("Routing edit missing", lambda: json.loads(call("export"))["devices"])
    assert len(current()["bands"]) == 2, "Routing overwrote the Mixer edit"
    focus(win)
    key("ctrl+z")
    until("Mixer lost undo after Routing edit", lambda: current() == initial)
    assert len(json.loads(call("export"))["devices"]) == 1, "Mixer overwrote the Routing edit"
    focus(router)
    check_narrow_routing(router)
    focus(win)
    configuration(original)
    time.sleep(.3)
    print("Routing and Mixer preserved each other's changes and output history", flush=True)


def double_click(win, x, y):
    time.sleep(.5)
    run("xdotool", "mousemove", "--window", win, x, y, "click", "--repeat", 2, "--delay", 90, 1)
    time.sleep(.25)


def drag_up(win, x, y, distance):
    run("xdotool", "mousemove", "--window", win, x, y, "mousedown", 1)
    try:
        time.sleep(.1)
        run("xdotool", "mousemove", "--window", win, x, y - distance)
        time.sleep(.2)
    finally:
        run("xdotool", "mouseup", 1)


def check_balance(win):
    def position():
        outputs = json.loads(call("status"))["mixer"]["outputs"]
        return next(o["balance"] for o in outputs if o["key"] == OUTPUT)

    assert abs(position()) < .001
    # Keep the button down across multiple daemon echoes. A single move can
    # succeed even when the first hardware update disables the next edit.
    run("xdotool", "mousemove", "--window", win, 657, 667, "mousedown", 1)
    try:
        for dx in (50, 100, 0, -100, -50, 50):
            run("xdotool", "mousemove", "--window", win, 657 + dx, 667)
            until(f"Master balance did not reach {dx}", lambda: abs(position() - dx / 100) < .001)
    finally:
        run("xdotool", "mouseup", 1)
    double_click(win, 657, 667)
    until("Balance did not return to center", lambda: abs(position()) < .001)
    print("Continuous master balance drag through both stops and double-click reset passed", flush=True)


def check_inline(win):
    def stream():
        return json.loads(call("status"))["mixer"]["applications"][0]["streams"][0]

    original = json.loads(call("export"))
    for x, y in [(793, 23), (599, 401), (585, 489)]:
        run("xdotool", "mousemove", "--window", win, x, y, "click", 1)
        time.sleep(.3)
    until("Inline setting missing", lambda: json.loads(call("export"))["preferences"]["inline_faders"])
    run("xdotool", "windowsize", win, 480, 690)
    time.sleep(.4)
    # Grab just inside the lower edge of the unity handle. Keeping the
    # grab offset through a half-scale move should land at 50%.
    drag_up(win, 425, 299, -125)
    until("Fader lost the grab offset", lambda: abs(stream()["gain"] ** (1/3) - .50) < .005)
    key("shift+Up")
    until("Fader keyboard step failed", lambda: abs(stream()["gain"] - .60**3) < .001)
    key("End")
    until("200% fader stop failed", lambda: abs(stream()["gain"] - 8.) < .001)
    double_click(win, 425, 374)
    until("Fader did not reset to unity", lambda: abs(stream()["gain"] - 1.) < .001)
    print("Fader edge drag, keyboard step and reset passed", flush=True)
    run("xdotool", "mousemove", "--window", win, 425, 573, "click", 1)
    until("App icon did not mute playback", lambda: stream()["muted"])
    key("shift+F10")
    key("space")
    assert stream()["muted"], "Channel menu left focus on the mute button"
    key("Escape")
    key("space")
    until("Focus did not return to the app icon", lambda: not stream()["muted"])

    # Reach Balance from both the app icon and a point well below the thumb.
    gain = stream()["gain"]
    for y, balance in [(573, 25), (440, 0)]:
        run("xdotool", "mousemove", "--window", win, 425, y, "click", 3)
        for combo in ("Down", "Down", "Return", "ctrl+a"):
            key(combo)
        run("xdotool", "type", balance)
        key("Return")
        until(f"Channel menu at y={y} did not set balance to {balance}",
              lambda: abs(stream()["balance"] - balance / 100) < .001)
        state = stream()
        assert not state["muted"] and abs(state["gain"] - gain) < .001, state
    print("App icon mute, keyboard focus and both channel menu targets passed", flush=True)
    run("xdotool", "windowsize", win, 740, 690)
    time.sleep(.4)
    _, inline_y = band_handle(win)
    configuration(original)
    time.sleep(.4)
    _, stacked_y = band_handle(win)
    assert inline_y > stacked_y + 50, (inline_y, stacked_y)
    run("xdotool", "windowsize", win, 820, 690)
    time.sleep(.4)
    print("Saved inline faders at 740 pixels and restored automatic layout", flush=True)


def main():
    original = json.loads(call("export"))

    def restore():
        # Finish tearing down the smart filter before removing its hardware
        # target. Otherwise its pending links can outlive this fixture.
        configuration(original)
        audio["await_graph"]("Editor filter survived restoration", lambda objects: all(
            not audio["properties"](o).get("node.name", "").startswith(f"tributary.eq.{OUTPUT}.")
            for o in objects))

    with ExitStack() as stack:
        run("pw-cli", "create-node", "adapter",
            f'{{ factory.name=support.null-audio-sink node.name={OUTPUT} node.description="Editing check" '
            'media.class=Audio/Sink audio.position=[ FL FR ] device.id=9001 object.linger=true }')
        sink = audio["await_graph"]("Editor output missing", lambda objs: next((o["id"] for o in objs
            if audio["properties"](o).get("node.name") == OUTPUT), None))
        stack.callback(run, "pw-cli", "destroy", sink)
        stack.callback(restore)
        audio["await_graph"]("WirePlumber did not configure the output ports", lambda objs: any(
            audio["properties"](o).get("node.id") == sink and audio["properties"](o).get("port.name") == "playback_FR"
            for o in objs))
        # In this private session this is the first playback sink. Let WirePlumber
        # finish its initial default-node scan before writing a configured default.
        audio["await_graph"]("WirePlumber has not selected the new output", lambda objs: any(
            entry.get("key") == "default.audio.sink" and entry.get("value", {}).get("name") == OUTPUT
            for item in objs for entry in item.get("metadata", [])))
        run("wpctl", "set-default", sink)
        # Release this private session's configured sink before destroying the fixture.
        stack.callback(run, "wpctl", "clear-default", 0)
        try:
            until("Mixer did not select test output",
                  lambda: (json.loads(call("status")).get("mixer") or {}).get("selected_output") == OUTPUT)
        except AssertionError as error:
            metadata = [o.get("metadata") for o in audio["graph"]()
                        if o.get("props", {}).get("metadata.name") == "default"]
            raise AssertionError(f"{error}; live mixer: {json.loads(call('status')).get('mixer')}, "
                                 f"PipeWire defaults: {metadata}") from error
        config = json.loads(call("export"))
        config.setdefault("output_equalizers", {})[OUTPUT] = {
            "enabled": True, "bands": [dict(shape="bell", frequency=1000., gain_db=3., q=1., enabled=True)]}
        configuration(config)
        initial = current()
        tone = stack.enter_context(tempfile.TemporaryFile())
        signal = b"".join(struct.pack("<ff", *([.1 * math.sin(i * math.tau / 48)] * 2)) for i in range(48000))
        tone.write(signal * 90)
        tone.seek(0)
        stack.enter_context(running(["pw-cat", "--playback", "--target", OUTPUT, *audio["PCM"], "-"], stdin=tone))
        gui = stack.enter_context(running(["target/debug/tributary", "--mixer"]))
        win = until("Mixer window missing", window)
        run("xdotool", "windowfocus", win)
        time.sleep(.8)

        def level(label, expected):
            measured = audio["record_stereo_peak"](OUTPUT, physical_ports=True)
            assert all(abs(v - expected) < .005 for v in measured), (label, measured, expected)
            print(f"{label}: {measured[0]:.4f}, {measured[1]:.4f}", flush=True)

        level("A, 3 dB bell", .1 * 10**(3/20))
        assert initial["design"] == "classic"
        # Follow a real handle, independently of the grid and labels. A 3 dB
        # boost moves three times as far from unity at ±6 as it does at ±18.
        x, y = band_handle(win)
        run("xdotool", "mousemove", "--window", win, 166, 615, "click", 1,
            "sleep", .25, "mousemove", "--window", win, 165, 506, "click", 1)
        key("Escape")
        close_x, close_y = band_handle(win)
        # The disk scan can hit a different row within the 15 px handle.
        assert close_x == x and 65 <= y - close_y <= 81, (x, y, close_x, close_y)
        key("ctrl+0")
        reset_x, reset_y = band_handle(win)
        assert reset_x == x and abs(reset_y - y) < 6 and current() == initial

        # The processing rows sit above the oversampling controls.
        for design, y in [("matched", 314), ("natural", 376), ("linear_low", 407),
                          ("linear_medium", 438), ("linear", 469), ("linear_high", 500)]:
            run("xdotool", "mousemove", "--window", win, 250, 615, "click", 1,
                "sleep", .25, "mousemove", "--window", win, 309, y, "click", 1)
            until(f"{design} changed the bands", lambda: current() == dict(initial, design=design))
            level(design, .1 * 10**(3/20))
            key("ctrl+z")
            until("Undo did not restore Classic", lambda: current() == initial)
        run("xdotool", "mousemove", "--window", win, 250, 615, "click", 1,
            "sleep", .25, "mousemove", "--window", win, 438, 567, "click", 1)
        until("8× oversampling did not save", lambda: current() == dict(initial, oversampling=8))
        key("Left")
        key("Return")
        until("Keyboard oversampling change did not save", lambda: current() == dict(initial, oversampling=4))
        key("Escape")
        key("ctrl+z")
        until("Undo did not restore 8×", lambda: current() == dict(initial, oversampling=8))
        level("Classic 8×", .1 * 10**(3/20))
        key("ctrl+z")
        until("Undo did not restore 1×", lambda: current() == initial)
        check_balance(win)
        check_inline(win)
        check_shared_windows(win, initial)
        if os.getenv("TRIBUTARY_PROFILE_EDITOR") == "1":
            profile_drag(win)
            until("Frame test did not apply the drag", lambda: current() != initial)
            key("ctrl+z")
            until("Undo did not restore the measured filter", lambda: current() == initial)
        key("b")
        key("ctrl+d")
        duplicate = current()
        assert duplicate["bands"] == initial["bands"] * 2
        level("B, two 3 dB bells", .1 * 10**(6/20))
        key("ctrl+z")
        assert current() == initial, (current(), initial)
        key("ctrl+shift+z")
        assert current() == duplicate
        key("a")
        assert current() == initial, (current(), initial)
        level("Restored A", .1 * 10**(3/20))
        key("shift+d")
        until("Dynamic bell did not report gain", lambda: next((o for o in json.loads(call("status"))["mixer"]["outputs"]
            if o["key"] == OUTPUT and o.get("dynamic_gain_db", {}).get("0", 0) < -0.25), None))
        assert current()["bands"][0]["dynamic"]["range_db"] == -6
        processed = audio["record_stereo_peak"](OUTPUT, physical_ports=True)
        block = json.loads(call("output-levels", OUTPUT))
        assert .065 < processed[0] < .132 and abs(processed[0] - processed[1]) < .003, processed
        assert len(block["peaks"]) == 2 and abs(block["peaks"][0] - processed[0]) < .004, block
        assert abs(block["rms"][0] - processed[0] / math.sqrt(2)) < .007, block
        print(f"Dynamic bell output peak {processed[0]:.4f}, measured block RMS {block['rms'][0]:.4f}", flush=True)
        key("ctrl+z")
        assert current() == initial
        # Exercise the same handle with the channel beside the graph and
        # underneath it. Compare expansion from the shorter stacked graph.
        side_x, side_y = band_handle(win)
        run("xdotool", "windowsize", win, 740, 690)
        time.sleep(.35)
        mixer_x, mixer_y = band_handle(win)
        assert mixer_x > side_x and mixer_y < side_y, (side_x, side_y, mixer_x, mixer_y)
        assert current() == initial, "Moving the fader bank must not change the EQ"

        # The stacked divider starts at y=364 in this 740x690 window. Check
        # the rendered graph while dragging, then reset it for the knob test.
        run("xdotool", "mousemove", "--window", win, 260, 364, "mousedown", 1)
        try:
            time.sleep(.15)
            run("xdotool", "mousemove", "--window", win, 260, 324)
            time.sleep(.25)
            resized_x, resized_y = band_handle(win)
            assert resized_x == mixer_x and resized_y < mixer_y - 10, (resized_x, resized_y)
        finally:
            run("xdotool", "mouseup", 1)
        time.sleep(.25)
        key("Down")
        assert resized_y < band_handle(win)[1] < mixer_y
        run("xdotool", "mousemove", "--window", win, 260, 340,
            "click", "--repeat", 2, "--delay", 90, 1)
        time.sleep(.3)
        assert band_handle(win) == (mixer_x, mixer_y)
        assert current() == initial, "Resizing and resetting the divider must preserve the EQ"
        print("Fader divider drag, keyboard adjustment and reset passed", flush=True)

        # In this stacked 740px layout the gain knob sits at the center
        # of the graph, about 100px below the 3 dB bell. The panel occludes
        # the graph, so verify previews *before* leaving it or releasing.
        run("xdotool", "mousemove", "--window", win, mixer_x, mixer_y, "click", 1)
        time.sleep(.25)
        knob_x, knob_y = 370, mixer_y + 100
        run("xdotool", "mousemove", "--window", win, knob_x, knob_y, "mousedown", 1)
        try:
            for distance, expected in [(4, 3.8), (10, 5.), (11, 5.02), (12, 5.22)]:
                if distance == 11:
                    run("xdotool", "keydown", "Control_L")
                elif distance == 12:
                    run("xdotool", "keyup", "Control_L")
                run("xdotool", "mousemove", "--window", win, knob_x, knob_y - distance)
                until(f"Gain knob did not preview {expected} dB inside the panel",
                      lambda: abs(current()["bands"][0]["gain_db"] - expected) < .005)
        finally:
            run("xdotool", "mouseup", 1, "keyup", "Control_L")
        time.sleep(.2)
        key("ctrl+z")
        assert current() == initial, "The whole knob drag must undo in one step"
        double_click(win, knob_x, knob_y)
        until("Gain reset failed", lambda: current()["bands"][0]["gain_db"] == 0)
        key("ctrl+z")
        assert current() == initial, "Gain reset should be one undo step"
        q_x = knob_x + 98
        drag_up(win, q_x, knob_y, 20)
        until("Q did not change", lambda: current()["bands"][0]["q"] > 1.1)
        double_click(win, q_x, knob_y)
        until("Q reset failed", lambda: current() == initial)
        key("Escape")
        print("Live gain, fine adjustment, gain and Q double-click resets passed", flush=True)

        def create_at_offset(x, y):
            run("xdotool", "mousemove", "--window", win, x + 80, y + 25,
                "click", "--repeat", 2, "--delay", 90, 1)
            until("Double click did not create a band", lambda: len(current()["bands"]) == 2)
            band = current()["bands"][1]
            key("ctrl+z")
            assert current() == initial, "Undo must restore the calibration tone filter"
            return band

        compact = create_at_offset(mixer_x, mixer_y)
        key("ctrl+e")
        expanded_x, expanded_y = band_handle(win)
        full = create_at_offset(expanded_x, expanded_y)
        assert abs(full["gain_db"] - 3) < abs(compact["gain_db"] - 3) * .75, (full, compact)
        run("xdotool", "mousemove", "--window", win, expanded_x, expanded_y,
            "keydown", "Control_L", "click", "--repeat", 6, "--delay", 100, 4, "keyup", "Control_L")
        time.sleep(.2)
        zoomed = create_at_offset(expanded_x, expanded_y)
        assert 1000 < zoomed["frequency"] < full["frequency"] * .95, (full, zoomed)
        assert abs(full["gain_db"] - zoomed["gain_db"]) < .2, (full, zoomed)
        key("ctrl+0")
        restored = create_at_offset(expanded_x, expanded_y)
        assert abs(restored["frequency"] - full["frequency"]) <= 2, (restored, full)
        print(f"Expanded EQ creation at same pointer, full range {full['frequency']:.0f} Hz, "
              f"zoomed {zoomed['frequency']:.0f} Hz, reset {restored['frequency']:.0f} Hz", flush=True)
        key("ctrl+e")
        x, y = band_handle(win)
        assert abs(mixer_x - x) < 3 and abs(mixer_y - y) < 3, (mixer_x, mixer_y, x, y)
        level("Restored mixer after expanded edits", .1 * 10**(3/20))
        def drag(dy, cancel=False):
            run("xdotool", "mousemove", "--window", win, x, y, "mousedown", 1)
            for movement in (dy // 2, dy):
                run("xdotool", "mousemove", "--window", win, x, y + movement)
                time.sleep(.22)
            if cancel:
                key("Escape")
            run("xdotool", "mouseup", 1)
            time.sleep(.25)

        drag(-20, cancel=True)
        assert current() == initial, (current(), initial)
        drag(-20)
        changed = current()
        assert changed["bands"][0]["gain_db"] > 3.5, changed
        key("ctrl+z")
        assert current() == initial, (current(), initial)
        key("d")
        run("xdotool", "mousemove", "--window", win, x, y + 55, "click", 1)
        key("Escape")
        assert current() == initial
        key("d")
        run("xdotool", "mousemove", "--window", win, x - 40, y + 45, "mousedown", 1,
            "mousemove", "--window", win, x, y + 55, "mouseup", 1)
        key("Return")
        assert current() == initial, "Reviewing the fit altered the device"
        until("Fitted bands did not reach the daemon", lambda: (key("Return"), current() != initial)[1])
        response = audio["record_stereo_peak"](OUTPUT, physical_ports=True)
        assert max(response) < .085, response
        print(f"Drawn cut at 1 kHz: {response[0]:.4f}, {response[1]:.4f}", flush=True)
        key("ctrl+z")
        assert current() == initial, "Applying a fitted curve must be one undo step"
        key("b")
        assert current() == duplicate
        key("ctrl+a")
        key("ctrl+d")
        assert current()["bands"] == duplicate["bands"] * 2, "Duplicating a selection must copy both bands"
        key("ctrl+z")
        assert current() == duplicate
        # The two handles coincide. Drag the selection along a locked gain axis,
        # with a small horizontal wobble to exercise the frequency constraint.
        run("xdotool", "keydown", "Alt_L", "mousemove", "--window", win, x, y, "mousedown", 1)
        for dy in (-9, -20):
            run("xdotool", "mousemove", "--window", win, x + 3, y + dy)
            time.sleep(.23)
        run("xdotool", "mouseup", 1, "keyup", "Alt_L")
        time.sleep(.35)
        grouped = current()["bands"]
        assert all(b["frequency"] == 1000 for b in grouped) and grouped[0]["gain_db"] == grouped[1]["gain_db"] > 5, grouped
        level("Two selected bells after a constrained gain drag", .1 * 10**(2 * grouped[0]["gain_db"] / 20))
        key("ctrl+z")
        assert current() == duplicate, "Undo must restore every band and the selection in one step"
        run("xdotool", "keydown", "Shift_L", "mousemove", "--window", win, x, y, "click", 1, "keyup", "Shift_L")
        key("ctrl+d")
        assert len(current()["bands"]) == 3, "Shift-click should remove one of the selected bands"
        key("ctrl+z")
        assert current() == duplicate
        # A timed listen is a leased monitor path. Verify the center frequency,
        # output protection, rejection away from center and crash recovery.
        before = json.loads(call("export"))
        key("l")
        foreign = subprocess.run(["gdbus", "call", "--session", "--dest", "audio.fluid.Tributary.Daemon",
            "--object-path", "/audio/fluid/Tributary", "--method", "audio.fluid.Tributary1.AuditionBand",
            "--", OUTPUT, "-1", "0"], text=True, capture_output=True, timeout=3)
        assert foreign.returncode and "Another client" in foreign.stderr, foreign
        level("Audition at 1 kHz (unity at center)", .1)
        assert json.loads(call("export")) == before
        key("l")
        level("Released audition", .1 * 10**(6/20))
        limited = json.loads(call("export"))
        limited.setdefault("output_limiters", {})[OUTPUT] = -24
        configuration(limited)
        time.sleep(.4)
        key("l")
        level("Audition with the output limiter at -24 dBFS", 10**(-24/20))
        key("l")
        # A 6 dB total EQ boost sets the static attenuation during audition.
        trimmed = json.loads(call("export"))
        trimmed["output_limiters"].pop(OUTPUT)
        trimmed["output_equalizers"][OUTPUT].update(preamp_db=-3, auto_headroom=True)
        configuration(trimmed)
        time.sleep(.4)
        native_gain = run("wpctl", "get-volume", sink)
        key("l")
        level("Audition with manual trim and static compensation", .1 * 10**(-9/20))
        assert run("wpctl", "get-volume", sink) == native_gain
        key("Escape")
        before["output_equalizers"][OUTPUT]["bands"].append(
            dict(shape="bell", frequency=125., gain_db=0., q=2., enabled=True))
        configuration(before)
        time.sleep(.45)
        restored_config = json.loads(call("export"))
        key("ctrl+Right")
        key("ctrl+Right")
        key("l")
        off_band = audio["record_stereo_peak"](OUTPUT, physical_ports=True)
        assert all(.003 < peak < .009 for peak in off_band), off_band
        print(f"125 Hz audition of 1 kHz tone: {off_band[0]:.4f}, {off_band[1]:.4f}", flush=True)
        assert json.loads(call("export")) == restored_config
        gui.kill()
        gui.wait(timeout=5)
        time.sleep(.65)
        level("B after GUI termination during audition", .1 * 10**(6/20))
        assert json.loads(call("export")) == restored_config
    until("Editor sink survived cleanup", lambda: all(
        o["key"] != OUTPUT for o in json.loads(call("status"))["mixer"]["outputs"]))


if __name__ == "__main__":
    main()
