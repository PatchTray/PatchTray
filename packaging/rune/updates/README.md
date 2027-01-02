# Updates

PatchTray looks for a new version when the user presses the button. Users can opt into a quiet check after startup and every four hours. An available update adds a link to the status bar. Downloads require an explicit click. PatchTray verifies the installer before letting the user save it and never runs it.

It reads the feed of the newest release:

```text
https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json
```

Versions 0.4.2 to 0.5.7 read the same feed, with the updater of [Tauri](https://tauri.app). So the address, the format and the entry `windows-x86_64` have to stay as they are, and so does the key. These versions download the installer and start it themselves.

GitHub never serves a release marked as a pre-release from `releases/latest`, so a beta published that way is not offered.

## The feed

[`release.mjs`](../release.mjs) writes `latest.json` for each release. [latest.example.json](latest.example.json) is what it makes in its tests.

| Field | Value |
| --- | --- |
| `version` | The version, without a `v` |
| `notes` | Plain text, up to 4,000 characters |
| `pub_date` | When the files were made |
| `platforms.windows-x86_64.url` | `https://github.com/PatchTray/PatchTray/releases/download/<tag>/PatchTray-<version>-windows-x64-setup.exe` |
| `platforms.windows-x86_64.signature` | The contents of the `.sig` file |

The signature has the format of [minisign](https://jedisct1.github.io/minisign/), once more in base64, as Tauri's signer writes it. It covers the name of the installer as well, so the file cannot be renamed afterwards. Any Authenticode signature has to be there already, because it changes the file.

[`publisher.pub`](publisher.pub) is the public half of the key. The app has it built in, and the release workflow refuses to sign with any other key.

## What the app checks

- The feed is at most 64 KiB. The installer is at most 256 MiB.
- The version is newer than the running one, by semantic versioning. Build metadata (`+...`) is refused.
- The link is exactly the expected file in a release of `PatchTray/PatchTray`, over HTTPS. Redirects may only go to `github.com` or `*.githubusercontent.com`.
- The signature was made by the key in `publisher.pub`, for a file with exactly the expected name. The feed itself is not signed, so this is what stops an old or different installer from being passed off as a new one.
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
