# Beta release setup

Pushing a stable `vX.Y.Z` tag runs `.github/workflows/beta-release.yml`. It
builds an unsigned Windows MSI and publishes a normal GitHub release labelled
as beta.

The release contains the same updater assets as v0.2.0: the MSI, MSI `.sig`,
`latest.json`, and `SHA256SUMS.txt`. The MSI is intentionally unsigned, so
Windows may display an Unknown Publisher warning. The `.sig` is only for the
Tauri updater to verify the downloaded MSI.

## Repository secrets

| Name | Value |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | Existing Tauri updater private-key content. Do not generate or commit it here. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Password for that updater key; an empty secret is valid only for an unencrypted key. |

Create a beta release by pushing the version tag after committing the same
version in the application files:

```text
git tag v0.3.0
git push origin v0.3.0
```
