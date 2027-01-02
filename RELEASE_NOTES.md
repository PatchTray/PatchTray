# Release Notes

## Next version

PatchTray is a new app, and it is free and open source under the GNU AGPL v3. The
source code is at <https://github.com/PatchTray/PatchTray>.

- **No limits on effects, presets, inputs and outputs, and no license key.** What
  remains is a technical limit of the audio engine: 128 nodes and 512 connections
  in one patch.
- **Two devices at once.** The input and the output can be different Windows
  devices, such as a USB microphone and your headphones. An extra output sends a
  copy of the finished sound somewhere else.
- **PatchTray Voice is included.** This effect reduces noise and evens out your
  level, on your own computer.
- **Send your sound to other apps.** PatchTray shows the steps for calls, Discord
  and OBS. You install the virtual cable yourself.
- **Your work survives a shutdown.** If Windows closes before you save, your
  changes are back the next time you start PatchTray.

### Coming from 0.5.7

- This version opens the same presets and takes over your settings.
- It is installed beside the old one. Quit the old one from the tray before you
  start it, and copy the presets folder somewhere safe first. It is in
  `%APPDATA%\io.patchtray.desktop`.
- If Windows still opens the old one when you sign in, choose **Start this copy
  instead** in **Settings**, on the **Preferences** tab.
- When everything works, you can remove the old one under **Installed apps** in
  the settings of Windows. Your presets stay.

If you have a license key, there is nothing to do in the app. For questions about
a purchase, use [PatchTray support](https://patchtray.io/support).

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