#!/usr/bin/env python3
"""Assert capture-mute handoffs preserve MPRIS playback inside the private audio suite."""
from pathlib import Path
import json
import runpy
import subprocess
import tempfile
import time

audio = runpy.run_path(str(Path(__file__).with_name("check-audio.py")))
call, props, wait = (audio[key] for key in ("call", "properties", "await_graph"))


def get_node(name, objects):
    return next((obj for obj in objects if props(obj).get("node.name") == name), None)


def sink(name):
    subprocess.run(["pw-cli", "create-node", "adapter",
                    f"{{ factory.name=support.null-audio-sink node.name={name} device.id=9903 "
                    "media.class=Audio/Sink audio.position=[ FL FR ] object.linger=true }"],
                   check=True, timeout=5, stdout=subprocess.DEVNULL)
    return wait(f"Missing {name}", lambda objects: get_node(name, objects))["id"]


def check():
    # Older WirePlumber releases do not implement MPRIS pause on output removal.
    setting = subprocess.run(["wpctl", "settings", "linking.pause-playback", "false"],
                             capture_output=True, text=True, timeout=5)
    if setting.returncode:
        print("WirePlumber lacks pause-on-output-removal support, skipping its MPRIS check")
        return
    def policy():
        return json.loads(call("status"))["mixer"].get("pause_on_unplug")

    wait("External pause policy missing", lambda _: policy() is False)
    call("pause-on-unplug", "true")
    wait("Pause on unplug did not take effect", lambda _: policy() is True)
    direct, monitor = "handoff-speakers", "handoff-monitor"
    direct_id = sink(direct)
    sink(monitor)
    subprocess.run(["wpctl", "set-default", str(direct_id)], check=True)
    device = call("create", "MPRIS handoff")
    route = call("source", device, "app", "name", "MPRIS handoff")
    virtual_sink = "tributary.internal.capture-mute"
    try:
        with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile() as tone:
            exe = str(Path(directory) / "player")
            pause_log = Path(directory) / "commands"
            flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "gio-2.0"],
                                            text=True).split()
            subprocess.run(["cc", str(Path(__file__).with_name("mpris-player.c")), "-o", exe, *flags],
                           check=True)
            tone.write(audio["TONE"] * 40)
            tone.seek(0)
            cmd = [exe, "pw-cat", "--playback", *audio["PCM"], "--properties",
                   '{ application.name="MPRIS handoff" node.name="mpris-test-stream" }', "-"]
            with pause_log.open("w") as output, audio["running"](cmd, stdin=tone, stdout=output):
                wait("Missing test playback", lambda graph: get_node("mpris-test-stream", graph))
                call("monitor", device, monitor)
                assert abs(audio["record_stereo_peak"](monitor, True)[0] - 0.25) < 0.012
                assert audio["record_stereo_peak"](direct, True)[0] < 0.001
                call("control", device, route, "capture-mute", "false")
                wait("Unused silent sink remained", lambda graph: get_node(virtual_sink, graph) is None)
                assert pause_log.read_text() == "", "Mute handoff sent the player an MPRIS Pause"
                assert abs(audio["record_stereo_peak"](direct, True)[0] - 0.25) < 0.012
                assert abs(audio["record_stereo_peak"](monitor, True)[0] - 0.25) < 0.012
                for interval in (0.02, 0.11, 0.23, 0.06):
                    call("control", device, route, "capture-mute", "true")
                    time.sleep(interval)
                    call("control", device, route, "capture-mute", "false")
                assert abs(audio["record_stereo_peak"](direct, True)[0] - 0.25) < 0.012
                assert pause_log.read_text() == "", "Rapid mute reversals paused the player"
                # Positive control demonstrates the same player and policy really do
                # respond to an output disconnect (and that the pause spy works).
                subprocess.run(["pw-cli", "destroy", str(direct_id)], check=True)
                wait("Unplug did not pause the player", lambda _: "Pause" in pause_log.read_text())
            print("MPRIS: capture-mute handoff kept playback running; physical-target removal paused it")
    finally:
        call("delete", device)


if __name__ == "__main__":
    check()
