# Public release repository setup

PatchTray source is private. Public installers and updater metadata are
published from the private source workflow to the separate public repository
`CyR1en/PatchTray`.

| Repository | Visibility | Role |
| --- | --- | --- |
| `CyR1en/PatchTray-Source` | Private | Source, CI, Actions secrets. The `origin` remote. |
| `CyR1en/PatchTray` | Public | Installers, updater metadata, media assets, issue tracking. Receives no source. |

`CyR1en/PatchTray` was previously named `PatchTray-Releases`, and the private
source repository previously held the `PatchTray` name. Both older names still
resolve through GitHub's rename redirects. See the migration warning below,
because one of those redirects is load-bearing for already-released builds.

Pushing a stable `vX.Y.Z` tag runs `.github/workflows/beta-release.yml`. The
workflow builds the Windows MSI in this repository, creates its Tauri updater
signature, stages the release assets, and creates the matching public release
in `CyR1en/PatchTray`. No source code is copied to the public repository.

The public release contains the MSI, MSI `.sig`, `latest.json`, and
`SHA256SUMS.txt`. The MSI is intentionally unsigned, so Windows may display an
Unknown Publisher warning. The `.sig` is the separate Tauri updater signature
used to verify the downloaded MSI.

## Public repository requirements

1. `CyR1en/PatchTray` must remain **public**. The workflow fails before the
   expensive build if it is private or inaccessible to the token.
2. It must have a default branch. Release tags are created from it; the workflow
   never pushes PatchTray source.
3. Keep the repository name stable. Released applications use this endpoint:

   ```text
   https://github.com/CyR1en/PatchTray/releases/latest/download/latest.json
   ```

   The same value is committed to `src-tauri/tauri.conf.json` under
   `plugins.updater.endpoints`, and the workflow refuses to build unless the two
   match. Changing one without the other is a release-blocking error, which is
   the intended behaviour.

## Private source repository secrets

Configure these Actions secrets in the private `CyR1en/PatchTray-Source`
repository:

| Name | Value |
| --- | --- |
| `PATCHTRAY_RELEASES_TOKEN` | Fine-grained personal access token limited to `CyR1en/PatchTray`, with repository **Contents: Read and write** permission. A GitHub App installation token with equivalent access can replace it later. |
| `TAURI_SIGNING_PRIVATE_KEY` | Existing Tauri updater private-key content. Do not generate or commit it here. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Password for that updater key; an empty secret is valid only for an unencrypted key. |

The automatic `GITHUB_TOKEN` belongs to the private source repository and
cannot publish to another repository. The workflow therefore uses
`PATCHTRAY_RELEASES_TOKEN` only for validating and creating the public release.
It never exposes the updater private key or release token as an artifact.

If `PATCHTRAY_RELEASES_TOKEN` was scoped to the old `PatchTray-Releases` name,
re-scope it to `CyR1en/PatchTray`. A fine-grained token selects repositories by
ID rather than by name, so a token issued before the rename keeps working — but
its stated scope no longer matches the name used anywhere else, which makes an
expiry or rotation failure hard to diagnose.

## Publishing

Commit matching application versions, then push the stable tag to the private
source remote:

```text
git tag v0.4.1
git push origin v0.4.1
```

The tag must go to `origin` (`PatchTray-Source`). The workflow lives there and
publishes outward; pushing a tag to the public repository does nothing.

Six committed files must carry the same version or the build fails before
compiling anything: `package.json`, `package-lock.json` (both the root
`version` and `packages[""].version`), `src-tauri/Cargo.toml`,
`src-tauri/Cargo.lock`, and `src-tauri/tauri.conf.json`. Verify with:

```text
node -e "import('./scripts/release/release-utils.mjs').then(m => m.assertCommittedVersionsAligned()).then(console.log)"
```

The workflow does not run `cargo test`, the native C++ suite, or the Playwright
tests. Run them locally before tagging.

## Existing-install migration warning

Builds released before the rename compiled the old endpoint into the binary:

```text
https://github.com/CyR1en/PatchTray-Releases/releases/latest/download/latest.json
```

Their `latest.json` also carries MSI download URLs under the old name. Both
still resolve, because GitHub redirects the old repository name to
`CyR1en/PatchTray`. Those installs therefore keep updating without
intervention, and the first build that ships the new endpoint moves them onto
the current name.

That redirect is load-bearing until every install has updated. Two things break
it:

1. **Creating a new repository named `CyR1en/PatchTray-Releases`.** GitHub
   drops the redirect as soon as the old name is occupied, and pre-rename
   installs would resolve the endpoint to the new, unrelated repository. Do not
   reuse that name.
2. **Renaming `CyR1en/PatchTray` again.** Redirects do not chain across a second
   rename for the original name.

A hijack is not a practical concern here, because only this account can create
repositories under `CyR1en/`, and the updater verifies every download against
the `pubkey` in `tauri.conf.json`. An attacker-served MSI without the matching
updater private key fails signature verification. The realistic failure mode is
an accidental self-inflicted rename, not a takeover.

