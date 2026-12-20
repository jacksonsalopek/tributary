"""Check event-driven desktop defaults in the private audio session."""
from contextlib import ExitStack
import json
import struct
import tempfile
import os
from pathlib import Path
import runpy
import subprocess
import time

assert os.environ.get("TRIBUTARY_PRIVATE_DEVICE_TEST") == "1", "Use scripts/test-isolated.sh --devices"
audio = runpy.run_path(str(Path(__file__).with_name("check-audio.py")))
call = audio["call"]


def run(*args):
    subprocess.run(list(map(str, args)), check=True, timeout=5, stdout=subprocess.DEVNULL)


def status():
    return json.loads(call("status"))["mixer"]


def wait(test, description):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        mixer = status()
        if mixer and test(mixer):
            return
        time.sleep(.06)
    raise AssertionError(f"{description}: {mixer}")


def endpoint(name, source=False):
    role = "Audio/Source" if source else "Audio/Sink"
    run("pw-cli", "create-node", "adapter", f'''{{ factory.name=support.null-audio-sink
        node.name={name} node.description="Studio" media.class={role}
        audio.position=[ FL FR ] device.id=9051 object.linger=true }}''')
    return audio["await_graph"](f"Missing {name}", lambda objects: next((
        o["id"] for o in objects if o["type"] == "PipeWire:Interface:Node" and
        audio["properties"](o).get("node.name") == name), None))


desk = endpoint("desk")
microphone = endpoint("mic", True)
run("wpctl", "set-default", desk)
run("wpctl", "set-default", microphone)
wait(lambda m: m["selected_output"] == "desk" and m["selected_input"] == "mic", "Initial defaults")
config = json.loads(call("export"))
config["endpoint_preferences"] = {
    "desk": {"priority": 2}, "phones": {"priority": 1},
    "mic": {"priority": 2}, "usb-mic": {"priority": 1},
    "hidden": {"priority": 1, "hidden": True},
}
subprocess.run([audio["CLI"], "import"], input=json.dumps(config), text=True, check=True)
time.sleep(.35)


def check_inputs():
    def read(m, key):
        return next((i for i in m.get("inputs", []) if i["key"] == key), {})

    wait(lambda m: all(read(m, key).get("muted") is False for key in ("usb-mic", "mic")),
         "Both native inputs should be available")
    call("input-volume", "mic", "50")
    wait(lambda m: abs(read(m, "mic")["gain"] - .125) < .001, "Native input gain")
    assert "0.50" in subprocess.check_output(["wpctl", "get-volume", str(microphone)], text=True)
    run("wpctl", "set-volume", microphone, "75%")
    wait(lambda m: abs(read(m, "mic")["gain"] - .75**3) < .001, "External gain change")
    call("toggle-input-mute")
    wait(lambda m: read(m, "usb-mic")["muted"] is True, "Selected input mute")
    assert "MUTED" in subprocess.check_output(["wpctl", "get-volume", str(usb)], text=True)
    assert not read(status(), "mic")["muted"]
    assert all(o["muted"] is False for o in status()["outputs"])
    call("input-mute", "usb-mic", "false")
    wait(lambda m: read(m, "usb-mic")["muted"] is False, "Unmute by key")
    for command in [("input-mute", "desk", "true"), ("input-volume", "mic", "220")]:
        assert subprocess.run([audio["CLI"], *command], capture_output=True, timeout=3).returncode != 0
    print("Independent input gain, mute, invalid targets and external readback passed", flush=True)


def measure(name, left, right):
    peaks = audio["record_stereo_peak"](name, physical_ports=True)
    if abs(peaks[0]-left) >= .003 or abs(peaks[1]-right) >= .003:
        print(status()["applications"], flush=True)
        subprocess.run(["pw-metadata", "-n", "default"], timeout=2)
    assert abs(peaks[0]-left) < .003 and abs(peaks[1]-right) < .003, (name, peaks, left, right)
    print(f"{name} pinned and following playback peaks {peaks}", flush=True)


with ExitStack() as stack:
    left = audio["TONE"]
    right = b"".join(struct.pack("<ff", r, l) for l, r in struct.iter_unpack("<ff", left))
    for name, target, signal in [("Pinned", ["--target", "desk"], left), ("Following", [], right)]:
        pcm = stack.enter_context(tempfile.TemporaryFile())
        pcm.write(signal*60)
        pcm.seek(0)
        stack.enter_context(audio["running"](["pw-cat", "--playback", *target, *audio["PCM"], "--channel-map", "FL,FR",
            "--properties", f"{{ application.id={name} application.name={name} }}", "-"], stdin=pcm))
    measure("desk", .25, .25)
    phones = endpoint("phones")
    wait(lambda m: m["selected_output"] == "phones" and m.get("output_reason") == "connected", "Connect headphones")
    measure("desk", .25, 0.)
    measure("phones", 0., .25)
    usb = endpoint("usb-mic", True)
    wait(lambda m: m["selected_input"] == "usb-mic" and m.get("input_reason") == "connected", "Connect microphone")
    assert status()["selected_output"] == "phones"
    check_inputs()
    run("pw-cli", "destroy", phones)
    wait(lambda m: m["selected_output"] == "desk", "Fallback after unplug")
    assert status()["selected_input"] == "usb-mic"
    measure("desk", .25, .25)
run("pw-cli", "destroy", usb)
wait(lambda m: m["selected_input"] == "mic", "Input fallback")
phones = endpoint("phones")
wait(lambda m: m["selected_output"] == "phones", "Headphones did not return")
run("wpctl", "set-default", desk)
wait(lambda m: m["selected_output"] == "desk" and not m.get("output_reason"), "Desktop override")
endpoint("hidden")
endpoint("spare")
wait(lambda m: len(m["outputs"]) == 4, "Unrelated devices")
time.sleep(.4)
assert status()["selected_output"] == "desk", status()
call("next-output")
wait(lambda m: m["selected_output"] == "phones", "Cycling should skip hidden endpoints")
call("next-output")
wait(lambda m: m["selected_output"] == "spare", "Cycle output")
assert status()["selected_input"] == "mic"
print("Independent device priorities, fallback, manual override, identical names and cycling passed")
