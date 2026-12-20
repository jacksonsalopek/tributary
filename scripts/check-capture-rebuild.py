"""Stress repeated capture-mute handoffs in a private PipeWire session."""
from contextlib import ExitStack
import json
import os
import runpy
import struct
import subprocess
import tempfile
import time

assert os.environ.get("TRIBUTARY_PRIVATE_REBUILD_TEST") == "1", "Use scripts/test-isolated.sh --capture-rebuild"
audio = runpy.run_path("scripts/check-audio.py")
call = audio["call"]
sink = "rebuild-speakers"
subprocess.run(["pw-cli", "create-node", "adapter", f"""{{ factory.name=support.null-audio-sink
    node.name={sink} media.class=Audio/Sink audio.position=[ FL FR ] device.id=9001
    object.linger=true }}"""], check=True, timeout=5)


def wait_for_mute(muted):
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        status = json.loads(call("status"))
        streams = [s for a in status["mixer"]["applications"] for s in a["streams"]]
        if len(streams) == 2 and all(bool(s.get("capture_muted")) == muted and
                                    (sink in s.get("outputs", [])) != muted for s in streams):
            return
        time.sleep(.03)
    print(status, flush=True)
    print("Capture sink", [audio["properties"](o) for o in audio["graph"]()
          if audio["properties"](o).get("node.name") == "tributary.internal.capture-mute"], flush=True)
    subprocess.run(["wpctl", "status", "-n"], timeout=3)
    subprocess.run(["pw-metadata", "-n", "default"], timeout=3)
    subprocess.run(["pw-link", "-l"], timeout=3)
    raise AssertionError(f"Capture mute did not return to {muted}")


with ExitStack() as stack:
    device = call("create", "Rebuild")
    stack.callback(call, "delete", device)
    nested = call("create", "Nested")
    stack.callback(call, "delete", nested)
    call("source", nested, "device", device)
    route = call("source", device, "app", "name", "Player")
    call("control", device, route, "capture-mute", "true")
    # Keep the signals on separate channels. Their start times differ,
    # so identical tones on the same channel could cancel each other.
    for signal in (audio["TONE"], struct.pack("<ff", 0., .125) * 36000):
        stream = stack.enter_context(tempfile.TemporaryFile())
        stream.write(signal * 120)
        stream.seek(0)
        stack.enter_context(audio["running"](["pw-cat", "--playback", *audio["PCM"],
            "--properties", "{ application.name=Player }", "-"], stdin=stream))
    wait_for_mute(True)
    for i in range(50):
        call("disable", device)
        wait_for_mute(False)
        if i == 0:
            assert min(audio["record_stereo_peak"](sink, physical_ports=True)) > .1
        else:
            time.sleep(.1)
        call("enable", device)
        wait_for_mute(True)
        if i % 10 == 9:
            print(f"{i+1} capture mute rebuilds passed", flush=True)
    assert max(audio["record_stereo_peak"](sink, physical_ports=True)) < .001
    call("disable", device)
    wait_for_mute(False)
    assert min(audio["record_stereo_peak"](sink, physical_ports=True)) > .1
