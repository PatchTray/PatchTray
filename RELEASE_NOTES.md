# Release Notes

## After v0.5.7

PatchTray is free and open source, under the [GNU AGPL v3](LICENSE). The source
code is at <https://github.com/PatchTray/PatchTray>.

- **No limits on effects, presets, inputs and outputs.** What remains is a
  technical limit of the audio engine: 128 nodes and 512 connections in one
  patch.
- **No license key.** If you have one, there is nothing to do in the app. For
  questions about a purchase, use
  [PatchTray support](https://patchtray.io/support).

Version 0.5.7 and older keep their limits: up to 4 VST3 nodes, 1 saved preset,
and one input and one output. A license key still lifts them there.

## Beta (v0.1.0)

### Installer

The first beta shipped as an MSI installer (`PatchTray_0.1.0_x64_en-US.msi`)
without a digital signature. Every installer since v0.5.3 is signed. If Windows
says that the publisher of a newer one is unknown, don't run it.

#### What the installer does

- Closes any running `patchtray.exe` before extracting (ASIO device lock +
  VST3 resources must be released first) — via the `close-app.wxs` WiX fragment
- Installs to `%LOCALAPPDATA%\PatchTray` (current user, no admin elevation)
- Creates a Start Menu shortcut and an optional desktop shortcut
- Registers an Add/Remove Programs entry for clean uninstall
- Bundles the WebView2 runtime bootstrapper if not already installed

#### Uninstall

Use **Add/Remove Programs** (or **Apps & features** in Settings) to uninstall.
The uninstaller optionally deletes app data (`%APPDATA%\io.patchtray.desktop`
and `%LOCALAPPDATA%\io.patchtray.desktop`).