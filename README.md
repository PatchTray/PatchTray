# PatchTray

PatchTray is a Windows x64 VST3 host for live audio. Route a microphone or interface through a chain of effects, watch levels, and change the patch while it plays. The desktop app uses [Rune by Anomaly](https://github.com/anomalyco/rune), Rust and JUCE. It runs without a browser, an account or VoiceMeeter.

![Rune editor showing a microphone connected through a compressor to a stereo output](docs/images/rune-editor.png)

## First sound

1. **Quit any earlier PatchTray from the system tray.** Closing its window may leave audio running. Extract the entire portable ZIP and launch `PatchTray.exe`, or run the per-user installer.
2. Connect headphones and turn their volume down. On a new profile **Setup** opens by itself. Otherwise open **Settings** at the top and its **Audio device** tab. Choose **Windows Audio**. Check the suggested Windows input and output or choose your own. A microphone and a headset can be on different devices.
3. Choose **Start audio** and confirm **Start at low gain**. Speak into the mic, check the meters and raise output gain gradually. A microphone near speakers can feed back. **Edit offline** lets you patch without starting a stream.
4. Select **PatchTray Voice** in the plug-in library to try the included effect, or choose a different VST3. Select a cable first to affect just that branch. Use **Ctrl+S** to save. Press **F1** or choose `guide` at the bottom of the window for the quick guide. The keyboard commands are in **Settings**, on the **Keyboard** tab.

## Choose a route

| Goal | Main route | Extra output |
| --- | --- | --- |
| Hear a USB mic | Windows Audio → headphones | Off |
| Use the processed mic in a call | Windows Audio → playback end of a virtual cable | Headphones |
| Monitor on an ASIO interface and send to a call | ASIO input and output on one driver | Windows playback end of a virtual cable |
| Use VoiceMeeter Insert | Select the Insert ASIO driver, then check the strip warnings | Use VoiceMeeter's monitor controls |

In the calling app select the **recording** end of the cable. For VB-CABLE, select **CABLE Input** in PatchTray and **CABLE Output** in the other app. Supply your own cable if you need one. PatchTray never installs a driver or changes Windows defaults. The extra output copies the processed main output and has its own level and mute. Start it manually at low volume.

## Editing and accessibility

- Open the **Routing** list at the left edge to connect ports without dragging. **F6** and **Shift+F6** switch panes. **Tab** moves through controls. **Shift+F10** opens the focused item's menu.
- Use arrows for a one-step adjustment, or drag a knob. Set interface size, stronger borders and graphics acceleration in **Settings**, on the **Preferences** tab. Keyboard shortcuts are on the **Keyboard** tab.
- Save a preset and confirm its devices once to enable optional automatic startup. Extra output stays off on launch. Choose **Exit** in the tray menu, or **Quit** at the end of the **Preferences** tab, to exit fully.

## Build and verify

From an x64 MSVC developer shell with the Windows SDK, Rust MSVC, CMake, Ninja and Git installed, run the following in the repository root.

```powershell
$env:CMAKE_GENERATOR = 'Ninja'
cargo build --release --locked
```

The result is `target\release\PatchTray.exe` unless `CARGO_TARGET_DIR` is set. Use the default feature set for distribution. The earlier React/Tauri shell remains available for compatibility checks and rollback.

- [Native setup, routing limits, migration and rollback](docs/rune.md)
- [Automated Windows and audio tests](testing/rune-checks/README.md) and [desktop accessibility checks](testing/rune-window/README.md)
- [Portable ZIP and installer](packaging/rune/README.md) and [dependency notices](packaging/rune/notices/README.md)
- [Audio engine and product specifications](docs/README.md)
