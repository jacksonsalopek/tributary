"""Measure static output EQ through a private, native-rate PipeWire loopback."""
import json
import os
import runpy
import subprocess
import tempfile
import time

import numpy as np

if os.getenv("TRIBUTARY_PRIVATE_QUALITY_TEST") != "1":
    raise SystemExit("Run scripts/test-isolated.sh --eq-quality to change the private graph clock.")

audio = runpy.run_path("scripts/check-audio.py")
SINK = "test-quality-speakers"
LINEAR = ("linear_low", "linear_medium", "linear", "linear_high")


def db(value):
    return 20 * np.log10(np.maximum(1e-20, np.abs(value)))


def rms(x):
    return np.sqrt(np.mean(np.abs(x)**2))


def capture(rate, signal):
    pcm = ["--raw", "--format", "f32", "--rate", str(rate), "--channels", "2", "--channel-map", "FL,FR"]
    probe = f"eq-probe-{time.monotonic_ns()}"
    props = "{ node.name=" + probe + " adapter.auto-port-config = { mode = dsp monitor = false position = preserve } }"
    with tempfile.TemporaryFile() as recorded, tempfile.TemporaryFile() as source:
        source.write(signal.tobytes())
        source.seek(0)
        with audio["running"](["pw-cat", "--record", "--target", "0", *pcm, "--properties", props, "-"],
                              stdout=recorded):
            audio["connect_output_probe"](SINK, probe)
            with audio["running"](["pw-cat", "--playback", "--target", SINK, *pcm, "-"], stdin=source) as player:
                def at_rate(_):
                    outputs = json.loads(audio["call"]("status"))["mixer"]["outputs"]
                    return any(o["key"] == SINK and o.get("eq_sample_rate") == rate for o in outputs)

                audio["await_graph"](f"EQ failed to negotiate {rate} Hz", at_rate)
                profile = json.loads(subprocess.check_output(["pw-profiler", "-J", "-n", "12"], timeout=5))
                clocks = {(r["rate"], r["duration"]) for r in profile if r.get("type") == "clock"}
                assert clocks == {(f"1/{rate}", 256)}, clocks
                assert player.wait(timeout=8) == 0
        recorded.seek(0)
        y = np.frombuffer(recorded.read(), dtype="<f4").reshape((-1, 2)).astype(float)
    # The leading and trailing impulses must land exactly three seconds apart.
    peak = np.argmax(y[:2*rate, 0])
    assert peak >= rate // 2 and y[peak, 0] > .2, "Missing impulse"
    trailing = 5 * rate // 2
    last = trailing + np.argmax(y[trailing:, 0])
    assert len(y) > peak + 3 * rate and y[peak + 3 * rate, 0] > .2, (
        f"Discontinuous PCM at {rate} Hz, impulses at {peak} and {last}, total {len(y)} frames")
    return y[peak:], y[peak - rate//2:peak + rate//2]


def configure(design, center, gain=6., q=1., factor=None, shape="bell"):
    band = dict(shape=shape, frequency=center, gain_db=gain, q=q, enabled=True)
    eq = dict(design=design, enabled=True, bands=[band])
    if factor is not None:
        eq["oversampling"] = factor
    subprocess.run([audio["CLI"], "eq-import", SINK], input=json.dumps(eq), text=True, check=True, timeout=5)
    audio["await_graph"]("Missing EQ", lambda objs: any(
        audio["properties"](o).get("node.name") == f"tributary.eq.{SINK}.input" for o in objs))


def check_delay(rate, design, multiplier=1):
    node = next(o for o in audio["graph"]() if audio["properties"](o).get("node.name") ==
                f"tributary.eq.{SINK}.playback")
    latency = node["info"]["params"].get("ProcessLatency") or [{}]
    delay = latency[0].get("rate", 0)
    scale = {44100: 1, 48000: 1, 96000: 2, 192000: 4}[rate]
    expected = {"linear_low": 512 * scale + 256, "linear_medium": 1024 * scale + 256,
                "linear": 2304, "linear_high": 8448}.get(design, {1: 0, 2: 80, 4: 88, 8: 92}[multiplier])
    assert delay == expected, (design, rate, expected, latency)
    return delay


def measure(rate, center, design, factor=None):
    configure(design, center, factor=factor)
    x = np.zeros((rate * 5, 2), dtype="<f4")
    x[rate, 0] = x[4 * rate, 0] = .5
    t = np.arange(2 * rate) / rate
    x[2 * rate:4 * rate, 0] = .45 * np.sin(2 * np.pi * 997 * t)
    x[2 * rate:4 * rate, 1] = .225 * (np.sin(2 * np.pi * 19000 * t) + np.sin(2 * np.pi * 20000 * t))
    y, impulse = capture(rate, x)
    assert not impulse[:, 1].any(), "Linked EQ leaked the left impulse into the right channel"
    # Keep both sides of a delayed impulse, removing only common group delay.
    transfer = np.fft.rfft(np.fft.ifftshift(impulse[:, 0])) / .5
    if design.startswith("linear"):
        assert np.max(np.abs(transfer.imag)) < 1e-6, np.max(np.abs(transfer.imag))
        assert abs(db(transfer[center]) - 6) < .05
    else:
        assert abs(db(transfer[center]) - 6) < .001
    multiplier = factor or (4 if design == "natural" else 1)
    delay = check_delay(rate, design, multiplier)
    hz = np.arange(20, 20001)
    ratio = hz / center
    a = 10**(6/40)
    target = (1 - ratio**2 + 1j * ratio * a) / (1 - ratio**2 + 1j * ratio / a)
    # Linear phase aims for a real transfer once the common delay is removed.
    error = transfer[hz] / (np.abs(target) if design.startswith("linear") else target)
    phase = np.angle(error)
    omega = hz * (2 * np.pi / rate)
    residual = phase - omega * (phase @ omega) / (omega @ omega)
    if design == "natural" and multiplier >= 4 and center == 15000:
        assert np.degrees(rms(phase)) < .32, np.degrees(rms(phase))
    if design in ("classic", "natural") and center == 15000:
        # Compare the actual shoulder to the RBJ bell at the selected internal rate.
        ratio = np.tan(np.pi * 20000 / (rate * multiplier)) / np.tan(np.pi * center / (rate * multiplier))
        bell = (1 - ratio**2 + 1j * ratio * a) / (1 - ratio**2 + 1j * ratio / a)
        assert abs(transfer[20000] - bell) < .001, (transfer[20000], bell)
    if design.startswith("linear"):
        assert np.degrees(rms(phase)) < .001, np.degrees(rms(phase))
    if design == "matched" and center == 15000:
        assert np.abs(db(error)).max() < .16, np.abs(db(error)).max()

    # Coherent one-second window after all startup transients have decayed.
    spectrum = np.fft.rfft(y[3 * rate // 2:5 * rate // 2], axis=0)
    left, right = spectrum.T
    fundamental = abs(left[997])
    left[0] = left[997] = 0
    thdn = db(np.linalg.norm(left) / fundamental)
    im = db(right[1000] / max(abs(right[19000]), abs(right[20000])))
    print(f"{rate} Hz {design} {multiplier}×, {delay} frames, +6 dB at {center} Hz, Q 1. 20 kHz {db(transfer[20000]):+.4f} dB, "
          f"RMS errors {rms(db(error)):.4f} dB, {np.degrees(rms(phase)):.3f}° raw, "
          f"{np.degrees(rms(residual)):.3f}° adjusted. 997 Hz THD+N {thdn:.1f} dBc, 1 kHz IM {im:.1f} dBc",
          flush=True)
    assert thdn < -130 and im < -130, (thdn, im)


def check_sink_monitor():
    # WirePlumber may attach a desktop recorder to the smart sink's monitor.
    # Keep the player live across changes, and compare that path to the real
    # output ports. A dry monitor would leave both tones at the same level.
    t = np.arange(48000) / 48000
    tone = .04 * np.sin(2 * np.pi * t[:, None] * [997, 15997])

    def shelf(design):
        configure(design, 6000., gain=18., q=2**-.5, shape="high_shelf")

    # Avoid rewiring a newly negotiating player when the smart sink appears.
    shelf(LINEAR[0])
    with tempfile.TemporaryFile() as source:
        source.write(tone.astype("<f4").tobytes() * 20)
        source.seek(0)
        with audio["running"](["pw-cat", "--playback", "--target", SINK, *audio["PCM"], "-"], stdin=source):
            for i, design in enumerate(LINEAR):
                if i:
                    shelf(design)
                levels = []
                for monitor in (False, True):
                    pcm = audio["record_stereo"](SINK, monitor=monitor, physical_ports=not monitor)
                    samples = np.frombuffer(pcm, dtype="<f4").reshape(-1, 2)[-24000:]
                    blocks = samples.reshape(-1, 2400, 2)
                    gains = db(np.sqrt(2 * np.mean(blocks**2, axis=1)) / .04)
                    assert np.all(np.abs(gains - [0, 17.4]) < .1), (design, monitor, gains)
                    levels.append(gains.mean(axis=0))
                print(f"6 kHz +18 dB shelf, {design}, 997/15997 Hz gain in dB: "
                      f"output {levels[0]}, sink monitor {levels[1]}", flush=True)
                assert np.allclose(*levels, atol=.02), levels


subprocess.run(["pw-cli", "create-node", "adapter",
                f'{{ factory.name=support.null-audio-sink node.name={SINK} media.class=Audio/Sink '
                'device.id=9051 audio.position=[ FL FR ] object.linger=true }'], check=True)
audio["await_graph"]("Quality sink unavailable", lambda _: (
    json.loads(audio["call"]("status")).get("mixer") or {}).get("selected_output") == SINK)
subprocess.run(["pw-metadata", "-n", "settings", "0", "clock.force-rate", "48000"],
               check=True, stdout=subprocess.DEVNULL)
if directory := os.getenv("TRIBUTARY_COMPARE_DIR"):
    from compare_eq import compare
    compare(directory, ("matched", *LINEAR), configure, capture, check_delay)
    raise SystemExit
check_sink_monitor()
for rate, center in [(48000, 997), (48000, 15000), (44100, 15000), (96000, 15000), (192000, 15000)]:
    subprocess.run(["pw-metadata", "-n", "settings", "0", "clock.force-rate", str(rate)],
                   check=True, stdout=subprocess.DEVNULL)
    designs = ["classic", "matched", "natural", *LINEAR]
    for design in designs:
        measure(rate, center, design)
    if rate == 48000 and center == 15000:
        for design, factor in [("classic", 2), ("classic", 4), ("classic", 8), ("matched", 8), ("natural", 1)]:
            measure(rate, center, design, factor)
