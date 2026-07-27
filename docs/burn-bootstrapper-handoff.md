# Burn Bootstrapper — Session Handoff

Written 2026-07-27. Companion to `docs/burn-bootstrapper-installer-plan.md`, which
holds the full design record and every phase's findings. This document is the
short version: where the work stands, what is proven, and what remains.

## State

Branch `installer/burn-bootstrapper` contains the bootstrapper implementation,
release integration, VM verification, and the v0.4.3 launch/maintenance
follow-up. Commit `337899c` records the earlier MSI-forwarding attempt; the
current BA-owned launch implementation supersedes it.

```
337899c fix(installer): actually forward AUTOLAUNCHAPP to the MSI      <- superseded by the BA fix
b91cfbe ci: add a dry-run dispatch and fix the release notes
2baf789 docs(installer): record VM verification results
3879f6c fix(installer): offer repair and uninstall when already installed
23b5630 docs(installer): add the bootstrapper plan and verification script
4151184 feat(release): make the bootstrapper the updater target
bf63288 feat(app): add --quit so the installer can close a running PatchTray
a73b77e fix(installer): make the Burn bootstrapper actually work
```

Launch is now owned by the BA rather than the MSI-forwarding approach from
`337899c`. This handoff is tracked with the release work so its verification
record travels with the implementation.

Current local test artifacts:

```
installer/PatchTraySetup.exe
  bundle version:       0.4.3
  embedded MSI version: 0.4.3

src-tauri/target/release/bundle/msi/PatchTray_0.4.3_x64_en-US.msi
  ProductVersion: 0.4.3
  ProductCode:    {3778461B-3AB2-4735-B82A-5FEDE0798DE8}
```

All release version declarations are aligned at `0.4.3`: `package.json`, the
package-lock root, `Cargo.toml`, PatchTray's `Cargo.lock` entry, and
`tauri.conf.json`.

## Resolved — launch after install and update

The original design delegated relaunch to Tauri's MSI `LaunchApplication`
custom action. That was the wrong ownership boundary: the action is immediate,
asynchronous, and sequenced after `InstallFinalize`, while Burn executes the
per-machine MSI through its elevated child. Starting the GUI there is sensitive
to the elevated token/session and package teardown. Earlier real MSI logs also
showed every tested action being skipped because its condition was false.

The implemented fix launches from the unelevated BA instead:

- `IsUpdaterLaunch` recognizes the updater's surviving `/ARGS` marker.
- A successful updater apply launches immediately from `OnApplyComplete`.
- A successful interactive install launches when the user chooses `[ finish ]`.
- Silent non-updater installs, repair, uninstall, layout, and cache actions do
  not start an interactive process.
- `FindInstalledAppPath` reads the hidden MSI's machine-owned `InstallLocation`
  from 64/32-bit HKLM and validates `patchtray.exe`; Program Files and the
  legacy Local AppData location are fallbacks.
- Launch failure is logged but does not turn a successful install into 1603.

The updater's configured `installerArgs` is now only `["/quiet"]`. Bundle-side
`AUTOLAUNCHAPP` variable/property forwarding was removed, preventing duplicate
launches. The raw MSI retains its native `AUTOLAUNCHAPP` support for direct
`msiexec` callers.

Confirmed manually:

- Fresh interactive install launches PatchTray after `[ finish ]`.
- Installing the 0.4.3 bundle over 0.4.2 launches PatchTray after the upgrade.
- The rebuilt bundle reports 0.4.3 and embeds the fresh 0.4.3 MSI.

## Maintenance UX follow-up

Windows Settings launches the bundle with `LaunchAction.Modify`. With one MSI
and no optional features, Burn plans `execute: None`, so the former `[ modify ]`
button was a confusing no-op. Interactive Modify now routes to the same
`[ uninstall ]` / `[ repair ]` maintenance chooser as a direct launch of an
installed bundle. The code and rebuilt 0.4.3 artifact contain this change; the
Settings entry still needs one final manual confirmation.

## Verified — do not re-test

| Behaviour | Status |
| --- | --- |
| Fresh install, clean machine | ARP shows one entry |
| Fresh interactive install | `[ finish ]` launches PatchTray |
| Install over an MSI-installed 0.4.x | Major upgrade, one entry at the new version |
| 0.4.2 → 0.4.3 bundle upgrade | Upgrade succeeds and PatchTray launches afterward |
| Direct launch when already installed | Maintenance screen: `[ cancel ] [ uninstall ] [ repair ]` |
| Cancel mid-apply | Rollback, exit `1602` |
| Uninstall from Settings › Installed apps | Product and entry both removed |
| `/quiet`, `/passive` | Correct display and exit codes |
| Install or uninstall with PatchTray running | `--quit` handshake closes it cleanly |
| The same, with an ASIO device open and plugins loaded | Clean teardown, device released to the driver |
| UAC | Single prompt, standard dialog |
| CI pipeline | Green end to end (see below) |

Two traps worth remembering:

- **A Burn bundle is a GUI-subsystem executable** (PE `Subsystem = 2`).
  PowerShell does not wait for it, so `$LASTEXITCODE` reports the shell, not the
  installer. Use `(Start-Process .\PatchTraySetup.exe -Wait -PassThru).ExitCode`.
- **Never delete `%LOCALAPPDATA%\PatchTray`** between test runs. It is the
  WebView2 profile and crash data, not install output.

## CI

The release workflow gained a `workflow_dispatch` rehearsal that builds and
stages everything a tag push would, then uploads the artifacts instead of
publishing. Publishing is gated on `github.event_name == 'push'` — not on an
input — so a rehearsal cannot create a release however it is configured.

```bash
gh workflow run beta-release.yml --ref installer/burn-bootstrapper
```

The first run was green in 16m54s. The three bootstrapper steps (WiX install,
`build.ps1` on a clean runner, staging with `--bootstrapper`) had never executed
before. The staged `latest.json` points at `PatchTraySetup.exe` rather than the
MSI, and the updater signature's key id matches the configured public key
(`e88a570e693c03ed`).

A real release still requires a `v*` tag push, which publishes to
`PatchTray/PatchTray` as `--latest` and is served to every installed client
through the updater's `releases/latest` endpoint. Do not tag to test something.

## Test artifacts

The current 0.4.3 artifacts are in the repository build outputs:

```
installer/PatchTraySetup.exe
src-tauri/target/release/bundle/msi/PatchTray_0.4.3_x64_en-US.msi
installer/verify-installer.ps1
```

Clients built at 0.4.2 have no `installerArgs`, so their updater vector is only
`/P /R /UPDATE /ARGS`. The BA does not depend on the new config: `/ARGS` makes it
choose Passive display and also marks the run for post-apply relaunch. The
previously accepted one-time no-relaunch migration cost no longer applies.

## Also outstanding

- **Code signing is unwired.** `build.ps1` prints the required
  detach → sign engine → reattach → sign bundle sequence, and the workflow
  documents it, but nothing performs it. It must happen *before* the Tauri
  updater signature, because signing changes the bytes.
- **`PerMachine="yes"` vs the `%LOCALAPPDATA%` payload location** was never
  explained. Noted in the plan doc; has not caused an observed problem.
- **Node 20 deprecation warnings** on the pinned `checkout`, `setup-node` and
  `upload-artifact` actions. Not failing anything.
