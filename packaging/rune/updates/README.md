# Updates for the native edition

By default, the Rune edition checks for updates when the user presses the button. Users can opt into a quiet check after startup and every four hours. An available update adds a link to the status bar. Downloads require an explicit click. PatchTray verifies the installer before letting the user save it and never runs it.

It reads the same feed as released builds.

```text
https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json
```

Its entry has its own key, `windows-x86_64-rune`. The Tauri edition reads `windows-x86_64`, so neither edition is offered the other's installer. Until the key exists, the app says that this edition has no release yet.

## Add a release to the feed

See [latest.example.json](latest.example.json). Nothing in the release workflow does this yet.

1. Build `PatchTray-<version>-windows-x64-setup.exe` with `packaging/rune/package.ps1`. Finish any Authenticode signing first, because it changes the file.
2. Sign that file with the existing Tauri updater key, in the environment that already holds it: `npm run tauri -- signer sign <path to setup.exe>`. Do not rename the file afterwards. The signature covers its name.
3. Upload the installer to a release of `PatchTray/PatchTray`, under the same name.
4. Add the `windows-x86_64-rune` entry to `latest.json`, then regenerate `SHA256SUMS.txt`, which covers that file.
5. Update the [website](https://github.com/PatchTray/PatchTray-Web) at the same time. Its download button asks the latest release for `PatchTraySetup.exe`, and its version number and limits come from the installer feed. Neither of them knows this edition.

| Field | Value |
| --- | --- |
| `url` | `https://github.com/PatchTray/PatchTray/releases/download/<tag>/PatchTray-<version>-windows-x64-setup.exe` |
| `signature` | The contents of the `.sig` file, unchanged |
| `version` | This edition's version, without a `v`. If absent, the version at the top of the file applies |
| `notes` | Optional plain text, up to 4,000 characters |

**Keep the `windows-x86_64` entry.** `releases/latest` serves one feed to both editions. If the newest release leaves that entry out, update checks fail in every installed Tauri build. Its `url` may point to an older release. Both entries also need a valid `url` and a `signature`, or the Tauri updater rejects the whole file.

GitHub never serves a release marked as a pre-release from `releases/latest`, so a beta published that way is not offered.

## What the app checks

- The feed is at most 64 KiB. The installer is at most 256 MiB.
- The version is newer than the running one, by semantic versioning. Build metadata (`+...`) is refused.
- The link is exactly the expected file in a release of `PatchTray/PatchTray`, over HTTPS. Redirects may only go to `github.com` or `*.githubusercontent.com`.
- The signature was made by the key in `src-tauri/tauri.conf.json`, for a file with exactly the expected name. The feed itself is not signed, so this is what stops an old or different installer from being passed off as a new one.
- The signature matches every byte, once after the download and again while saving.

A download waits in a temporary file that no other program can open and that Windows deletes when PatchTray closes. Saving writes a partial file next to the destination and renames it when it is complete. An existing file is replaced only if the user agreed to that in the Windows dialog. A link is replaced itself; the file it points to is not touched.

### Mark of the Web

The saved installer carries the same mark as a browser download, so SmartScreen and antivirus tools treat it as one. An installer without an Authenticode signature will usually show a warning.

The app writes the documented `Zone.Identifier` stream ([MS-FSCC] 5.6.1) with `ZoneId=3` and nothing else: no address, account or computer name. It marks the partial file while it is still empty, and no other program can change or swap that file while it is being written. PatchTray closes it only to rename it. It does not read or change any Windows policy.

## Limitations

- A download that was interrupted starts again from the beginning. Nothing is downloaded or installed by itself, also not after an automatic check.
- A connection that stalls for 20 seconds, or a download that takes over 30 minutes, fails and can be retried.
- Proxies configured only in Windows settings are not used. The `HTTPS_PROXY` environment variable is.
- If GitHub moves downloads to another host, or the signing key changes, installed copies cannot update themselves until a new build is installed by hand.
- The installer cannot be saved to a FAT or exFAT drive, or to a network folder without named streams, because they cannot keep the mark. The user is asked to choose another folder.
