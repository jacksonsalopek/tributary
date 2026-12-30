"""Compare aligned samples captured by check-eq-quality.py in a private session."""
import base64
import csv
import io
import json
import wave
from pathlib import Path

import numpy as np


RATE = 48000
HALF = RATE // 2
# Expected center gains from the offline kernel study, in Low, Medium, Standard, High order.
CASES = [
    (100, 6, 1, [5.398, 5.921, 5.832, 5.989]),
    (80, 12, 8, [3.916, 5.386, 6.930, 10.377]),
    (80, -12, 8, [-2.482, -4.263, -5.266, -10.126]),
    (1000, -6, 2, [-6., -6., -5.993, -6.]),
]


def db(x):
    return 20 * np.log10(np.maximum(np.abs(x), 1e-9))


def wav_url(samples):
    # Use one scale for every trace. Keep the full second, including the
    # quiet tail outside the plot and half a second before the dry onset.
    values = np.rint(samples * (1 << 23))
    assert values.min() >= -(1 << 23) and values.max() < (1 << 23)
    pcm = values.astype("<i4").view("u1").reshape(-1, 4)[:, :3]
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wav:
        wav.setparams((1, 3, RATE, len(samples), "NONE", "not compressed"))
        wav.writeframes(pcm.tobytes())
    return "data:audio/wav;base64," + base64.b64encode(buf.getvalue()).decode("ascii")


def expected_transfer(matched, length, short):
    # Reconstruct the target from the measured causal filter. Folding its
    # whole tail onto the frequency grid preserves narrow bass resonances.
    grid = 4 * length if short else length
    folded = np.pad(matched, (0, -len(matched) % grid)).reshape(-1, grid).sum(axis=0)
    magnitude = np.abs(np.fft.rfft(folded))
    half = length // 2
    taps = np.roll(np.fft.irfft(magnitude), half)[:length]
    taper = half // 2 if short else half
    window = np.hanning(2 * taper + 1)
    taps[:taper] *= window[:taper]
    taps[-taper:] *= window[taper:-1]
    centered = np.pad(taps, (RATE - half, RATE - half))
    return np.fft.rfft(np.fft.ifftshift(centered))


def compare(directory, designs, configure, capture, check_delay):
    dest = Path(directory)
    dest.mkdir(parents=True)  # Never mix results with a previous run.
    rows, plotted = [], []
    for center, gain, q, expected in CASES:
        # Two synchronization impulses on the left. An independent damped
        # burst on the right gives a transient with a known start sample.
        x = np.zeros((5 * RATE, 2), dtype="<f4")
        x[RATE, 0] = x[4 * RATE, 0] = .5
        t = np.arange(HALF) / RATE
        x[5 * HALF:6 * HALF, 1] = .18 * np.cos(2 * np.pi * center * t) * np.exp(-t / .025)
        dry = x[2 * RATE:3 * RATE, 1].astype(float)
        title = f"{center} Hz · {gain:+} dB · Q {q}"
        traces = {}
        raw = dict(rate=RATE, dry=dry)
        for design, target in zip(designs, [gain, *expected], strict=True):
            configure(design, center, gain, q)
            y, around = capture(RATE, x)
            delay = check_delay(RATE, design)
            assert np.isfinite(y).all() and not around[:, 1].any(), (title, design)
            # Keep a full second of decay for Matched. Pad the beginning
            # with silence so the causal tail cannot wrap into the attack.
            impulse = np.concatenate((np.zeros(HALF), around[:HALF, 0], y[:RATE, 0])) / .5
            burst = y[RATE:2 * RATE, 1]
            transfer = np.fft.rfft(np.fft.ifftshift(impulse))
            response = db(transfer[::2])  # Integer Hz
            if design == "matched":
                reference = response
            else:
                expected_fir = expected_transfer(raw["matched_impulse"][RATE:], 2 * (delay - 256),
                                                 design in ("linear_low", "linear_medium"))
                deviation = np.max(np.abs(transfer - expected_fir))
                assert deviation < 1e-6, (title, design, "filter mismatch", deviation)
                assert np.max(np.abs(transfer.imag)) < 1e-6, (title, design, "asymmetric impulse")
                assert np.max(np.abs(impulse[:RATE - (delay - 256)])) < 1e-7, (title, design, "long pre-ring")
            # A second independent measurement checks alignment, the right
            # channel and the whole transient, including before the attack.
            predicted = np.fft.irfft(np.fft.rfft(dry, 2 * RATE) * transfer)[:RATE]
            residual = np.max(np.abs(predicted - burst))
            assert residual < 1e-6, (title, design, "burst mismatch", residual)
            assert abs(response[center] - target) < .01, (title, design, response[center], target)
            error = response - reference
            peak_error = np.max(np.abs(error[20:20001]))
            # Ratio of energy earlier than 5 ms before the peak to energy
            # of the main tap. Negative infinity is reported as -180 dB.
            early = db(np.linalg.norm(impulse[:RATE - RATE // 200]) / abs(impulse[RATE]))
            row = dict(center_hz=center, gain_db=gain, q=q, design=design,
                       delay_frames=delay, center_db=response[center],
                       max_error_db=peak_error, early_energy_db=early, burst_peak_error=residual)
            rows.append(row)
            print(f"{title} · {design} · {delay} frames · center {response[center]:+.3f} dB · "
                  f"max error {peak_error:.3f} dB · early energy {early:.2f} dB", flush=True)
            raw[design + "_impulse"] = impulse
            raw[design + "_burst"] = burst
            raw[design + "_response_db"] = response
            # Report the region of interest without decimating the waveform.
            traces[design] = dict(row, response=response[20:3 * center + 1].round(5).tolist(),
                                  impulse=impulse[RATE-8640:RATE+8641].round(9).tolist(),
                                  burst=burst[HALF-8640:HALF+8641].round(8).tolist())
        stem = f"{center}Hz_{gain:+}dB_Q{q}"
        np.savez_compressed(dest / f"{stem}.npz", **raw)
        audio = {"dry": wav_url(dry), **{d: wav_url(raw[d + "_burst"]) for d in designs}}
        plotted.append(dict(title=title, stem=stem, traces=traces, audio=audio))

    with (dest / "summary.csv").open("w", newline="") as out:
        writer = csv.DictWriter(out, fieldnames=rows[0])
        writer.writeheader()
        writer.writerows(rows)
    template = Path(__file__).with_name("eq-comparison.html").read_text()
    (dest / "index.html").write_text(template.replace("/*CAPTURES*/", json.dumps(plotted, allow_nan=False)))
    print(f"EQ comparison saved to {dest / 'index.html'}", flush=True)
