# Release setup

PatchTray has one public repository, `PatchTray/PatchTray`. It holds the source
code, the checks and the releases. This guide is for the people who publish
releases. It explains what installed apps rely on, what a release needs, how to
make one, and what to do when something goes wrong.

## What a release is

Pushing a tag such as `vX.Y.Z` starts [`release.yml`](workflows/release.yml). It
builds PatchTray for Windows, signs it, and publishes it as a
[release of this repository](https://github.com/PatchTray/PatchTray/releases).

| File | What it is for |
| --- | --- |
| `PatchTraySetup.exe` | The installer. The website always links to the newest file with this name. |
| `PatchTray-X.Y.Z-windows-x64-setup.exe` | The same file again. Installed apps update with this one. |
| `PatchTray-X.Y.Z-windows-x64-setup.exe.sig` | Its update signature |
| `PatchTray-X.Y.Z-windows-x64-portable.zip` | The same app without an installer |
| `latest.json` | Tells installed apps about this version |
| `SHA256SUMS.txt` | Checksums, for checking a download |

GitHub adds two archives with the source code to every release.

There are two kinds of signatures, and each has its own key:

| Signature | Covers | Made with |
| --- | --- | --- |
| Authenticode, the one that Windows shows | The app, PatchTray Voice, the installer and the uninstaller | Azure Artifact Signing |
| Update signature | The installer | The update key |

## What installed apps rely on

Versions that are already out depend on everything in this list, and nobody can
change them any more. So keep these things as they are.

- **The update address.** Every version since 0.4.2 looks for updates here, and
  reads the entry `windows-x86_64`:

  ```text
  https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json
  ```

  Keep the names of the organization and the repository, and keep the repository
  public.
- **The release marked Latest.** The update address leads to its files, so it
  must be a version of PatchTray with a `latest.json`. Never mark a
  `launcher-v*` release or a pre-release as Latest.
- **The files of old releases.** Don't replace or delete them.
- **The update key.** Installed apps only accept updates that are signed with it.
  They have its public half built in, which is
  [`publisher.pub`](../packaging/rune/updates/publisher.pub).
- **The schema addresses.** Settings and presets have a `$schema` address under
  `https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/`. It
  leads straight to [`json_schema`](../json_schema) on `main`. Keep the folder,
  the file names and the name of the branch. A change on `main` reaches every
  version at once, so the schemas must also fit files from older versions.

### Old addresses

| Version | Looks for updates in |
| --- | --- |
| 0.4.2 and newer | `PatchTray/PatchTray` |
| 0.4.1 and older | `CyR1en/PatchTray` or `CyR1en/PatchTray-Releases` |

GitHub forwards the two `CyR1en` addresses to the old release repository. As long
as it exists, those versions can still update, and use the new address afterwards.
The old addresses end when that repository is deleted. From then on, 0.4.1 and
older find no updates, and people have to install a newer version by hand.

**Never create a repository under an old name**, such as `CyR1en/PatchTray`,
`CyR1en/PatchTray-Releases` or `PatchTray/PatchTray-Source`. GitHub stops
forwarding an address as soon as a new repository takes it. Old apps, links and
clones would then end up in the wrong place.

## What a release needs

### Secrets and variables

They are all under **Settings → Environments**. A job can only read the
environment that it names, so don't copy a key to another environment or to the
secrets of the whole repository.

GitHub never shows a secret again. Keep a copy of the update key and its password
in a safe place outside GitHub, and check now and then that you can still open it.
Without that key, installed apps can never update again.

| Environment | Holds | For |
| --- | --- | --- |
| `production-authenticode` | Variables `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`, `AZURE_ARTIFACT_SIGNING_ENDPOINT`, `AZURE_ARTIFACT_SIGNING_ACCOUNT`, `AZURE_CERTIFICATE_PROFILE` | Authenticode signing |
| `production-updater-signing` | Secrets `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | The update signature |

The two secrets got their names from the earlier app, which was made with Tauri.

The GitHub release needs no secret of its own. One job may write to this
repository, and it uses the `GITHUB_TOKEN` that GitHub gives to every run.

### GitHub settings

| Where | What |
| --- | --- |
| **Settings → General** | The repository is public, and its default branch is `main`. |
| **Settings → Actions → General** | Workflows from forks require approval for all external contributors. The workflow permissions are read-only. |
| **Settings → Environments** | Each environment only allows the branch `main` and the tags `v*`. |
| **Settings → Rules → Rulesets** | `main` only changes through a pull request with an approval, and nobody can force-push to it. Only the owner may bypass that. Only maintainers can create a `v*` tag, and nobody can move or delete one. |
| Organization **Settings → GitHub Apps** | Each app only has the repositories that it needs. |

Both environments accept `main`, so whoever can change `main` can also reach the
signing keys. That goes for apps as well as for people.

All workflows use GitHub's own runners. The one that a pull request starts has a
read-only token and no secrets. But a pull request can change the workflows. So
look at changes under `.github` before you approve a run from a fork.

### Azure Artifact Signing

`AZURE_CLIENT_ID` names an app registration in Microsoft Entra. It has the role
**Artifact Signing Certificate Profile Signer** on the certificate profile, and
no client secret. The workflow signs in with a federated credential instead:

| Field | Value |
| --- | --- |
| Issuer | `https://token.actions.githubusercontent.com` |
| Subject | `repo:PatchTray@309547892/PatchTray@1286877003:environment:production-authenticode` |
| Audience | `api://AzureADTokenExchange` |

The numbers are the permanent IDs of the organization and the repository. The
names count as well, so renaming one of them needs a new credential. This command
shows the first part of the subject as `sub_claim_prefix`:

```text
gh api repos/PatchTray/PatchTray/actions/oidc/customization/sub
```

## How the workflow works

1. **Build and package.** First it checks that the tag and `Cargo.toml` name the
   same version, that it is newer than the current release, and that it has
   release notes. Then it builds the app, tests it, signs everything, makes the
   installer and the ZIP, and compares the two. At the end it installs PatchTray
   on the runner, starts its engine and uninstalls it again.
2. **Sign the update.** It signs the installer with the update key, writes
   `latest.json` and the checksums, and checks them the way the app does.
3. **Publish.** It creates the release for the tag, uploads the files and marks
   the release as Latest. *From here on, installed apps find the update.*
4. **Compare with what everyone gets.** It downloads every file again and
   compares it with what was made.

The scripts behind it also work on your own computer. Their guide is in
[`packaging/rune`](../packaging/rune/README.md).

A version with an ending, such as `0.7.0-beta.1`, becomes a pre-release. It never
becomes Latest, so no installed app is offered it.

### Signing: what is easy to break

- The app only accepts the PatchTray Voice whose checksum it has built in, and
  signing changes a file. So `package.ps1 -Sign` signs the effect first and then
  builds the app again with the signed one.
- The update signature covers the name of the installer and every byte. Sign with
  Azure first, and don't change or rename the file afterwards.
- GitHub's proof of identity is only valid for a few minutes. That is why the
  workflow signs in to Azure after the long build.
- The signing tool may only use the sign-in of the Azure CLI. Otherwise it tries
  other sources first, and stops at one that does not work on the runner.
- The workflow first signs a throwaway copy of the app. If Azure refuses, the log
  shows it there.

## Cut a release

1. **Test.** [Checks](https://github.com/PatchTray/PatchTray/actions/workflows/checks.yml)
   has to pass on `main`. Then try what it cannot: the steps in
   [Before a release](../docs/rune.md#before-a-release), the
   [installer](../packaging/rune/README.md#test), and an
   [update from an older version](#how-an-update-reaches-people).
2. **Set the version** in `Cargo.toml`. It has to be higher than every version
   before it. Then run this, which writes it into `Cargo.lock`:

   ```powershell
   cargo update --workspace
   ```

   In [`RELEASE_NOTES.md`](../RELEASE_NOTES.md), change the heading
   `## Next version` to `## X.Y.Z`. This section becomes the text of the release.
   Installed apps show its first 4,000 characters, without formatting. Merge both
   changes into `main` and wait for the checks.
3. **Rehearse.** Open **Actions → Release → Run workflow** and run it on `main`.
   It does everything but publish. Its files stay with the run for a week, and
   anybody who is signed in to GitHub can download them.
4. **Push the tag, and only the tag.** Do this on an up-to-date `main`.

   ```powershell
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

   Don't create the release on GitHub's website. It would be marked as Latest
   without any files, and installed apps could not look for updates until it is
   gone.
5. **Look at the result.** The release is marked as Latest and has all the files
   [listed above](#what-a-release-is). An older version finds the update, and the
   website offers the new version.

Without a tick at **Sign the files**, a rehearsal needs neither Azure nor the
update key. Its files have no Windows signature, and no installed app accepts
them as an update.

## If a release fails

Open the run under **Actions** and find the job that failed.

| What happened | What to do |
| --- | --- |
| A download, a runner or a service failed | Choose **Re-run failed jobs** within 7 days. Finished jobs keep their files. |
| The code needs a fix, and no release is out yet | Fix it on `main`, set a higher version and push a new tag. Leave the old tag where it is. |
| A draft of the release is left over, because a job was stopped | Delete the draft, then choose **Re-run failed jobs**. |
| The first job says that the version is published already | If somebody made the release on GitHub's website, delete that release, keep the tag, and choose **Re-run failed jobs**. Otherwise it is out, and there is nothing to do. |
| The last job says that a file differs | Mark the release before it as Latest. Then find the cause and publish a higher version. |

## How an update reaches people

- **Version 0.5.7 and older** look for a new version by themselves. If somebody
  wants it, the app downloads the installer, checks its signature, stops the
  audio, starts the installer and closes. The installer puts the new app beside
  the old one, which stays installed until somebody removes it.
- **Version 0.6 and newer** look only when somebody asks, or regularly if they
  switched that on. The app downloads and checks the installer and saves it where
  they choose. It never starts it. [Updates](../packaging/rune/updates/README.md)
  has the details.

The workflow starts the installer the way 0.5.7 does, but it does not run 0.5.7
itself. Try these by hand before a release:

- an update from 0.5.7 while audio runs and plug-in windows are open
- an update from the version before this one
- a download that is interrupted

## Emergencies

Never replace a published file. Stop what is running, and then go forward.

- **A version has a serious fault.** Publish a fixed one with a higher number.
  Until it is out, mark the release before it as Latest. Installed apps then no
  longer offer the faulty one, and the website links to the older one.
- **Somebody else may have the update key.** Disable the workflow **Release** and
  remove the key from its environment. The key alone is not enough to reach
  anybody, because installed apps only look at the release marked as Latest here.
  So check who can publish in this repository. A new key only works in versions
  that have it built in. One last update with the old key can bring it to
  installed apps, and everybody else has to install a newer version by hand.
- **Somebody else may be able to sign with the certificate.** Disable the
  workflow, delete the federated credential in Microsoft Entra, and revoke the
  certificate in Azure Artifact Signing.
