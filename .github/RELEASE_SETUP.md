# Public release repository setup

PatchTray source is private. Public installers and updater metadata are
published from the private source workflow to the separate public repository
`PatchTray/PatchTray`.

| Repository | Visibility | Role |
| --- | --- | --- |
| `PatchTray/PatchTray-Source` | Private | Source, CI, Actions secrets. The `origin` remote. |
| `PatchTray/PatchTray` | Public | Installers, updater metadata, media assets, issue tracking. Receives no source. |
| `PatchTray/PatchTray-License-Service` | Private | Cloudflare Worker that issues and validates Pro licenses. |
| `PatchTray/PatchTray-Web` | Private | Marketing site and checkout. |

Every repository moved from the `CyR1en` user account to the `PatchTray`
organization. Before that, the public repository was named `PatchTray-Releases`,
and the private source repository held the `PatchTray` name. See the migration
warning below, because one of those older locations is load-bearing for
already-released builds.

Pushing a stable `vX.Y.Z` tag runs `.github/workflows/beta-release.yml`. The
workflow builds the Windows MSI and the Burn bootstrapper in this repository,
creates a Tauri updater signature for the bootstrapper, stages the release
assets, and creates the matching public release in `PatchTray/PatchTray`. No
source code is copied to the public repository.

The public release contains `PatchTraySetup.exe`, the MSI,
`PatchTraySetup.exe.sig`, `latest.json`, `installer-manifest-v1.json`, its
detached feed signature, and `SHA256SUMS.txt`. After the Phase 4 launcher freeze,
normal release staging also downloads the checksum-pinned canonical
`PatchTrayInstaller.exe`; it is the recommended interactive installer at
`https://download.patchtray.io/PatchTrayInstaller.exe`. The versioned
`PatchTraySetup.exe` remains the offline installer and updater target, and the
MSI remains available for enterprise `msiexec /qn` deployment.
Azure Artifact Signing Authenticode-signs the installed Tauri executable, the
custom managed bootstrapper assembly, the MSI, the detached Burn engine, and
the final bootstrapper. CI also verifies that every other PE in the
self-contained bootstrapper payload already has a valid Microsoft or WiX
signature. The `.sig` is the separate Tauri updater signature used to verify
the downloaded bootstrapper; it is not an Authenticode signature.

## Public repository requirements

1. `PatchTray/PatchTray` must remain **public**. The workflow fails before the
   expensive build if it is private or inaccessible to the token.
2. It must have a default branch. Release tags are created from it; the workflow
   never pushes PatchTray source.
3. Keep the owner and repository name stable. Released applications use this
   endpoint:

   ```text
   https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json
   ```

   The same value is committed to `src-tauri/tauri.conf.json` under
   `plugins.updater.endpoints`, and the workflow refuses to build unless the two
   match. Changing one without the other is a release-blocking error, which is
   the intended behaviour.
4. `json_schema/settings.schema.json` and `json_schema/preset.schema.json` are
   mirrored into the public repository by hand — no workflow copies them. The
   `$schema` URL the app writes into every `settings.json` and preset resolves
   to the *public* copy, so editing either schema here means pushing the same
   file to `PatchTray/PatchTray` or editors validate against a stale document.
   Nothing detects the drift; keep the two byte-identical.

## Private source repository secrets

Configure these Actions secrets in the private `PatchTray/PatchTray-Source`
repository:

| Name | Value |
| --- | --- |
| `PATCHTRAY_RELEASES_TOKEN` | Fine-grained personal access token limited to `PatchTray/PatchTray`, with repository **Contents: Read and write** permission. A GitHub App installation token with equivalent access can replace it later. |
| `TAURI_SIGNING_PRIVATE_KEY` | Existing Tauri updater private-key content. Do not generate or commit it here. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Password for that updater key; an empty secret is valid only for an unencrypted key. |
| `INSTALLER_FEED_SIGNING_PRIVATE_KEY` | Active installer-feed private key, available only to the `production-feed-signing` environment. It is distinct from the updater key. |
| `INSTALLER_FEED_SIGNING_PRIVATE_KEY_PASSWORD` | Password for the active installer-feed key; an empty secret is valid only for an unencrypted key. |

The automatic `GITHUB_TOKEN` belongs to the private source repository and
cannot publish to another repository. The workflow therefore uses
`PATCHTRAY_RELEASES_TOKEN` only for validating and creating the public release.
It never exposes either signing key or the release token as an artifact.

**The organization move invalidates the old token.** A fine-grained token is
issued against a single *resource owner*. `PATCHTRAY_RELEASES_TOKEN` was issued
against the `CyR1en` user account, and the release repository now belongs to the
`PatchTray` organization, so the old token no longer grants access to it —
selecting repositories by ID carried the token across the earlier
`PatchTray-Releases` rename, but it does not carry it across an owner change.

Reissue it:

1. In the organization's **Settings → Personal access tokens**, allow
   fine-grained tokens (with or without approval). An org that has not opted in
   rejects every fine-grained token regardless of its permissions.
2. Create a new fine-grained token with `PatchTray` as the resource owner, with
   only `PatchTray/PatchTray` selected and **Contents: Read and write**.
3. Approve it in the org if approval is required, then replace the
   `PATCHTRAY_RELEASES_TOKEN` secret in `PatchTray/PatchTray-Source`.

The "Validate public release repository" step fails fast on a stale token, so a
missed rotation costs a failed tag rather than a partial release.

## Azure Artifact Signing configuration

The `production-authenticode` environment must expose these repository/environment
variables:

| Name | Value |
| --- | --- |
| `AZURE_CLIENT_ID` | Client ID of the GitHub OIDC application registration. |
| `AZURE_TENANT_ID` | Microsoft Entra tenant containing the signing account. |
| `AZURE_SUBSCRIPTION_ID` | Subscription containing the signing account. |
| `AZURE_ARTIFACT_SIGNING_ENDPOINT` | Regional Artifact Signing endpoint. |
| `AZURE_ARTIFACT_SIGNING_ACCOUNT` | Artifact Signing account name. |
| `AZURE_CERTIFICATE_PROFILE` | Public Trust certificate profile name. |

The application registration needs a federated credential for this repository
and environment, plus the **Artifact Signing Certificate Profile Signer** role
on the certificate profile. No client secret or exportable certificate is used.
The generated Artifact Signing metadata excludes credential sources that occur
before `AzureCliCredential`; otherwise the client DLIB can stop on the hosted
runner's unusable DPAPI-backed shared token cache instead of using the OIDC
Azure CLI session established by `azure/login`.

The workflow deliberately separates compilation from packaging so signing
happens from the inside out:

1. Build the unsigned Tauri application.
2. Let Tauri patch `patchtray.exe` for the MSI bundle and invoke its configured
   custom signing hook. The hook uses Microsoft's Artifact Signing Client Tools
   to sign the patched executable and the resulting MSI with the existing OIDC
   Azure session.
3. Publish the custom Burn BA, sign `PatchTrayInstaller.dll`, and verify every
   EXE/DLL in the self-contained BA payload.
4. Build Burn, sign its detached engine, reattach it, and sign the final bundle.

Before dispatching the workflow, run the fast local gate after at least one
release build:

```powershell
npm run test:workflow
```

The gate downloads a pinned, SHA-256-verified `actionlint` binary into
`node_modules/.cache`, lints the workflow YAML and expressions, runs the release
utility tests, and executes the signing-hook rehearsal. The rehearsal reuses
`src-tauri/target/release/patchtray.exe`, so it does not compile Rust. It
generates the real release overlay, replaces only the Azure signer with a local
probe, and asks Tauri to build an MSI. The command fails unless Tauri
successfully invokes the object-form signing hook for both the post-patch
application executable and the MSI. This catches config merging, command
parsing, absolute-path, `%1` substitution, WiX packaging, and MSI payload
extraction failures locally; Azure OIDC and the remote signing service remain
CI-only integration points.

Do not sign `patchtray.exe` between `tauri build --no-bundle` and `tauri
bundle`. Tauri writes bundle metadata into the executable immediately before
packaging, which would invalidate that earlier signature. The `signCommand`
added to the release overlay by `scripts/release/prepare-release.mjs` runs at
the correct post-patch point. The overlay uses Tauri's object-form custom
command with the wrapper's absolute path; string-form commands are split on
spaces and cannot safely preserve quoted argument boundaries.
`scripts/release/sign-artifact.ps1` is the SignTool wrapper used by Tauri. CI
first signs a disposable copy of the application so OIDC, DLIB, or metadata
failures retain their full diagnostic outside Tauri's generic custom command
error. Tauri restores the original build executable after bundling, so CI uses
`scripts/release/verify-signed-msi.ps1` to extract the MSI and verify the signed
`patchtray.exe` that will actually be installed rather than checking the
restored unsigned build input. Tauri also offers its WiX build-tool DLLs to the
custom hook; the wrapper deliberately skips those non-release files.

`installer/build.ps1 -PrepareOnly` creates the BA payload without building the
bundle. After signing, `-SkipPublish` reuses that payload so `dotnet publish`
cannot overwrite the signed assembly. Calling `installer/build.ps1` without
either switch preserves the normal local one-shot build.

## Publishing

### Evergreen feed authority and order

Release authority is split across jobs and GitHub environments. Do not copy a
private key or Cloudflare parent credential between them:

| Environment | Sole release authority |
| --- | --- |
| `production-authenticode` | Azure Artifact Signing OIDC variables |
| `production-updater-signing` | `TAURI_SIGNING_PRIVATE_KEY` and its password |
| `production-feed-signing` | `INSTALLER_FEED_SIGNING_PRIVATE_KEY` and its password |
| `production-downloads` | GitHub OIDC permission to request short-lived, exact-path R2 sessions |
| `launcher-freeze` | The separately approved canonical-launcher ceremony, including exact-key launcher and private-symbol sessions |

The normal order is Authenticode build/signing, updater signing, deterministic
feed generation, distinct feed signing, launcher-parser acceptance, canonical
launcher fetch/hash enforcement, immutable R2 publication, public byte
verification, GitHub release verification, immutable promotion record, then a
conditional stable-pointer write and a full public feed/payload verification
through the production launcher parser. `latest.json` must still target the versioned
`PatchTraySetup.exe`; it must never target the evergreen launcher.

`publish-installer-r2-reusable.yml` obtains R2 credentials through GitHub OIDC
from `https://release-auth.patchtray.io/v1/r2-credentials`. Credentials are
masked, kept only in the publishing process, scoped to one bucket and exact
paths, and expire after the bounded role TTL. Long-lived R2 credentials do not
belong in GitHub. Immutable uploads use `If-None-Match: *`; an existing object is
accepted only after metadata and downloaded bytes match exactly. Stable
promotion uses the global `production-installer-stable-v1` concurrency group and
an ETag precondition, never last-writer-wins.

`workflow_dispatch` on `phase3-feed-rehearsal.yml` is the non-publishing Phase 3
gate. It uses the immutable signed Phase 1 sentinel to produce and sign a
production-shaped feed, validates the exact bytes with the production launcher
parser, and retains an artifact. It has no GitHub-release or R2 mutation path.

The canonical launcher record will be checked in at
`installer/canonical-launcher-v1.json` by Phase 4. The one-time first-feed
bootstrap may omit it only when the release version exactly matches
`launcherV1.compiledMinimumAppVersion` in the reviewed trust policy; this lets
the live feed exist before launcher qualification as required by the rollout
order. Every later tag fails if the record is missing, malformed, or its
first-party download differs in size or SHA-256. `infra/downloads/wrangler.jsonc` must remain
`UNPUBLISHED_LAUNCHER_V1` until the same Phase 4 approval maps the stable route to
the reviewed content-addressed launcher key.

The initial stable pointer was created once on 2026-08-16 from source release
run `31926323298/1` at commit `f7c677eca05f698fd56badd10e68a5635c9e7f3d`.
Bootstrap run `31927587973/1` selected feed
`b00da2076d3cae059293e76c7bcdb4b46f5affa917a5c77b9cfab6a092108314` and wrote
promotion record
`records/promotions/stable/v1/2026-08-16T045114Z-b00da2076d3cae059293e76c7bcdb4b46f5affa917a5c77b9cfab6a092108314-31927587973.json`.
The one-time workflow and broker authorization were removed immediately after
the successful public feed and payload verification.

### Refresh, rollback, and incident runbooks

- **Feed refresh:** the scheduled wrapper runs at least weekly. It downloads the
  current content-addressed feed and bundle, repeats launcher feed, updater,
  Authenticode, publisher, hash, size, and ProductVersion verification, changes
  only feed timestamps/ID, signs with the active feed key, publicly verifies the
  new pair, then conditionally promotes it. A failure leaves the current pointer
  unchanged.
- **Launcher freeze:** use only the manual Phase 4 freeze workflow and
  `launcher-freeze` environment. Sign one candidate once, complete the signed
  Windows 11 25H2 smoke qualification on those exact bytes, upload the
  content-addressed object, re-download every mirror, and check in its canonical
  record. A rejected candidate is a new generation candidate; do not rebuild and
  reuse the identity.

  Dispatch `freeze-launcher-candidate.yml` from `main` with the reviewed commit
  SHA first. Test that run's exact artifact on Windows 11 25H2, commit
  `installer/launcher/qualification/phase4-windows-11-25h2.json`, deploy the reviewed
  v2 archive routes while `CANONICAL_LAUNCHER_KEY` still names canonical launcher
  v1, and dispatch `freeze-launcher.yml`. After it publishes and reads back the locked archive,
  separately commit and deploy the exact stable key, then dispatch
  `finalize-launcher-freeze.yml`. The workflows reject any other candidate,
  incomplete qualification record, inactive Worker commit, rerun, or actor. The
  committed record is self-contained and hashed into the publication plan.

  The launcher deliberately does not block publication on Windows 10,
  older Windows 11, LTSC, enterprise policy, proxy, upgrade, or maintenance
  qualification. Keep the versioned offline installer available and handle
  compatibility gaps from normal user reports; do not describe omitted systems
  as tested. The evergreen launcher becomes the primary website download when
  that link is updated; no separate observation window is required.
- **Rollback:** ordinary automation never promotes an equal/lower release.
  Restoring a prior pointer requires an explicitly approved incident procedure
  and helps only clients that have not recorded a higher version. The normal fix
  for a distributed bad release is a strictly higher corrected version. Never
  overwrite or delete immutable release/feed objects.
- **Signing-key incident:** stop feed publication, preserve signed artifacts and
  audit records, remove the active feed key from CI, and use the offline emergency
  key only through an approved incident. Suspected updater-key compromise stops
  all releases and requires a separately planned client trust transition.
- **R2/broker incident:** freeze promotion, revoke all release/channel parent
  credentials, redeploy reviewed broker code, and audit immutable objects plus
  promotion records. Never fall back to the public Worker or a dashboard upload.
- **Azure reactivation:** resolved on 2026-08-16. Release run `31926323298` and
  launcher-candidate run `31922127479` both completed Artifact Signing through
  Azure OIDC, so no support case is required. Keep those runs as the reactivation
  evidence.

Commit matching application versions, then push the stable tag to the private
source remote:

```text
git tag v0.4.3
git push origin v0.4.3
```

The tag must go to `origin` (`PatchTray/PatchTray-Source`). The workflow lives there and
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

## Microsoft Store packaging

`src-tauri/tauri.microsoftstore.conf.json` contains the Store-only publisher
and offline WebView2 installer settings. Merge it only when producing the
installer submitted through Partner Center. The normal GitHub release does not
use it because embedding the offline WebView2 installer substantially increases
the download size.

The Store build must use the same split sequence as CI: `tauri build
--no-bundle --no-sign`, then run `tauri bundle --bundles msi` with both the
release signing overlay and the Store configuration merged in. Do not pass
`--no-sign` to the bundle command; Tauri must run the custom signing hook after
patching `patchtray.exe`. Submit an immutable, versioned HTTPS URL and keep the
committed Burn updater argument at `/passive`.

## Existing-install migration warning

The updater endpoint is compiled into each build, so every release in the wild
polls whichever location was current when it shipped. Three locations are now in
play:

| Shipped in | Endpoint compiled into the binary |
| --- | --- |
| Pre-rename builds | `https://github.com/CyR1en/PatchTray-Releases/releases/latest/download/latest.json` |
| v0.4.1 and earlier post-rename builds | `https://github.com/CyR1en/PatchTray/releases/latest/download/latest.json` |
| Current builds | `https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json` |

Each release's `latest.json` carries its updater payload URL under the location
current at the time. Releases through v0.4.2 pointed at the MSI; beginning with
v0.4.3, the payload is `PatchTraySetup.exe` so bundle registration remains
coherent across upgrades. Older installs keep updating only while GitHub
redirects their location to `PatchTray/PatchTray`, and each update moves that
install onto the current endpoint.

Both older locations were verified against the live v0.4.1 release after the
organization move: each resolves to the same release asset as the current
endpoint, so a rename followed by an owner transfer does keep the original name
working. Re-check after any future move:

```bash
curl -sIL -o /dev/null -w '%{url_effective}\n' https://github.com/CyR1en/PatchTray-Releases/releases/latest/download/latest.json https://github.com/CyR1en/PatchTray/releases/latest/download/latest.json
```

Both should land on the same `release-assets.githubusercontent.com` asset the
current endpoint returns. If either stops resolving, installs on that endpoint
cannot self-update and need a manual reinstall.

Those redirects are load-bearing until every install has updated. Three things
break them:

1. **Creating a repository named `CyR1en/PatchTray-Releases` or
   `CyR1en/PatchTray`.** GitHub drops a redirect as soon as the old location is
   occupied, and affected installs would resolve the endpoint to the new,
   unrelated repository. The `CyR1en` account is still active, so this is now
   the easiest mistake to make — do not reuse either name there.
2. **Renaming or transferring `PatchTray/PatchTray` again.** Each additional hop
   lengthens a redirect chain that already has to survive one rename and one
   owner change.
3. **Deleting the organization or renaming it.** The org name is part of every
   endpoint that current builds poll.

A hijack is not a practical concern here, because the same owner controls both
the `CyR1en` account and the `PatchTray` organization, and the updater verifies
every download against the `pubkey` in `tauri.conf.json`. An attacker-served
installer without the matching updater private key fails signature
verification. The realistic failure mode is an accidental self-inflicted
rename, not a takeover.

