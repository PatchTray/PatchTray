# Packaging

`package.ps1` turns a build of PatchTray into a portable zip and a per-user installer for Windows x64. `release.mjs` makes the files of a GitHub release out of the two. Neither of them installs or publishes anything.

To publish a version, follow [Release setup](../../.github/RELEASE_SETUP.md). The [Release](../../.github/workflows/release.yml) workflow runs everything that is described here.

## Voice builds

The default package includes RNNoise Little. New Voice instances start with local AI on.
Turning off AI in a preset keeps the weights in the plug-in. The packager checks that
the staged plug-in matches the executable, including when using `-SkipBuild`.

For a build without the model, set `$env:PATCHTRAY_VOICE_AI = 'OFF'` in the
build shell before building both files. Regenerate notices for that exact build. Remove that
variable for the default AI build. See [Voice build inputs and compatibility](../../src-voice/README.md).
A clean AI build may fetch two pinned archives during CMake configuration. An explicit
`PATCHTRAY_RNNOISE_CACHE` supplies both offline.

## Make the packages

Run the following commands from the repository root, in Windows PowerShell 5.1 or PowerShell 7. The Cargo build writes `PatchTray.exe` and `PatchTray Voice.vst3` together in the release folder. Keep the pair together when using `-SkipBuild`. The app records the effect's SHA-256 at build time and hides an effect that differs, so `package.ps1` refuses a mismatched pair.

```powershell
# Build, then make both packages
.\packaging\rune\package.ps1 -RuntimeDir <CRT folder> -Notices <notices file> -Makensis <makensis.exe>

# Package an existing build
.\packaging\rune\package.ps1 -SkipBuild -TargetDir <cargo target> -RuntimeDir <CRT folder> -Notices <notices file> -Makensis <makensis.exe>

# Only the zip; NSIS is not needed
.\packaging\rune\package.ps1 -SkipBuild -PortableOnly -RuntimeDir <CRT folder> -Notices <notices file>
```

If Windows blocks scripts, run it as `powershell -NoProfile -ExecutionPolicy Bypass -File packaging\rune\package.ps1 ...`.

| Parameter | Meaning | Default |
| --- | --- | --- |
| `-SkipBuild` | Use the executable already in the target folder | Runs `cargo build --release --locked` |
| `-TargetDir` | Cargo target folder, the one that contains `release\PatchTray.exe` | `CARGO_TARGET_DIR`, then `target` |
| `-RuntimeDir` | Folder with the x64 Visual C++ runtime DLLs | None; a warning says what the program needs |
| `-Notices` | The third-party notices of this build, a `.txt` file from [`generate-notices.ps1`](notices/README.md) | None, with a warning |
| `-Makensis` | `makensis.exe` from NSIS 3 | `PATH`, then Program Files |
| `-OutputDir` | Where the packages go | `dist\rune` |
| `-PortableOnly` | Skip the installer | Off |
| `-Sign` | A script that signs the file it gets as its only argument, such as [`sign.ps1`](sign.ps1) | Nothing is signed |

The output folder gets `PatchTray-<version>-windows-x64-portable.zip`, `PatchTray-<version>-windows-x64-setup.exe` and `SHA256SUMS.txt`. The checksums cover only the files made by that run. The script returns the files it wrote and throws on any failure; the previous packages are replaced only after every step has succeeded.

### What goes in

Both packages include `PatchTray.exe`, `PatchTray Voice.vst3`, the runtime DLLs, [START_HERE.txt](START_HERE.txt), `THIRD_PARTY_NOTICES.txt` from `-Notices`, and PatchTray's own `LICENSE`.

The script refuses an executable that is not x64, is a console program (a debug or `inspection` build), uses the debug runtime, or has a different version than `Cargo.toml`. It also refuses a runtime folder that lacks a DLL the program or the effect needs.

`PatchTray Voice.vst3` must be an x64 DLL that does not use the debug runtime, and `PatchTray.exe` must contain its SHA-256. The script checks the copies it is about to package, so a build that finishes in the meantime cannot slip in a different effect. If it reports a mismatch, build again without `-SkipBuild`. Neither file is ever started or loaded.

Use the newest Visual C++ runtime available. Plug-ins load into PatchTray's process and share these DLLs, so an old copy can break a plug-in built with newer tools.

### Signing

With `-Sign`, the script signs `PatchTray Voice.vst3`, `PatchTray.exe`, the uninstaller and the setup, in this order. Signing changes a file, and `PatchTray.exe` records the checksum of the effect. So the script builds both, signs the effect, and builds the program again around the signed one. That is why `-Sign` cannot be used together with `-SkipBuild`. It needs NSIS 3.08 or newer.

`sign.ps1` uses Azure Artifact Signing and only works where the release workflow has set that up. To try the steps, pass a script of your own that signs with a test certificate.

## Make the files of a release

`release.mjs` needs [Node.js](https://nodejs.org) 20 or newer and nothing else. It reads the version from `Cargo.toml` and the text from `RELEASE_NOTES.md`.

```powershell
# Makes the folder "release" from the two packages, signed with a key that is thrown away
node packaging\rune\release.mjs make dist\rune release --throwaway-key

# Would this version be accepted as the release vX.Y.Z?
node packaging\rune\release.mjs check vX.Y.Z

# Prints the text of the release
node packaging\rune\release.mjs notes
```

Without `--throwaway-key`, `make` takes the real update key from `UPDATE_KEY` and `UPDATE_KEY_PASSWORD`, and refuses any other key than the one in [`publisher.pub`](updates/publisher.pub). Only the release workflow has it. `node packaging\rune\release.mjs verify <folder>` checks the finished files the way the app does.

[Release setup](../../.github/RELEASE_SETUP.md#what-a-release-is) lists the files, and [Updates](updates/README.md) explains the feed.

## Installer behavior

- Installs for the current user, without administrator rights, in `%LOCALAPPDATA%\Programs\PatchTray`. A new installation needs an empty or new folder.
- Adds a Start menu shortcut and an entry in Installed apps. A desktop shortcut is offered on the last page, off by default.
- Replaces an installed version in its existing folder and keeps its shortcuts and start-with-Windows setting.
- If version 0.5.7 or older is running, asks the user to quit it and does not continue before that. If that version has started the setup as its update, setup first waits up to 10 seconds for it to close.
- Leaves an installed version 0.5.7 or older and its start-with-Windows entry in place. [Existing installations and rollback](../../docs/rune.md#existing-installations-and-rollback) says what both versions share.
- If PatchTray is running, asks first, then runs `PatchTray.exe --quit` and waits up to 25 seconds. It never kills the process. PatchTray stops audio and closes without another question, unless that would lose work: with unsaved changes, plug-in settings it cannot read, or a preset operation in progress, it shows its window and stays open until the user decides. **Retry** in setup asks it again, also after the user has cancelled there.
- Uninstalling removes only what setup added, plus the start-with-Windows entry if it points to this copy. Presets and settings stay in `%APPDATA%\io.patchtray.desktop` and `%LOCALAPPDATA%\io.patchtray.desktop`.

Silent use:

```bat
setup.exe /S [/DESKTOPSHORTCUT] [/D=C:\folder with spaces]
"%LOCALAPPDATA%\Programs\PatchTray\Uninstall.exe" /S
```

`/D` must come last, without quotes, and is ignored when PatchTray is already installed. A silent setup sends `--quit` once, without asking first. If PatchTray then has to ask about unsaved work and is still open after 25 seconds, setup changes nothing and ends with exit code 2. Exit code 0 means success, 1 cancelled, 2 stopped by an error. `Uninstall.exe /S` returns before it has finished.

`PatchTray.exe --quit` only delivers the request. Its exit code 0 does not mean that PatchTray has closed, so wait for the process to end.

## Test

```powershell
.\packaging\rune\test-package.ps1                              # stand-ins only
.\packaging\rune\test-package.ps1 -Makensis <makensis.exe>     # also compiles installer.nsi
node --test packaging\rune\release.test.mjs                    # release.mjs, needs Node.js 22
```

The tests work in a temporary folder with stand-in programs. They never run cargo, PatchTray or an installer. The [package checks](../../testing/rune-package/README.md) are for finished packages.

Check the installer itself in Windows Sandbox or a virtual machine before a release:

1. Install, start PatchTray from the last page, and save a preset.
2. Run setup again while PatchTray is running. It should ask, close the app and update in place.
3. Turn on **Start PatchTray with Windows** in **Settings**, on the **Preferences** tab, then uninstall. The program folder, shortcuts and startup entry should be gone, and both `io.patchtray.desktop` folders should remain.
4. Repeat with a user name or folder that has spaces and non-English letters.

## Limitations

- Without `-Sign` nothing is signed, so SmartScreen will warn.
- The portable version keeps its settings in the user profile, not next to the program.
- The installer's text is English only.
