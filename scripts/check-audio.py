#!/usr/bin/env python3
"""Exercise Tributary through D-Bus and the active PipeWire graph."""
import json
import math
import os
import selectors
import struct
import subprocess
import sys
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


def check_subscription(device):
    with subprocess.Popen([CLI, "watch-peaks", "12"], stdout=subprocess.PIPE) as stream:
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(stream.stdout, selectors.EVENT_READ)
                assert ready.select(timeout=5), "D-Bus meter subscription did not deliver a frame"
                peaks = json.loads(stream.stdout.readline())
                assert len(peaks[device]) == 2, "Peak frame did not report two channels"
                print("D-Bus peak subscription: received a stereo frame")
        finally:
            stream.terminate()
            stream.wait(timeout=5)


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


def check_capture_mute(stereo):
    subprocess.run(
        ["pw-cli", "create-node", "adapter",
         '{ factory.name=support.null-audio-sink node.name=tributary-test-hardware media.class=Audio/Sink'
         ' audio.position=[ FL FR ] object.linger=true priority.session=2000 }'],
        check=True, stdout=subprocess.DEVNULL, timeout=5,
    )
    default = await_graph("Test sink did not appear", lambda objects: next(
        (item["id"] for item in objects if properties(item).get("node.name") == "tributary-test-hardware"), None))
    subprocess.run(["wpctl", "set-default", str(default)], check=True, timeout=5)
    call("source", stereo, "app", "name", "Tributary mute probe")
    with open("/dev/zero", "rb") as audio:
        playback = subprocess.Popen(
            ["pw-cat", "--playback", *PCM, "--properties",
             '{ application.name = "Tributary mute probe" node.name = "tributary-test-playback" }', "-"],
            stdin=audio,
        )
        try:
            def links_to(objects, target):
                nodes = {properties(item).get("node.name"): item["id"] for item in objects
                         if item["type"] == "PipeWire:Interface:Node"}
                stream = nodes.get("tributary-test-playback")
                destination = nodes.get(target)
                if stream is None or destination is None:
                    return False
                return any(props.get("link.output.node") == stream and props.get("link.input.node") == destination
                           for item in objects if (props := properties(item)))

            await_graph("Playback did not connect to the test default", lambda objects: links_to(objects, "tributary-test-hardware"))
            recorder = subprocess.Popen(
                ["pw-cat", "--record", "--target", f"tributary.{stereo}.source", *PCM, "-"],
                stdout=subprocess.DEVNULL,
            )
            try:
                await_graph("Playback was not muted during capture", lambda objects:
                            links_to(objects, "tributary.internal.capture-mute") and not links_to(objects, "tributary-test-hardware"))
            finally:
                recorder.terminate()
                recorder.wait(timeout=5)
            await_graph("Playback was not restored after capture", lambda objects: links_to(objects, "tributary-test-hardware"))
            print("Capture mute: redirected default playback during capture and restored it afterward")
        finally:
            playback.terminate()
            playback.wait(timeout=5)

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
        check_subscription(stereo)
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
    if len(sys.argv) > 2:
        expect("Stereo pass-through", capture(sys.argv[2]), (0.25, 0.0, 0.25))
    else:
        main()
