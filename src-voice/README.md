# PatchTray Voice

A small VST3 effect for a live voice, so PatchTray is useful without any other plug-ins. It cleans
up rumble and room noise, evens out level and never adds latency. It uses the host's own controls and
works on mono, stereo, or a mono voice feeding a stereo output.

## Controls

In signal order. IDs, ranges and defaults are part of users' saved sessions and must not change.

| ID | Name | Range | Default | Normalized default | What it does |
|---:|---|---|---|---:|---|
| 1 | Low cut | Off, 20 to 220 Hz | 80 Hz | 0.3 | Removes rumble, 12 dB per octave |
| 2 | Gate | Off, -80 to -30 dB | -60 dB | 0.4 | Turns down sound below this level, by 18 dB at most |
| 3 | Compress | 0 to 100% | 25% | 0.25 | Turns down loud speech, up to a 4:1 ratio |
| 4 | Presence | -6 to +6 dB | 0 dB | 0.5 | Wide tone control around 4 kHz |
| 5 | Mix | 0 to 100% | 100% | 1.0 | Processed sound against the input |
| 6 | Output | -24 to +6 dB | 0 dB | 0.8 | Final level |
| 7 | Bypass | Off, On | Off | 0.0 | On returns the input unaltered |

Every range is linear in the unit shown. Low cut and Gate are Off at normalized 0.

- Nothing raises the level except Presence and Output. Turning up Compress makes loud speech quieter;
  use Output to make up for it.
- Changes, including bypass, fade over 20 ms so they do not click.
- Samples that are not finite numbers become silence. Processed sound is limited to +24 dBFS as a
  guard against broken input. It is not a limiter: levels above 0 dBFS can still clip at the output.

## Build

Needs MSVC x64, CMake, Ninja and a JUCE 8.0.14 checkout. Only the MIT-licensed VST3 SDK inside that
checkout is used.

```powershell
cmake -S src-voice -B <build> -G Ninja -DPATCHTRAY_JUCE_DIR=<juce> -DPATCHTRAY_VOICE_TESTS=ON
cmake --build <build>
ctest --test-dir <build> --output-on-failure
cmake --install <build> --prefix <prefix>    # <prefix>/effects/PatchTray Voice.vst3
```

A parent project can set `PATCHTRAY_JUCE_DIR` and call `add_subdirectory(src-voice)`. The target is
`PatchTrayVoice`. Tests are off by default.

## Changing it

- Add a parameter with a new ID at the end, and raise the state version in `src/VoicePlugin.cpp`.
  Version 1 is `PTV1`, the version, then seven doubles. Newer versions are refused, not guessed at.
- `src/VoiceDsp.cpp` knows nothing about VST3. `src/VoiceParameters.h` is the only list of controls.
