# Checks for the app and the engine

`verify.ps1` builds and tests PatchTray. The [Checks](../../.github/workflows/checks.yml) workflow runs
the same script.

## Run it

Use Windows x64, PowerShell 7.4 or later for the JSON Schema checks, Git, Rust, CMake, Ninja and the MSVC x64 tools.

```powershell
# Everything, with an installed Visual Studio
./testing/rune-checks/verify.ps1

# With your own script that puts the tools on PATH
./testing/rune-checks/verify.ps1 -DevEnv <env script>

# Some of the checks
./testing/rune-checks/verify.ps1 -Check Rust, Native

# Check the tools and versions and print the commands, without building
./testing/rune-checks/verify.ps1 -DryRun
```

| Check | What it does |
| --- | --- |
| `Rust` | Runs `cargo test --locked --features inspection`. |
| `Session` | Drives the Rune device picker and graph with a simulated signal. Checks a real VST3, bypass, gain, save, reload and restart, then separate cable and monitor signals and the saved JSON documents. Six more tests check that removing a muted effect stays silent, that a new patch is silent until it is connected, that a mute is heard after an edit that failed, that Discard keeps an edit made after it, that stopping during a preset change never saves old plug-in settings without a warning, and that a Windows shutdown keeps settings that only the plug-ins had. |
| `Release` | Runs `cargo build --release --locked`, then loads the [test VST3](../rune-vst3/README.md) through the plug-in probe in that `PatchTray.exe`. Uses `-RequireVoice`, so it also fails unless the `PatchTray Voice.vst3` next to the program matches the SHA-256 recorded in it and passes the probe at 44.1, 48 and 96 kHz. |
| `Native` | Builds and runs the CTest tests: the audio engine, its waiting for DirectSound, the signal processing and the noise reduction of [PatchTray Voice](../../src-voice/README.md), and the Voice plug-in, both compiled into its test and as the built `.vst3`. Fails if the engine tests did not load the test VST3, because CTest reports skipped cases as passed. |

The script stops at the first failure and exits with a code other than 0.

## Where things go

- **Cargo build:** the usual target folder, including one set with `CARGO_TARGET_DIR`.
- **Everything else:** `rune-checks` in that target folder, or `-WorkDir`. Later runs reuse it.
- **JUCE:** `PATCHTRAY_JUCE_DIR` if it is set. Otherwise the tag pinned in `src-cpp/CMakeLists.txt`
  is cloned into the work folder. Any other JUCE version is refused.

The Rust and engine tests get their own `APPDATA` and `LOCALAPPDATA`, and so does the probe. The app
never opens normally.

### In-memory audio session

The `session-fixture` feature builds a test-only engine with WASAPI, ASIO, DirectSound and MIDI devices disabled. It registers a simulated microphone, speakers and a playback endpoint on a separate clock. The fixture uses the production catalog, probe, graph, meter, device bridge and plug-in code. A 750 Hz tone at 0.25 peak is processed through an isolated preflight then a live instance of the [gain plug-in](../rune-vst3/README.md). `native_signal_roundtrip` checks left and right peaks at the cable and monitor while muting and adjusting the copy.

`Session` runs seven tests from [session.rs](../../src-rune/scenes/tests/session.rs), each in its own process with its own app profile, `session-trace-<test>.log` and `session-documents/sinks-<test>.json`:

- `native_signal_roundtrip`: everything described below, and all the other files in `session-documents`.
- `review_mute_then_remove`: removes a muted effect, then undoes that. Every sample at the speakers must stay silent. Removing the effect once it is unmuted must reconnect the cables around it.
- `a_blank_patch_is_silent_until_it_is_connected`: chooses **New patch**, then **Clear patch**, while an effect is playing. No sample may reach the speakers before a cable is made by hand.
- `a_mute_is_heard_after_a_refused_edit`: adds a plug-in whose file does not exist, so that the edit fails and the route from before it plays on. Mute must still silence its effect, also if it was pressed while the edit was being applied.
- `review_disk_discard_race`: turns a plug-in control after Discard, while the preset is being read. PatchTray must ask again, and Cancel must keep the new setting. Discarding it as well must restore the unchanged file.
- `cancelled_swap_never_saves_old_settings`: stops audio while a preset replaces a patch that has an unsaved plug-in edit. If the engine has not been told of the preset, Save must write the edit, and the file must play it after a restart. If the engine has loaded the preset, Save may ask instead. The file must not change then.
- `windows_closing_keeps_what_only_the_plugins_have`: turns a plug-in control and ends the Windows session before the setting has been read. The copy that PatchTray leaves must have the setting, and the audio must go on if the shutdown is cancelled.

The test host runs as a Rust test binary. Its probe child runs as the corresponding `debug/PatchTray.exe`. Both must load the plug-in. That debug build deliberately refuses normal startup. Rebuild with `cargo build --locked --features inspection` before using the desktop tests. The release executable is unaffected.

The session also inserts the included PatchTray Voice through the library, checks the six original card controls, measures a −6 dB trim and bypass, and verifies that the stored gain survives a reloaded preset. In the default build it checks AI on at 75%, applies both timing changes through the inspector, verifies 1,440 and zero samples at 48 kHz and reopens a saved opt-out. The model-free build checks that the AI switch is absent. It then changes the effect's path in the saved preset to a folder that does not exist, as if the app had moved. Voice must load from its current folder with the same settings, loading must not change the file, and the next save must record the current path.

The session changes a plug-in setting without notifying the editor, both after Stop and during channel review. It checks that the user gets a save offer and that the saved file contains the change. It also replaces the preset file from outside the editor and checks Cancel and Replace. Then it opens a second preset with the reviewed channels, saves it and checks that the first one is unchanged.

The script checks the generated `session-documents/settings.json`, `preset.json`, `voice.json` and schema examples against the checked-in JSON schemas. `settings.json` is a copy of the settings file that Rune wrote, whatever its name in the profile. The sink traces contain only measurements from simulated audio.

`session-documents/voice.png` shows the editor with the Voice controls at their defaults while the simulated signal plays, so its meters do not show real audio. Rune draws it on the CPU, without a window. The test fails if a control on the card is missing. The AI build also writes `voice-ai.png` and `voice-ai-pending.png` for visual review of the active and pending inspector states.

## Packaging checks

`verify.ps1` does not run these. None of them installs or starts PatchTray, or uses the network.

```powershell
# Test package.ps1 with stand-in programs. Needs no build and no NSIS
./packaging/rune/test-package.ps1

# Test the script that makes the files of a release. Needs Node.js 22
node --test packaging/rune/release.test.mjs

# Optional: compare the files in a finished zip and installer. Needs 7z.exe
./testing/rune-package/verify.ps1
```

See [packaging/rune](../../packaging/rune/README.md) and
[testing/rune-package](../rune-package/README.md).

## In GitHub Actions

The workflow runs on pull requests and pushes to `main` that change the files listed in it, or by
hand. It has read-only access, uses no secrets and uploads nothing. Runs on `main` save the compiled
Rust libraries in a cache, and pull requests read it. Do not make it a required check as it is: GitHub
leaves a required check pending when the path filter skips the workflow.

The job for `Release` and `Native` first tests the packaging and release scripts. Real packages come
from the [Release](../../.github/workflows/release.yml) workflow. It runs the `Release` check, makes
the packages, compares them, and installs and uninstalls PatchTray once.

When you change the Rust version, change it in both workflows. When you change the JUCE version, change
it in `src-cpp/CMakeLists.txt` and `testing/rune-vst3/CMakeLists.txt`.

## Not covered

- Real audio devices, vendor plug-ins and the app's windows. Run [the separate native window test](../rune-window/README.md) to check the desktop and Windows UI Automation on an isolated desktop.
- The `plugin-probe-diagnostic` feature. `Release` tests the probe child in the shipping build, not
  the parent process that times and contains it.
- Installing, updating and uninstalling. The Release workflow installs and uninstalls once. For the rest,
  follow the [Windows Sandbox steps](../../packaging/rune/README.md#test).
