# PatchTray Voice

A small Windows VST3 effect for a live voice. It uses the host's controls and accepts mono,
stereo and mono feeding stereo. **New instances start with local AI noise reduction on at
75%.** It runs on the CPU. The effect has no network access, separate model file or GPU runtime.

To opt out in PatchTray, start audio, select Voice, turn off **AI noise reduction** in the
inspector and choose **Apply AI change**. Applying briefly interrupts audio. Restarting audio
also applies a pending change. Save the preset to remember the choice. Old v1 presets open with
AI off and the original zero-delay signal path.

## Controls

In signal order. IDs, ranges and defaults are part of users' saved sessions and must not change.

| ID | Name | Range | Default | Normalized default | What it does |
|---:|---|---|---|---:|---|
| 1 | Low cut | Off, 20 to 220 Hz | 80 Hz | 0.3 | Removes rumble, 12 dB per octave |
| 8 | AI noise reduction | Off, On | On | 1.0 | Enable local denoising at the next activation |
| 9 | AI amount | 0 to 100% | 75% | 0.75 | Blend the denoised signal with the aligned low-cut signal |
| 2 | Gate | Off, -80 to -30 dB | -60 dB | 0.4 | Turns down sound below this level, by 18 dB at most |
| 3 | Compress | 0 to 100% | 25% | 0.25 | Turns down loud speech, up to a 4:1 ratio |
| 4 | Presence | -6 to +6 dB | 0 dB | 0.5 | Wide tone control around 4 kHz |
| 5 | Mix | 0 to 100% | 100% | 1.0 | Processed sound against the input |
| 6 | Output | -24 to +6 dB | 0 dB | 0.8 | Final level |
| 7 | Bypass | Off, On | Off | 0.0 | Return the original samples at the active delay |

Every range is linear in the unit shown. Low cut and Gate are Off at normalized 0.
Typing **20 Hz** selects the lowest active cutoff. Type **Off** to disable it.

- Start with the default blend for typing and steady fan noise. Lower AI amount for more natural
  consonants. This is not speaker isolation or echo cancellation. The linked gate follows the
  blend and can still reduce quiet gaps. Lower Gate or turn it off if soft words disappear.
- Use Output to match loudness after changing compression. The denoiser can also affect peaks.
- AI amount, Mix, bypass, tone and level changes ramp over 20 ms. Gate and compressor smooth
  their gain. The AI switch changes timing at a processing restart and cannot be automated.
- Non-finite samples become silence. Processed sound, including bypass fades, is bounded at
  ±16 (about +24 dBFS). Levels above 0 dBFS can still clip at the output. Full bypass
  preserves finite input samples bit for bit at the active delay.

## Latency and monitoring

| Host rate | Delay with AI | Time | Extra host samples beyond 30 ms |
|---|---:|---:|---|
| 44.1 kHz | 1,457 samples | 33.04 ms | 67 host samples per direction |
| 48 kHz | 1,440 samples | 30 ms | None |
| 96 kHz | 3,168 samples | 33 ms | 144 input + 68 processing + 76 output |
| Other supported rates | 0 | 0 ms | AI unavailable, preference retained |

The model runs at 48 kHz. Two internal 480-sample hops plus one hop of streaming input give
30 ms. At 96 kHz a shorter output filter leaves 68 host samples for processing within
the same 33 ms. The input filter is unchanged. The processed band is limited by the
48 kHz model. The original signal stays at the host rate. AI off removes the entire
delay and inference cost.

Voice reports its delay after `setupProcessing` through VST3 `getLatencySamples()`. The
controller requests `kLatencyChanged` on a mode change. The active timeline stays fixed until
the host deactivates and prepares the processor. Offline hosts should continue to provide
silence to flush the delayed samples and filter tail. The AI path reports `kInfiniteTail`.
Activation starts with an empty delay line. Silent input channels advance the timeline and
let queued speech drain. A disconnected audio block, a processing stop, a canvas mute or
a device restart discards queued speech and filter history. A parameter flush with zero
frames or no audio channels leaves the timeline intact.

Mix at 0%, AI amount at 0%, VST3 bypass and the PatchTray bypass button all keep the active
delay. Voice delays the raw input, the post-cut reference and downstream automation by the
same sample count. PatchTray does not compensate other parallel paths. Monitor before Voice
when low latency matters and avoid summing the delayed output with a separate dry branch.

## Processing

- The plug-in allocates and warms up its network, resamplers and ring buffers during preparation.
  Sample clocks and inference advance with input, independent of host block size. The audio
  callback runs bounded work synchronously without a worker queue, locks, logging or I/O.
- One detector processes mono and identical stereo. At the first unequal hop, the second
  detector inherits the first one's history. Stereo then uses the stronger per-band gain
  on both sides, without independent pitch enhancement, until reset.
- A preset restore takes effect at a block boundary. An older block can finish rendering
  without writing its automation into the new preset. The audio thread uses preallocated
  storage and never waits for the controller.
- Each 10 ms hop has two opportunities to do work before the input fills. At one
  quarter, AVX2 CPUs accumulate the two older inputs of each convolution. At halfway,
  all CPUs compute the part of each recurrent layer that uses the previous state.
  Silence can reuse both results. The convolution cache adds 4 KiB per instance.
  At 96 kHz those two steps run on samples 238 and 478, counting from zero.
  Analysis runs when the hop fills on sample 958. The first convolution finishes
  on sample 962, the second convolution and two recurrent layers on sample 1022,
  and the final layer and synthesis on sample 1026. The pattern repeats
  every 960 samples. A 64-sample block can contain at most two adjacent stages,
  including after a short block or an automation change. At 44.1 and 48 kHz the
  remaining work runs as soon as the hop fills.
- Pitch analysis evaluates neighboring lags together using the SSE instructions
  available on x64. Each lag accumulates its samples in the original order.
  The model, pitch ranking, gain smoothing and output timing stay the same.
- A 64-sample block at 96 kHz allows 0.667 ms, including any delay before the callback
  starts. If audio breaks up, try 128 or 256 samples. Voice never drops samples to catch
  up. A non-finite model output switches to the aligned post-cut signal for the rest of
  the run and sets a flag for the host to report.

### Callback scheduling

PatchTray asks Windows to schedule ASIO and DirectSound callback threads as Pro Audio.
JUCE already handles WASAPI. A driver with an existing multimedia registration keeps
it. To disable PatchTray's request, set `PATCHTRAY_RT_MMCSS=0` before starting the app.
This setting applies to the host's audio engine whether Voice is present or absent.
Other hosts control their own scheduling. The plug-in never sets thread priority or
affinity. A scheduling request cannot guarantee that a device always meets its deadline.

With 64-sample DirectSound buffers the host requests position notifications from the
capture and playback buffers. The device thread rechecks the cursors on a signal or a
short timer, before the callback starts. At 96 kHz the first two waits per block ask
Windows for its earliest timer wake. Later waits use one eighth of a block to avoid
rapid retries on a stalled device. The timer also covers missing notifications.
The host waits for all channels before starting a callback.

For duplex DirectSound at 64 samples with one mono or stereo output, the worker
reads both device positions again after startup. Capture still uses 16 blocks.
The host requests 64 KiB of playback storage (60 KiB extra) to accommodate the
driver's protected area, captured blocks that arrive together and a stretch of
silence. It queues at most 16 blocks past the safe write cursor. It does not fill
the new space with pending audio. If playback passes the end of queued audio,
the host counts an underrun and resumes at the safe write cursor. It can then
process the remaining readable input in order. After a pause those blocks can
take longer to reach the speakers.

To reduce repeats during a pause, roughly once per 16 writes the host clears up
to 224 unused blocks in the same buffer lock. This silence stays available for
the next write. If the full space is unavailable, the host checks again after
eight writes. If the driver rejects that larger lock the host retries without
the extra clearing. If the larger buffer cannot start, the host falls back to
the original 16-block buffer, which gives less protection against pauses.

At 96 kHz with 64 samples, duplex DirectSound can insert one block of silence
before the first graph output at startup or after a full-ring interruption.
This gives playback room for a callback that returns one block late. It applies
only to a single mono or stereo output buffer with less than one block queued
beyond the safe write cursor and room for two safe writes. The host writes
silence and the result together because the previous lap can still contain
speech. The device reports 64 extra output samples (0.67 ms) only after a
successful write. The reserve never accumulates across interruptions. Input
and plug-in latency stay the same. An underrun, buffer restore, restart or close
clears the extra latency.

If a whole 16-block capture ring elapses between completed blocks (10.67 ms at 96 kHz),
the host discards the partial transfer and clears pending output. It waits for playback
to advance and takes the newest complete, safe input block. An unchanged cursor,
including an exact wrap, must move before it can prove new data is available. With an
output open, the host counts the interruption as a device xrun. Audio lost during the
pause cannot be reconstructed. A sufficiently long pause can still replay old
audio on a looping device. Voice's reported latency is unchanged. Other block sizes,
ASIO and WASAPI keep their existing timing.

## Build

Needs MSVC x64, CMake, Ninja and a JUCE 8.0.14 checkout. Only the MIT-licensed VST3 SDK inside that
checkout is used.

```powershell
cmake -S src-voice -B <build> -G Ninja -DPATCHTRAY_JUCE_DIR=<juce> -DPATCHTRAY_VOICE_TESTS=ON
cmake --build <build>
ctest --test-dir <build> --output-on-failure
cmake --install <build> --prefix <prefix>    # <prefix>/effects/PatchTray Voice.vst3
```

CMake verifies two SHA-256 pinned upstream archives and embeds only the Little weights.
The first configure downloads them from Xiph and its GitHub repository into the build tree.
For an offline configure, put [rnnoise.tar.gz](https://codeload.github.com/xiph/rnnoise/tar.gz/70f1d256acd4b34a572f999a05c87bf00b67730d)
and [rnweights.tar.gz](https://media.xiph.org/rnnoise/models/rnnoise_data-0a8755f8e2d834eff6a54714ecc7d75f9932e845df35f8b59bc52a7cfe6e8b37.tar.gz)
in one folder with these exact names. Pass `-DPATCHTRAY_RNNOISE_CACHE=<folder>` or set
`PATCHTRAY_RNNOISE_CACHE` for Cargo. A missing or altered file in that folder stops the build.
Use `-DPATCHTRAY_VOICE_AI=OFF` or set the Cargo environment variable `PATCHTRAY_VOICE_AI=OFF`
to build the model-free v1 effect without either archive.

A parent project can set `PATCHTRAY_JUCE_DIR` and call `add_subdirectory(src-voice)`. The target is
`PatchTrayVoice`. Tests are off by default.

## Changing it

- Add a parameter with a new ID at the end, and raise the state version in `src/VoicePlugin.cpp`.
  The little-endian state starts with `PTV1` and a 32-bit version. Version 1 has seven doubles
  (64 bytes total). Version 2 appends the AI switch and amount (80 bytes). The class ID and
  original seven controls stay fixed. Captures of a loaded v1 preset keep the v1 format while
  AI is off and the amount is at its default. This keeps the host's unsaved checks stable.
  New instances and v2 presets always write v2 in the AI build. A v1-only build cannot read v2.
- `src/VoiceDsp.cpp` knows nothing about VST3. `src/VoiceParameters.h` is the only list of controls.
- Run the standalone tests in both modes. They use memory buffers, the actual VST3 file and
  allocation counters. A mono test compares the staged output with the original
  RNNoise processor on the same samples. Separate tests compare pitch choices
  with Xiph's original search and compare early and full
  stereo convolutions bit for bit through silence, channel changes and reset. The 96 kHz
  tests cover all 64 block offsets and restart on either side of every stage. The
  host's session fixture covers switching, saving, loading and latency.

## Distribution

The library and Little arrays use BSD-3-Clause under [Xiph's weight clarification](https://github.com/xiph/rnnoise/issues/284#issuecomment-7873150126).
The [native notices generator](../packaging/rune/notices/README.md) checks the compiled input
list against [the inventory](cmake/RNNoise.sha256) and includes the license and per-file notices.
The default package includes the model. Generate notices from the same native build
and keep the program with its matching plug-in. See [packaging](../packaging/rune/README.md)
for the model-free option. The upstream [training data discussion](https://github.com/xiph/rnnoise/issues/287)
does not identify every input used for this checkpoint.
