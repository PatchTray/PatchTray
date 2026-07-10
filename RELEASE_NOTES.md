# Release Notes

## Beta (v0.1.0)

### Installer

The beta ships as an unsigned MSI installer
(`PatchTray_0.1.0_x64_en-US.msi`).

#### SmartScreen warning (expected)

Because the beta installer is **not code-signed**, Windows SmartScreen will
display a "Windows protected your PC" warning when you run it. This is expected
for an unsigned beta and is not an indication of malware.

To proceed:

1. Click **More info**
2. Click **Run anyway**

Phase B of the installer roadmap will sign the bootstrapper via Azure Artifact
Signing (Authenticode + RFC 3161 timestamp), which will resolve this for
production releases. See `local_doc/installer_spec.md` §9.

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