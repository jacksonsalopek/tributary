#!/usr/bin/env python3
"""Measure control latency and verify convergence on a private, growing PipeWire graph."""
from contextlib import ExitStack, contextmanager
import json
import math
import os
from pathlib import Path
import runpy
import statistics
import struct
import subprocess
import tempfile
import time

from gi.repository import Gio, GLib

assert os.environ.get("TRIBUTARY_PRIVATE_DENSITY_TEST") == "1", "Run scripts/test-isolated.sh --density"
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def call(method, signature="()", *args):
    return bus.call_sync("audio.fluid.Tributary.Daemon", "/audio/fluid/Tributary",
                         "audio.fluid.Tributary1", method, GLib.Variant(signature, args),
                         None, Gio.DBusCallFlags.NONE, 10000, None).unpack()


def status():
    return json.loads(call("AudioStatus")[0])


def wait_for(predicate):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        state = status()
        if predicate(state):
            return state
        time.sleep(.005)
    raise AssertionError(f"Graph did not converge: {state.get('error')}, "
                         f"{len(state.get('live_routes', []))} live routes")


def stats(times):
    return f"{statistics.median(times):.2f}/{sorted(times)[math.ceil(.95 * len(times))-1]:.2f}"


PCM = ["--raw", "--format", "f32", "--rate", "48000", "--channels", "2", "-"]


@contextmanager
def play(target, app, source):
    with subprocess.Popen(["pw-cat", "--playback", "--target", target, "--properties",
                           f"{{ application.id={app} application.name={app} node.name={app} }}",
                           *PCM], stdin=source) as player:
        try:
            yield
        finally:
            player.terminate()
            player.wait(timeout=5)


def check_continuity(config, revision, sources):
    # The left channel measures total gain. The right encodes a counter
    # modulo 251 so a skipped or repeated 256-frame quantum is detectable.
    frames = []
    watch = bus.signal_subscribe("audio.fluid.Tributary.Daemon", "audio.fluid.Tributary1",
                                 "VuChanged", "/audio/fluid/Tributary", None,
                                 Gio.DBusSignalFlags.NONE, lambda *args: frames.append(args[5].unpack()))
    call("SubscribeVu", "(y)", 120)
    try:
        with tempfile.TemporaryFile() as capture, subprocess.Popen(
                ["pw-cat", "--record", "--target", "tributary.dense.source", *PCM],
                stdout=capture) as recorder:
            try:
                context = GLib.MainContext.default()
                time.sleep(.25)
                for i in range(48):
                    time.sleep(.016)
                    sources[-1]["controls"]["gain"] = .5 if i % 2 else 1.
                    revision, = call("ReplaceConfiguration", "(ts)", revision, json.dumps(config))
                    while context.iteration(False):
                        pass
                time.sleep(.1)
            finally:
                recorder.terminate()
                recorder.wait(timeout=5)
            capture.seek(0)
            samples = list(struct.iter_unpack("<ff", capture.read()))
    finally:
        call("SubscribeVu", "(y)", 0)
        bus.signal_unsubscribe(watch)
    assert frames and frames[-1][0] == 120
    assert {f"dense/{s['id']}" for s in sources} <= json.loads(frames[-1][1]).keys()
    # Exclude recorder startup and teardown.
    steady = samples[9600:-2400]
    assert len(steady) > 32000, len(steady)
    previous = None
    gaps = 0
    for left, right in steady:
        assert .06399 <= left <= .06451, left
        counter = round(-500 * right / left)
        gaps += previous is not None and counter != (previous + 1) % 251
        previous = counter
    print(f"128 routes, 48 live edits, {len(frames)} VU frames at requested 120 Hz, "
          f"{len(steady)} recorded PCM frames, {gaps} counter discontinuities", flush=True)
    assert not gaps
    return revision


def check_active(config, revision, sources):
    # All 128 routes carry the same calibrated channel pair. Measure the
    # actual sum at the virtual device, then the sum after a live gain edit.
    with tempfile.TemporaryFile() as tone:
        cycle = b"".join(struct.pack("<ff", .001, -.0005 * i / 250) for i in range(251))
        tone.write(cycle * 2400)
        tone.seek(0)
        with play("tributary.dense.sink", "dense-tone", tone):
            for gain in [1., .5]:
                for source in sources:
                    source["controls"]["gain"] = gain
                revision, = call("ReplaceConfiguration", "(ts)", revision, json.dumps(config))
                wait_for(lambda s: s.get("config_revision") == revision)
                target = [.128 * gain, .064 * gain]
                deadline = time.monotonic() + 4
                seen = set()
                while len(seen) < 5:
                    seq, peaks, _ = call("FastLevels", "(s)", "dense")
                    if all(abs(v - expected) < .0002 for v, expected in zip(peaks, target, strict=True)):
                        seen.add(seq)
                    assert time.monotonic() < deadline, (peaks, target)
                    time.sleep(.006)
                print(f"128 active routes, gain {gain}: stereo peaks {peaks[0]:.4f}/{peaks[1]:.4f}", flush=True)
            revision = check_continuity(config, revision, sources)
    return revision


def check_streams():
    def keys(s):
        return {a["name"] for a in s["mixer"]["applications"] if a["name"].startswith("load-")}

    names = {f"load-{i}" for i in range(32)}
    with ExitStack() as stack:
        silence = stack.enter_context(open("/dev/zero", "rb"))
        for name in sorted(names):
            stack.enter_context(play("density-output", name, silence))
        state = wait_for(lambda s: keys(s) == names)
        assert names <= {e["name"] for e in state["endpoints"] if e["kind"] == "application"}
        assert all(len(a["streams"]) == 1 for a in state["mixer"]["applications"] if a["name"] in names)
    wait_for(lambda s: not keys(s) and not any(e["name"] in names for e in s["endpoints"]))
    print("32 separate applications appeared and disappeared in both routing and mixer status", flush=True)


def check_scrolling(revision):
    editor = runpy.run_path(str(Path(__file__).with_name("check-eq-editor.py")))
    run = editor["run"]
    with editor["running"](["target/debug/tributary", "--routing"]):
        win = editor["until"]("Routing window missing", lambda: editor["window"]("Routing"))
        time.sleep(2)
        run("xdotool", "mousemove", "--window", win, 670, 550,
            "click", "--repeat", 650, "--delay", 3, 5)
        time.sleep(.8)
        # Click the last card's mute control in the default 1180 x 760 window.
        run("xdotool", "mousemove", "--window", win, 286, 718, "click", 1)
        wait_for(lambda s: s.get("config_revision") == revision + 1)
        saved = json.loads(call("Configuration")[0])
        routes = saved["config"]["devices"][0]["sources"]
        assert [s["id"] for s in routes if s["controls"]["mute"]] == ["s127"]
        print("Scrolled to the last of 128 source cards and muted only that source", flush=True)
        # The narrow editor scrolls its source list independently of the
        # output bank. Its last card must still target the same route.
        run("xdotool", "windowsize", win, 480, 690)
        time.sleep(.4)
        run("xdotool", "mousemove", "--window", win, 120, 460,
            "click", "--repeat", 650, "--delay", 3, 5)
        time.sleep(.8)
        run("xdotool", "mousemove", "--window", win, 34, 660, "click", 1)
        wait_for(lambda s: s.get("config_revision") == saved["revision"] + 1)
        saved = json.loads(call("Configuration")[0])
        routes = saved["config"]["devices"][0]["sources"]
        assert len(routes) == 128 and not any(s["controls"]["mute"] for s in routes)
        print("Unmuted the same source in the narrow routing editor", flush=True)
        return saved["revision"]


subprocess.run(["pw-cli", "create-node", "adapter",
                "{ factory.name=support.null-audio-sink node.name=density-output "
                "media.class=Audio/Sink audio.position=[ FL FR ] object.linger=true }"], check=True)
wait_for(lambda s: s.get("mixer") and any(o["key"] == "density-output" and o["gain"] is not None
                                        for o in s["mixer"]["outputs"]))
snapshot = json.loads(call("Configuration")[0])
config, revision = snapshot["config"], snapshot["revision"]
sources = []
config["devices"] = [dict(id="dense", name="Dense", enabled=True, channels=["L", "R"],
                          sources=sources, monitors=[])]
for count in [16, 64, 128, 16]:
    del sources[count:]
    for i in range(len(sources), count):
        sources.append(dict(id=f"s{i}", name=f"Source {i}", kind=dict(type="pass_thru"),
                            controls=dict(enabled=True, gain=1., mute=False),
                            wires=[{"from": n, "to": n} for n in range(2)]))
    expected = {f"dense/s{n}" for n in range(count)}
    start = time.monotonic()
    revision, = call("ReplaceConfiguration", "(ts)", revision, json.dumps(config))
    wait_for(lambda s: set(s["live_routes"]) == expected)
    elapsed = 1000 * (time.monotonic() - start)
    time.sleep(.3)
    writes, controls = [], []
    for i in range(24):
        sources[-1]["controls"]["gain"] = .7 if i % 2 else .9
        payload = json.dumps(config)
        start = time.monotonic()
        revision, = call("ReplaceConfiguration", "(ts)", revision, payload)
        middle = time.monotonic()
        call("SetOutputVolume", "(sd)", "density-output", .5 if i % 2 else 1.)
        end = time.monotonic()
        writes.append(1000 * (middle - start))
        controls.append(1000 * (end - middle))
    final = wait_for(lambda s: s.get("config_revision") == revision
                     and any(o["key"] == "density-output" and o["gain"] == .5
                             for o in s["mixer"]["outputs"]))
    assert set(final["live_routes"]) == expected and not final["error"]
    print(f"{count} stereo sources, convergence {elapsed:.1f} ms, "
          f"p50/p95 ms: config {stats(writes)}, subsequent mixer call {stats(controls)}", flush=True)

    if count == 128:
        revision = check_active(config, revision, sources)
        check_streams()
        if os.environ.get("TRIBUTARY_TEST_EDITOR") == "1":
            revision = check_scrolling(revision)

# Check that the next status change can be observed without polling.
def check_notification():
    changes = []
    bus.signal_subscribe("audio.fluid.Tributary.Daemon", "audio.fluid.Tributary1",
                         "AudioStatusChanged", "/audio/fluid/Tributary", None,
                         Gio.DBusSignalFlags.NONE, lambda *_: changes.append(time.monotonic()))
    time.sleep(.1)
    context = GLib.MainContext.default()
    while context.iteration(False):
        pass
    changes.clear()
    start = time.monotonic()
    call("SetOutputVolume", "(sd)", "density-output", .75)
    while time.monotonic() - start < 2:
        context.iteration(False)
        if changes:
            changes.clear()
            state = status()
            if any(o["key"] == "density-output" and o["gain"] == .75 for o in state["mixer"]["outputs"]):
                assert state["config_revision"] == revision
                break
        time.sleep(.001)
    else:
        raise AssertionError("No audio status notification for native control update")
    print(f"Observed mixer gain from notification in {1000*(time.monotonic()-start):.2f} ms")


check_notification()
