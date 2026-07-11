# Release setup

The beta workflow is manual, unsigned, and needs no signing or updater values.
It requires a SemVer prerelease such as `0.2.0-beta.1` and publishes under the
separate `beta-v0.2.0-beta.1` tag namespace.
Production runs for stable `vX.Y.Z` tags in the protected `production`
environment. The tag version is validated and applied through a temporary
Tauri config overlay; no release config or key is committed.

## Repository variables

| Name | Value |
| --- | --- |
| `TAURI_UPDATER_PUBLIC_KEY` | Tauri-generated base64 public-key value used by `plugins.updater.pubkey` (not a path or decoded minisign text). |
| `TAURI_UPDATER_ENDPOINT` | `https://github.com/CyR1en/PatchTray/releases/latest/download/latest.json` |
| `AZURE_ARTIFACT_SIGNING_ENDPOINT` | The account endpoint from Azure, including `https://` (for example `https://eus.codesigning.azure.net/`). |
| `AZURE_ARTIFACT_SIGNING_ACCOUNT` | Azure Artifact Signing account name. |
| `AZURE_CERTIFICATE_PROFILE` | Azure certificate profile name. |

## Production environment secrets

| Name | Value |
| --- | --- |
| `AZURE_CLIENT_ID` | Entra application/client ID used by GitHub OIDC. |
| `AZURE_TENANT_ID` | Entra tenant ID. |
| `AZURE_SUBSCRIPTION_ID` | Azure subscription containing the signing account. |
| `TAURI_SIGNING_PRIVATE_KEY` | Existing Tauri updater private-key content. Do not generate or commit it here. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Password for that updater key (an empty secret is allowed only if the existing key has no password). |

Grant the Entra identity the **Artifact Signing Certificate Profile Signer**
role on the certificate profile. Add an Entra federated credential for the
GitHub `production` environment; its subject is
`repo:CyR1en/PatchTray:environment:production`. Protect that GitHub environment
with the desired reviewer/tag rules, and store all secrets above on that
environment so neither the build nor publish job can receive them.

Create a production release by pushing a stable version tag, for example:

```text
git tag v0.2.0
git push origin v0.2.0
```

The unprivileged build job creates the executable. The protected signing job
Authenticode-signs that executable before MSI bundling, signs the MSI through
Azure, refreshes the Tauri updater signature over the signed MSI, decodes the
Tauri formats, and verifies the final bytes with pinned minisign 0.8.0 before
staging. A separate write-only publishing job publishes the MSI, `.sig`,
`SHA256SUMS.txt`, and `latest.json`.

## Windows updater install behavior

On Windows, `tauri-plugin-updater`'s `Update::install(bytes)` launches the
downloaded MSI via `ShellExecute` and the updater exits the running process
synchronously. `install` does **not** return on a successful Windows install,
so launch failures cannot be observed or surfaced by the Rust install command
after the call. The PatchTray install command therefore treats any return from
`install` (success or error) as an interruption: it marks the update sentinel
`Interrupted` and exits. The authoritative recovery signal is the
source-version restart path — if the old version starts again after an update
attempt, `evaluate_startup` classifies the boot as interrupted without
incrementing a target-boot failure count.

Because the installer launch result is not observable on Windows, the
following remain manual release gates:

- A protected production dry run of the full workflow.
- A manual Windows upgrade test with active ASIO and open VST3 editor windows.
- A failed-download and failed-installer-launch smoke test.
