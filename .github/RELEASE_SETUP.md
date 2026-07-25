# Public release repository setup

PatchTray source is private. Public installers and updater metadata are
published from the private source workflow to the separate public repository
`CyR1en/PatchTray-Releases`.

Pushing a stable `vX.Y.Z` tag runs `.github/workflows/beta-release.yml`. The
workflow builds the Windows MSI in this repository, creates its Tauri updater
signature, stages the release assets, and creates the matching public release
in `PatchTray-Releases`. No source code is copied to the public repository.

The public release contains the MSI, MSI `.sig`, `latest.json`, and
`SHA256SUMS.txt`. The MSI is intentionally unsigned, so Windows may display an
Unknown Publisher warning. The `.sig` is the separate Tauri updater signature
used to verify the downloaded MSI.

## One-time public repository setup

1. Create `CyR1en/PatchTray-Releases` as a **public** repository.
2. Initialize it with a README so it has a default branch. The release workflow
   creates release tags from that branch; it never pushes PatchTray source.
3. Optionally disable Issues, Discussions, Projects, and the wiki because this
   repository is only an artifact distribution endpoint.
4. Keep the repository name stable. Released applications use this endpoint:

   ```text
   https://github.com/CyR1en/PatchTray-Releases/releases/latest/download/latest.json
   ```

## Private source repository secrets

Configure these Actions secrets in the private `CyR1en/PatchTray` repository:

| Name | Value |
| --- | --- |
| `PATCHTRAY_RELEASES_TOKEN` | Fine-grained personal access token limited to `CyR1en/PatchTray-Releases`, with repository **Contents: Read and write** permission. A GitHub App installation token with equivalent access can replace it later. |
| `TAURI_SIGNING_PRIVATE_KEY` | Existing Tauri updater private-key content. Do not generate or commit it here. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Password for that updater key; an empty secret is valid only for an unencrypted key. |

The automatic `GITHUB_TOKEN` belongs to the private source repository and
cannot publish to another repository. The workflow therefore uses
`PATCHTRAY_RELEASES_TOKEN` only for validating and creating the public release.
It never exposes the updater private key or release token as an artifact.

## Publishing

Commit matching application versions, then push the stable tag:

```text
git tag v0.3.2
git push origin v0.3.2
```

The workflow fails before the expensive build if the public repository is
missing, is private, is inaccessible to the token, or does not match the
updater endpoint compiled into the application.

## Existing-install migration warning

Builds released before this endpoint change still request `latest.json` from
the old `CyR1en/PatchTray` release URL. Once that source repository is private,
those installations cannot discover the new public endpoint unauthenticated.
If those builds are already distributed, users need either a manual reinstall
of the first `PatchTray-Releases` build or a bridge release served while the old
endpoint remains publicly reachable.
