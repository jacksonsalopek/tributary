"""Compare a deterministic, silent session to a separate capture on the same host."""
from contextlib import ExitStack, contextmanager
import ctypes.util
import json
import math
import struct
import tempfile
import os
from pathlib import Path
import runpy
import subprocess
import time

editor = runpy.run_path("scripts/check-eq-editor.py")
audio = editor["audio"]
call, until, run = editor["call"], editor["until"], editor["run"]
output = editor["OUTPUT"]


def check_loudness(directory, win, scale):
    if not ctypes.util.find_library("ebur128"):
        print("Skipping native loudness panel test. Install libebur128 to enable it.")
        editor["key"]("Escape")
        return

    def click(x, y):
        run("xdotool", "mousemove", "--window", win, x*scale, y*scale, "click", 1,
            "mousemove", 2550, 1550)

    def meters():
        return {audio["properties"](n).get("object.serial") for n in audio["graph"]()
                if n["type"] == "PipeWire:Interface:Node"
                and audio["properties"](n).get("node.name") == "tributary.meter.loudness"}

    assert not meters(), "Opening the output menu activated the meter"
    with tempfile.TemporaryFile() as signal:
        signal.write(b"".join(struct.pack("<ff", x, x) for i in range(48000)
                              for x in [.1 * math.sin(math.tau * 1000 * i / 48000)]) * 20)
        signal.seek(0)
        with audio["running"](["pw-cat", "--playback", "--target", output, *audio["PCM"], "-"],
                              stdin=signal):
            until("Tone did not start", lambda: len(status_mixer()["applications"]) == 2)
            click(615, 566)
            before = until("Missing native meter", meters)
            reading = json.loads(call("loudness", output, "4").splitlines()[-1])
            for key in ("momentary_lufs", "short_term_lufs", "integrated_lufs"):
                assert abs(reading[key] + 20.) < .25, reading
            assert not status_mixer().get("capture_links"), "Loudness counted as external recording"
            # Elapsed time and the live spectrum vary. Keep this frame for review only.
            run("import", "-window", win, directory / "live-loudness.png")
            print(f"Concurrent four-second loudness reference {reading}", flush=True)
            click(728, 413)
            def replaced():
                now = meters()
                return len(now) == 1 and not before & now
            until("Reset did not replace the previous meter", replaced)
    editor["key"]("Escape")
    until("Output meter still active after closing", lambda: not meters())
    until("Tone did not stop", lambda: len(status_mixer()["applications"]) == 1)


def status_mixer():
    return json.loads(call("status"))["mixer"]


@contextmanager
def idle_game():
    # Keep a client connected without creating a playback or recording node.
    with tempfile.TemporaryDirectory() as config:
        dropin = Path(config) / "pipewire/client.conf.d"
        dropin.mkdir(parents=True)
        (dropin / "game.conf").write_text("context.properties = { application.name = MOUSE.exe }")
        with audio["running"](["pw-metadata", "-m"], stdout=subprocess.DEVNULL,
                              env=dict(os.environ, XDG_CONFIG_HOME=config)):
            yield


def check_new_playback(win, scale, directory, device, silence):
    # Open and filter Add Source before playback starts. Both games run under
    # the same launcher and compatibility layer.
    def click(window, x, y):
        run("xdotool", "windowraise", window, "windowfocus", window,
            "mousemove", "--window", window, x*scale, y*scale, "click", 1)

    def play(name):
        return audio["running"](["pw-cat", "--playback", *audio["PCM"],
            "--properties", f"{{ node.name={name} application.name={name} "
            "application.process.binary=wine64-preloader }", "-"], stdin=silence)

    def selected():
        mix = next(d for d in json.loads(call("export"))["devices"] if d["id"] == device)
        return next((s for s in mix["sources"] if s["kind"]["type"] == "application"), None)

    def captured_game():
        state = json.loads(call("status"))
        captured = {a["name"] for a in state["mixer"]["applications"]
                    if any(s.get("capture_muted") for s in a["streams"])}
        return f"{device}/{source['id']}" in state["live_routes"] and captured == {"MOUSE.exe"}

    click(win, 274, 121)
    run("xdotool", "type", "--delay", 40, "mouse.exe")
    with play("Other.exe"), play("MOUSE.exe"):
        until("Games missing from PipeWire endpoints", lambda: {"Other.exe", "MOUSE.exe"} <= {
            e["name"] for e in json.loads(call("status"))["endpoints"]})
        until("Games grouped behind one fader", lambda: {"Other.exe", "MOUSE.exe"} <= {
            a["name"] for a in status_mixer()["applications"]})
        mixer = editor["window"]()
        # Exercise the first of the three visible faders, then return to
        # the still-filtered source picker without reopening it.
        def muted():
            return {a["name"] for a in status_mixer()["applications"]
                    if any(s["muted"] for s in a["streams"])}

        time.sleep(.35)
        run("import", "-window", win, directory / "live-new-source.png")
        run("import", "-window", mixer, directory / "live-new-mixer.png")
        click(mixer, 553, 573)
        until("Mute did not isolate the selected game", lambda: muted() == {"MOUSE.exe"})
        click(mixer, 553, 573)
        until("Game stayed muted", lambda: not muted())
        click(win, 190, 405)

        source = until("Open picker missed the new application", selected)
        assert source["kind"]["property"] == "name" and source["kind"]["value"] == "MOUSE.exe", source
        until("Only the selected game should be captured and redirected", captured_game)
        call("remove-route", device, source["id"])
    until("Closed games remained in Mixer", lambda: len(status_mixer()["applications"]) == 1)

    # Alt-tabbing can leave just the audio client. A source chosen then must
    # wait for a stream and reconnect when the game resumes.
    click(win, 274, 121)
    run("xdotool", "type", "--delay", 40, "mouse.exe")
    with idle_game():
        until("Idle game missing", lambda: "MOUSE.exe" in status_mixer().get("idle_applications", []))
        time.sleep(.35)
        run("import", "-window", win, directory / "live-idle-source.png")
        # Clear the filter and pick the first running app immediately below
        # the single input. Installed apps must not displace the idle game.
        editor["key"]("ctrl+a")
        editor["key"]("BackSpace")
        run("import", "-window", win, directory / "live-source-sections.png")
        click(win, 190, 373)
        source = until("Idle game missing from Add Source", selected)
        assert source["kind"]["value"] == "MOUSE.exe", source
        assert f"{device}/{source['id']}" not in json.loads(call("status"))["live_routes"]
        with play("MOUSE.exe"):
            until("Game did not reconnect after idle selection", captured_game)
            assert "MOUSE.exe" not in status_mixer().get("idle_applications", [])
        until("Game did not return to idle", lambda: "MOUSE.exe" in status_mixer().get("idle_applications", []))
        call("remove-route", device, source["id"])
    until("Disconnected game remained idle", lambda: "MOUSE.exe" not in status_mixer().get("idle_applications", []))


def check_app_scrolling(win, scale, silence, capture, config):
    # Distinct initials make it possible to follow the first and last strips.
    with ExitStack() as players:
        for letter in "ABCDEFGHIJK":
            name = f"{letter}Player"
            players.enter_context(audio["running"](["pw-cat", "--playback", "--target", output,
                *audio["PCM"], "--properties",
                f"{{ application.id={name} application.name={name} node.name={name} }}", "-"],
                stdin=silence))
        until("Mixer did not fill with players", lambda: len(status_mixer()["applications"]) == 12)
        for mode in ("stacked", "inline"):
            if mode == "inline":
                config["preferences"]["inline_faders"] = True
                editor["configuration"](config)
            for width in (820, 740, 480):
                capture(f"mixer-scroll-{mode}-{width}", win, width, 690)
                if mode == "inline" and width == 820:
                    exercise_scrollbar(win, scale)
    until("Extra players did not exit", lambda: len(status_mixer()["applications"]) == 1)
    config["preferences"]["inline_faders"] = False
    editor["configuration"](config)


def exercise_scrollbar(win, scale):
    # Compare the app icons, not just the scrollbar position. A, B and C
    # start in view. The last window should contain J, K and Player.
    def mouse(x, y, *actions):
        run("xdotool", "mousemove", "--window", win, x*scale, y*scale, *actions)

    def icon(x):
        area = f"{16*scale}x{16*scale}+{(x-8)*scale}+{541*scale}"
        return subprocess.check_output(["import", "-window", win, "-crop", area,
                                        "-depth", "8", "rgb:-"], timeout=5)

    a, b, c = [icon(x) for x in (553, 637, 721)]
    assert len({a, b, c}) == 3, "Expected three distinct visible faders"

    def first(expected, action):
        until(f"First app incorrect after {action}", lambda: icon(553) == expected)

    def fader_levels(percent):
        gains = {app["name"]: app["gain"] for app in status_mixer()["applications"]}
        return (abs(gains.pop("BPlayer") - (percent / 100)**3) < .001
                and all(abs(gain - 1.) < .001 for gain in gains.values()))

    mouse(637, 257, "click", "--repeat", 3, "--delay", 15, 5)
    until("Wheel did not lower just the hovered fader", lambda: fader_levels(97))
    first(a, "adjusting the fader handle")
    mouse(637, 460, "click", "--repeat", 3, "--delay", 15, 4)
    until("Wheel over the rail did not restore unity", lambda: fader_levels(100))
    first(a, "adjusting the fader rail")
    mouse(637, 460, "keydown", "Shift", "click", 5, "keyup", "Shift")
    first(b, "Shift-wheel over the fader")
    mouse(765, 390, "click", 5)
    first(c, "wheel over the ruler")
    mouse(525, 583, "click", 1)
    first(b, "back button")
    mouse(580, 583, "mousedown", 1)
    try:
        mouse(797, 455)
        until("Dragging outside track left first fader unchanged", lambda: icon(553) != b)
        editor["key"]("Escape")
    finally:
        run("xdotool", "mouseup", 1)
    first(b, "cancelled drag")
    mouse(580, 583, "mousedown", 1)
    try:
        mouse(797, 455)
    finally:
        run("xdotool", "mouseup", 1)
    editor["key"]("Home")
    first(a, "Home")
    editor["key"]("Right")
    first(b, "Right")
    mouse(710, 583, "click", 1)
    until("Track click did not page forward", lambda: icon(553) != b)
    editor["key"]("Page_Up")
    first(b, "Page Up")
    editor["key"]("End")
    assert all(abs(app["gain"]-1.) < .001 and not any(s["muted"] for s in app["streams"])
               for app in status_mixer()["applications"]), "Scrolling changed playback"

    def muted():
        return {a["name"] for a in status_mixer()["applications"] if any(s["muted"] for s in a["streams"])}

    mouse(721, 549, "click", 1)
    until("Last fader did not control Player alone", lambda: muted() == {"Player"})
    mouse(721, 549, "click", 1)
    until("Last fader stayed muted", lambda: not muted())
    mouse(570, 583, "click", 1)
    editor["key"]("Home")
    first(a, "return to start")
    print("Mixer wheel, thumb, paging, cancellation and keyboard navigation passed", flush=True)


def main():
    directory = Path(os.environ["TRIBUTARY_CAPTURE_DIR"])
    reference = os.getenv("TRIBUTARY_REFERENCE_DIR")
    scale = int(os.getenv("GPUI_X11_SCALE_FACTOR", "1"))
    if scale not in (1, 2) or "WAYLAND_DISPLAY" in os.environ:
        raise SystemExit("Use scripts/test-isolated.sh --visuals with X11 scale 1 or 2")
    width, height = map(int, run("xdotool", "getdisplaygeometry").split())
    if width < 2600 or height < 1600:
        raise AssertionError(f"Xvfb screen too small for reliable clicks: {width} × {height}")
    directory.mkdir(parents=True)
    differences = []

    def capture(name, win, width, height, click=None, hover=None, resize=True):
        size = ["windowsize", win, width*scale, height*scale] if resize else []
        run("xdotool", "windowmove", win, 0, 0, *size,
            "windowraise", win, "windowfocus", win)
        if click:
            x, y, button = click
            time.sleep(.15)
            run("xdotool", "mousemove", "--window", win, x*scale, y*scale, "sleep", .12, "click", button)
        if hover:
            run("xdotool", "mousemove", "--window", win, *(v*scale for v in hover))
        else:
            run("xdotool", "mousemove", 2550, 1550)
        # Wait through the compositor resize and require two identical, nonblank frames.
        previous = None

        def settled():
            nonlocal previous
            data = subprocess.check_output(["import", "-window", win, "-depth", "8", "rgb:-"], timeout=5)
            stable = (len(data) == width * height * scale**2 * 3
                      and data == previous and len(set(data[::137])) > 12)
            previous = data
            return stable

        time.sleep(.3)
        until(f"{name} did not settle at {width} × {height}", settled)
        target = directory / f"{name}.png"
        subprocess.run(["magick", "-size", f"{width*scale}x{height*scale}", "-depth", "8",
                        "rgb:-", "-strip", target], input=previous, check=True, timeout=5)
        if reference:
            base = Path(reference) / target.name
            if not base.is_file() or subprocess.run(
                    ["magick", "compare", "-metric", "AE", base, target, "null:"],
                    capture_output=True, timeout=10).returncode:
                differences.append(name)
        print(f"Captured {name}", flush=True)

    def check_shortcuts(win, width, closed, name):
        capture(name, win, width, 690, (width - 34, 615, 1))
        if (directory / f"{closed}.png").read_bytes() == (directory / f"{name}.png").read_bytes():
            raise AssertionError(f"EQ shortcuts did not open beside Output at {width} px")
        editor["key"]("Escape")

    def status():
        return json.loads(call("status"))

    def panel_height(height):
        return f"HEIGHT={height*scale}" in run("xdotool", "getwindowgeometry", "--shell", quick)

    prefs = Path(os.environ["XDG_CONFIG_HOME"]) / "tributary/appearance.json"
    theme = os.getenv("TRIBUTARY_VISUAL_THEME", "dark")
    prefs.write_text(json.dumps(dict(system=False, mode="light" if theme == "light" else "dark",
                                     minimal=theme == "minimal",
                                     primary=0x8462ff if theme == "light" else 0x77dfd3)))
    run("pw-cli", "create-node", "adapter",
        f'{{ factory.name=support.null-audio-sink node.name={output} node.description="Studio" '
        'media.class=Audio/Sink audio.position=[ FL FR ] device.id=9001 object.linger=true }')
    until("Missing output", lambda: (status().get("mixer") or {}).get("selected_output") == output)
    with ExitStack() as stack:
        silence = stack.enter_context(open("/dev/zero", "rb"))
        stack.enter_context(audio["running"](["pw-cat", "--playback", "--target", output, *audio["PCM"],
            "--properties", "{ application.id=Player application.name=Player node.name=Player }", "-"],
            stdin=silence))
        until("Missing player", lambda: status()["mixer"]["applications"])
        # The gallery is a separate X11 client without an audio session.
        with audio["running"](["target/debug/tributary", "--gallery"]):
            gallery = until("Missing gallery window", lambda: editor["window"]("Gallery"))
            run("xdotool", "set_window", "--class", "org.example.Notebook", gallery)
            with audio["running"](["target/debug/tributary", "--quick-mixer"]) as standalone:
                quick = until("Missing standalone Quick Mixer", lambda: editor["window"]("Quick Mixer"))
                run("xdotool", "windowmove", quick, 0, 0, "windowraise", quick, "windowfocus", quick)
                until("Standalone Quick Mixer missed the idle app", lambda: panel_height(286))
                capture("quick-standalone", quick, 460, 286)
                # Use a synthetic node without writable channel volumes.
                run("pw-cli", "create-node", "spa-node-factory",
                    "{ factory.name=support.node.driver node.name=test-readonly application.name=Radio "
                    "media.class=Stream/Output/Audio node.autoconnect=false object.linger=true }")
                def readonly_node():
                    return next((n["id"] for n in audio["graph"]() if n["type"] == "PipeWire:Interface:Node"
                                 and audio["properties"](n).get("node.name") == "test-readonly"), None)
                node = until("Missing read-only fixture", readonly_node)
                until("Quick Mixer missed the read-only app", lambda: panel_height(324))
                assert len(status_mixer()["applications"]) == 1
                capture("quick-read-only", quick, 460, 324)
                run("pw-cli", "destroy", node)
                until("Quick Mixer kept a closed read-only app", lambda: panel_height(286))
                with idle_game():
                    until("Missing idle game client", lambda: "MOUSE.exe" in status_mixer().get("idle_applications", []))
                    until("Quick Mixer missed the idle game", lambda: panel_height(324))
                    run("import", "-window", quick, directory / "live-idle-game.png")
                until("Quick Mixer kept a closed game", lambda: panel_height(286))
                editor["key"]("Escape")
                assert standalone.wait(timeout=5) == 0
        stack.enter_context(audio["running"](["target/debug/tributary", "--mixer"]))
        win = until("Missing Mixer", editor["window"])
        capture("mixer", win, 820, 690)
        check_app_scrolling(win, scale, silence, capture, json.loads(call("export")))
        run("xdotool", "windowsize", win, 820*scale, 690*scale)
        with audio["running"](["pw-cat", "--playback", "--target", output, *audio["PCM"],
            "--properties", "{ application.id=discord application.name=Discord node.name=Discord }", "-"],
            stdin=silence):
            until("Missing Discord fixture", lambda: len(status_mixer()["applications"]) == 2)
            capture("discord", win, 820, 690)
        until("Discord fixture stayed open", lambda: len(status_mixer()["applications"]) == 1)
        def device_click(x, y):
            run("xdotool", "mousemove", "--window", win, x*scale, y*scale,
                "click", 1, "mousemove", "--window", win, 10, 10)
            time.sleep(.25)

        def pixels(x, y, width, height):
            region = f"{width*scale}x{height*scale}+{x*scale}+{y*scale}"
            return subprocess.check_output(["import", "-window", win, "-crop", region,
                                            "-depth", "8", "rgb:-"], timeout=5)

        def graph():
            # Exclude the dB labels and menu shadow to isolate the grid itself.
            return pixels(52, 104, 575, 270)

        capture("eq-analyzer", win, 820, 690, (76, 615, 1))
        left = graph()
        device_click(268, 492)
        until("Right channel missing from graph", lambda: graph() != left)
        editor["key"]("Left")
        editor["key"]("Return")
        until("Keyboard channel selection failed", lambda: graph() == left)
        editor["key"]("Escape")
        device_click(493, 79)
        until("Zoom in did not change the graph", lambda: graph() != left)
        device_click(463, 79)
        until("Zoom out did not restore the graph", lambda: graph() == left)
        capture("eq-view", win, 820, 690, (166, 615, 1))

        def spectrum_axis():
            return pixels(22, 119, 30, 455)

        default_axis = spectrum_axis()
        # Check outside the menu so the icon's hover background alone cannot pass.
        hint_area = (430, 574, 155, 18)
        before_hint = pixels(*hint_area)
        run("xdotool", "mousemove", "--window", win, 367*scale, 567*scale)
        until("Missing spectrum link tooltip", lambda: pixels(*hint_area) != before_hint)
        capture("eq-spectrum-link-hint", win, 820, 690, hover=(367, 567))
        device_click(216, 567)  # −60 dBFS
        assert spectrum_axis() != default_axis and graph() == left
        device_click(367, 567)  # Link to EQ, ±18 dB spans 36 dB
        linked_axis = spectrum_axis()
        assert linked_axis != default_axis and graph() == left
        device_click(165, 506)
        assert spectrum_axis() != linked_axis and graph() != left
        capture("eq-view-linked", win, 820, 690)
        editor["key"]("Escape")
        editor["key"]("ctrl+0")
        assert spectrum_axis() == default_axis and graph() == left
        device_click(166, 615)

        def drag_frequency(start, end, cancel=False):
            run("xdotool", "mousemove", "--window", win, start*scale, 445*scale,
                "mousedown", 1, "mousemove", "--window", win, end*scale, 445*scale)
            try:
                until("No drag preview", lambda: graph() != left)
                if cancel:
                    editor["key"]("Escape")
            finally:
                run("xdotool", "mouseup", 1)
            time.sleep(.2)

        drag_frequency(190, 255, cancel=True)
        until("Frequency drag did not cancel", lambda: graph() == left)
        drag_frequency(350, 315)
        assert graph() != left, "High frequency did not stick"
        device_click(523, 79)
        until("Reset did not restore the graph", lambda: graph() == left)
        device_click(166, 615)
        device_click(187, 445)
        run("xdotool", "type", "120")
        editor["key"]("Return")
        until("Exact low frequency did not change the graph", lambda: graph() != left)
        device_click(523, 79)
        until("Reset did not restore the graph", lambda: graph() == left)
        device_click(166, 615)
        device_click(165, 506)
        until("Response preset did not change the graph", lambda: graph() != left)
        assert spectrum_axis() == default_axis
        capture("eq-view-6db", win, 820, 690)
        editor["key"]("Escape")
        capture("eq-6db", win, 820, 690)
        device_click(523, 79)
        until("Reset did not restore both axes", lambda: graph() == left)
        capture("mixer-output", win, 820, 690, (127, 23, 1))
        editor["key"]("Escape")
        capture("eq-processing", win, 820, 690, (250, 615, 1))
        editor["key"]("Escape")
        assert not status()["mixer"].get("capture_links"), "Analyzer reported as an external capture"
        check_shortcuts(win, 820, "mixer", "eq-shortcuts")
        capture("output-controls", win, 820, 690, (705, 615, 1))
        check_loudness(directory, win, scale)
        capture("settings", win, 820, 690, (793, 23, 1))
        if (directory / "mixer.png").read_bytes() == (directory / "settings.png").read_bytes():
            raise AssertionError("The settings click did not open a dialog")
        capture("volume-settings", win, 820, 690, (471, 253, 1))
        original = json.loads(call("export"))
        assert original["system_sounds"]["grouped"], "System Sounds should default to on"
        device_click(596, 386)
        until("System Sounds opt-out was lost", lambda: not json.loads(call("export"))["system_sounds"]["grouped"])
        device_click(596, 506)
        until("System Sounds did not turn back on", lambda: json.loads(call("export"))["system_sounds"]["grouped"])
        device_click(410, 469)
        device_click(596, 559)
        def grouped():
            opts = json.loads(call("export")).get("system_sounds", {})
            return opts.get("grouped") and opts.get("exclude_from_app_sources") and opts.get("starting_percent") == 50
        until("System sound settings were lost", grouped)
        capture("system-sounds", win, 820, 690)
        def chime():
            run("xdotool", "mousemove", "--window", win, 580*scale, 429*scale, "click", 1)
        data = audio["record_stereo"](output, physical_ports=True, during=chime)
        peak = max(abs(x) for (x,) in struct.iter_unpack("<f", data))
        print(f"Notification preview at 50% peaked at {peak:.5f}", flush=True)
        assert .008 < peak < .013, peak
        def preview():
            return next((a for a in status_mixer()["applications"] if a["key"] == "media.role:Notification"), None)
        event = preview()
        assert event and event["name"] == "System Sounds" and abs(event["gain"]-.125) < .002, event
        until("Alert preview still active", lambda: not preview())
        device_click(594, 510)
        until("Alert mute setting did not save", lambda: json.loads(call("export"))["system_sounds"]["mute_new"])

        run("xdotool", "mousemove", "--window", win, 406*scale, 550*scale, "click", "--repeat", 5, 5)
        time.sleep(.3)
        device_click(280, 625)
        capture("system-output", win, 820, 690)
        until("Alert output was not saved", lambda: json.loads(call("export")).get(
            "application_outputs", {}).get("media.role:Notification") == output)
        editor["configuration"](original)
        editor["key"]("Escape")
        time.sleep(.25)
        run("xdotool", "mousemove", "--window", win, 793*scale, 23*scale, "click", 1)
        time.sleep(.3)
        capture("devices", win, 820, 690, (395, 253, 1))
        # The dialog is vertically centered and grows with the session setting.
        pause = status_mixer().get("pause_on_unplug")
        shift = 32 if pause is not None else 0
        if status_mixer().get("can_set_pause_on_unplug"):
            for value in (not pause, pause):
                device_click(598, 501)
                until("Pause on unplug did not update", lambda: status_mixer().get("pause_on_unplug") is value)
        def devices():
            return json.loads(call("export")).get("endpoint_preferences", {})

        before = json.loads(call("export"))
        device_click(594, 359 - shift)
        run("xdotool", "type", "Desk")
        device_click(261, 370 - shift)
        device_click(330, 465 - shift)
        capture("device-edit", win, 820, 690)
        device_click(482, 465 - shift)
        capture("output-defaults", win, 820, 690)
        device_click(545, 424)
        run("xdotool", "type", "75")
        device_click(545, 478)
        run("xdotool", "type", "50")
        device_click(577, 628)
        saved = {"alias": "Desk", "icon": "headphones", "hidden": True,
                 "preferred_percent": 75, "maximum_percent": 50}
        until("Output settings did not persist", lambda: devices().get(output) == saved)
        after = json.loads(call("export"))
        del after["endpoint_preferences"]
        assert after == before, "Device edits changed unrelated audio policy"
        assert status()["mixer"]["selected_output"] == output
        assert status()["mixer"]["outputs"][0]["gain"] == 1, "Saving changed the live volume"
        device_click(594, 359 - shift)
        # The alias is now displayed alongside the original node name.
        device_click(330, 477 - shift)
        device_click(593, 430 - shift)
        device_click(577, 477 - shift)
        until("Restoring the device lost settings", lambda:
              devices().get(output) == dict(saved, hidden=False, priority=1))
        editor["key"]("Escape")
        capture("alias", win, 820, 690)
        editor["configuration"](before)
        until("Alias did not clear", lambda: not devices())
        capture("stacked", win, 740, 690)
        capture("stacked-narrow", win, 480, 690)
        config = json.loads(call("export"))
        config["preferences"]["inline_faders"] = True
        editor["configuration"](config)
        capture("inline-wide", win, 740, 690)
        capture("inline", win, 480, 690)
        for name, x in [("analyzer-narrow", 40), ("view-narrow", 95), ("output-narrow", 370)]:
            capture(name, win, 480, 690, (x, 615, 1))
            editor["key"]("Escape")
        capture("processing-narrow", win, 480, 690, (147, 615, 1))
        editor["key"]("Escape")
        check_shortcuts(win, 480, "inline", "shortcuts-narrow")
        capture("menu", win, 480, 690, (425, 573, 3))
        editor["key"]("Escape")
        device_click(385, 23)
        quick = until("Mixer lightning button did not open Quick Mixer", lambda: editor["window"]("Quick Mixer"))
        capture("quick", quick, 460, 248)
        run("target/debug/tributary", "--quick-mixer")
        assert editor["window"]("Quick Mixer") == quick
        # Give the private Mixer window a second app's desktop identity. The
        # open panel should grow, and the same idle app should have a strip.
        run("xdotool", "set_window", "--class", "org.example.Notebook", win)
        until("Quick Mixer missed the idle app", lambda: panel_height(286))
        capture("quick-idle", quick, 460, 286)
        assert (directory / "quick-idle.png").read_bytes() == (directory / "quick-standalone.png").read_bytes()
        capture("quick-idle-narrow", quick, 360, 286)
        capture("mixer-idle", win, 820, 690)
        until("Quick Mixer remained open", lambda: not editor["window"]("Quick Mixer"))
        run("target/debug/tributary", "--quick-mixer")
        quick = until("Quick Mixer did not reopen", lambda: editor["window"]("Quick Mixer"))
        run("xdotool", "windowmove", quick, 0, 0, "windowraise", quick, "windowfocus", quick)
        until("Quick Mixer lost the existing idle app", lambda: panel_height(286))
        with audio["running"](["pw-cat", "--playback", "--target", output, *audio["PCM"],
            "--properties", "{ application.id=org.example.Notebook application.name=Notebook node.name=Notebook }", "-"],
            stdin=silence):
            until("Notebook playback missing", lambda: len(status_mixer()["applications"]) == 2)
            capture("quick-playing", quick, 460, 286, resize=False)
            assert (directory / "quick-idle.png").read_bytes() != (directory / "quick-playing.png").read_bytes()
            assert panel_height(286), "Quick Mixer duplicated the playing app"
        until("Notebook playback remained", lambda: len(status_mixer()["applications"]) == 1)
        run("xdotool", "set_window", "--class", "audio.fluid.Tributary", win)
        until("Quick Mixer kept a closed app", lambda: panel_height(248))
        capture("quick-menu", quick, 460, 248, (418, 156, 1))
        editor["key"]("Escape")
        def click_quick(x, y):
            run("xdotool", "mousemove", "--window", quick, x*scale, y*scale, "click", 1)

        def muted():
            return status()["mixer"]["applications"][0]["streams"][0]["muted"]

        sink = "@DEFAULT_AUDIO_SINK@"

        def matches_volume(percent):
            actual = float(run("wpctl", "get-volume", sink).split()[1])
            gain = status()["mixer"]["outputs"][0]["gain"]
            return abs(actual*100 - percent) < .01 and abs(gain ** (1/3)*100 - percent) < .5

        for button, expected in ((5, 99), (4, 100)):
            run("xdotool", "mousemove", "--window", quick, 186*scale, 78*scale, "click", button)
            until("Quick Mixer wheel disagrees with wpctl", lambda: matches_volume(expected))

        # Studio's 100% tick is 208 logical px from the start. Allow time
        # between presses so the second one cannot become a double-click reset.
        for percent in (0, 25, 50, 75, 100):
            time.sleep(.45)
            click_quick(round(35 + 2.08 * percent), 78)
            until(f"Quick Mixer volume disagrees with wpctl at {percent}%",
                  lambda: matches_volume(percent))
        editor["key"]("End")
        until("Quick Mixer did not reach 200%", lambda: matches_volume(200))
        for action, expected in (("volume-down", 195), ("volume-up", 200), ("volume-up", 200)):
            call(action)
            until(f"{action} missed the boost limit", lambda: matches_volume(expected))
        run("xdotool", "mousemove", "--window", quick, 6*scale, 6*scale)
        run("wpctl", "set-volume", sink, "50%")
        until("External 50% change missing", lambda: matches_volume(50))
        capture("quick-external", quick, 460, 248)
        for action, expected in (("volume-down", 45), ("volume-up-fine", 46),
                                 ("volume-up", 51), ("volume-down-fine", 50)):
            call(action)
            until(f"{action} failed", lambda: matches_volume(expected))
        for expected in (True, False):
            call("toggle-output-mute")
            until("Output mute shortcut failed", lambda: ("MUTED" in run("wpctl", "get-volume", sink)) == expected
                  and status()["mixer"]["outputs"][0]["muted"] == expected)
        normal = json.loads(call("export"))
        limited = dict(normal, playback_volume={"maximum_percent": 100, "decibels": True})
        editor["configuration"](limited)
        capture("quick-db", quick, 460, 248)
        assert matches_volume(50), "Changing the readout or boost limit changed playback"
        click_quick(315, 78)
        editor["key"]("End")
        until("Limited slider failed", lambda: matches_volume(100))
        call("volume-up")
        time.sleep(.2)
        assert matches_volume(100), "Shortcut exceeded the configured limit"
        editor["configuration"](dict(limited, endpoint_preferences={output: dict(saved, hidden=False)}))
        time.sleep(.3)
        assert matches_volume(100), "Saving a lower device limit changed playback"
        click_quick(135, 78)
        editor["key"]("End")
        until("Slider exceeded the device limit", lambda: matches_volume(50))
        call("volume-up")
        time.sleep(.2)
        assert matches_volume(50), "Shortcut exceeded the device limit"
        editor["configuration"](normal)
        run("wpctl", "set-volume", sink, "100%")
        until("External unity change missing", lambda: matches_volume(100))
        click_quick(379, 156)
        until("Quick Mixer did not mute Player", muted)
        assert not status()["mixer"]["outputs"][0]["muted"]
        click_quick(418, 156)
        time.sleep(.25)
        capture("quick-diagnosis", quick, 460, 248, (223, 135, 1))
        click_quick(241, 225)
        until("Diagnostics did not unmute Player", lambda: muted() is False)
        editor["key"]("Escape")
        click_quick(420, 78)
        until("Quick Mixer did not mute Studio", lambda: status()["mixer"]["outputs"][0]["muted"])
        assert not muted()
        click_quick(420, 78)
        until("Quick Mixer did not unmute Studio", lambda: not status()["mixer"]["outputs"][0]["muted"])
        player = status()["mixer"]["applications"][0]["key"]
        def choose(y):
            click_quick(418, 156)
            time.sleep(.2)
            click_quick(213, y)
            time.sleep(.2)

        choose(44)
        until("Pin did not persist", lambda: player in json.loads(call("export")).get("pinned_applications", []))
        choose(228)
        until("App destination did not persist", lambda:
              json.loads(call("export")).get("application_outputs", {}).get(player) == output)
        choose(75)
        until("Panel did not expand for the stream", lambda: panel_height(286))
        capture("quick-stream", quick, 460, 286)
        click_quick(379, 194)
        until("Stream mute failed", muted)
        click_quick(379, 194)
        until("Stream unmute failed", lambda: muted() is False)

        # A transient group must not receive a gain edit meant for Player.
        with ExitStack() as extra:
            run("xdotool", "mousemove", "--window", quick, 251*scale, 156*scale, "mousedown", 1)
            try:
                for index in range(8):
                    name = f"Aux{index}"
                    extra.enter_context(audio["running"](["pw-cat", "--playback", "--target", output,
                        *audio["PCM"], "--properties",
                        f"{{ application.id={name} application.name={name} node.name={name} }}", "-"],
                        stdin=silence))
                until("Transient players missing", lambda: len(status()["mixer"]["applications"]) == 9)
                run("xdotool", "mousemove", "--window", quick, 197*scale, 156*scale)
                def isolated_edit():
                    apps = status()["mixer"]["applications"]
                    return len(apps) == 9 and all(abs(a["gain"] - (.125 if a["key"] == player else 1)) < .01
                                                   for a in apps)
                until("Player drag moved another application", isolated_edit)
                editor["key"]("Escape")
            finally:
                run("xdotool", "mouseup", 1)
            until("Cancelling a drag failed", lambda: all(abs(a["gain"]-1.) < .001 for a in status()["mixer"]["applications"]))
            capture("quick-busy", quick, 460, 438)
        until("Transient players remained", lambda: len(status()["mixer"]["applications"]) == 1)
        run("pw-cli", "create-node", "adapter",
            '{ factory.name=audiotestsrc audio.channels=2 node.name=test-mic node.description="Desk mic" '
            'media.class=Audio/Source audio.position=[ FL FR ] device.id=9002 object.linger=true }')

        def mic():
            m = status()["mixer"]
            return next((i for i in m.get("inputs", []) if i["key"] == m["selected_input"]), {})

        until("Missing microphone", lambda: mic().get("muted") is False)
        run("xdotool", "mousemove", "--window", quick, 10, 10)
        capture("quick-input", quick, 460, 362)
        capture("quick-input-controls", quick, 460, 362, (107, 116, 1))
        editor["key"]("Escape")
        click_quick(191, 154)
        time.sleep(.3)
        until("Input gain did not reach 50%", lambda: abs(mic()["gain"] - .125) < .004)
        editor["key"]("Right")
        until("Input keyboard adjustment failed", lambda: abs(mic()["gain"] - .51**3) < .004)
        time.sleep(.5)
        run("xdotool", "mousemove", "--window", quick, 97*scale, 154*scale, "mousedown", 1)
        try:
            until("Input drag did not start", lambda: .005 < mic()["gain"] < .013)
            # Let the confirmed low gain reach the GUI before the next motion.
            time.sleep(.25)
            run("xdotool", "mousemove", "--window", quick, 285*scale, 154*scale)
            until("Input readback interrupted the drag", lambda: .49 < mic()["gain"] < .54)
            editor["key"]("Escape")
        finally:
            run("xdotool", "mouseup", 1)
        until("Input cancellation failed", lambda: abs(mic()["gain"] - .51**3) < .004)
        click_quick(420, 154)
        until("Inline microphone mute failed", lambda: mic().get("muted"))
        assert matches_volume(100) and not status()["mixer"]["outputs"][0]["muted"]
        run("xdotool", "mousemove", "--window", quick, 10, 10)
        capture("quick-input-muted", quick, 460, 362)
        with ExitStack() as capture_clients:
            for name, node, props in [("Call", "test-mic", ""), ("Recorder", output, "stream.capture.sink=true")]:
                capture_clients.enter_context(audio["running"](["pw-cat", "--record", "--target", node,
                    *audio["PCM"], "--properties", f"{{ application.name={name} node.name={name} {props} }}",
                    "-"], stdout=subprocess.DEVNULL))
            until("Capture activity missing", lambda: len(status()["mixer"].get("capture_links", [])) == 2)
            capture("quick-capture", quick, 460, 362, (107, 116, 1))
            editor["key"]("Escape")
            assert mic()["muted"]
        until("Capture activity remained", lambda: not status()["mixer"].get("capture_links"))
        click_quick(420, 154)
        until("Inline microphone unmute failed", lambda: mic().get("muted") is False)
        def mic_node(name):
            return any(n["type"] == "PipeWire:Interface:Node"
                       and audio["properties"](n).get("node.name") == f"tributary.microphone-{name}"
                       for n in audio["graph"]())
        click_quick(106, 116)
        time.sleep(.3)
        assert not mic_node("test"), "Opening the input picker activated the microphone"
        click_quick(209, 195)
        until("Microphone meter did not start", lambda: mic_node("test"))
        editor["key"]("Escape")
        until("Meter remained active on Escape", lambda: not mic_node("test"))
        click_quick(106, 116)
        time.sleep(.3)
        click_quick(209, 195)
        until("Microphone meter did not restart", lambda: mic_node("test"))
        time.sleep(.5)
        run("xdotool", "mousemove", 2550, 1550)
        run("import", "-window", quick, directory / "live-microphone.png")
        assert any(link["source"] == "test-mic" for link in status_mixer()["capture_links"])
        assert not mic_node("preview")
        click_quick(212, 243)
        until("Recording did not release its input", lambda: not mic_node("test"))
        assert not mic_node("preview"), "Microphone test played without a request"
        time.sleep(.4)
        run("import", "-window", quick, directory / "mic-ready.png")
        click_quick(214, 220)
        until("Playback stream missing", lambda: mic_node("preview"))
        assert not mic_node("test")
        peaks = audio["record_stereo_peak"](output, physical_ports=True)
        print(f"Recorded microphone preview peaks {peaks}", flush=True)
        assert all(.12 < level < .15 for level in peaks), peaks
        until("Preview did not drain", lambda: not mic_node("preview"))
        time.sleep(.4)
        click_quick(214, 220)
        until("Could not replay the clip", lambda: mic_node("preview"))
        editor["key"]("Escape")
        until("Playback stayed active after cancellation", lambda: not mic_node("preview"))
        click_quick(106, 116)
        time.sleep(.3)
        click_quick(209, 195)
        until("Microphone test unavailable after replay", lambda: mic_node("test"))
        editor["key"]("Escape")
        until("Test microphone still active after closing", lambda: not mic_node("test"))
        editor["key"]("Escape")
        until("Quick Mixer stayed open", lambda: not editor["window"]("Quick Mixer"))
        run("target/debug/tributaryctl", "quick-mixer")
        quick = until("Quick Mixer did not reopen", lambda: editor["window"]("Quick Mixer"))
        run("xdotool", "windowfocus", quick)
        time.sleep(.3)
        run("xdotool", "windowfocus", win)
        until("Quick Mixer did not dismiss on focus loss", lambda: not editor["window"]("Quick Mixer"))
        capture("mixer-input", win, 820, 690, (233, 23, 1))
        editor["key"]("Escape")
        device = call("create", "Broadcast Mix")
        monitor = call("monitor", device, output)
        until("Monitor did not connect", lambda: f"{device}/{monitor}" in status()["live_routes"])
        run("target/debug/tributary", "--routing")
        win = until("Missing Routing", lambda: editor["window"]("Routing"))
        capture("routing", win, 1180, 760)
        def monitor_gain():
            mix = next(d for d in json.loads(call("export"))["devices"] if d["id"] == device)
            return next(m["controls"]["gain"] for m in mix["monitors"] if m["id"] == monitor)

        for button, expected in ((5, .99), (4, 1.)):
            run("xdotool", "mousemove", "--window", win, 1000*scale, 297*scale, "click", button)
            until("Wheel did not adjust linear monitor gain", lambda: abs(monitor_gain() - expected) < .001)
        capture("patchbay", win, 480, 690)
        check_new_playback(win, scale, directory, device, silence)
        run("pw-cli", "create-node", "adapter",
            '{ factory.name=support.null-audio-sink node.name=test-io node.description="Console" '
            'media.class=Audio/Sink audio.position=[ FL FR RL RR ] audio.channels=4 device.id=9003 '
            'adapter.auto-port-config={ mode=dsp monitor=true position=preserve } object.linger=true }')
        until("Missing four outputs", lambda: any(e["node"] == "test-io" and e["channels"] == 4
            for e in status()["endpoints"]))
        capture("interface", win, 1180, 760, (1143, 144, 1))
        previous = call("export")
        capture("interface-ports", win, 1180, 760, (554, 427, 1))
        assert call("export") == previous, "Opening the port picker created an unintended route"
        run("xdotool", "mousemove", "--window", win, 521*scale, 376*scale, "click", 1)
        def rear_pair():
            mix = next(d for d in json.loads(call("export"))["devices"] if d["id"] == device)
            return any(m["node"] == "test-io" and m["wires"] == [{"from": 0, "to": 2},
                       {"from": 1, "to": 3}] for m in mix["monitors"])
        until("Selected output pair missing", rear_pair)
        capture("interface-linked", win, 1180, 760)
        mixer_win = editor["window"]()
        virtual_input, virtual_output = f"tributary.{device}.source", f"tributary.{device}.sink"
        def physical_inputs():
            return [i for i in status_mixer().get("inputs", []) if i["key"] != virtual_input]

        def select_row(x, y):
            run("xdotool", "mousemove", "--window", mixer_win, x*scale, y*scale, "click", 1)

        capture("mixer-outputs", mixer_win, 820, 690, (127, 23, 1))
        select_row(192, 127)
        until("Mixer did not select the virtual output", lambda: status_mixer()["selected_output"] == virtual_output)
        capture("mixer-virtual-output", mixer_win, 820, 690, (127, 23, 1))
        select_row(192, 95)
        until("Mixer did not restore Studio", lambda: status_mixer()["selected_output"] == output)
        capture("mixer-virtual-choices", mixer_win, 820, 690, (233, 23, 1))
        select_row(226, 96)
        until("Mixer did not select the virtual input", lambda: status_mixer()["selected_input"] == virtual_input)
        capture("mixer-virtual-input", mixer_win, 820, 690, (233, 23, 1))
        editor["key"]("Escape")
        run("target/debug/tributary", "--quick-mixer")
        quick = until("Quick Mixer did not open for virtual input", lambda: editor["window"]("Quick Mixer"))
        capture("quick-virtual-input", quick, 460, 324, (112, 116, 1))
        click_quick(144, 154)
        until("Quick Mixer did not restore Desk mic", lambda: status_mixer()["selected_input"] == "test-mic")
        editor["key"]("Escape")
        until("Quick Mixer did not close", lambda: not editor["window"]("Quick Mixer"))
        capture("mixer-routing", mixer_win, 820, 690, (233, 23, 1))
        previous = call("export")
        run("xdotool", "mousemove", "--window", mixer_win, 320*scale, 170*scale, "click", 1)
        time.sleep(.25)
        capture("interface-input", win, 1180, 760)
        assert (directory / "interface-input.png").read_bytes() != (directory / "interface-linked.png").read_bytes()
        editor["key"]("Escape")
        assert call("export") == previous, "Cancelling a channel assignment changed the mix"
        run("pw-cli", "create-node", "adapter",
            '{ factory.name=audiotestsrc audio.channels=2 node.name=call-mic node.description="Headset" '
            'media.class=Audio/Source audio.position=[ FL FR ] device.id=9004 object.linger=true }')
        until("Second mic missing", lambda: len(physical_inputs()) == 2)
        capture("mixer-inputs", mixer_win, 820, 690, (233, 23, 1))
        # Gain and mute on the second row must leave the default microphone alone.
        selected = status_mixer()["selected_input"]
        other = next(i["key"] for i in physical_inputs() if i["key"] != selected)
        original = mic()["gain"]

        def other_gain(percent):
            m = status_mixer()
            gains = {i["key"]: i["gain"] for i in m["inputs"]}
            return (m["selected_input"] == selected and gains[selected] == original
                    and abs(gains[other] - (percent / 100)**3) < .004)

        select_row(429, 96)
        until("Gain changed the wrong input", lambda: other_gain(50))
        editor["key"]("Right")
        until("Keyboard changed the wrong input", lambda: other_gain(51))
        run("xdotool", "mousemove", "--window", mixer_win, 429*scale, 96*scale, "click", 5)
        until("Wheel changed the wrong input", lambda: other_gain(50))
        editor["double_click"](mixer_win, 468*scale, 96*scale)
        until("Input gain did not return to unity", lambda: other_gain(100))

        def only_other_muted():
            m = status_mixer()
            return m["selected_input"] == selected and {i["key"]: i["muted"] for i in m["inputs"] if i["key"] != virtual_input} == {
                selected: False, other: True}
        select_row(560, 96)
        until("Mute changed the wrong device", only_other_muted)
        editor["key"]("space")
        until("Keyboard unmute failed", lambda: all(i["muted"] is False for i in physical_inputs()))
        assert status_mixer()["selected_input"] == selected
        # Moving straight out of the window can leave a delayed tooltip
        # over the microphone rows. Move across a neutral spot first.
        run("xdotool", "mousemove", "--window", mixer_win, 406*scale, 166*scale,
            "click", 1, "mousemove", "--window", mixer_win, 10, 10)
        until("Mute all missed a microphone", lambda:
              len(physical_inputs()) == 2 and all(i["muted"] for i in physical_inputs()))
        assert not next(i["muted"] for i in status_mixer()["inputs"] if i["key"] == virtual_input)
        capture("mixer-muted-inputs", mixer_win, 820, 690)
        editor["key"]("space")
        until("Unmute all missed a microphone", lambda: all(i["muted"] is False for i in physical_inputs()))
        assert other_gain(100), "Unmute all changed gain or selection"
        time.sleep(.3)
        editor["key"]("space")
        until("Mute all did not return", lambda: all(i["muted"] for i in physical_inputs()))

        def check_scroll(name, x, y):
            # Compare the name itself after the initial hover highlight has settled.
            region = f"{48*scale}x{14*scale}+{(x-24)*scale}+{(y-7)*scale}"
            def label():
                return subprocess.check_output(["import", "-window", mixer_win, "-crop", region,
                                                "-depth", "8", "rgb:-"], timeout=5)
            run("xdotool", "mousemove", "--window", mixer_win, x*scale, y*scale)
            time.sleep(.25)
            start = label()
            time.sleep(1)
            run("import", "-window", mixer_win, directory / f"live-{name}-scroll.png")
            assert label() != start, f"Long {name} name did not scroll on hover"
            if name == "input":
                previous = label()
                def at_end():
                    nonlocal previous
                    time.sleep(.25)
                    frame = label()
                    paused = frame == previous and frame != start
                    previous = frame
                    return paused
                until("No pause at the end of the device name", at_end)
                time.sleep(.9)
                assert previous == label(), "Device name reversed too soon"
                run("import", "-window", mixer_win, directory / "live-input-end.png")
                until("Device name did not scroll back", lambda: previous != label())
            run("xdotool", "mousemove", "--window", mixer_win, 10, 10)

        # Long labels and dB readouts must leave both gain and mute reachable.
        config = json.loads(call("export"))
        editor["configuration"](dict(config, playback_volume={"decibels": True},
            endpoint_preferences={selected: {"alias": "Conference room desk microphone"}}))
        capture("mixer-inputs-narrow", mixer_win, 480, 690)
        capture("mixer-inputs-minimum", mixer_win, 360, 690)
        check_scroll("input", 50, 62)
        run("xdotool", "mousemove", "--window", mixer_win, 195*scale, 96*scale, "click", 1)
        until("Narrow dB slider missed the headset", lambda: other_gain(50))
        run("xdotool", "mousemove", "--window", mixer_win, 338*scale, 96*scale, "click", 1)
        until("Narrow mute missed the headset", lambda: mic()["muted"] and
              any(i["key"] == other and not i["muted"] for i in status_mixer()["inputs"]))
        editor["key"]("Escape")
        editor["configuration"](dict(config, endpoint_preferences={
            output: {"alias": "Conference room speakers and headphone amplifier"}}))
        capture("mixer-long-output", mixer_win, 360, 690)
        check_scroll("output-header", 137, 23)
        run("xdotool", "mousemove", "--window", mixer_win, 127*scale, 23*scale,
            "click", 1, "mousemove", "--window", mixer_win, 10, 10)
        capture("mixer-long-output-menu", mixer_win, 360, 690)
        check_scroll("output", 144, 93)
        editor["key"]("Escape")
        # Exercise the live measurement rows last. The DSP can stay connected
        # in pass-through after a limiter is removed.
        editor["configuration"](dict(config, output_limiters={output: -1.}))
        until("Limiter did not engage", lambda: any(o["key"] == output and o.get("eq_sample_rate")
              for o in status_mixer()["outputs"]))
        capture("output-levels", mixer_win, 820, 690, (705, 615, 1))
        editor["key"]("Escape")
        # A flat curve has no saved override. Restoring defaults removes the entry.
        flat_config = json.loads(call("export"))

        def saved_band(index=1):
            eq = json.loads(call("export")).get("output_equalizers", {}).get(output)
            return eq["bands"][index] if eq else {}

        def click_band(x, y):
            run("xdotool", "mousemove", "--window", mixer_win, x*scale, y*scale,
                "click", 1, "mousemove", "--window", mixer_win, 10, 10)
            time.sleep(.25)

        def band_panel():
            region = f"{90*scale}x{85*scale}+{100*scale}+{475*scale}"
            return subprocess.check_output(["import", "-window", mixer_win, "-crop", region,
                                            "-depth", "8", "rgb:-"], timeout=5)

        closed = band_panel()
        capture("band", mixer_win, 820, 690, (382, 347, 1))
        assert band_panel() != closed
        click_band(385, 23)
        until("Header click left band controls open", lambda: band_panel() == closed)
        editor["key"]("1")
        until("Band 1 shortcut failed", lambda: band_panel() != closed)
        click_band(550, 487)
        editor["key"]("3")
        click_band(107, 487)
        until("Band menu shortcut did not select band 3", lambda: saved_band(2).get("enabled") is False)
        editor["key"]("ctrl+z")
        until("Band 3 bypass undo failed", lambda: json.loads(call("export")) == flat_config)
        click_band(35, 79)
        until("Bypass did not apply", lambda: not json.loads(call("eq-export", output))["enabled"])
        capture("eq-bypassed", mixer_win, 820, 690)
        region = f"{655*scale}x{485*scale}+{18*scale}+{106*scale}"
        graph_pixels = subprocess.check_output(["import", "-window", mixer_win, "-crop", region,
                                                 "-depth", "8", "rgb:-"], timeout=5)
        assert graph_pixels[::3] == graph_pixels[1::3] == graph_pixels[2::3], "Bypassed plot still has color"
        click_band(35, 79)
        until("EQ did not re-enable", lambda: json.loads(call("export")) == flat_config)
        editor["key"]("2")
        until("Band 2 shortcut failed", lambda: band_panel() != closed)

        run("xdotool", "mousemove", "--window", mixer_win, 146*scale, 529*scale)
        time.sleep(.8)
        capture("band-shape-hint", mixer_win, 820, 690, hover=(146, 529))
        capture("band-shape", mixer_win, 820, 690, (146, 529, 1))
        click_band(200, 271)
        until("Shape menu did not select Low shelf", lambda: saved_band().get("shape") == "low_shelf")
        capture("band-low-shelf", mixer_win, 820, 690)
        editor["key"]("ctrl+z")
        until("Shape undo failed", lambda: json.loads(call("export")) == flat_config)
        capture("band-channel", mixer_win, 820, 690, (546, 529, 1))
        click_band(608, 395)
        until("Channel menu did not select Left", lambda: saved_band().get("channel") == "left")
        click_band(546, 529)
        click_band(608, 364)
        until("Stereo did not restore linked processing", lambda: json.loads(call("export")) == flat_config)
        def headphones():
            return subprocess.check_output(["import", "-window", mixer_win, "-crop",
                f"{24*scale}x{24*scale}+{504*scale}+{475*scale}", "-depth", "8", "rgb:-"], timeout=5)

        idle = headphones()
        capture("band-options", mixer_win, 820, 690, (550, 487, 1))
        editor["key"]("Down")
        editor["key"]("Return")
        capture("band-audition", mixer_win, 820, 690)
        assert headphones() != idle, "Audition did not show the stop button"
        click_band(516, 487)
        assert headphones() == idle, "Stop did not clear the audition indicator"
        click_band(550, 487)
        click_band(610, 384)
        click_band(550, 529)
        click_band(608, 364)
        capture("band-first", mixer_win, 820, 690)
        click_band(107, 487)
        until("Band list did not select the first band", lambda: saved_band(0).get("enabled") is False)
        editor["key"]("ctrl+z")
        until("Band 1 bypass undo failed", lambda: json.loads(call("export")) == flat_config)
        editor["key"]("ctrl+Right")
        click_band(107, 487)
        until("Power did not bypass band 2", lambda: saved_band().get("enabled") is False)
        capture("band-bypassed", mixer_win, 820, 690)
        click_band(107, 487)
        until("Power did not restore band 2", lambda: json.loads(call("export")) == flat_config)
        capture("band-enabled", mixer_win, 820, 690)
        capture("band-narrow", mixer_win, 480, 690)
        capture("band-minimum", mixer_win, 360, 690)
        editor["key"]("ctrl+a")
        capture("band-group", mixer_win, 360, 690)
        capture("band-closed", mixer_win, 820, 690, (582, 487, 1))
        # Apply a curve from another client and change only its processing
        # in the open menu. Compare settings after the round trip and undo.
        curve = dict(enabled=True, design="matched", bands=[
            dict(shape="bell", frequency=hz, gain_db=db, q=1., enabled=True)
            for hz, db in [(80, 6), (350, -3), (1800, 4), (5200, -2), (12000, 3)]])
        editor["configuration"](dict(flat_config, output_equalizers={output: curve}))
        call("eq-oversampling", output, "4")
        before = json.loads(call("export"))
        capture("eq-processing-4x", mixer_win, 820, 690, (250, 615, 1))
        click_band(330, 567)
        until("Oversampling did not reach the CLI", lambda: json.loads(call("eq-export", output)).get("oversampling") == 2)
        editor["key"]("Escape")
        editor["key"]("ctrl+z")
        until("Undo lost the external settings", lambda: json.loads(call("export")) == before)
        editor["configuration"](config)
        until("Limiter config did not restore", lambda: json.loads(call("export")) == config)
        call("next-output")
        until("Cycling skipped virtual playback", lambda: status_mixer()["selected_output"] == virtual_output)
        call("next-output")
        until("Missing multichannel output", lambda: status_mixer()["selected_output"] == "test-io")
        capture("analyzer-surround", mixer_win, 820, 690, (76, 615, 1))
        editor["key"]("Escape")
    with audio["running"](["target/debug/tributary", "--gallery"]):
        win = until("Missing component gallery", lambda: editor["window"]("Gallery"))
        capture("gallery", win, 540, 480)
        editor["key"]("Tab")
        capture("gallery-focus", win, 540, 480)
        capture("gallery-menu", win, 540, 480, (495, 156, 1))
        editor["key"]("Escape")
        capture("gallery-hover", win, 540, 480, hover=(220, 156))
        capture("gallery-light", win, 540, 480, (366, 414, 1))
        capture("gallery-minimal", win, 540, 480, (431, 414, 1))
        capture("gallery-violet", win, 540, 480, (500, 414, 1))
        # A missing menu or a broken focus/hover state can otherwise become
        # the new baseline on the first run.
        for left, right in [("gallery", "gallery-focus"), ("gallery-focus", "gallery-menu"),
                            ("gallery", "gallery-hover"), ("gallery-light", "gallery-minimal"),
                            ("gallery-minimal", "gallery-violet")]:
            if (directory / f"{left}.png").read_bytes() == (directory / f"{right}.png").read_bytes():
                raise AssertionError(f"No visible change between {left} and {right}")
    if differences:
        raise SystemExit("Review changed or missing captures in " + str(directory) + " — " + ", ".join(differences))


if __name__ == "__main__":
    main()
