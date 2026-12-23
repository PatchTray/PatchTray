# PatchTray for Windows in Rune

This preview runs on 64-bit Windows 10 and 11. The app is a Rune desktop executable linked to the existing JUCE engine. There is no WebView or JavaScript runtime in the native package. The names and levels in the [editor screenshot](images/rune-editor.png) come from a repeatable test scene. The package includes one optional VST3 effect.

## Getting started

1. Save any work in the earlier version and **quit it from the notification area**. Only one version should use the presets and audio devices at a time.
2. For the portable ZIP, extract the entire archive to a writable folder and start `PatchTray.exe`. For setup, use the per-user installer. Both use the same Windows profile. Moving the portable copy also moves its executable, so check **Start PatchTray with Windows** after a move.
3. Turn down your headphones. Choose **Windows Audio** in Devices. A new profile can suggest the current Windows defaults when both endpoints match the catalog. Review them before starting. Selecting a device can probe its capabilities. **Edit offline** skips streaming.
4. Choose **Start audio** and then **Start at low gain**. The starter patch sends one input to the available output channels. Use the controls at the bottom right to bring the sound up. Headphones reduce the risk of a microphone feeding back through speakers.
5. Choose an effect from **Plug-ins**. Select an existing node to place an effect after it or select a cable to modify only that branch. You can also drag an effect onto the board or a cable arrow. **Ctrl+S** saves the patch and plug-in state. Use a separate backup for the existing preset before overwriting it.
6. **Stop audio** ends the stream. The close button can hide the app and leave audio running. To exit, use **Quit** under Preferences or in the tray menu.

You can start without an account. Free includes one saved preset, one input node, one output node and up to four VST3 effects. PatchTray Voice uses one effect slot. Extra output mirrors the processed signal without adding a node. If you use an existing Pro license, open **License** to check its status.

### Try PatchTray Voice

Select **PatchTray Voice** at the top of the plug-in library. It has no separate installer or editor. Start audio to adjust its controls on the card. Start with **Low cut** for rumble. If quiet syllables disappear, turn **Gate** down. Use **Compress** to reduce peaks, **Presence** to change clarity, **Mix** to blend the result with your input and **Output** to match the original level. Bypass the effect to compare.

The starter patch passes audio through unchanged until you add an effect. Voice counts as one plug-in and goes through the same isolated checks as other VST3s. Keep `PatchTray Voice.vst3` and `PatchTray.exe` from the same build together. Presets saved with the included effect follow it when you move or update the package. Your other plug-ins stay at their original paths.

![PatchTray Voice between Mic 1 and Main Output. Its six knobs appear on the card, with larger sliders in the inspector.](images/rune-voice.png)

This test session uses simulated devices. The plug-in card shows its six controls. Select the card for larger sliders in the inspector.

## Device support

| Main route | Input and output | Optional extra output |
| --- | --- | --- |
| Windows Audio (shared) | Independently selected Windows endpoints, including endpoints with different device clocks | A distinct Windows shared playback endpoint |
| ASIO | One installed duplex driver, with its own channel layout and clock | A separate Windows shared playback endpoint, subject to driver compatibility |
| VoiceMeeter Insert | Existing ASIO Insert workflow with strip diagnostics when available | Use the mixer's own monitoring |
| Windows low latency, exclusive or DirectSound | A compatible paired input and output from the same device | Unavailable |

The extra output mirrors one routed mono or stereo output **after** plug-ins and master gain. It has an independent level from −60 to 0 dB, mute and optional extra buffering. Dual mono copies both channels from the selected mono source. The choice of device is remembered. Every new copy needs an explicit start at −24 dB or quieter. Changes that invalidate the source, a stopped main stream or a driver reset can end the copy. Check the status and restart it deliberately.

For a call or stream, install a virtual cable separately. Select its **playback** end as the main output and put headphones on **Extra output**. With VB-CABLE, that means CABLE Input in PatchTray and CABLE Output as the microphone in the calling app. Turn off duplicate monitoring in the receiving app. On an ASIO interface you can reverse the roles, keeping ASIO as the main route and sending the copy to the cable. The main ASIO outputs are still live. Avoid opening the same interface again through Windows. Some drivers cannot share it.

The app supplies no virtual driver, leaves Windows defaults alone and does not change other apps' settings. Cross-backend selection for every input and output, a dedicated mixer and a virtual microphone driver are outside this preview. The [independent routing design](independent-device-routing-spec.md) describes a broader scope.

### Recovery and latency

- Devices are matched by endpoint ID or ASIO driver identity. If a channel layout changes, inspect the proposed channel mapping before continuing. A familiar device name alone cannot restore a previous Windows route.
- The app remembers levels for up to eight confirmed device and channel layouts. An unfamiliar hardware route starts quietly. VoiceMeeter Insert retains the mixer's own gain staging.
- **Reconnect these devices automatically** applies to the main route. Stop cancels recovery. If a headset is unavailable, reconnect it and rescan or switch to another route. The copy has its own status and must be started again.
- A buffer that is too small can cause dropouts. Try a larger one, **Extra buffering** where available, or wired headphones. Device and DSP timing counters help distinguish scheduling issues from an overloaded chain. Displayed latency is an estimate. Bluetooth transport and audio software downstream can add delay.
- **Extra output** can fail if its device is unavailable, a requested channel is inactive or a block is too large. The copy has a separate output clock. Unplugging it should leave the primary route intact.
- If a Windows device or ASIO driver reconnects at a different sample rate or buffer size, patch edits keep the current devices and the running format. Open **Devices** to apply another device or to request the saved format again. Changing the channels that a patch uses can reopen the stream and briefly interrupt the sound.

### Protect a patch

If another program changes the open preset on disk, PatchTray asks before replacing it. **Cancel** keeps both the file and the unsaved patch in the editor. Copy the file somewhere safe before choosing **Replace** if you need both versions.

Before switching to another preset, PatchTray closes open plug-in windows. If one does not close, your patch stays open. Close the window and try again, or stop audio first. If you edit the patch while the next preset is loading, PatchTray can ask about unsaved changes again. Your earlier choice to discard does not cover the new edits.

If PatchTray cannot read the current plug-in settings, **Save last known settings** can still preserve the layout, cables and MIDI assignments. This can happen when a driver stalls while stopping or an effect stops responding. Recent changes in the plug-in window may be missing. The patch stays open and marked unsaved so you can retry. Wait for Stop to finish before starting another route.

Removing a muted effect leaves its path disconnected, so the unprocessed sound does not reach the output through it. **Undo** brings the effect back, still muted. You can also connect a new cable. Removing a single effect that is not muted joins the cables on either side where their channels match.

## Keyboard and accessibility

Use **F6** and **Shift+F6** between panes, **Tab** between controls, and **Enter** or **Space** to activate a control. **Shift+F10** opens an item's menu. In **Routing**, start a cable on a source and choose a destination. **Escape** cancels an unfinished cable. Changing a patch while audio is live requires the explicit stop action to interrupt a load.

Use arrows to adjust the focused control. On gain readouts **Page Up** and **Page Down** change 3 dB, and **Home** takes the level down to −60 dB. The master output can go above unity, so raise it gradually. The interface scale, contrast, keyboard commands and graphics acceleration are in Preferences. The graphics option takes effect after quitting and reopening. The host exposes controls through Windows UI Automation. Vendor VST3 editor accessibility depends on the vendor. The inspector and parameter pages are alternatives.

## Existing installations and rollback

Both distributions use the current user's PatchTray data. The ZIP keeps its configuration in the Windows profile even when you move the application folder.

| Location | Contents |
| --- | --- |
| `%APPDATA%\io.patchtray.desktop\settings.rune.json` | Devices, interface preferences, key bindings, folders and active preset of this version |
| `%APPDATA%\io.patchtray.desktop\settings.json` | The same for 0.5.x and the first Rune previews. This version reads it once and never writes it |
| `%APPDATA%\io.patchtray.desktop\settings.pre-rune.json` | Copy of the 0.5.x settings, made when this version took them over |
| `%APPDATA%\io.patchtray.desktop\presets\` | Preset JSON, plug-in state and per-preset MIDI assignments |
| `%LOCALAPPDATA%\io.patchtray.desktop\` | Local license, quarantine, crash files, window placement and session marker |

Before upgrading, make a private copy of the roaming folder. Never share the license file. Older presets are read in memory. Explicitly saving writes the current preset format. The settings backup does **not** back up the presets.

The first launch imports the settings of 0.5.x or of an earlier Rune preview into `settings.rune.json`. After that the two files are independent. Changes in one version do not appear in the other, and an older version cannot drop preferences it does not know. A settings file that is unreadable or from a future version blocks saving to prevent data loss. If `settings.rune.json` is damaged, PatchTray keeps a copy and starts with defaults. It does not return to the older settings by itself. To import `settings.json` again, quit PatchTray and rename `settings.rune.json`.

The first launch after migrating older settings requires manual audio start. **Start PatchTray with Windows** and **Start audio with my saved preset** are separate preferences. Start and save a connected patch before enabling automatic audio. A previous interruption or a missing or changed route pauses automatic start. A missing plug-in can be reviewed in the blocked list. Open the patch offline to repair it.

Windows has one startup entry for PatchTray, whichever version it opens. If it opens another copy, such as 0.5.x, this version leaves it alone and says so after importing the settings. To switch, choose **start this copy instead** under **Windows** in Preferences. The offer stays there for as long as the entry opens another copy. An entry that is turned off in Windows stays off until you turn on **Start PatchTray with Windows**. If you keep both versions, turning startup on in the older one points the entry back to it.

To roll back, quit the Rune app from the tray and start the previous executable. Its `settings.json` is as that version last left it. Check its startup setting and device selection. If you saved presets in the Rune app, first restore the `presets` folder from your copy. If you used a Rune preview that still wrote `settings.json`, copy `settings.pre-rune.json` over it while both apps are closed to get the original settings back. Uninstalling the preview retains the profile, including `settings.rune.json` for a later return. Do not run both editions together.

## Building and testing

Use a short checkout path on Windows x64, Git, Visual Studio 2022 C++ tools with a Windows SDK, the Rust MSVC toolchain, CMake and Ninja. CI pins Rust in [rune-windows.yml](../.github/workflows/rune-windows.yml). The root Cargo package pins Rune by Git revision. CMake fetches JUCE 8.0.14, or uses a matching local checkout from `PATCHTRAY_JUCE_DIR`.

```powershell
# From an x64 MSVC developer shell at the repository root
$env:CMAKE_GENERATOR = 'Ninja'
cargo build --locked --release
./testing/rune-checks/verify.ps1
```

Use PowerShell 7.4 or later for [the full test harness](../testing/rune-checks/README.md). For isolated UI inspection, rebuild the debug binary with the inspection feature after the session check. Set the path below to your Cargo target directory if you override it.

```powershell
cargo build --locked --features inspection
$exe = '.\target\debug\PatchTray.exe'
./testing/rune-window/run.ps1 -PatchTrayExe $exe -RequireUia -StartHidden
./testing/rune-window/run.ps1 -PatchTrayExe $exe -RequireUia -CpuOnly
& $exe --scene editor --size 1280x768 --scale 1 --snap editor.png --tree editor.json
```

The test-only scene and desktop paths never start the production host. The [private desktop test](../testing/rune-window/README.md) verifies live accessibility values and the window lifecycle. The separate `--check-engine` mode reads the machine's device catalog without starting a stream. The [VST3 harness](../testing/rune-vst3/README.md) builds a local test plug-in and exercises accepted and rejected files. No test requires a paid account.

For UI timings, run `cargo run --release --locked --features inspection -- --benchmark-ui`. The result covers headless meter updates, layout and display-list work. Each case discards 20 warm-up frames and measures 240 frames. It excludes GPU presentation, physical audio latency and vendor plug-in cost. **Rebuild with default features after benchmarking** before packaging.

### Native components

- [The Rust shell](../src-rune/main.rs) starts Rune. [Application state](../src-rune/app.rs) owns editing, preferences, async work and guarded session changes. [The window shell](../src-rune/shell.rs) owns the tray, startup and single-instance behavior.
- [Shared controls](../src-core/controls.rs) and [the event pump](../src-core/event_pump.rs) serve both editions. The native app reuses the settings, licensing, graph policy, MIDI, plug-in preflight and bridge modules in `src-tauri/src`. Its executable has no Tauri dependency.
- [PatchTray Voice](../src-voice) is a mono and stereo VST3 built against the SDK in the pinned JUCE checkout. It is bundled locally and never installed into a shared plug-in folder.
- [JUCE](../src-cpp) owns the callbacks, VST3 instances and published graphs. Shared endpoints on separate clocks use a bounded buffer and a drift-correcting resampler. The main render callback drives the graph. A separate post-gain tap feeds the optional copy. The Windows capture wait change is applied to a private JUCE build copy.
- Plug-ins are probed separately before first use. Plug-ins processing live audio run in the app process. A later bug in a plug-in can still crash the host.
- [The updater](../packaging/rune/updates/README.md) checks manually by default. Quiet checks are optional. Downloading and saving require user actions. The updater never runs setup. Diagnostics are local and omit paths, device names and license details.

### Before wider distribution

Use the [packaging guide](../packaging/rune/README.md) and [notice generator](../packaging/rune/notices/README.md). Include the correct x64 Visual C++ runtime and review the recorded JUCE and ASIO licensing choices. Local preview packages are unsigned. Signing, publishing and a live update rollout are separate release operations.

Complete a physical listening and unplug test with real microphones, headphones and a virtual cable. Test ASIO driver panel changes, monitor loss and recovery, a vendor editor, a MIDI controller, Narrator and a fresh install and uninstall on a disposable PC. Verify account activation against the intended environment before release. Automated tests simulate hardware and do not establish these results.
