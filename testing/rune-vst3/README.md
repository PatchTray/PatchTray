# VST3 loading test

Checks that PatchTray scans, loads, prepares and unloads a real VST3 library. The library is a
small stereo gain plug-in built here for that purpose. It has no editor and is never installed.

## Run it

Needs PowerShell 7, MSVC x64, CMake, Ninja and a JUCE 8.0.14 checkout in `PATCHTRAY_JUCE_DIR`.
Nothing is downloaded, and nothing is written to the repository.

```powershell
# Build the fixture, then test PatchTray's native probe, samples and state
./testing/rune-vst3/run.ps1 -DevEnv <env script> -BuildDir <build folder>

# Test a built application as well, without rebuilding the fixture
./testing/rune-vst3/run.ps1 -BuildDir <build folder> -SkipBuild -PatchTrayExe <PatchTray.exe>
```

`-DevEnv` is only needed when `cl`, `cmake` and `ninja` are not already on `PATH`. The script exits
0 if every check that ran passed. Without `-PatchTrayExe` it prints `NOT RUN` for that part.

Build PatchTray with `--features plugin-probe-diagnostic` to test `--probe-plugin`, which includes
the parent process that contains and times the probe. For a build without that feature the script
starts the probe child directly, so the parent is not tested.

## What it checks

- **Native probe.** `src-cpp/src/PluginProbe.cpp` accepts the plug-in as a single file and as a
  bundle, and rejects a DLL that has no plug-in factory.
- **Samples and state.** Through JUCE's VST3 host, gains of 1, 1.5 and 0.25 match sample for sample.
  State saved from one instance gives a new instance the same parameter, samples and state.
- **PatchTray.exe.** The same probes, run by the application. The plug-in's own trace must show that
  it was loaded, prepared with the requested sample rate and block size, and unloaded in that
  process.

## Isolation

Each process gets its own `APPDATA`, `LOCALAPPDATA`, `USERPROFILE` and temp folder inside the build
folder. The script fails if the probe writes a profile file there.

An application build that does not recognize an argument ignores it and opens normally. The script
therefore looks for the probe entry points in the file before starting it, and refuses anything under
Program Files.

## Not covered

- Audio devices and preset files on disk. The engine's graph, its callback and saved plug-in state
  have their own opt-in test: see [engine-roundtrip.md](engine-roundtrip.md).
- The plug-in picker, editor windows, licensing and the quarantine file.
- A plug-in that crashes or hangs, and 64-bit samples, MIDI, or layouts other than stereo.
