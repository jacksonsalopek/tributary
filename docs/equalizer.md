# Working with output EQ

[User guide](guide.md) · [Processing modes](#processing-modes) · [Analyzer](#analyzer) · [Loudness](#measuring-loudness) · [CLI examples](reference.md#output-eq)

Select your headphones or speakers at the top of **Mixer**. Each output remembers its own curve when you switch devices.

The **EQ** power button bypasses the selected output’s EQ and turns the [analyzer grayscale](screenshots/mixer-eq-bypassed.png). Switch it back on to restore the saved curve. A new bell starts at 0 dB, so adjust its gain to hear a change. Apps recording the output through its PipeWire sink monitor receive the processed mix, including EQ and limiting. A separate virtual device in Routing keeps its own mix.

## Editing bands

Double-click the graph to add a band, drag a handle to tune it, and scroll over it to adjust Q. Use **Preset** to load an editable starting curve. Click **?** to the right of **Output** for [EQ shortcuts](screenshots/mixer-shortcuts.png). Use the arrow keys to move through a menu, Enter to choose, and Escape to dismiss it.

Click a numbered point on the graph to open its [band controls](screenshots/mixer-band.png) at the bottom center of the graph. The controls stay in place as you switch bands. Drag a knob or click its value for exact entry. Double-click **Gain** to return to 0 dB or **Q** to restore the filter shape’s starting Q. Each reset applies to the selected bands and can be undone. The curve icon opens **EQ Shape**, which lists each filter with its name and preview. The top-left power button bypasses the selected bands. Open **…** to audition, adjust dynamics, duplicate or delete a band. The **Select band** list in this menu lets you choose overlapping bands. Type a band’s number to select it with the menu open or closed. For bands 10–24, type both digits in quick succession. To hide the controls, click outside the analyzer, click empty graph space, use the close button or press **Esc**.

An output supports 24 causal EQ bands. For stereo outputs, use the overlapping circles on the right to select Stereo, Left, Right, Mid or Side. During an audition, click the headphones beside the menu button to stop listening. The response graph shows the direct and cross-channel paths for the selected input. Other layouts process linked bands across all channels. The active output retains its own EQ when the default device changes.

Use **A** and **B** to compare whole EQs, **Ctrl+D** to duplicate a band, **Ctrl+Z** to undo and **Ctrl+Shift+Z** to redo. Use Ctrl+Left or Ctrl+Right to step through bands. Shift-click band handles to select a group. Ctrl+A selects all. Drag or use the arrow keys to adjust the selection together. Alt locks a drag to one axis. Each drag is one undo step. **L** auditions the selected band for up to three seconds. Press L again or Escape to stop. **D** opens response drawing. Sketch the desired correction, fit it, check the error and apply. The daemon continues processing the last applied EQ while a fit is being reviewed. The active A/B slot is saved as the output EQ. The other slot and editing history live in the editor session.

## Processing modes

Click the [waveform icon beside **View**](screenshots/mixer-eq-processing.png) to choose EQ processing for this output. The stopwatch fills as the EQ adds more delay. Hover over a mode to see its delay at the output rate. The examples below show the filter delay at the default oversampling settings. Total latency also depends on your audio system.

| Processing | Added delay at 48 kHz | When to use it |
| --- | ---: | --- |
| Matched | 0 ms | Everyday listening and live monitoring. Keeps treble curves consistent across rates. Default for new outputs. |
| Classic | 0 ms | Reproduce the original response of older files and presets. |
| Natural Phase | 1.83 ms | Follow analog phase more closely using 4× oversampling. |
| Linear Phase · Low | 16 ms | Use equal delay across frequencies for broad midrange and treble adjustments. |
| Linear Phase · Medium | 26.67 ms | Start here for broader curves that extend into the bass. |
| Linear Phase · Standard | 48 ms | Keep the original Linear Phase response. |
| Linear Phase · High | 176 ms | Use a longer filter to improve resolution for narrow bass adjustments. |

Use **Oversampling** in the same menu to run Matched, Classic or Natural Phase at **1×**, **2×**, **4×** or **8×** the device rate. Higher factors use more CPU and can change the treble response. At 48 kHz the added delays are 0, 1.67, 1.83 and 1.92 ms respectively. The selected multiplier follows the output across presets and design changes. All Linear Phase modes run at 1× and retain your previous choice for when you switch back.

Linear Phase can cause ringing before sharp transients. Check the combined curve for narrow bass adjustments. In a [digital loopback test](audits/output-eq.md#comparing-waveforms) at 48 kHz, Medium delivered +5.92 dB for a +6 dB bell at 100 Hz with Q 1, but only +5.39 dB for a +12 dB bell at 80 Hz with Q 8. For a precise narrow boost or cut, try Matched.

The Low and Medium filters grow with higher sample rates to preserve bass resolution. Standard and High keep their original lengths. Dynamics and all-pass bands stay saved and resume when you leave Linear Phase. Changing delay briefly fades playback through silence. Bypass keeps the selected delay for comparisons. For zero added delay, choose Matched, Classic or Natural Phase at 1×.

Switching modes keeps your bands, preamp and trim settings. Undo works across modes. The CLI command is `tributaryctl eq-design "$OUTPUT" natural`. Other choices are `matched`, `classic`, `linear-low`, `linear-medium`, `linear` (Standard) and `linear-high`. Use `tributaryctl eq-oversampling "$OUTPUT" 2` to set 2× or replace `2` with `default` to restore each design’s original rate.

## Output and limiting

Open [**Output**](screenshots/mixer-output.png) at the bottom of the EQ panel for gain, limiting and per-channel measurements. **Preamp** sets a fixed output trim. **Auto trim** compensates for the predicted positive static EQ response. Each output can also enable a linked sample-peak limiter and set its ceiling from −24 to 0 dBFS. The power icon beside **Parametric EQ** bypasses that EQ and preserves its limiter. **Bypass all** beside the master volume bypasses both across all outputs. Hardware volume, stream routing and the raw virtual recording mix remain under their respective controls. The [DSP audit](audits/output-eq.md) specifies the filters, channel math and measured costs.

## Analyzer

Use **Ctrl+E** to expand the EQ. Ctrl-scroll zooms around the pointer and Shift-scroll pans. The zoom buttons sit to the left of **Preset**. In [**View**](screenshots/mixer-view.png), drag either frequency left or right to adjust it in whole Hz. Hold Ctrl for finer control. Click a value for exact entry or paste a low and high frequency separated by a space.

**Response range** sets the right-hand EQ scale from ±6 to ±36 dB. Directly below it, **Spectrum range** sets the bottom of the left-hand scale to −30, −60, −90 or −120 dBFS. The top stays at 0 dBFS. Select the [chain icon](screenshots/mixer-spectrum-range.png) beside the spectrum presets to give each dB the same height on both scales. For example, ±18 dB shows −36 to 0 dBFS. Pick a fixed floor to unlink them. **Reset view** or **Ctrl+0** restores the full frequency range, ±18 dB and an independent −90 dBFS floor for that output.

The graph follows playback on the selected output, even when another window has focus. Open [**Analyzer**](screenshots/mixer-analyzer.png) to show **Pre** and **Post** independently, choose Left or Right on a stereo output, or select a Hann, Blackman or rectangular window. Multichannel outputs show short channel names when available. Hover over a numbered button to see its channel name. The default 4,096-sample FFT gives more detail near 20 Hz. Choose 1,024 or 256 samples for a shorter analysis window. The display smooths the traces and interpolates between measurements at the edges of the graph. The spectrum uses dBFS on the left and the EQ curves use dB gain on the right.

The VU bars beside **Output** use the same scale and timing as Routing. Stereo outputs show both channels. Other layouts show the selected channel. Turning off both analyzer traces leaves the VU bars running. The adjacent dBFS number shows the peak from the output processor when it’s active.

The VU bars use a passive PipeWire monitor. With no output processor, the graph shares that monitor and Pre and Post show the same audio. Playback keeps its normal routing. The 48 kHz preview label refers to the EQ curve. The analyzer uses the monitor’s negotiated sample rate.

## Measuring loudness

In Mixer, open **Output → Measure loudness** under the EQ. The panel shows momentary, short-term and integrated LUFS, the highest channel true peak in dBTP, and measured duration. **Reset** clears the history. Closing the panel, switching outputs or changing the speaker layout ends the measurement. The digital sink monitor reflects PipeWire’s monitor gain policy. Hardware amplifier volume and acoustic sound pressure are outside this measurement.

The optional loudness command reads the selected sink monitor for the requested number of seconds. It reports momentary, short-term and integrated LUFS and per-channel dBTP. Native installs use libebur128 1.2.6 or later (ABI 1). The Flatpak includes the library. Channel support, reset behavior and measurements are in the [metering audit](audits/output-loudness.md).

To export a curve, match a reference spectrum or measure levels in a script, see the [CLI and SDK reference](reference.md#output-eq).
