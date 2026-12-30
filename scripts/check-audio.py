#!/usr/bin/env python3
"""Exercise Tributary through D-Bus and the active PipeWire graph."""
import json
from contextlib import contextmanager
import math
import os
import queue
import selectors
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time

CLI = sys.argv[1] if len(sys.argv) > 1 else "target/debug/tributaryctl"
PCM = ["--raw", "--format", "f32", "--rate", "48000", "--channels", "2"]
TONE = b"".join(struct.pack("<ff", 0.25 * math.sin(i * 0.065), 0.0) for i in range(36000))


def call(*args):
    return subprocess.check_output([CLI, *args], text=True, timeout=10).strip()


def capture(device, playback_properties=None, unlinked=False):
    time.sleep(0.55)
    node = f"tributary.{device}"
    player = ["pw-cat", "--playback", "--target", "0" if unlinked else f"{node}.sink", *PCM]
    if playback_properties:
        player.extend(["--properties", playback_properties])
    recorder = subprocess.Popen(
        ["pw-cat", "--record", "--target", f"{node}.source", *PCM, "-"],
        stdout=subprocess.PIPE,
    )
    captured = bytearray()
    reader = threading.Thread(target=lambda: captured.extend(recorder.stdout.read()))
    reader.start()
    try:
        time.sleep(0.35)
        with subprocess.Popen([*player, "-"], stdin=subprocess.PIPE) as playback:
            writer = threading.Thread(target=lambda: playback.communicate(TONE, timeout=5))
            writer.start()
            peak = 0.0
            try:
                for _ in range(5):
                    time.sleep(0.10)
                    peak = max(peak, max(json.loads(call("peaks")).get(device, []), default=0.0))
                writer.join(timeout=5)
                assert playback.poll() == 0, "Playback did not complete"
            finally:
                if playback.poll() is None:
                    playback.kill()
                writer.join()
        time.sleep(0.15)
    finally:
        recorder.terminate()
        recorder.wait(timeout=5)
        reader.join()
    frames = struct.iter_unpack("<ff", captured[: len(captured) // 8 * 8])
    left, right = 0.0, 0.0
    for a, b in frames:
        left, right = max(left, abs(a)), max(right, abs(b))
    assert len(captured) > 48000, "Recording provided too few frames"
    return left, right, peak


def expect(label, values, expected):
    print(f"{label}: left={values[0]:.4f} right={values[1]:.4f} meter={values[2]:.4f}")
    assert all(abs(value - guess) < 0.025 for value, guess in zip(values, expected)), label


def check_subscription(device, command, rate=12):
    with subprocess.Popen([CLI, command, str(rate)], stdout=subprocess.PIPE) as stream:
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(stream.stdout, selectors.EVENT_READ)
                assert ready.select(timeout=5), "D-Bus meter subscription did not deliver a frame"
                peaks = json.loads(stream.stdout.readline())
                assert len(peaks[device]) == 2, "Peak frame did not report two channels"
                print(f"D-Bus {command} at {rate} Hz: received a stereo frame")
        finally:
            stream.terminate()
            stream.wait(timeout=5)


def check_fast_meter(device, route):
    with tempfile.TemporaryFile() as tone:
        tone.write(TONE * 4)
        tone.seek(0)
        with subprocess.Popen(["pw-cat", "--playback", "--target", f"tributary.{device}.sink",
                               *PCM, "-"], stdin=tone) as player:
            try:
                for key in (device, f"{device}/{route}"):
                    deadline = time.monotonic() + 2
                    sequences = set()
                    while time.monotonic() < deadline:
                        block = json.loads(call("levels", key))
                        left, right = block["peaks"]
                        vu_left, vu_right = block["vu"]
                        if 0.24 < left < 0.26 and right == vu_right == 0 and vu_left > 0:
                            sequences.add(block["sequence"])
                        if len(sequences) >= 2:
                            break
                    assert len(sequences) >= 2, f"No fresh stereo blocks on {key}"
            finally:
                player.terminate()
    missing = subprocess.run([CLI, "levels", "missing-meter"], capture_output=True, timeout=5)
    assert missing.returncode != 0
    print("Fast meter: separate active and silent channels on device and route, increasing block sequences")


def check_64_channels(device):
    graph = json.loads(subprocess.check_output(["pw-dump", "-N"], text=True, timeout=10))
    for suffix, direction in [("sink", "in"), ("source", "out")]:
        name = f"tributary.{device}.{suffix}"
        node = next(item for item in graph if item.get("info", {}).get("props", {}).get("node.name") == name)
        ports = [props for item in graph if (props := item.get("info", {}).get("props", {}))
                 and props.get("node.id") == node["id"] and props.get("port.direction") == direction]
        assert len(ports) == 64, f"{suffix} exported {len(ports)} ports"
    print("64 channels: verified playback and capture port counts")


def graph():
    return json.loads(subprocess.check_output(["pw-dump", "-N"], text=True, timeout=10))


def properties(item):
    return item.get("info", {}).get("props", {})


def await_graph(description, predicate):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        value = predicate(graph())
        if value:
            return value
        time.sleep(0.15)
    raise AssertionError(description)


@contextmanager
def running(command, **kwargs):
    with subprocess.Popen(command, **kwargs) as process:
        try:
            yield process
        finally:
            process.terminate()
            process.wait(timeout=5)


def mixer_tone():
    # Sample many phases of the treble tone so its measured peak survives resampling.
    return b"".join(struct.pack("<ff", .2 * math.sin(i * math.tau * 80 / 48000),
                                .2 * math.sin(i * math.tau * 11513 / 48000)) for i in range(48000))


def check_restored_mixer():
    output = "test-mixer-phones"
    saved = json.loads(call("export"))["output_equalizers"]
    assert saved[output]["bands"][0]["q"] == 4
    assert not saved["test-mixer-speakers"]["enabled"]
    await_graph("Saved output EQ did not reconnect", lambda objects: any(
        properties(o).get("node.name") == f"tributary.eq.{output}.input" for o in objects))
    with tempfile.TemporaryFile() as audio:
        audio.write(mixer_tone() * 8)
        audio.seek(0)
        with running(["pw-cat", "--playback", "--target", output, *PCM, "--properties",
                      '{ application.name="EQ restoration probe" }', "-"], stdin=audio):
            bass, treble = record_stereo_peak(output, physical_ports=True)
            assert treble > .02 and abs(bass / treble - 10 ** (-9 / 20)) < .025, (bass, treble)
    print("Daemon restart restored the selected output's EQ response")


def check_service_exit(daemon_pid):
    output = "test-mixer-phones"
    with tempfile.TemporaryFile() as audio:
        audio.write(mixer_tone() * 16)
        audio.seek(0)
        with running(["pw-cat", "--playback", "--target", output, *PCM, "-"], stdin=audio) as player:
            before = record_stereo_peak(output, physical_ports=True)
            assert before[1] > .02 and abs(before[0] / before[1] - 10**(-9/20)) < .025, before
            captured = record_stereo(output, physical_ports=True,
                                     during=lambda: os.kill(daemon_pid, signal.SIGTERM))
            await_graph("Processing node survived daemon termination", lambda objs: all(
                not properties(o).get("node.name", "").startswith("tributary.eq.")
                for o in objs))
            after = record_stereo_peak(output, physical_ports=True)
            assert player.poll() is None and min(after) > .02 and abs(after[0] / after[1] - 1.) < .025, after
            windows = [max(abs(r) for _, r in struct.iter_unpack("<ff", captured[i*8:(i+2400)*8]))
                       for i in range(0, 48000, 2400)]
            silent = sum(v < .01 for v in windows)
            print(f"Daemon exit during playback: bass/treble {before[0]/before[1]:.3f} → "
                  f"{after[0]/after[1]:.3f}, {silent}/20 silent 50 ms windows", flush=True)
            assert silent == 0, "Native fallback lost a complete 50 ms signal window"


def check_stream_routing(speakers, phones, mixer_call, measure):
    app_id = "audio.test.TributaryRoutingProbe"
    app_key = "application.id:" + app_id
    def preference(output):
        config = json.loads(call("export"))
        rules = config.setdefault("application_outputs", {})
        if output:
            rules[app_key] = output
        else:
            rules.pop(app_key, None)
        subprocess.run([CLI, "import"], input=json.dumps(config), text=True, check=True)

    def stream_at(output):
        def find(_):
            apps = json.loads(call("status"))["mixer"]["applications"]
            return next((s for a in apps if a["key"] == app_key
                         for s in a["streams"] if s["outputs"] == [output]), None)
        try:
            return await_graph(f"Stream did not route to {output}", find)
        except AssertionError as error:
            objects = graph()
            nodes = [properties(o) for o in objects if properties(o).get("node.name") == "mixer-routing-probe"]
            ids = [p.get("client.id") for p in nodes]
            props = [{k:v for k,v in p.items() if k.startswith(("application.", "node.", "target.", "media."))}
                     for p in nodes + [properties(o) for o in objects if o["id"] in ids]]
            raise AssertionError(f"{error}: {json.loads(call('status'))['mixer']['applications']}, graph {props}") from error

    @contextmanager
    def player(pinned=None):
        with tempfile.TemporaryFile() as audio:
            audio.write(struct.pack("<ff", .14, .14) * (48000 * 35))
            audio.seek(0)
            target = ["--target", pinned] if pinned else []
            with running(["pw-cat", "--playback", *target, *PCM, "--properties",
                          f'{{ application.id={app_id} application.name="Routing probe" node.name=mixer-routing-probe }}',
                          "-"], stdin=audio):
                yield
            await_graph("Previous player handle still visible", lambda _: all(
                a["key"] != app_key for a in json.loads(call("status"))["mixer"]["applications"]))

    try:
        with player():
            stream = stream_at(speakers)
            mixer_call("RouteStream", stream["key"], phones)
            stream_at(phones)
            measure(phones, (.14, .14))
            preference(speakers)
            assert stream_at(phones)["output_override"] == phones
            mixer_call("RouteStream", stream["key"], "")
            stream_at(speakers)
            measure(speakers, (.14, .14))
            preference(phones)
            stream_at(phones)
        with player():
            stream = stream_at(phones)
            measure(phones, (.14, .14))
            device = call("create", "App policy capture")
            try:
                app_name = next(a["name"] for a in json.loads(call("status"))["mixer"]["applications"] if a["key"] == app_key)
                call("source", device, "app", "name", app_name)
                await_graph("Capture mute did not reserve the stream route", lambda _: any(
                    s["key"] == stream["key"] and not s["can_route"]
                    for app in json.loads(call("status"))["mixer"]["applications"] for s in app["streams"]))
                preference(speakers)
                measure(phones, (0., 0.))
                measure(speakers, (0., 0.))
            finally:
                call("delete", device)
            stream_at(speakers)
            preference(phones)
            stream_at(phones)
            node = next(o["id"] for o in graph() if properties(o).get("node.name") == "mixer-routing-probe")
            subprocess.run(["pw-metadata", "-n", "default", str(node), "target.object", speakers, "Spa:String"],
                           check=True, stdout=subprocess.DEVNULL)
            stream_at(speakers)
            measure(speakers, (.14, .14))
            mixer_call("RouteStream", stream["key"], phones)
            stream_at(phones)
            mixer_call("RouteStream", stream["key"], "")
            stream_at(speakers)
        with player(speakers):
            stream_at(speakers)
            measure(speakers, (.14, .14))
        with player():
            stream_at(phones)
            preference(None)
            stream_at(speakers)
            measure(speakers, (.14, .14))
        print("Stream routing, app policy replay, explicit pins, external moves and native release passed")
    finally:
        preference(None)


def check_mixer_balance(app_key, streams, stereo_key, mono, speakers, phones, measure, mixer_call):
    assert mono.get("balance") is None
    assert subprocess.run([CLI, "balance", "stream", mono["key"], "0.8"],
                          capture_output=True).returncode != 0
    call("balance", "stream", stereo_key, "1")
    measure(speakers, (0., .05))
    # A surround stream in the same group keeps its independent channel trim.
    with open("/dev/zero", "rb") as silence, running(
            ["pw-cat", "--playback", "--target", phones, "--raw", "--format", "f32",
             "--channels", "4", "--channel-map", "FL,FR,RL,RR", "--properties",
             '{ application.name="Mixer test player" node.name=mixer-quad-player }', "-"],
            stdin=silence):
        quad = await_graph("Surround stream missing", lambda _: next(
            (s for s in streams() if s["channels"] == 4), None))
        assert quad.get("balance") is None
        def quad_params(objects):
            return next((p for o in objects if properties(o).get("node.name") == "mixer-quad-player"
                         for p in o["info"]["params"]["Props"] if "channelVolumes" in p), {})
        quad_id = next(o["id"] for o in graph() if properties(o).get("node.name") == "mixer-quad-player")
        trim = [.125, .25, .375, .5]
        subprocess.run(["pw-cli", "set-param", str(quad_id), "Props",
                        "{ channelVolumes: [ 0.125 0.25 0.375 0.5 ] }"], check=True, stdout=subprocess.DEVNULL)
        await_graph("Surround trim did not apply", lambda objs: quad_params(objs).get("channelVolumes") == trim)
        call("balance", "app", app_key, "-0.5")
        await_graph("App balance did not reach stereo stream", lambda _: any(
            s["key"] == stereo_key and s.get("balance") == -.5 for s in streams()))
        assert quad_params(graph())["channelVolumes"] == trim
    measure(speakers, (.05, .025))
    measure(phones, (.04, .04))
    stereo_node = next(o for o in graph() if properties(o).get("node.name") == "mixer-stereo-player")
    native = next(p for p in stereo_node["info"]["params"]["Props"] if "channelVolumes" in p)
    assert native["channelMap"] == ["FL", "FR"] and native["channelVolumes"] == [.25, .125], native
    subprocess.run(["pw-cli", "set-param", str(stereo_node["id"]), "Props",
                    "{ channelVolumes: [ 0.0625 0.25 ] }"], check=True, stdout=subprocess.DEVNULL)
    await_graph("External channel balance missing from mixer", lambda _: any(
        s["key"] == stereo_key and s.get("balance") == .75 for s in streams()))
    measure(speakers, (.0125, .05))
    call("balance", "stream", stereo_key, "0")
    call("balance", "output", speakers, "-1")
    measure(speakers, (.05, 0.))
    mixer_call("SetOutputVolume", speakers, "0.5")
    measure(speakers, (.025, 0.))
    await_graph("Output lost balance on gain change", lambda _: any(
        o["key"] == speakers and o.get("balance") == -1. and o["gain"] == .5
        for o in json.loads(call("status"))["mixer"]["outputs"]))
    call("balance", "output", speakers, "0")
    mixer_call("SetOutputVolume", speakers, "1.0")


def check_mixer():
    speakers, phones = "test-mixer-speakers", "test-mixer-phones"
    for key, name in [(speakers, "Studio Speakers"), (phones, "Headphones")]:
        subprocess.run(["pw-cli", "create-node", "adapter",
                        f'{{ factory.name=support.null-audio-sink node.name={key} node.description="{name}" '
                       'media.class=Audio/Sink device.id=9001 monitor.channel-volumes=true audio.position=[ FL FR ] object.linger=true }'],
                       check=True, stdout=subprocess.DEVNULL)

    def mixer_call(method, *args):
        subprocess.run(["gdbus", "call", "--session", "--dest", "audio.fluid.Tributary.Daemon",
                        "--object-path", "/audio/fluid/Tributary", "--method",
                        "audio.fluid.Tributary1." + method, *args], check=True, stdout=subprocess.DEVNULL)

    def preset(output, value):
        config = json.loads(call("export"))
        if value == "flat":
            config.get("output_presets", {}).pop(output, None)
        else:
            config.setdefault("output_presets", {})[output] = value
        subprocess.run([CLI, "import"], input=json.dumps(config), text=True, check=True)

    def custom(output, bands, enabled=True, **options):
        config = json.loads(call("export"))
        config.get("output_presets", {}).pop(output, None)
        config.setdefault("output_equalizers", {})[output] = {"enabled": enabled, "bands": bands, **options}
        subprocess.run([CLI, "import"], input=json.dumps(config), text=True, check=True)
        time.sleep(.5)

    def select(key):
        mixer_call("SelectOutput", key)
        await_graph("Output did not switch", lambda _: json.loads(call("status"))["mixer"]["selected_output"] == key)

    def measure(key, expected):
        levels = record_stereo_peak(key, physical_ports=True)
        print(f"Desktop mixer on {key}: {levels}, expected {expected}", flush=True)
        assert all(abs(actual - wanted) < .008 for actual, wanted in zip(levels, expected)), levels

    def outputs_ready(objects):
        mixer = json.loads(call("status"))["mixer"]
        if not mixer or mixer["selected_output"] not in (speakers, phones):
            return False
        sinks = {o["id"] for o in objects if o["type"].endswith(":Node")
                 and properties(o).get("node.name") in (speakers, phones)}
        return len(sinks) == 2 and all(any(properties(o).get("node.id") == sink and
            properties(o).get("port.name") == "playback_FR" for o in objects) for sink in sinks)
    try:
        await_graph("Audio policy has not configured the mixer outputs", outputs_ready)
    except AssertionError as error:
        mixer = json.loads(call("status")).get("mixer")
        defaults = [o.get("metadata") for o in graph() if o.get("props", {}).get("metadata.name") == "default"]
        raise AssertionError(f"{error}, mixer {mixer}, desktop defaults {defaults}") from error
    select(speakers)
    check_stream_routing(speakers, phones, mixer_call, measure)
    with tempfile.TemporaryFile() as audio:
        audio.write(mixer_tone() * 160)
        audio.seek(0)
        with running(["pw-cat", "--playback", *PCM, "--properties",
                      '{ application.name="Mixer test player" node.name=mixer-stereo-player }', "-"], stdin=audio):
            app = await_graph("Playing app missing from mixer", lambda _: next((a for a in
                json.loads(call("status"))["mixer"]["applications"] if a["name"] == "Mixer test player"), None))
            mixer_call("SetAppVolume", app["key"], "1.0")
            measure(speakers, (.2, .2))
            speaker_id = str(next(o["id"] for o in graph() if properties(o).get("node.name") == speakers))
            # 50% on the stream and 200% on the output should cancel exactly.
            mixer_call("SetStreamVolume", app["streams"][0]["key"], "0.125")
            mixer_call("SetOutputVolume", speakers, "8.0")
            measure(speakers, (.2, .2))
            mixer_call("SetOutputVolume", speakers, "0.5")
            mixer_call("SetAppVolume", app["key"], "1.0")
            measure(speakers, (.1, .1))
            mixer_call("SetOutputMute", speakers, "true")
            measure(speakers, (0., 0.))
            subprocess.run(["wpctl", "set-mute", speaker_id, "0"], check=True)
            subprocess.run(["wpctl", "set-volume", speaker_id, "1.0"], check=True)
            await_graph("External output changes missing from mixer", lambda _: any(
                o["key"] == speakers and o["gain"] == 1. and o["muted"] is False
                for o in json.loads(call("status"))["mixer"]["outputs"]))
            measure(speakers, (.2, .2))
            mixer_call("SetAppVolume", app["key"], "0.5")
            measure(speakers, (.1, .1))
            # A second, mono stream from the same app should share its single
            # slider. Pin it to the other output so its amplitude can be read alone.
            with tempfile.TemporaryFile() as mono:
                mono.write(struct.pack("<f", .16) * (48000 * 45))
                mono.seek(0)
                with running(["pw-cat", "--playback", "--target", phones, "--raw", "--format", "f32",
                              "--rate", "48000", "--channels", "1", "--properties",
                              '{ application.name="Mixer test player" node.name=mixer-mono-player }', "-"], stdin=mono):
                    stereo_key = app["streams"][0]["key"]
                    def streams():
                        return next(a["streams"] for a in json.loads(call("status"))["mixer"]["applications"]
                                    if a["key"] == app["key"])
                    def second_stream(_):
                        # An adapter can publish default stereo Props before
                        # negotiating a mono stream with the chosen sink.
                        return next((s for s in streams() if s["key"] != stereo_key
                                     and s["muted"] is not None and phones in s["outputs"]), None)
                    second = await_graph("Concurrent stream did not reach its pinned output", second_stream)
                    mono_key = second["key"]
                    assert second["channels"] == 1, second
                    mixer_call("SetAppVolume", app["key"], "0.25")
                    measure(phones, (.04, .04))
                    measure(speakers, (.05, .05))
                    check_mixer_balance(app["key"], streams, stereo_key, second, speakers, phones, measure, mixer_call)
                    mixer_call("SetStreamVolume", mono_key, "0.5")
                    measure(phones, (.08, .08))
                    measure(speakers, (.05, .05))
                    mixer_call("SetStreamMute", mono_key, "true")
                    measure(phones, (0., 0.))
                    measure(speakers, (.05, .05))
                    node_id = next(o["id"] for o in graph() if properties(o).get("node.name") == "mixer-mono-player")
                    subprocess.run(["wpctl", "set-mute", str(node_id), "0"], check=True)
                    await_graph("External mute change missing from mixer", lambda _: any(
                        s["key"] == mono_key and s["muted"] is False for s in streams()))
                    measure(phones, (.08, .08))
                    mixer_call("SetAppMute", app["key"], "true")
                    measure(speakers, (0., 0.))
                    await_graph("Native app mute not reflected in mixer", lambda _: all(s["muted"] for s in streams()))
                    mixer_call("SetAppMute", app["key"], "false")
                    measure(speakers, (.05, .05))
                    measure(phones, (.08, .08))
                await_graph("Ended stream still present", lambda _: all(s["key"] != mono_key for s in streams()))
                mono.seek(0)
                with running(["pw-cat", "--playback", "--target", phones, "--raw", "--format", "f32",
                              "--rate", "48000", "--channels", "1", "--properties",
                              '{ application.name="Mixer test player" node.name=mixer-mono-player }', "-"], stdin=mono):
                    replacement = await_graph("Replacement stream missing", second_stream)
                    assert replacement["key"] != mono_key
                    mixer_call("SetStreamVolume", replacement["key"], "0.5")
                    try:
                        mixer_call("SetStreamVolume", mono_key, "0")
                    except subprocess.CalledProcessError:
                        pass
                    else:
                        raise AssertionError("A stale stream handle was accepted")
                    measure(phones, (.08, .08))
                measure(speakers, (.05, .05))
            mixer_call("SetAppVolume", app["key"], "0.5")
            preset(speakers, "warm")
            time.sleep(.6)
            measure(speakers, (.1, .05))
            select(phones)
            measure(phones, (.1, .1))
            preset(phones, "bright")
            time.sleep(.6)
            measure(phones, (.05, .1))
            select(speakers)
            measure(speakers, (.1, .05))
            # Capture mute should still isolate the raw mix while the selected
            # output EQ processes only the audible monitor.
            device = call("create", "Mixer capture check")
            try:
                call("source", device, "app", "name", "Mixer test player")
                time.sleep(.6)
                measure(speakers, (0., 0.))
                raw = record_stereo_peak(f"tributary.{device}.source")
                assert all(abs(v - .1) < .008 for v in raw), raw
                call("monitor", device, speakers)
                time.sleep(.6)
                measure(speakers, (.1, .05))
            finally:
                call("delete", device)
            preset(speakers, "voice")
            time.sleep(.6)
            measure(speakers, (.05, .063))
            preset(speakers, "flat")
            time.sleep(.6)
            measure(speakers, (.1, .1))
            bands = [dict(shape="bell", frequency=80, gain_db=6, q=4, enabled=True),
                     dict(shape="bell", frequency=11513, gain_db=-6, q=2, enabled=True)]
            custom(speakers, bands)
            measure(speakers, (.2, .05))
            bands[0]["frequency"] = 120
            bands[0]["q"] = 0.4
            custom(speakers, bands)
            measure(speakers, (.185, .05))
            bands[0]["q"] = 8
            custom(speakers, bands)
            measure(speakers, (.102, .05))
            bands[1]["enabled"] = False
            custom(speakers, bands)
            measure(speakers, (.102, .1))
            custom(speakers, bands, enabled=False)
            measure(speakers, (.1, .1))
            # All 23 all-pass sections run. Only the 24th section changes amplitude.
            dense = [dict(shape="all_pass", frequency=200 + i * 180, gain_db=0, q=.707, enabled=True)
                     for i in range(23)]
            custom(speakers, dense + [dict(shape="bell", frequency=80, gain_db=-9, q=4, enabled=True)])
            measure(speakers, (.0355, .1))
            saved = call("eq-export", speakers)
            call("eq-reset", speakers)
            time.sleep(.5)
            measure(speakers, (.1, .1))
            subprocess.run([CLI, "eq-import", speakers], input=saved, text=True, check=True)
            time.sleep(.5)
            measure(speakers, (.0355, .1))
            profiles = json.loads(call("output-spectrum", speakers, "1"))
            pre, post = profiles["pre"], profiles["post"]
            output_state = next(o for o in json.loads(call("status"))["mixer"]["outputs"] if o["key"] == speakers)
            assert pre["sample_rate"] == post["sample_rate"] == output_state["eq_sample_rate"]
            peak = max(range(len(pre["magnitudes"])), key=pre["magnitudes"].__getitem__)
            assert abs(peak * pre["sample_rate"] / pre["fft_size"] - 80) < pre["sample_rate"] / pre["fft_size"]
            ratio = post["magnitudes"][peak] / pre["magnitudes"][peak]
            assert abs(20 * math.log10(ratio) + 9) < .6, ratio
            print(f"24-band EQ, aligned pre/post FFT at {pre['sample_rate']} Hz: {20*math.log10(ratio):.2f} dB", flush=True)
            for size, window in ((256, "rectangular"), (4096, "blackman")):
                pair = json.loads(call("output-spectrum", speakers, "2", str(size), window))
                for pane in pair.values():
                    assert pane["fft_size"] == size and len(pane["magnitudes"]) == size // 2 + 1, pane["fft_size"]
                    i = max(range(1, len(pane["magnitudes"])), key=pane["magnitudes"].__getitem__)
                    assert abs(i * pane["sample_rate"] / size - 11513) < pane["sample_rate"] / size
                    assert .060 < pane["magnitudes"][i] <= .101
                print(f"Aligned {size}-point {window} FFT resolved the 11513 Hz right channel")
            bell = [dict(shape="bell", frequency=80, gain_db=6, q=2, enabled=True)]
            custom(speakers, bell, auto_headroom=True)
            measure(speakers, (.1, .0501))
            custom(speakers, bell, auto_headroom=True, preamp_db=-6)
            measure(speakers, (.0501, .0251))
            saved = call("eq-export", speakers)
            call("eq-bypass-all", "true")
            time.sleep(.2)
            measure(speakers, (.1, .1))
            assert call("eq-export", speakers) == saved
            call("eq-bypass-all", "false")
            time.sleep(.2)
            measure(speakers, (.0501, .0251))
            for target, expected_left, expected_cross in [
                ("left", .2, 0.), ("right", .1, 0.), ("mid", .15, .05), ("side", .15, -.05),
            ]:
                bell[0].update(channel=target, gain_db=20*math.log10(2))
                custom(speakers, bell)
                pcm = record_stereo(speakers, physical_ports=True)
                frames = list(struct.iter_unpack("<ff", pcm[24000*8:48000*8]))
                # Recover the complex 80 Hz response. Its sign distinguishes mid and side.
                l, r = [sum(z[c] * complex(math.cos(i*math.tau/600), -math.sin(i*math.tau/600))
                            for i, z in enumerate(frames)) * 2 / len(frames) for c in range(2)]
                assert abs(abs(l) - expected_left) < .005, (target, l)
                cross = r * l.conjugate() / abs(l)
                assert abs(cross - expected_cross) < .005, (target, cross)
            dynamic_band = [dict(shape="bell", frequency=80, gain_db=0, q=4, enabled=True)]
            custom(speakers, dynamic_band)
            call("dynamic", speakers, "1", "-40", "-12", "1", "20")
            time.sleep(.4)
            measure(speakers, (.0251, .1))
            activity = next(o for o in json.loads(call("status"))["mixer"]["outputs"] if o["key"] == speakers)
            assert activity["dynamic_gain_db"]["0"] < -11, activity
            call("dynamic", speakers, "1", "off")
            time.sleep(.2)
            measure(speakers, (.1, .1))
            # Drive both planes over full scale internally, then enforce a sample ceiling.
            custom(speakers, [], preamp_db=24)
            block = json.loads(call("output-levels", speakers))
            assert max(block["peaks"]) > 1.55 and block["limiter_reduction_db"] == 0., block
            call("limit", speakers, "-6")
            time.sleep(.2)
            measure(speakers, (.5012, .5012))
            block = json.loads(call("output-levels", speakers))
            assert max(block["peaks"]) <= .50120 and block["limiter_reduction_db"] > 9.8, block
            assert 0.30 < block["rms"][1] < .40 and block["frames"] > 0, block
            call("limit", speakers, "off")
            custom(speakers, dynamic_band, preamp_db=-1.)
            reference = subprocess.check_output([CLI, "profile-capture", "pre", speakers, "1", "3"])
            with tempfile.NamedTemporaryFile() as imported:
                imported.write(reference)
                imported.flush()
                matched = json.loads(call("eq-match", speakers, "48000", imported.name, imported.name))
                assert not matched["equalizer"]["bands"] and matched["max_error_db"] < 1e-6
            target = {"points": [[40, 0], [75, -5.7], [80, -6], [85, -5.7], [160, 0], [12000, 0]]}
            fit = json.loads(subprocess.check_output([CLI, "eq-fit", speakers, "48000", "6", "9"],
                             input=json.dumps(target), text=True))
            assert fit["rms_error_db"] < 1 and not fit["target_clipped"], fit
            time.sleep(.3)
            measure(speakers, (.05, .1))
            custom(speakers, [], preamp_db=-6)
            measure(speakers, (.0501, .0501))
            custom(speakers, bands, enabled=False)
            # Removing the active output should let playback fall back to the
            # other device with its own saved preset.
            sink_id = next(o["id"] for o in graph() if properties(o).get("node.name") == speakers)
            subprocess.run(["pw-cli", "destroy", str(sink_id)], check=True)
            await_graph("Mixer did not follow output removal", lambda _: json.loads(call("status"))["mixer"]["selected_output"] == phones)
            measure(phones, (.05, .1))
            bands = [dict(shape="bell", frequency=80, gain_db=-6, q=4, enabled=True),
                     dict(shape="bell", frequency=11513, gain_db=3, q=2, enabled=True)]
            custom(phones, bands)
            measure(phones, (.05, .141))


def check_capture_mute(stereo):
    speakers = "tributary-test-speakers"
    headphones = "tributary-test-headphones-mute"

    def node(objects, name):
        return next((item for item in objects if properties(item).get("node.name") == name), None)

    for name in (speakers, headphones):
        subprocess.run(
            ["pw-cli", "create-node", "adapter",
             f"{{ factory.name=support.null-audio-sink node.name={name} media.class=Audio/Sink"
             " device.id=9001 audio.position=[ FL FR ] object.linger=true }"],
            check=True, stdout=subprocess.DEVNULL, timeout=5,
        )
    def stereo_sink(objects, name):
        sink = node(objects, name)
        if sink:
            port_names = {properties(item).get("port.name") for item in objects
                          if properties(item).get("node.id") == sink["id"]}
            if {"playback_FL", "playback_FR", "monitor_FL", "monitor_FR"} <= port_names:
                return sink

    default = await_graph("Speaker stereo ports missing", lambda objects: stereo_sink(objects, speakers))
    other = await_graph("Headphone stereo ports missing", lambda objects: stereo_sink(objects, headphones))
    subprocess.run(["wpctl", "set-default", str(default["id"])], check=True, timeout=5)
    await_graph("WirePlumber did not select the test speakers", lambda objects: any(
        entry.get("key") == "default.audio.sink" and entry.get("value", {}).get("name") == speakers
        for item in objects for entry in item.get("metadata", [])))

    def expect_signal(label, target, signal, expected_right=0.0, monitor=True, rebuilding=False, during=None):
        # Re-enabling an entire route creates new nodes, ports and links asynchronously.
        deadline = time.monotonic() + (5 if rebuilding else 0)
        while True:
            left, right = record_stereo_peak(target, monitor, physical_ports=monitor, during=during)
            during = None
            channels = ((left, signal), (right, expected_right))
            if all(abs(actual - wanted) < (0.012 if wanted else 0.001) for actual, wanted in channels):
                print(f"{label}: L={left:.4f} R={right:.4f}")
                return
            assert time.monotonic() < deadline, f"{label}: {(left, right)}"

    def choose_output(player, sink):
        subprocess.run(["pw-metadata", "-n", "default", str(player["id"]), "target.object",
                        str(properties(sink)["object.serial"]), "Spa:Id"], check=True, timeout=5,
                       stdout=subprocess.DEVNULL)

    route = call("source", stereo, "app", "name", "Tributary mute probe")
    virtual = f"tributary.{stereo}.source"
    record = ["pw-cat", "--record", "--target"]
    nested = call("create", "Nested capture mute")
    try:
        call("source", nested, "device", stereo)
        # Each playback stream starts before the recorder, as with a browser
        # playing a video when a call starts. Use only private synthetic sinks.
        for mode in ("default", "explicit", "metadata"):
            call("control", stereo, route, "capture-mute", "false")
            playback = ["pw-cat", "--playback", *PCM, "--properties",
                        '{ application.name="Tributary mute probe" node.name="tributary-test-player" }']
            if mode == "explicit":
                playback += ["--target", headphones]
            target = speakers if mode == "default" else headphones
            with tempfile.TemporaryFile() as audio:
                audio.write(TONE * 70)
                audio.seek(0)
                with running([*playback, "-"], stdin=audio):
                    player = await_graph("Player missing", lambda objects: node(objects, "tributary-test-player"))
                    if mode == "metadata":
                        choose_output(player, other)
                    expect_signal(f"{mode} direct playback enabled", target, 0.25)
                    call("control", stereo, route, "capture-mute", "true")
                    expect_signal(f"{mode} direct playback with no recorder or monitor", target, 0.)
                    def captured_path(_):
                        apps = json.loads(call("status"))["mixer"]["applications"]
                        return any(stream.get("capture_muted") and
                                   f"{stereo}/{route}" in stream.get("virtual_links", [])
                                   for app in apps for stream in app["streams"])
                    await_graph(f"{mode} silent sink and capture route missing from playback status", captured_path)
                    with running([*record, virtual, *PCM, "-"], stdout=subprocess.DEVNULL):
                        expect_signal(f"{mode} playback during capture", target, 0.)
                        expect_signal(f"{mode} captured signal", virtual, 0.25, monitor=False)
                        if mode == "explicit":
                            call("control", stereo, route, "capture-mute", "false")
                            expect_signal("Capture mute switched off", target, 0.25)
                            call("control", stereo, route, "capture-mute", "true")
                            with running([*record, f"tributary.{nested}.source", *PCM, "-"],
                                         stdout=subprocess.DEVNULL):
                                expect_signal("Two active recorders", target, 0.)
                    expect_signal(f"{mode} direct playback after last recorder disconnects", target, 0.)
                    call("control", stereo, route, "capture-mute", "false")
                    expect_signal(f"{mode} direct playback restored", target, 0.25)
                    if mode == "metadata":
                        expect_signal("Default output after restoring the selected output", speakers, 0.)
                        with running([*record, virtual, *PCM, "-"], stdout=subprocess.DEVNULL):
                            call("control", stereo, route, "capture-mute", "true")
                            expect_signal("Selected output before changing target during capture", headphones, 0.)
                            choose_output(player, default)
                            expect_signal("New output during capture", speakers, 0.)
                        call("control", stereo, route, "capture-mute", "false")
                        expect_signal("Newly selected output restored", speakers, 0.25)
                    if mode == "default":
                        call("control", stereo, route, "capture-mute", "true")
                        with running([*record, f"tributary.{nested}.source", *PCM, "-"],
                                     stdout=subprocess.DEVNULL):
                            expect_signal("Only the nested device in use", speakers, 0.)
                        # A browser can have multiple simultaneously active streams with
                        # the same application identity. Keep them observable on separate channels.
                        with tempfile.TemporaryFile() as right_audio:
                            right_audio.write(struct.pack("<ff", 0., 0.125) * (48000 * 35))
                            right_audio.seek(0)
                            with running([*playback, "-"], stdin=right_audio):
                                check_monitor_handoff(stereo, route, speakers, headphones, expect_signal)
        # Some clients deliberately prohibit session-manager moves. Preserve
        # that policy and expose the limitation in the same status the GUI uses.
        call("control", stereo, route, "capture-mute", "true")
        locked = ['pw-cat', '--playback', '--target', headphones, *PCM, '--properties',
                  '{ application.name="Tributary mute probe" node.dont-move=true }', '-']
        with tempfile.TemporaryFile() as audio:
            audio.write(TONE * 20)
            audio.seek(0)
            with running([*record, virtual, *PCM, "-"], stdout=subprocess.DEVNULL):
                with running(locked, stdin=audio):
                    expect_signal("Locked playback remains connected", headphones, 0.25)
                    expect_signal("Locked playback still captured", virtual, 0.25, monitor=False)
                    error = json.loads(call("status")).get("error") or ""
                    assert "playback output during capture" in error, error
    finally:
        call("delete", nested)


def check_monitor_handoff(device, source, default, alternate, expect_signal):
    # Only capture hardware sink monitor ports here. Connecting a recorder to
    # the virtual source would change the conditions of the reported transition.
    monitor = call("monitor", device, default)
    expect_signal("Monitor on default output, direct muted", default, 0.25, 0.125)
    samples = record_stereo(default, physical_ports=True, during=lambda: call(
        "control", device, source, "capture-mute", "false"))
    # The second stream carries constant positive samples on R. Read across
    # the handoff to catch a pause even when output has recovered by the end.
    for start in range(12000, 48000, 2400):
        frames = struct.iter_unpack("<ff", samples[start * 8:(start + 2400) * 8])
        assert max(right for _, right in frames) > 0.10, f"Playback stopped at frame {start}"
    call("control", device, monitor, "disable")
    expect_signal("Default output after disabling same-output monitor", default, 0.25, 0.125)
    call("remove-route", device, monitor)

    monitor = call("monitor", device, alternate)
    call("control", device, source, "capture-mute", "true")
    expect_signal("Different monitor output, direct muted", alternate, 0.25, 0.125)
    expect_signal("No direct playback with alternate monitor", default, 0.)
    call("control", device, source, "capture-mute", "false")
    expect_signal("Restored default output with active alternate monitor", default, 0.25, 0.125)
    expect_signal("Alternate monitor remains audible", alternate, 0.25, 0.125)
    call("control", device, source, "capture-mute", "true")
    call("control", device, monitor, "disable")
    expect_signal("No direct playback with monitor switched off", default, 0.)
    expect_signal("Disabled monitor output", alternate, 0.)
    call("control", device, source, "disable")
    expect_signal("Disabling source restores both streams", default, 0.25, 0.125)
    call("control", device, source, "enable")
    expect_signal("Re-enabling source silences both streams", default, 0., rebuilding=True)
    # Acquire both monitor ports before removing the device. Opening a
    # recorder mid-teardown can leave just one input linked. Measure the
    # same active recorder across the transition, without retrying audio.
    expect_signal("Disabling virtual device restores both streams", default, 0.25, 0.125,
                  during=lambda: call("disable", device))
    call("enable", device)
    expect_signal("Restored virtual device silences both streams", default, 0., rebuilding=True)
    call("remove-route", device, monitor)


def connect_output_probe(target, probe, channels=("FL", "FR")):
    def ready(objects):
        owners = {o["id"]: properties(o).get("node.name") for o in objects if o["type"].endswith(":Node")}
        ports = {(owners.get(p.get("node.id")), p.get("port.name"))
                 for o in objects if o["type"].endswith(":Port") and (p := properties(o))}
        return all((target, "monitor_" + ch) in ports and (probe, "input_" + side) in ports
                   for ch, side in zip(channels, ("FL", "FR"), strict=True))

    # Negotiate both ends before linking. Each disposable recorder has a unique name.
    await_graph(f"Missing stereo monitor ports on {target} or inputs on {probe}", ready)
    for channel, side in zip(channels, ("FL", "FR"), strict=True):
        subprocess.run(["pw-link", f"{target}:monitor_{channel}", f"{probe}:input_{side}"], check=True)


def record_stereo(target, monitor=False, during=None, physical_ports=False, channels=("FL", "FR")):
    # The measuring client has an explicitly negotiated stereo format. Give its
    # adapter DSP ports at creation, including when WirePlumber is enumerating
    # hundreds of unrelated ports from the 64-channel device.
    stream_options = "{ adapter.auto-port-config = { mode = dsp monitor = false position = preserve }"
    if monitor:
        stream_options += " stream.capture.sink = true"
    if physical_ports:
        # Check the destination's own ports independently of the smart sink monitor.
        # This includes any additional processing and volume at the destination.
        probe = f"mixer-output-probe-{time.monotonic_ns()}"
        stream_options += f" node.name={probe}"
    args = ["pw-cat", "--record", "--target", "0" if physical_ports else target, *PCM,
            "--properties", stream_options + " }"]
    for attempt in range(2):
        with running([*args, "-"], stdout=subprocess.PIPE) as recorder:
            if physical_ports:
                try:
                    connect_output_probe(target, probe, channels)
                except subprocess.CalledProcessError as error:
                    # A policy change can replace a port between pw-dump and
                    # pw-link. Reopen the disposable recorder before sampling.
                    if attempt or error.cmd[0] != "pw-link":
                        raise
                    print(f"Reopening PCM probe for {target} after a failed monitor link")
                    continue
            samples = bytearray()
            deadline = time.monotonic() + 5
            with selectors.DefaultSelector() as ready:
                ready.register(recorder.stdout, selectors.EVENT_READ)
                while len(samples) < 48000 * 8:
                    if not ready.select(max(0, deadline - time.monotonic())):
                        break
                    chunk = os.read(recorder.stdout.fileno(), 32768)
                    assert chunk, f"Recording {target} ended early"
                    samples.extend(chunk)
                    if during and len(samples) >= 12000 * 8:
                        during()
                        during = None
            if len(samples) >= 48000 * 8:
                return samples
            objects = graph()
            client = next((item["id"] for item in objects if item["type"].endswith(":Client")
                           and str(properties(item).get("application.process.id")) == str(recorder.pid)), None)
            capture = next((item for item in objects if client is not None and properties(item).get("client.id") == client
                            and properties(item).get("media.class") == "Stream/Input/Audio"), None)
            attached = capture and any(properties(item).get("link.input.node") == capture["id"]
                                       for item in objects)
            if attempt == 0 and not samples and capture and not attached:
                print(f"Reopening unlinked PCM probe for {target} after negotiation failed")
                continue
            raise AssertionError(f"Recording {target} stalled after {len(samples) // 8} stereo frames "
                                 f"(probe state={capture['info']['state'] if capture else 'missing'}, "
                                 f"linked={bool(attached)})")


def record_stereo_peak(target, monitor=False, physical_ports=False, during=None, channels=("FL", "FR")):
    samples = record_stereo(target, monitor, during=during, physical_ports=physical_ports, channels=channels)
    # Skip stream startup and the gain ramp. Compare a quarter-second of settled audio.
    frames = list(struct.iter_unpack("<ff", samples[36000 * 8:48000 * 8]))
    return tuple(max(abs(frame[channel]) for frame in frames) for channel in (0, 1))


def check_spectrum(key, channel, amplitude):
    frame = json.loads(call("spectrum", key, str(channel)))
    bins = frame["magnitudes"]
    size, rate = frame["fft_size"], frame["sample_rate"]
    assert len(bins) == size // 2 + 1 and rate == 48000
    peak = max(range(len(bins)), key=bins.__getitem__)
    assert abs(peak * rate / size - 1000) <= rate / size / 2
    # This 1 kHz tone lies between bins. A Hann window reduces the peak by <1.5 dB.
    assert 0.83 * amplitude <= bins[peak] <= 1.01 * amplitude, (key, channel, bins[peak])
    print(f"Spectrum {key} channel {channel}: bin {peak}, amplitude {bins[peak]:.4f}")


def check_channel_levels(output):
    device = call("create", "Jack meter test")
    try:
        dev = next(d for d in json.loads(call("export"))["devices"] if d["id"] == device)
        source = dev["sources"][0]["id"]
        monitor = call("monitor", device, output)
        def expect_levels(label, source_pair, mix_pair, monitor_pair):
            keys = [f"{device}/{source}", device, f"{device}/{monitor}"]
            deadline = time.monotonic() + 6
            while time.monotonic() < deadline:
                frame = json.loads(call("vu"))
                actual = [frame.get(key, []) for key in keys]
                expected = [source_pair, mix_pair, monitor_pair]
                if all(len(pair) == 2 and all(abs(a-b) < .012 for a,b in zip(pair, want))
                       for pair,want in zip(actual, expected)):
                    print(f"{label}: source={actual[0]}, mix={actual[1]}, monitor={actual[2]}")
                    return
                time.sleep(.06)
            raise AssertionError(f"{label}: expected {expected}, got {actual}")

        def expect_monitor_connected(expected):
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                status = json.loads(call("status"))
                present = any(e["kind"] == "output" and e["node"] == output for e in status["endpoints"])
                connected = f"{device}/{monitor}" in status["live_routes"]
                if present and connected == expected:
                    return
                time.sleep(.06)
            raise AssertionError(f"Monitor connection: expected {expected}, status={status}")

        # Two opposite-polarity channels share a frequency. When summed onto a
        # single monitor jack their waveform cancels partially, producing 0.18.
        cycle = [math.sin(i * math.tau / 48) for i in range(48)]
        period = b"".join(struct.pack("<ff", .18*v, -.36*v) for v in cycle)
        with tempfile.TemporaryFile() as tone:
            tone.write(period * 30000); tone.seek(0)
            with subprocess.Popen(["pw-cat", "--playback", "--target", f"tributary.{device}.sink", *PCM, "-"], stdin=tone) as player:
                try:
                    expect_levels("VU stereo jack order", (.18,.36), (.18,.36), (.18,.36))
                    call("wire", device, source, "remove", "1", "1")
                    call("wire", device, source, "remove", "2", "2")
                    call("wire", device, source, "add", "1", "2")
                    call("wire", device, source, "add", "2", "1")
                    expect_levels("VU on swapped source wires", (.18,.36), (.36,.18), (.36,.18))
                    check_spectrum(f"{device}/{source}", 1, .18)
                    check_spectrum(device, 1, .36)
                    call("wire", device, monitor, "remove", "2", "2")
                    call("wire", device, monitor, "add", "2", "1")
                    expect_levels("VU on summed monitor jack", (.18,.36), (.36,.18), (.18,0.))
                    recording = record_stereo_peak(output, monitor=True)
                    assert abs(recording[0] - .18) < .012 and recording[1] < .001, recording
                    call("control", device, source, "gain", "0.5")
                    expect_levels("VU after route gain", (.09,.18), (.18,.09), (.09,0.))
                    call("control", device, monitor, "mute")
                    expect_levels("VU on muted monitor", (.09,.18), (.18,.09), (0.,0.))
                finally:
                    player.terminate()
        expect_monitor_connected(True)
        call("wire", device, monitor, "remove", "1", "1")
        call("wire", device, monitor, "remove", "2", "1")
        expect_monitor_connected(False)
        call("wire", device, monitor, "add", "1", "1")
        expect_monitor_connected(True)
        print("Monitor status followed its physical links through silence, unpatch and rewire")
    finally:
        call("delete", device)


def check_default_input(mic):
    other = "mixer-default-input-alternate"
    subprocess.run(["pw-cli", "create-node", "adapter",
                    f'{{ factory.name=audiotestsrc node.name={other} media.class=Audio/Source device.id=9001 '
                    'audio.position=[ MONO ] object.linger=true }'], check=True, stdout=subprocess.DEVNULL)

    def node_id(objects, name):
        return next((o["id"] for o in objects if properties(o).get("node.name") == name), None)

    alt_id = await_graph("Alternate capture source missing", lambda objs: node_id(objs, other))
    try:
        subprocess.run(["gdbus", "call", "--session", "--dest", "audio.fluid.Tributary.Daemon",
                        "--object-path", "/audio/fluid/Tributary", "--method", "audio.fluid.Tributary1.SelectInput",
                        other], check=True, stdout=subprocess.DEVNULL)
        await_graph("WirePlumber default source did not change", lambda _: json.loads(
            call("status"))["mixer"]["selected_input"] == other)
        with running(["pw-cat", "--record", *PCM, "--properties", "{ node.name=mixer-input-probe }", "-"],
                     stdout=subprocess.DEVNULL):
            await_graph("New recorder did not use the selected input", lambda objs: any(
                properties(o).get("link.output.node") == alt_id and
                properties(o).get("link.input.node") == node_id(objs, "mixer-input-probe") for o in objs))
        subprocess.run(["wpctl", "set-default", str(node_id(graph(), mic))], check=True)
        await_graph("External default source did not reach mixer", lambda _: json.loads(
            call("status"))["mixer"]["selected_input"] == mic)
        print("Default input selection routed a new recording and followed an external change")
    finally:
        subprocess.run(["pw-cli", "destroy", str(alt_id)], check=True)


def check_mono_monitor():
    mic = "tributary-test-mono-mic"
    # Sunshine-style virtual sinks have no backing hardware device ID.
    output = "sink-sunshine-stereo"
    for node, factory, media_class, count, positions, extra in [
        (mic, "audiotestsrc", "Source", 1, "MONO", "device.id=9001"),
        (output, "support.null-audio-sink", "Sink", 2, "FL FR", "node.virtual=true"),
    ]:
        subprocess.run(
            ["pw-cli", "create-node", "adapter",
             f"{{ factory.name={factory} node.name={node} {extra} media.class=Audio/{media_class}"
             f" audio.channels={count} audio.position=[ {positions} ] object.linger=true }}"],
            check=True, stdout=subprocess.DEVNULL, timeout=5,
        )
    # WirePlumber may initially negotiate a stereo test source. Set its native mono format
    # after the policy has configured ports, as with a hardware profile switch.
    def mic_id(objects):
        node = next((o["id"] for o in objects if properties(o).get("node.name") == mic), None)
        if node and any(properties(o).get("node.id") == node for o in objects):
            return node
    node = await_graph("Test mic has no ports", mic_id)
    subprocess.run(
        ["pw-cli", "set-param", str(node), "PortConfig",
         "{ direction = Output mode = dsp format = { mediaType = audio mediaSubtype = raw"
         " format = F32P rate = 48000 channels = 1 position = [ MONO ] } }"],
        check=True, stdout=subprocess.DEVNULL, timeout=5,
    )
    deadline = time.monotonic() + 5
    while True:
        widths = {e["node"]: e["channels"] for e in json.loads(call("status"))["endpoints"]}
        if widths.get(mic) == 1 and widths.get(output) == 2:
            break
        assert time.monotonic() < deadline, f"Unexpected endpoint widths: {widths}"
        time.sleep(0.1)

    assert any(o["key"] == output for o in json.loads(call("status"))["mixer"]["outputs"])
    check_default_input(mic)
    device = call("create", "Mono monitor test")
    try:
        source = call("source", device, "hardware", mic)
        monitor = call("monitor", device, output)
        routes = {f"{device}/{source}", f"{device}/{monitor}"}
        deadline = time.monotonic() + 5
        while not routes.issubset(json.loads(call("status"))["live_routes"]):
            assert time.monotonic() < deadline, "Mic and monitor failed to connect"
            time.sleep(0.1)
        direct = record_stereo_peak(f"tributary.{device}.source")
        assert min(direct) > 0.1 and abs(direct[0] - direct[1]) < 0.01, direct
        for gain in (1.0, 0.5, 0.0):
            if gain:
                call("control", device, monitor, "gain", str(gain))
            else:
                call("control", device, monitor, "mute")
            measured = record_stereo_peak(output, monitor=True)
            assert all(abs(value - reference * gain) < 0.025
                       for value, reference in zip(measured, direct)), (gain, measured, direct)
            print(f"Mono mic via stereo monitor at {gain:.0%}: {measured[0]:.4f}, {measured[1]:.4f}")
    finally:
        call("delete", device)

    check_channel_levels(output)


def check_latency(stereo, quantum):
    comparison = call("create", "Tributary latency comparison", "2")
    app_name = "Tributary latency probe"
    name = "tributary." + comparison + ".source"
    try:
        DUT = call("source", stereo, "app", "name", app_name)
        call("control", stereo, DUT, "capture-mute", "false")
        reference = call("source", comparison, "app", "name", app_name)
        call("control", comparison, reference, "capture-mute", "false")
        call("wire", comparison, reference, "remove", "2", "2")
        path = call("source", comparison, "device", stereo)
        call("wire", comparison, path, "remove", "1", "1")
        call("wire", comparison, path, "remove", "2", "2")
        call("wire", comparison, path, "add", "1", "2")

        time.sleep(0.55)
        recorder = subprocess.Popen(["pw-cat", "--record", "--target", name, *PCM, "-"], stdout=subprocess.PIPE)
        captured = bytearray()
        reader = threading.Thread(target=lambda: captured.extend(recorder.stdout.read()))
        reader.start()
        try:
            time.sleep(0.5)
            block = struct.pack("<ff", 0.25, 0.0) * 64 + bytes(8 * (2048 - 64))
            samples = bytes(8 * 24000) + block * 8
            subprocess.run(
                ["pw-cat", "--playback", "--target", "0", *PCM, "--properties",
                 '{ application.name = "' + app_name + '" }', "-"],
                input=samples, check=True, timeout=8,
            )
            time.sleep(0.15)
        finally:
            recorder.terminate()
            recorder.wait(timeout=5)
            reader.join()

        rising = [[], []]
        levels = [False, False]
        for index, frame in enumerate(struct.iter_unpack("<ff", captured[: len(captured) // 8 * 8])):
            for channel, value in enumerate(frame):
                high = value > 0.1
                if high and not levels[channel]:
                    rising[channel].append(index)
                levels[channel] = high
        assert len(rising[0]) == len(rising[1]) >= 6, f"Missing pulses: {rising}"
        extra = max(abs(a - b) for a, b in zip(*rising))
        print(f"Pass-through latency: {extra} extra samples, budget {quantum}")
        assert extra <= quantum, "Pass-through exceeded one quantum"
    finally:
        call("delete", comparison)

def profile_eq(sink, rate):
    quantum = 256
    count = math.ceil(rate / quantum)
    samples = json.loads(subprocess.check_output(
        ["pw-profiler", "-J", "-n", str(count)], text=True, timeout=8))
    driver = [s for s in samples if s.get("type") == "driver" and s["name"] == sink]
    assert driver, f"No profiler records for {sink}"
    clock = [s for s in samples if s.get("type") == "clock" and s["id"] == driver[0]["id"]]
    assert len(clock) >= count and all(s["rate"] == f"1/{rate}" and s["duration"] == quantum for s in clock), clock[:1]
    processor = [s for s in samples if s.get("type") == "follower" and s["name"] == f"tributary.eq.{sink}.input"]
    assert processor, "The profiler did not observe the EQ processor callback"
    elapsed = sorted((s["finish"] - s["awake"]) / 1000 for s in processor
                     if s["status"] == "finished" and s["finish"] >= s["awake"])
    assert elapsed, "No completed EQ processor callbacks"
    xruns = driver[-1]["xrun_count"] - driver[0]["xrun_count"]
    missed = sum(us > quantum * 1e6 / rate for us in elapsed)
    print(f"  {len(clock)} cycles, EQ processor awake-to-finish p50/p95/max "
          f"{statistics.median(elapsed):.1f}/{elapsed[math.ceil(.95 * len(elapsed))-1]:.1f}/{elapsed[-1]:.1f} µs, "
          f"{missed} over the quantum, {len(processor)-len(elapsed)} incomplete, driver xruns +{xruns}", flush=True)


def measure_control_latency(sink, config, reference=.14):
    # This optional profiling suite uses two simultaneous instruments. OutputLevels
    # measures an actual post-DSP block. The monitor adds the graph downstream of
    # the DSP, pw-cat, and delivery of PCM through stdout.
    from gi.repository import Gio, GLib
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)

    def request(method, parameters=None):
        reply = bus.call_sync(
            "audio.fluid.Tributary.Daemon", "/audio/fluid/Tributary", "audio.fluid.Tributary1",
            method, parameters, None, Gio.DBusCallFlags.NONE, 3000, None,
        ).unpack()
        return reply[0] if len(reply) == 1 else reply

    probe = "rate-control-probe"
    args = ["pw-cat", "--record", "--target", "0", "--latency", "256", *PCM, "--properties",
            f"{{ node.name={probe} adapter.auto-port-config={{ mode=dsp monitor=false position=preserve }} }}", "-"]
    monitor = queue.SimpleQueue()
    engine = queue.SimpleQueue()
    stop = threading.Event()

    def read_monitor(stream):
        while chunk := stream.read(256 * 8):
            arrived = time.monotonic()
            if len(chunk) == 256 * 8:
                monitor.put((arrived, max(abs(right) for _, right in struct.iter_unpack("<ff", chunk))))

    def read_engine():
        try:
            while not stop.is_set():
                levels = request("OutputLevels", GLib.Variant("(s)", (sink,)))
                assert levels[:2] == (48000, 256), levels[:2]
                engine.put((time.monotonic(), levels[2][1]))
        except Exception as error:
            engine.put(error)

    def settled(readings, after, amplitude):
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            item = readings.get(timeout=max(0, deadline - time.monotonic()))
            if isinstance(item, Exception):
                raise item
            arrived, peak = item
            if arrived >= after and abs(peak - amplitude) < .005:
                return arrived
        raise AssertionError(f"Output did not settle near {amplitude}")

    with running(args, stdout=subprocess.PIPE) as recorder:
        reader = threading.Thread(target=read_monitor, args=(recorder.stdout,), daemon=True)
        meter = threading.Thread(target=read_engine, daemon=True)
        reader.start()
        connect_output_probe(sink, probe)
        settled(monitor, time.monotonic(), reference)
        meter.start()
        try:
            settled(engine, time.monotonic(), reference)
            for use_cli in (False, True):
                elapsed = {"acknowledgement": [], "DSP PCM": [], "sink recorder": []}
                revision = json.loads(request("Configuration"))["revision"]
                for i in range(16):
                    time.sleep(.035 + (i * 37 % 113) / 1000)
                    db = -6 if i % 2 == 0 else 0
                    config["output_equalizers"][sink]["preamp_db"] = db
                    payload = json.dumps(config)
                    parameters = GLib.Variant("(ts)", (revision, payload))
                    start = time.monotonic()
                    if use_cli:
                        subprocess.run([CLI, "import"], input=payload, text=True, check=True)
                    else:
                        revision = request("ReplaceConfiguration", parameters)
                    elapsed["acknowledgement"].append(1000 * (time.monotonic() - start))
                    amplitude = reference * 10 ** (db / 20)
                    for label, readings in (("DSP PCM", engine), ("sink recorder", monitor)):
                        elapsed[label].append(1000 * (settled(readings, start, amplitude) - start))
                origin = "CLI launch" if use_cli else "persistent D-Bus send"
                for label, samples in elapsed.items():
                    ordered = sorted(samples)
                    print(f"48 kHz / 256 frames, 16 {origin} → {label}: p50/p95/max "
                          f"{statistics.median(samples):.1f}/{ordered[math.ceil(.95 * len(ordered))-1]:.1f}/"
                          f"{max(samples):.1f} ms, {sum(t <= 20 for t in samples)}/16 within 20 ms", flush=True)
        finally:
            stop.set()
            meter.join(timeout=3)
            recorder.terminate()
            reader.join(timeout=3)


def report_trim_timings():
    """Only daemons built with the profile-eq feature emit control-loop timings."""
    timings = {}
    with open(os.environ["TRIBUTARY_RATE_LOG"]) as log:
        for line in log:
            if line.startswith("eq-trim "):
                _, design, count, ns = line.split()
                timings.setdefault((design, count), []).append(int(ns) / 1000)
    for (design, count), samples in timings.items():
        samples.sort()
        print(f"{design} {count} bands, {len(samples)} trim publications, control loop p50/p95/max "
              f"{statistics.median(samples):.3f}/{samples[math.ceil(.95 * len(samples))-1]:.3f}/{max(samples):.3f} µs")


def check_eq_rates():
    """Exercise one continuously active 24-band output filter while the graph changes rate."""
    if os.environ.get("TRIBUTARY_PRIVATE_RATE_TEST") != "1":
        raise SystemExit("Run scripts/test-isolated.sh --eq-rates to change the private graph clock.")
    sink = "test-rate-speakers"
    filter_name = f"tributary.eq.{sink}.input"
    subprocess.run(["pw-cli", "create-node", "adapter",
                    f'{{ factory.name=support.null-audio-sink node.name={sink} media.class=Audio/Sink '
                    'device.id=9001 audio.position=[ FL FR ] object.linger=true }'], check=True)
    def sink_state():
        return next((o for o in json.loads(call("status"))["mixer"]["outputs"] if o["key"] == sink), {})
    await_graph("Rate test sink did not appear", lambda _: sink_state())

    def band(shape, frequency, gain):
        return dict(shape=shape, frequency=frequency, gain_db=gain, q=4, enabled=True)

    # Eleven reciprocal bell pairs and an all-pass preserve magnitude. Only
    # the last active band changes it, at the left test tone's frequency.
    bands = [band("bell", 120 * 1.5 ** n, gain) for n in range(11) for gain in (-2, 2)]
    bands.extend([band("all_pass", 1700, 0), band("bell", 8000, -9)])
    config = json.loads(call("export"))
    config.setdefault("output_equalizers", {})[sink] = {"enabled": True, "design": "matched", "bands": bands}
    subprocess.run([CLI, "import"], input=json.dumps(config), text=True, check=True)

    def filter_serial(objects):
        return next((properties(o).get("object.serial") for o in objects
                     if properties(o).get("node.name") == filter_name), None)

    serial = await_graph("Rate test filter missing", filter_serial)

    def measured_gain():
        samples = record_stereo(sink, physical_ports=True)
        assert filter_serial(graph()) == serial, "Rate or design change replaced the active EQ node"
        window = list(struct.iter_unpack("<ff", samples[-12000 * 8:]))
        return [10 * math.log10(2 * sum(f[ch] ** 2 for f in window) / (len(window) * .14 ** 2))
                for ch in range(2)]

    tone = b"".join(struct.pack("<ff", .14 * math.sin(i * math.tau * 8000 / 48000),
                                .14 * math.sin(i * math.tau * 1000 / 48000)) for i in range(48000))
    with tempfile.TemporaryFile() as audio:
        audio.write(tone * 90)
        audio.seek(0)
        with running(["pw-cat", "--playback", "--target", sink, *PCM, "-"], stdin=audio):
            for rate in (48000, 44100, 96000, 192000, 48000):
                subprocess.run(["pw-metadata", "-n", "settings", "0", "clock.force-rate", str(rate)],
                               check=True, stdout=subprocess.DEVNULL)
                gain_db = measured_gain()
                observed = sink_state().get("eq_sample_rate")
                print(f"Requested {rate} Hz, EQ {observed} Hz, 8 kHz {gain_db[0]:.3f} dB, "
                      f"1 kHz {gain_db[1]:.3f} dB", flush=True)
                assert observed == rate, f"EQ did not renegotiate {rate} Hz"
                assert abs(gain_db[0] + 9) < .12 and abs(gain_db[1]) < .12, gain_db
                profile_eq(sink, rate)
            measure_control_latency(sink, config)
            original = json.loads(call("eq-export", sink))
            for factor in (2, 4, 8, 1):
                call("eq-oversampling", sink, str(factor))
                assert json.loads(call("eq-export", sink)) == dict(original, oversampling=factor)
                gain_db = measured_gain()
                print(f"48 kHz matched {factor}×, 8 kHz {gain_db[0]:.3f} dB, 1 kHz {gain_db[1]:.3f} dB", flush=True)
                assert abs(gain_db[0] + 9) < .12 and abs(gain_db[1]) < .12, gain_db
                profile_eq(sink, 48000)
            call("eq-oversampling", sink, "default")
            assert json.loads(call("eq-export", sink)) == original
            for design in ("natural", "linear-low", "linear-medium", "linear", "linear-high"):
                call("eq-design", sink, design)
                gain_db = measured_gain()
                print(f"48 kHz {design}, 8 kHz {gain_db[0]:.3f} dB, 1 kHz {gain_db[1]:.3f} dB", flush=True)
                assert abs(gain_db[0] + 9) < .12 and abs(gain_db[1]) < .12, gain_db
                profile_eq(sink, 48000)
                # Preserve the processing delay while the output is bypassed.
                call("eq-bypass-all", "true")
                assert max(map(abs, measured_gain())) < .001
                call("eq-bypass-all", "false")
                assert abs(measured_gain()[0] + 9) < .12

            # A four-path FIR with 24 active sections and nonzero automatic
            # compensation. Two left-only boosts share a 6 dB peak. The
            # right channel exposes the compensation independently of the EQ.
            targeted = [dict(b, channel="left") for b in bands[:22]]
            targeted.extend(dict(band("bell", 8000, 3), channel="left") for _ in range(2))
            config["output_equalizers"][sink] = dict(
                design="linear_high", enabled=True, auto_headroom=True, bands=targeted)
            subprocess.run([CLI, "import"], input=json.dumps(config), text=True, check=True)
            left, right = measured_gain()
            print(f"48 kHz linear-high, targeted, auto headroom: L {left:.3f}, R {right:.3f} dB", flush=True)
            assert abs(left) < .12 and abs(right + 6) < .12, (left, right)
            measure_control_latency(sink, config, .14 * 10 ** (-6 / 20))
            profile_eq(sink, 48000)
            report_trim_timings()

            # Changing trim and the curve in one revision must invalidate
            # both the prepared matrix and its cached compensation.
            for b in targeted[-2:]:
                b["gain_db"] = 1.5
            eq = config["output_equalizers"][sink]
            eq["preamp_db"] = -2
            subprocess.run([CLI, "import"], input=json.dumps(config), text=True, check=True)
            left, right = measured_gain()
            assert abs(left + 2) < .12 and abs(right + 5) < .12, (left, right)
            eq.update(auto_headroom=False, preamp_db=-4)
            subprocess.run([CLI, "import"], input=json.dumps(config), text=True, check=True)
            left, right = measured_gain()
            assert abs(left + 1) < .12 and abs(right + 4) < .12, (left, right)

    # At the native graph rate there is no resampler roll-off to confound the
    # upper shoulder. Load an older file, then edit only the filter design.
    bell = dict(band("bell", 15000, 6), q=1)
    legacy = {"enabled": True, "bands": [bell]}
    subprocess.run([CLI, "eq-import", sink], input=json.dumps(legacy), text=True, check=True)
    initial = json.loads(call("eq-export", sink))
    assert initial["design"] == "classic"
    tone = b"".join(struct.pack("<ff", .14 * math.sin(i * math.tau * 15000 / 48000),
                                .14 * math.sin(i * math.tau * 20000 / 48000)) for i in range(48000))
    with tempfile.TemporaryFile() as audio:
        audio.write(tone * 20)
        audio.seek(0)
        with running(["pw-cat", "--playback", "--target", sink, *PCM, "-"], stdin=audio):
            for design in (None, "matched", "classic"):
                if design:
                    call("eq-design", sink, design)
                    assert json.loads(call("eq-export", sink)) == dict(initial, design=design)
                peak, upper = measured_gain()
                print(f"48 kHz {design or 'legacy'}, 15 kHz {peak:.3f} dB, 20 kHz {upper:.3f} dB", flush=True)
                assert abs(peak - 6) < .02, peak
                expected = 4.43351 if design == "matched" else 1.15989
                assert abs(upper - expected) < .08, upper


def main():
    assert json.loads(call("status"))["connected"], "Daemon is not connected to PipeWire"
    stereo = call("create", "Tributary audio test", "2")
    wide = None
    try:
        device = next(item for item in json.loads(call("export"))["devices"] if item["id"] == stereo)
        route = device["sources"][0]["id"]
        expect("Stereo pass-through", capture(stereo), (0.25, 0.0, 0.25))
        for command in ("watch-peaks", "watch-vu"):
            check_subscription(stereo, command)
        check_subscription(stereo, "watch-vu", 120)
        check_fast_meter(stereo, route)
        call("wire", stereo, route, "remove", "1", "1")
        call("wire", stereo, route, "add", "1", "2")
        expect("Remapped channel", capture(stereo), (0.0, 0.25, 0.25))
        call("control", stereo, route, "gain", "0.5")
        expect("Route gain", capture(stereo), (0.0, 0.125, 0.125))
        call("control", stereo, route, "mute")
        expect("Route mute", capture(stereo), (0.0, 0.0, 0.0))

        app = call("source", stereo, "app", "name", "Tributary routing check")
        call("control", stereo, app, "capture-mute", "false")
        expect("Application rule", capture(stereo, '{ application.name = "Tributary routing check" }', True), (0.25, 0.0, 0.25))

        wide = call("create", "Tributary 64-channel test", "64")
        call("source", wide, "device", stereo)
        rejected = subprocess.run([CLI, "source", stereo, "device", wide], capture_output=True, text=True, timeout=10)
        assert rejected.returncode != 0 and "Feedback loop" in rejected.stderr, rejected.stderr
        print("Device feedback: cycle rejected")
        time.sleep(1)
        check_64_channels(wide)
        call("delete", wide)
        wide_name = f"tributary.{wide}.source"
        wide = None
        await_graph("Removed 64-channel device still present", lambda objects: all(
            properties(o).get("node.name") != wide_name for o in objects))
        if quantum := os.getenv("TRIBUTARY_TEST_QUANTUM"):
            check_latency(stereo, int(quantum))
            check_capture_mute(stereo)
    finally:
        if wide:
            call("delete", wide)
        call("delete", stereo)


if __name__ == "__main__":
    if sys.argv[2:] == ["--eq-rates"]:
        check_eq_rates()
    elif sys.argv[2:] == ["--mixer"]:
        check_mixer()
    elif sys.argv[2:] == ["--restored-mixer"]:
        check_restored_mixer()
    elif len(sys.argv) == 4 and sys.argv[2] == "--service-exit":
        check_service_exit(int(sys.argv[3]))
    elif sys.argv[2:] == ["--mono-monitor"]:
        check_mono_monitor()
    elif len(sys.argv) > 2:
        expect("Stereo pass-through", capture(sys.argv[2]), (0.25, 0.0, 0.25))
    else:
        main()
