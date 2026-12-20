#!/usr/bin/env python3
"""Measure real PCM on a disposable PipeWire output under a private session."""
import json
import math
import os
import signal
import struct
import subprocess
import sys
import tempfile
import time

cli = sys.argv[1]
sink = "tributary-test-r128"


def run(*args):
    return subprocess.check_output(args, text=True, timeout=15)


def measure(seconds):
    return [json.loads(row) for row in run(cli, "loudness", sink, str(seconds)).splitlines()]


def tone(frequency, phase, duration):
    return b"".join(struct.pack("=ff", x, x) for i in range(48000) for x in
                    [0.1 * math.sin(math.tau * frequency * i / 48000 + phase)]) * duration


def measure_tone(frequency, phase):
    with tempfile.TemporaryFile() as audio:
        audio.write(tone(frequency, phase, 8))
        audio.seek(0)
        with subprocess.Popen(["pw-cat", "--playback", "--raw", "--format", "f32", "--rate", "48000",
                               "--channels", "2", "--target", sink, "-"], stdin=audio) as player:
            try:
                time.sleep(.5)
                assert player.poll() is None
                return measure(4)
            finally:
                player.terminate()


if not os.environ.get("TRIBUTARY_PRIVATE_METER_TEST"):
    sys.exit("Run inside scripts/test-isolated.sh --loudness")
run("pw-cli", "create-node", "adapter", "{ factory.name=support.null-audio-sink node.name=" + sink +
    " media.class=Audio/Sink device.id=9012 audio.position=[ FL FR ] object.linger=true }")
for _ in range(80):
    status = json.loads(run(cli, "status"))
    if any(e["node"] == sink and e.get("channel_positions") == ["FL", "FR"] for e in status["endpoints"]):
        break
    time.sleep(.05)

steady = measure_tone(1000, 0)
assert len(steady) >= 4 and steady[-1]["frames"] == 192000 and steady[-1]["sample_rate"] == 48000
assert steady[-1]["channels"] == ["FL", "FR"] and steady[0]["short_term_lufs"] is None
for key in ("momentary_lufs", "short_term_lufs", "integrated_lufs"):
    assert abs(steady[-1][key] + 20) < .25, steady[-1]
assert all(abs(p + 20) < .15 for p in steady[-1]["true_peak_dbtp"]), steady[-1]
print("1 kHz stereo, -20 dBFS peak", steady[-1], flush=True)

high = measure_tone(12000, math.pi / 4)[-1]
# The sample peak is -23.01 dBFS. Band-limited reconstruction should recover -20 dBTP.
assert all(-20.5 < p < -19.5 for p in high["true_peak_dbtp"]), high
print("12 kHz intersample peak", high, flush=True)

silent = measure(3)[-1]
assert all(silent[k] is None for k in ("momentary_lufs", "short_term_lufs", "integrated_lufs")), silent
assert silent["true_peak_dbtp"] == [None, None], silent
print("Fresh session on silence", silent, flush=True)

with subprocess.Popen([cli, "loudness", sink, "3"], stdout=subprocess.PIPE, text=True) as process:
    before = json.loads(process.stdout.readline())
    process.send_signal(signal.SIGSTOP)
    try:
        time.sleep(.25)
    finally:
        process.send_signal(signal.SIGCONT)
    remainder = process.communicate(timeout=8)[0]
    assert process.returncode == 0
    after = json.loads(remainder.splitlines()[-1])
    assert after["segment"] > before["segment"] and after["frames"] == 144000, (before, after)
    print("Capture dropout reset", before["segment"], "to", after["segment"], flush=True)

run("pw-metadata", "-n", "settings", "0", "clock.force-rate", "96000")
time.sleep(.2)
higher = measure(1)[-1]
assert higher["sample_rate"] == 96000 and higher["frames"] == 96000, higher
print("Native 96 kHz capture", higher, flush=True)
