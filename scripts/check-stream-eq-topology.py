"""Audit alternative stream EQ insertion paths on the disposable graph."""
from contextlib import ExitStack
import itertools
import json
import math
import os
from pathlib import Path
import runpy
import struct
import subprocess
import tempfile
import time

audio = runpy.run_path(str(Path(__file__).with_name("check-audio.py")))
SINK = "audit-stream-eq-output"
INLET = "audit-stream-eq-inlet"


def run(*args):
    subprocess.run(args, check=True, stdout=subprocess.DEVNULL, timeout=5)


def node(name, objects):
    return next((o for o in objects if audio["properties"](o).get("node.name") == name), None)


def write_graph(stream, name, gain):
    graph = None if gain is None else json.dumps({"nodes": [{
        "type": "builtin", "name": name, "label": "bq_peaking",
        "control": {"Freq": 1000., "Q": 1., "Gain": gain},
    }]})
    run("pw-cli", "set-param", str(stream), "Props",
        json.dumps({"params": ["audioconvert.filter-graph.7", graph]}))


def measure(label, left, right=.125):
    actual = audio["record_stereo_peak"](SINK, physical_ports=True)
    print(f"{label}: left={actual[0]:.6f} right={actual[1]:.6f}", flush=True)
    assert abs(actual[0] - left) < .002 and abs(actual[1] - right) < .002, (label, actual)


def move(stream, target=None):
    args = ["pw-metadata", "-n", "default", str(stream), "target.object"]
    if target:
        args.extend([target, "Spa:String"])
    else:
        args.insert(1, "--delete")
    run(*args)


def main():
    if os.environ.get("TRIBUTARY_PRIVATE_STREAM_EQ_TEST") != "1":
        raise SystemExit("Run scripts/test-isolated.sh --stream-eq-audit in the repository.")
    with ExitStack() as stack:
        run("pw-cli", "create-node", "adapter",
            f'{{ factory.name=support.null-audio-sink node.name={SINK} media.class=Audio/Sink '
            'device.id=9001 monitor.channel-volumes=true audio.position=[ FL FR ] object.linger=true }')
        wait = audio["await_graph"]
        sink = wait("Sink missing", lambda objs: node(SINK, objs))
        stack.callback(run, "pw-cli", "destroy", str(sink["id"]))
        for channel, name in enumerate(("audit-stream-A", "audit-stream-B")):
            numbers = [.125 * math.sin(math.tau * i / 48) for i in range(48)]
            period = b"".join(struct.pack("<ff", v if channel == 0 else 0.,
                                          v if channel == 1 else 0.) for v in numbers)
            tone = stack.enter_context(tempfile.TemporaryFile())
            tone.write(period * 45000)
            tone.seek(0)
            stack.enter_context(audio["running"](["pw-cat", "--playback", "--target", SINK,
                *audio["PCM"], "--properties", f'{{ node.name={name} application.name="Audit player" '
                'node.dont-fallback=true node.linger=true }', "-"], stdin=tone))
        a = wait("Stream A missing", lambda objs: node("audit-stream-A", objs))["id"]
        b = wait("Stream B missing", lambda objs: node("audit-stream-B", objs))["id"]
        measure("Both streams pinned to the physical test sink", .125)
        write_graph(a, "desktop_eq", -6)
        measure("Existing client EQ after its writer exited", .125 * 10**(-6 / 20))
        props = node("audit-stream-A", audio["graph"]())["info"]["params"]["Props"]
        values = props[0]["params"]
        settings = dict(zip(values[::2], values[1::2]))
        print("Readable adapter graph descriptions:", {k: v for k, v in settings.items()
            if k.startswith("audioconvert.filter-graph") and not k.endswith(".disable")}, flush=True)
        write_graph(a, "stream_eq", -12)
        measure("Second writer at the same order", .125 * 10**(-12 / 20))
        write_graph(b, "other_stream", -3)
        measure("Two concurrent, independently equalized streams",
                .125 * 10**(-12 / 20), .125 * 10**(-3 / 20))
        write_graph(b, "other_stream", None)
        write_graph(a, "stream_eq", None)
        measure("Second writer released the order", .125)

        # Use a unity adapter to isolate routing transitions from EQ coefficients.
        pair = stack.enter_context(audio["running"](["pw-loopback", "-n", "audit-loopback",
            "-i", f"{{ node.name={INLET} media.class=Audio/Sink priority.session=0 }}",
            "-P", SINK, "-o", "{ node.name=audit-stream-eq-egress node.passive=true }"]))
        wait("Filter inlet missing", lambda objs: node(INLET, objs))
        def peers(objects):
            return {audio["properties"](o).get("link.input.node")
                    for o in objects if audio["properties"](o).get("link.output.node") == a}
        samples = audio["record_stereo"](SINK, physical_ports=True, during=lambda: move(a, INLET))
        inlet = node(INLET, audio["graph"]())["id"]
        wait("Stream's route did not move exclusively", lambda objs: peers(objs) == {inlet})
        frames = list(struct.iter_unpack("<ff", samples[12000 * 8:]))
        silent_run = max((sum(1 for _ in group) for silent, group in itertools.groupby(
            frames, lambda f: abs(f[0]) < .000001) if silent), default=0)
        print(f"Longest near-zero left-channel run across the live move: {silent_run} frames", flush=True)
        measure("Stream A through private inlet, stream B direct", .125)
        pair.kill()
        pair.wait(timeout=3)
        wait("Filter inlet survived its owner", lambda objs: node(INLET, objs) is None)
        time.sleep(.3)
        stranded = not peers(audio["graph"]())
        print(f"Pinned stream lost its physical destination after inlet owner exited: {stranded}", flush=True)
        measure("After inlet owner death", 0. if stranded else .125)
        move(a)
        time.sleep(.5)
        restored = peers(audio["graph"]()) == {sink["id"]}
        print(f"Deleting the transient target restored the pinned route: {restored}", flush=True)
        if not restored:
            # On WP 0.5.21 target.node=-1 remains after clearing target.object.
            # Record an explicit desktop move back to the original sink.
            move(a, SINK)
        wait("Explicit pin recovery failed", lambda objs: peers(objs) == {sink["id"]})
        measure("Original target after recovery", .125)


if __name__ == "__main__":
    main()
