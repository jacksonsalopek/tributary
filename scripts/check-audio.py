#!/usr/bin/env python3
"""Exercise Tributary through D-Bus and the active PipeWire graph."""
import json
from contextlib import contextmanager
import math
import os
import selectors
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

    def expect_signal(label, target, signal, expected_right=0.0, monitor=True, rebuilding=False):
        # Re-enabling an entire route creates new nodes, ports and links asynchronously.
        deadline = time.monotonic() + (5 if rebuilding else 0)
        while True:
            left, right = record_stereo_peak(target, monitor)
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
    samples = record_stereo(default, monitor=True, during=lambda: call(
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
    call("disable", device)
    expect_signal("Disabling virtual device restores both streams", default, 0.25, 0.125)
    call("enable", device)
    expect_signal("Restored virtual device silences both streams", default, 0., rebuilding=True)
    call("remove-route", device, monitor)


def record_stereo(target, monitor=False, during=None):
    # The measuring client has an explicitly negotiated stereo format. Give its
    # adapter DSP ports at creation, including when WirePlumber is enumerating
    # hundreds of unrelated ports from the 64-channel device.
    stream_options = "{ adapter.auto-port-config = { mode = dsp monitor = false position = preserve }"
    if monitor:
        stream_options += " stream.capture.sink = true"
    args = ["pw-cat", "--record", "--target", target, *PCM, "--properties", stream_options + " }"]
    for attempt in range(2):
        with running([*args, "-"], stdout=subprocess.PIPE) as recorder:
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


def record_stereo_peak(target, monitor=False):
    samples = record_stereo(target, monitor)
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


def check_mono_monitor():
    mic = "tributary-test-mono-mic"
    output = "tributary-test-headphones"
    for node, factory, media_class, count, positions in [
        (mic, "audiotestsrc", "Source", 1, "MONO"),
        (output, "support.null-audio-sink", "Sink", 2, "FL FR"),
    ]:
        subprocess.run(
            ["pw-cli", "create-node", "adapter",
             f"{{ factory.name={factory} node.name={node} device.id=9001 media.class=Audio/{media_class}"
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
        if quantum := os.getenv("TRIBUTARY_TEST_QUANTUM"):
            check_latency(stereo, int(quantum))
            check_capture_mute(stereo)
    finally:
        if wide:
            call("delete", wide)
        call("delete", stereo)


if __name__ == "__main__":
    if sys.argv[2:] == ["--mono-monitor"]:
        check_mono_monitor()
    elif len(sys.argv) > 2:
        expect("Stereo pass-through", capture(sys.argv[2]), (0.25, 0.0, 0.25))
    else:
        main()
