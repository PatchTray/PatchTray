# Package checks on Windows

Two scripts check the finished portable zip and installer made by
[package.ps1](../../packaging/rune/README.md):

- **`verify.ps1`** confirms that both contain the same files, so a check of one copy of PatchTray also
  holds for the other. Nothing is installed, started or loaded, and nothing is written to disk. Files
  are read from the packages and hashed in memory.
- **`install.ps1`** installs PatchTray, starts its engine once and uninstalls it. It changes the
  current Windows account, so it is only for a machine that is thrown away afterwards.

The [Release](../../.github/workflows/release.yml) workflow runs both.

## Compare the packages

Needs Windows PowerShell 5.1 or PowerShell 7, and `7z.exe` from NanaZip or 7-Zip.

```powershell
# The packages in dist\rune
./testing/rune-package/verify.ps1

# Another folder or another 7z
./testing/rune-package/verify.ps1 -PackageDir <folder> -SevenZip <7z.exe>
```

The last line is `PASS` if every check passed. Otherwise the script throws, and the exit code is 1 when
it is run with `-File`. Without `-SevenZip` it uses `7z.exe` from `PATH`, then 7-Zip in Program Files.

NanaZip and 7-Zip 26.06 read the whole installer. 7-Zip 19.00 and 26.01 misread part of its script and
leave out `Uninstall.exe`. The files are still compared, but the script warns and ends with
`PASS (limited by this 7z)`.

It checks that:

1. The zip and setup for the version in `Cargo.toml` exist. `SHA256SUMS.txt` lists exactly those two,
   and both match. Other `PatchTray-*` files in the folder cause a warning.
2. The zip is intact, and every file is in its `PatchTray` folder under a safe, unique name and is not
   empty.
3. The zip has `PatchTray.exe`, `PatchTray Voice.vst3`, `START_HERE.txt`, `LICENSE` and
   `THIRD_PARTY_NOTICES.txt`.
4. The programs and DLLs are x64, and every Visual C++ runtime DLL they link to is in the zip.
5. `PatchTray.exe` contains the SHA-256 of `PatchTray Voice.vst3`. Without it the app hides the effect.
6. The setup is an NSIS installer of the same version with one `Uninstall.exe`.
7. The setup installs the same files as the zip, with the same names and contents, and no others.

The setup also holds files that the zip does not: NSIS's temporary files in `$PLUGINSDIR` and
`Uninstall.exe`. NanaZip adds `[NSIS].nsi`, a script it reconstructs. The script prints these as
`not compared`. Anything else that is only in one package is an error.

## Install it once

```powershell
# On a machine that is thrown away, such as Windows Sandbox
./testing/rune-package/install.ps1 -PackageDir <folder>
```

It refuses to run where PatchTray is already installed. Otherwise it:

1. runs the setup without its window, started the way version 0.5.7 starts an update, and requires that
   it waits while that version is open. Then it checks the version in Installed apps and the Start menu
   shortcut
2. with `-Signed`, requires a valid signature on the setup and on every program and DLL that it installed
3. runs `PatchTray.exe --check-engine`, which opens no window and no audio stream, and requires that the
   program accepts the PatchTray Voice beside it
4. uninstalls, and waits until the folder, the shortcut and the entry in Installed apps are gone

## Not covered

- The pages of the installer, updating an older copy, and a program that is still running. Follow the
  [Windows Sandbox steps](../../packaging/rune/README.md#test).
- The window of PatchTray, and sound.
- Who made the packages. The checksums are in the same folder, so they detect damage, not tampering.
  The signatures show it.
