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
    factory = "audiotestsrc" if source else "support.null-audio-sink"
    run("pw-cli", "create-node", "adapter", f'''{{ factory.name={factory}
        node.name={name} node.description="Studio" media.class={role}
        audio.channels=2 audio.position=[ FL FR ] device.id=9051 object.linger=true }}''')
    return audio["await_graph"](f"Missing {name}", lambda objects: next((
        o["id"] for o in objects if o["type"] == "PipeWire:Interface:Node" and
        audio["properties"](o).get("node.name") == name), None))


desk = endpoint("desk")
microphone = endpoint("mic", True)
run("wpctl", "set-default", desk)
run("wpctl", "set-default", microphone)
wait(lambda m: m["selected_output"] == "desk" and m["selected_input"] == "mic", "Initial defaults")


def check_pause():
    key = "linking.pause-playback"
    initial = next((item["value"] for obj in audio["graph"]()
                    if obj.get("props", {}).get("metadata.name") == "sm-settings"
                    for item in obj.get("metadata", []) if item["key"] == key), None)
    if initial is None:
        assert status().get("pause_on_unplug") is None
        return

    def confirmed(value):
        wait(lambda m: m.get("can_set_pause_on_unplug") and m.get("pause_on_unplug") is value,
             f"WirePlumber pause on unplug did not reach {value}")

    before = call("export")
    confirmed(initial)
    call("pause-on-unplug", str(not initial).lower())
    confirmed(not initial)
    run("wpctl", "settings", key, str(initial).lower())
    confirmed(initial)
    assert call("export") == before
    print("WirePlumber pause policy followed CLI and external edits without changing saved defaults")


check_pause()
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
    original = json.loads(call("export"))
    hidden = json.loads(call("export"))
    hidden["endpoint_preferences"]["mic"]["hidden"] = True
    subprocess.run([audio["CLI"], "import"], input=json.dumps(hidden), text=True, check=True)
    try:
        for _ in range(2):
            call("mute-all-inputs")
            wait(lambda m: all(read(m, key)["muted"] for key in ("mic", "usb-mic")),
                 "Mute all missed a physical microphone")
            for node in (microphone, usb):
                assert "MUTED" in subprocess.check_output(["wpctl", "get-volume", str(node)], text=True)
        assert all(o["muted"] is False for o in status()["outputs"])
    finally:
        subprocess.run([audio["CLI"], "import"], input=json.dumps(original), text=True, check=True)
    call("input-mute", "mic", "false")
    wait(lambda m: not read(m, "mic")["muted"] and read(m, "usb-mic")["muted"],
         "Unmuting one microphone changed another")
    print("Global microphone mute includes hidden hardware and preserves existing mute", flush=True)
    call("input-mute", "usb-mic", "false")
    wait(lambda m: read(m, "usb-mic")["muted"] is False, "Unmute by key")
    for command in [("input-mute", "desk", "true"), ("input-volume", "mic", "220")]:
        assert subprocess.run([audio["CLI"], *command], capture_output=True, timeout=3).returncode != 0
    print("Independent input gain, mute, invalid targets and external readback passed", flush=True)


def check_capture():
    def listen(name, target, extra=""):
        return audio["running"](["pw-cat", "--record", "--target", target, *audio["PCM"],
            "--properties", f"{{ application.name={name} node.name={name} {extra} }}", "-"],
            stdout=subprocess.DEVNULL)

    def links(m):
        return {(c["application"], c["source"], c["kind"]) for c in m.get("capture_links", [])}

    recording = ("Recorder", "phones", "system")
    call_link = ("Call", "mic", "input")
    with listen("Recorder", "phones", "stream.capture.sink=true"):
        wait(lambda m: links(m) == {recording}, "System capture")
        with listen("Call", "mic"):
            wait(lambda m: links(m) == {recording, call_link}, "Simultaneous mic and system capture")
            call("input-mute", "mic", "true")
            wait(lambda m: links(m) == {recording, call_link} and
                 any(i["key"] == "mic" and i["muted"] for i in m["inputs"]), "Muted mic remains linked")
            call("input-mute", "mic", "false")
        wait(lambda m: links(m) == {recording}, "Call client did not disappear")
    wait(lambda m: not links(m), "Recorder did not disappear")
    mix = call("create", "Test mix")
    try:
        source = f"tributary.{mix}.source"
        audio["await_graph"]("Virtual source missing", lambda objects: any(
            audio["properties"](n).get("node.name") == source for n in objects))
        with listen("Voice", source), listen("Recorder", "mic"):
            wait(lambda m: links(m) == {("Voice", source, "virtual"), ("Recorder", "mic", "input")},
                 "Virtual and physical capture should exclude internal metering")
        wait(lambda m: not links(m), "Virtual client did not disappear")
    finally:
        call("delete", mix)
    print("System, virtual and microphone capture, mute and disconnect passed", flush=True)


def measure(name, left, right):
    peaks = audio["record_stereo_peak"](name, physical_ports=True)
    if abs(peaks[0]-left) >= .003 or abs(peaks[1]-right) >= .003:
        print(status()["applications"], flush=True)
        subprocess.run(["pw-link", "-l"], timeout=3)
        subprocess.run(["pw-metadata", "-n", "default"], timeout=2)
    assert abs(peaks[0]-left) < .003 and abs(peaks[1]-right) < .003, (name, peaks, left, right)
    print(f"{name} pinned and following playback peaks {peaks}", flush=True)


def wait_for_stereo_routes(following):
    # Selection and port negotiation are asynchronous. Check both channel
    # assignments, including that the old links are gone, before sampling.
    expected = {(player, channel, target, channel)
                for player, target in [("Pinned", "desk"), ("Following", following)]
                for channel in ("FL", "FR")}
    observed = set()

    def ready(objects):
        props = audio["properties"]
        nodes = {o["id"]: props(o).get("node.name") for o in objects if o["type"].endswith(":Node")}
        ports = {o["id"]: (nodes.get(props(o).get("node.id")), props(o).get("audio.channel"))
                 for o in objects if o["type"].endswith(":Port")}
        observed.clear()
        for link in objects:
            if not link["type"].endswith(":Link"):
                continue
            source = ports.get(props(link).get("link.output.port"))
            sink = ports.get(props(link).get("link.input.port"))
            if source and sink and source[0] in ("Pinned", "Following"):
                observed.add((*source, *sink))
        return observed == expected

    try:
        audio["await_graph"]("Stereo routes", ready)
    except AssertionError as error:
        raise AssertionError(f"Expected stereo links {expected}, observed {observed}") from error


with ExitStack() as stack:
    left = audio["TONE"]
    right = b"".join(struct.pack("<ff", r, l) for l, r in struct.iter_unpack("<ff", left))
    for name, target, signal in [("Pinned", ["--target", "desk"], left), ("Following", [], right)]:
        pcm = stack.enter_context(tempfile.TemporaryFile())
        pcm.write(signal*60)
        pcm.seek(0)
        stack.enter_context(audio["running"](["pw-cat", "--playback", *target, *audio["PCM"], "--channel-map", "FL,FR",
            "--properties", f"{{ application.id={name} application.name={name} node.name={name} }}", "-"], stdin=pcm))
    wait_for_stereo_routes("desk")
    measure("desk", .25, .25)
    phones = endpoint("phones")
    wait(lambda m: m["selected_output"] == "phones" and m.get("output_reason") == "connected", "Connect headphones")
    wait_for_stereo_routes("phones")
    measure("desk", .25, 0.)
    measure("phones", 0., .25)
    usb = endpoint("usb-mic", True)
    wait(lambda m: m["selected_input"] == "usb-mic" and m.get("input_reason") == "connected", "Connect microphone")
    assert status()["selected_output"] == "phones"
    check_inputs()
    check_capture()
    run("pw-cli", "destroy", phones)
    wait(lambda m: m["selected_output"] == "desk", "Fallback after unplug")
    assert status()["selected_input"] == "usb-mic"
    wait_for_stereo_routes("desk")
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


def connect_interface():
    run("pw-cli", "create-node", "adapter", """{ factory.name=support.null-audio-sink
        node.name=studio-io node.description="Studio" media.class=Audio/Sink
        audio.position=[ FL FR RL RR ] audio.channels=4 device.id=9060 object.linger=true
        adapter.auto-port-config={ mode=dsp monitor=true position=preserve } }""")
    wait(lambda m: any(o["key"] == "studio-io" for o in m["outputs"]), "Interface missing")
    return audio["await_graph"]("Missing rear output pair", lambda objects: next((
        o["id"] for o in objects if o["type"].endswith(":Node")
        and audio["properties"](o).get("node.name") == "studio-io"
        and any(audio["properties"](p).get("node.id") == o["id"] and
                audio["properties"](p).get("port.name") == "monitor_RR" for p in objects)), None))


def check_pairs():
    interface = connect_interface()
    with ExitStack() as stack:
        for mix_name, port, signal in [("Main", 1, left), ("Cue", 3, right)]:
            mix = call("create", mix_name)
            stack.callback(call, "delete", mix)
            target = f"tributary.{mix}.sink"
            audio["await_graph"]("Missing mix", lambda objects: any(
                audio["properties"](n).get("node.name") == target for n in objects))
            call("monitor", mix, "studio-io", "pair", str(port))
            pcm = stack.enter_context(tempfile.TemporaryFile())
            pcm.write(signal*40)
            pcm.seek(0)
            stack.enter_context(audio["running"](["pw-cat", "--playback", "--target", target,
                *audio["PCM"], "--channel-map", "FL,FR", "-"], stdin=pcm))

        before = call("export")
        for invalid in ("0", "4", "5"):
            assert subprocess.run([audio["CLI"], "monitor", mix, "studio-io", "pair", invalid],
                                  capture_output=True, timeout=3).returncode != 0
        assert call("export") == before
        for phase in ("initial", "reconnect"):
            if phase == "reconnect":
                run("pw-cli", "destroy", interface)
                wait(lambda m: all(o["key"] != "studio-io" for o in m["outputs"]), "Unplug")
                connect_interface()
            for pair, expected in [(("FL", "FR"), (.25, 0)), (("RL", "RR"), (0, .25))]:
                observed = audio["record_stereo_peak"]("studio-io", physical_ports=True, channels=pair)
                assert all(abs(a-b) < .003 for a, b in zip(observed, expected)), (phase, pair, observed)
                print(f"{phase} {pair} peaks {observed}", flush=True)
        assert call("export") == before
        source = call("source", mix, "hardware", "mic", "mono", "2")
        cfg = json.loads(call("export"))
        wires = next(s["wires"] for d in cfg["devices"] for s in d["sources"] if s["id"] == source)
        assert wires == [{"from": 1, "to": 0}, {"from": 1, "to": 1}]


check_pairs()


def check_output_preferences():
    def phones_gain(m):
        return next(o["gain"] for o in m["outputs"] if o["key"] == "phones")

    endpoint("clip-mic", True)
    wait(lambda m: len(m["inputs"]) == 2, "Clip mic unavailable")
    config = json.loads(call("export"))
    config["endpoint_preferences"]["phones"].update(
        preferred_percent=75, maximum_percent=50, paired_input="clip-mic")
    subprocess.run([audio["CLI"], "import"], input=json.dumps(config), text=True, check=True)
    run("wpctl", "set-default", phones)
    wait(lambda m: m["selected_output"] == "phones", "External default change")
    time.sleep(.25)
    assert phones_gain(status()) == 1. and status()["selected_input"] == "mic"
    run("wpctl", "set-default", desk)
    wait(lambda m: m["selected_output"] == "desk", "Return to desk")
    call("next-output")
    wait(lambda m: m["selected_output"] == "phones" and m["selected_input"] == "clip-mic"
         and abs(phones_gain(m) - .125) < .001, "Output preferences did not follow the confirmed switch")
    call("volume-up")
    time.sleep(.2)
    assert abs(phones_gain(status()) - .125) < .001
    run("wpctl", "set-volume", phones, "25%")
    run("wpctl", "set-default", microphone)
    wait(lambda m: m["selected_input"] == "mic" and abs(phones_gain(m) - .25**3) < .001,
         "External microphone and level override")
    endpoint("unrelated")
    time.sleep(.3)
    assert status()["selected_input"] == "mic" and abs(phones_gain(status()) - .25**3) < .001
    print("Paired microphone, capped starting level and manual overrides passed", flush=True)


check_output_preferences()


def check_system_sounds():
    alerts = "media.role:Notification"
    player = "application.id:AlertProbe"

    def group(m, key):
        return next((a["streams"] for a in m["applications"] if a["key"] == key), [])

    def save(config):
        subprocess.run([audio["CLI"], "import"], input=json.dumps(config), text=True, check=True)

    def command(method, value):
        run("gdbus", "call", "--session", "--dest", "audio.fluid.Tributary.Daemon",
            "--object-path", "/audio/fluid/Tributary", "--method",
            "audio.fluid.Tributary1." + method, alerts, value)

    run("wpctl", "set-default", desk)
    wait(lambda m: m["selected_output"] == "desk", "Test output missing")
    before = json.loads(call("export"))
    with ExitStack() as stack:
        stack.callback(save, before)
        device = call("create", "App recording")
        source = call("source", device, "app", "name", "AlertProbe")
        call("control", device, source, "capture-mute", "false")
        config = json.loads(call("export"))
        assert config["system_sounds"]["grouped"], "Default notification grouping is off"
        # A partial preference should also keep grouping enabled.
        config["system_sounds"] = dict(exclude_from_app_sources=True, starting_percent=50, mute_new=True)
        config.setdefault("application_outputs", {})[alerts] = "spare"
        save(config)
        for role, signal in [("Music", left), ("Notification", right)]:
            pcm = stack.enter_context(tempfile.TemporaryFile())
            pcm.write(signal * 45)
            pcm.seek(0)
            stack.enter_context(audio["running"](["pw-cat", "--playback", *audio["PCM"],
                "--media-role", role, "--properties", "{ application.id=AlertProbe application.name=AlertProbe }",
                "-"], stdin=pcm))
        def ready(m):
            music, event = group(m, player), group(m, alerts)
            return (len(music) == len(event) == 1 and music[0]["outputs"] == ["desk"]
                    and music[0].get("virtual_links") == [f"{device}/{source}"]
                    and not event[0].get("virtual_links") and event[0]["outputs"] == ["spare"]
                    and not music[0]["muted"] and event[0]["muted"]
                    and abs(event[0]["gain"] - .125) < .001)
        wait(ready, "Alerts mixed into app playback or its recording")
        measure("desk", .25, 0.)
        measure("spare", 0., 0.)
        command("SetAppMute", "false")
        command("SetAppVolume", "0.5")
        measure("spare", 0., .125)
        measure("desk", .25, 0.)
        config["system_sounds"]["exclude_from_app_sources"] = False
        save(config)
        wait(lambda m: group(m, alerts)[0].get("virtual_links") == [f"{device}/{source}"],
             "Alert did not rejoin the recording mix")
        assert not group(status(), alerts)[0]["muted"]
        config["system_sounds"]["grouped"] = False
        save(config)
        wait(lambda m: not group(m, alerts) and len(group(m, player)) == 2,
             "Turning grouping off did not return the stream to its original app")
    print("Separate notification grouping, output, gain, mute and recording exclusion passed", flush=True)


check_system_sounds()


def check_mix_devices():
    def select(method, key):
        run("gdbus", "call", "--session", "--dest", "audio.fluid.Tributary.Daemon",
            "--object-path", "/audio/fluid/Tributary", "--method", "audio.fluid.Tributary1." + method, key)

    mix = call("create", "Studio bus")
    source, sink = f"tributary.{mix}.source", f"tributary.{mix}.sink"
    def control(m, key):
        return next((d for d in m["inputs"] + m["outputs"] if d["key"] == key), {})

    def routed(m):
        return any(a["key"] == "application.id:BusPlayer" and
                   any(s.get("virtual_links") == [mix] and not s["outputs"] for s in a["streams"])
                   for a in m["applications"])

    def measure_bus(level):
        samples = audio["record_stereo_peak"](source)
        print(f"Virtual playback to capture {samples}, expected {level} on left", flush=True)
        assert abs(samples[0] - level) < .004 and samples[1] < .004

    try:
        wait(lambda m: all(control(m, key).get("muted") is False for key in [source, sink]),
             "Virtual mixer controls missing")
        assert {e["node"] for e in json.loads(call("status"))["endpoints"]
                if e["node"].startswith("tributary.")} == {source, sink}
        select("SelectInput", source)
        assert status()["selected_input"] == source
        select("SelectOutput", sink)
        wait(lambda m: m["selected_output"] == sink, "Virtual output did not switch")
        call("mute-all-inputs")
        wait(lambda m: control(m, "mic").get("muted") is True, "Physical input stayed live")
        assert not control(status(), source)["muted"]
        with tempfile.TemporaryFile() as pcm:
            pcm.write(audio["TONE"] * 50)
            pcm.seek(0)
            with audio["running"](["pw-cat", "--playback", *audio["PCM"], "--properties",
                 "{ application.id=BusPlayer application.name=BusPlayer }", "-"], stdin=pcm):
                wait(routed, "Default playback did not reach the virtual mix")
                measure_bus(.25)
                call("toggle-input-mute")
                wait(lambda m: control(m, source)["muted"], "Virtual input mute missing")
                measure_bus(0)
                call("toggle-input-mute")
                call("toggle-output-mute")
                wait(lambda m: control(m, sink)["muted"], "Virtual output mute missing")
                measure_bus(0)
                call("toggle-output-mute")
                call("input-volume", source, "50")
                wait(lambda m: abs(control(m, source)["gain"]-.125) < .001, "Virtual input gain missing")
                measure_bus(.25 * .125)
                call("input-volume", source, "100")
                select("SelectOutput", "desk")
                wait(lambda m: m["selected_output"] == "desk" and not routed(m), "Output stayed on mix")
                saved = json.loads(call("export"))
                pref = json.loads(call("export"))
                pref.setdefault("application_outputs", {})["application.id:BusPlayer"] = sink
                try:
                    subprocess.run([audio["CLI"], "import"], input=json.dumps(pref), text=True, check=True)
                    wait(routed, "App preference did not target the public sink")
                    measure_bus(.25)
                finally:
                    subprocess.run([audio["CLI"], "import"], input=json.dumps(saved), text=True, check=True)
        call("next-input")
        wait(lambda m: m["selected_input"] == "mic", "Physical input did not replace mix")
    finally:
        call("delete", mix)
    wait(lambda m: not control(m, source) and not control(m, sink), "Deleted mix remained selectable")
    print("Virtual defaults, controls, app routing and removal passed", flush=True)


check_mix_devices()
