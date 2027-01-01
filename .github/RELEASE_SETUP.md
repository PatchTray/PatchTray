# Release setup

PatchTray has one public repository, `PatchTray/PatchTray`. It holds the source
code, the checks and the releases. This guide is for the people who publish
releases. It explains what installed apps rely on, what a release needs, how to
make one, and what to do when something goes wrong.

It is about the released app, in `src-tauri` and `src`. The next version, in
`src-rune`, has its own [packaging](../packaging/rune/README.md). The release
workflow does not build it yet.

## What a release is

Pushing a tag such as `vX.Y.Z` starts
[`beta-release.yml`](workflows/beta-release.yml). It builds PatchTray for
Windows, signs it, and publishes it in two places:

- as a [release of this repository](https://github.com/PatchTray/PatchTray/releases)
- in Cloudflare R2, behind `https://download.patchtray.io`

| File | What it is for |
| --- | --- |
| `PatchTrayInstaller.exe` | The online installer, for most people. It always installs the newest version. Also at `https://download.patchtray.io/PatchTrayInstaller.exe`. |
| `PatchTraySetup.exe` | The complete setup program of this version. It works offline, and installed apps update with it. |
| `PatchTray_X.Y.Z_x64_en-US.msi` | For installing on many computers, with `msiexec /qn`. |
| `latest.json` | Tells installed apps about this version. |
| `PatchTraySetup.exe.sig` | The updater signature of the setup program. |
| `installer-manifest-v1.json` | The installer feed. It tells the online installer which setup program is current. |
| `installer-manifest-v1.json.sig` | The signature of the feed. |
| `SHA256SUMS.txt` | Checksums, for checking a download. |

GitHub adds two archives with the source code to every release.

There are three kinds of signatures, and each has its own key:

| Signature | Covers | Made with |
| --- | --- | --- |
| Authenticode, the one that Windows shows | The app, the `.msi` and both installers | Azure Artifact Signing |
| Updater signature | `PatchTraySetup.exe` | The updater key |
| Feed signature | The installer feed | The feed key |

In the code, the online installer is called the *launcher*.

## What installed apps rely on

Versions that are already out depend on everything in this list, and nobody can
change them any more. So keep these things as they are.

- **The update address.** Every version since 0.4.2 looks for updates here:

  ```text
  https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json
  ```

  Keep the names of the organization and the repository, and keep the repository
  public. The same address is in `src-tauri/tauri.conf.json`. The release
  workflow stops before the build if it is not the address of the repository it
  runs in.
- **The release marked Latest.** The update address leads to its files, so it
  must be a version of PatchTray with a `latest.json`. Never mark a
  `launcher-v*` release as Latest, and never mark a version as a pre-release:
  GitHub leaves those out.
- **The files of old releases.** Don't replace or delete them. The checks of the
  online installer download some of them and compare their hashes.
- **The schema addresses.** Settings and presets have a `$schema` address under
  `https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/`. It
  leads straight to [`json_schema`](../json_schema) on `main`. Keep the folder,
  the file names and the name of the branch. A change on `main` reaches every
  version at once, so the schemas must also fit files from older versions.
- **The installer feed.** The online installer refuses a feed that expired more
  than 24 hours ago. A feed is valid for 90 days, and a workflow
  [renews it every week](#refresh-the-installer-feed).
- **The keys.** Installed apps only accept updates that are signed with the
  updater key. The online installer also knows the feed key and the identity
  behind the Authenticode certificate. The
  [trust policy](../installer/PHASE0_TRUST_POLICY.md) says what that means for
  changing one of them.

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

GitHub never shows a secret again. Keep a copy of every key and its password in a
safe place outside GitHub, and check now and then that you can still open it.
Without the updater key, installed apps can never update again.

| Environment | Holds | For |
| --- | --- | --- |
| `production-authenticode` | Variables `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`, `AZURE_ARTIFACT_SIGNING_ENDPOINT`, `AZURE_ARTIFACT_SIGNING_ACCOUNT`, `AZURE_CERTIFICATE_PROFILE` | Authenticode signing |
| `production-updater-signing` | Secrets `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | The updater signature |
| `production-feed-signing` | Secrets `INSTALLER_FEED_SIGNING_PRIVATE_KEY`, `INSTALLER_FEED_SIGNING_PRIVATE_KEY_PASSWORD` | The feed signature |
| `production-downloads` | Nothing. A job needs the name to ask for R2 credentials. | Publishing to R2 |
| `download-worker-infrastructure` | Secrets `STAGING_DEPLOY_HOOK_URL`, `PRODUCTION_DEPLOY_HOOK_URL` | Deploying the download Worker |
| `release-credential-infrastructure` | Secrets with the same two names, but other values | Deploying the credential broker |

The GitHub release needs no secret of its own. One job may write to this
repository, and it uses the `GITHUB_TOKEN` that GitHub gives to every run.

### GitHub settings

| Where | What |
| --- | --- |
| **Settings → General** | The repository is public, and its default branch is `main`. Pull requests can only be squash merged, because Cloudflare deploys every Worker when 20 or more commits reach `main` at once. |
| **Settings → Actions → General** | Workflows from forks require approval for all external contributors. The workflow permissions are read-only. |
| **Settings → Environments** | Each environment only allows the branch `main` and the tags `v*`. The two `-infrastructure` environments only allow `main`. |
| **Settings → Rules → Rulesets** | `main` only changes through a pull request with an approval, and nobody can force-push to it. Only the owner may bypass that. Only maintainers can create a `v*` tag, and nobody can move or delete one. |
| Organization **Settings → Actions → Runner groups** | This repository may use the Blacksmith runners. By default, GitHub keeps public repositories out. |
| Organization **Settings → GitHub Apps** | Each app only has the repositories that it needs. |

Every environment accepts `main`, so whoever can change `main` can also reach the
signing keys. That goes for apps as well as for people.

The workflows that a pull request starts use GitHub's own runners, a read-only
token and no secrets. But a pull request can change those workflows, also to ask
for another runner. So look at changes under `.github` before you approve a run
from a fork.

Some release jobs use [Blacksmith](https://www.blacksmith.sh) runners and a build
cache. Leave **Branch Protected Caches** on in the Blacksmith dashboard, so that
nothing from a pull request ends up in a release.

Environments can also have required reviewers. Don't add any to
`production-feed-signing` and `production-downloads`. The weekly refresh of the
feed needs both, and would wait for an approval that nobody gives.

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

### Cloudflare

Two Workers take part in a release:

| Worker | Address | What it does |
| --- | --- | --- |
| [Download Worker](../infra/downloads/README.md) | `download.patchtray.io` | Serves the files in R2. A small file there, `stable/v1.json`, says which feed is current. |
| [Credential broker](../infra/release-credentials/README.md) | `release-auth.patchtray.io` | Gives a release job R2 credentials that last 20 minutes at most and only work for the files of that release. The job proves what it is with a token from GitHub. |

No R2 credentials are stored in GitHub.

Each Worker has a staging and a production copy, which makes four projects in
Cloudflare Workers Builds.
[`workers-builds.bootstrap.json`](../infra/workers-builds.bootstrap.json) records
their settings. All four are connected to `PatchTray/PatchTray` and only build
`main`, never another branch.

To deploy a Worker, open **Actions**, choose **Deploy download Worker** or
**Deploy release credential broker**, and run the workflow on `main`. With
`production`, it deploys to staging first and then to production. Production only
accepts a new run, started by hand by the release owner. The
[trust policy](../installer/phase0-trust-policy.json) has the ID of that account
as `releaseOwnerGithubActorId`.

The broker knows this repository, its release workflows and their environment by
name. If you rename one of them, change the broker too, and deploy it before the
next release or refresh. Until then, it answers `403`.

The download Worker has to know the name of this repository too, and no workflow
checks that beforehand. It answers `503` for a feed from a repository that it does
not know. So deploy it before the broker, and never roll it back to a version from
before a rename.

## How the workflow works

1. **Build and Authenticode.** First it checks that the update address belongs to
   this repository, that the repository is public, and that the tag has no
   published release yet. Then it builds the app and signs from the inside out:
   the app and the `.msi`, the program inside the setup, the setup's engine, and
   the finished `PatchTraySetup.exe`.
2. **Updater signature.** It signs the setup program again, with the updater key,
   and writes `latest.json` and the feed.
3. **Feed signature.** It signs the feed with the feed key.
4. **Checks.** The code of the online installer has to accept the feed, the setup
   program and all their signatures. The workflow also fetches
   `PatchTrayInstaller.exe` and compares it with
   [`canonical-launcher-v2.json`](../installer/canonical-launcher-v2.json).
5. **R2.** It uploads the files to addresses that contain their SHA-256. It never
   overwrites a file. One that is already there must have the same bytes.
6. **GitHub release.** It creates the release for the tag that was pushed, uploads
   the files, and marks it as Latest. Then it downloads them again and compares
   them. *From here on, installed apps find the update.*
7. **Promotion.** It checks the public files, stores a permanent record, and
   points `stable/v1.json` to the new feed. It refuses a version that is not
   higher than the current one, and stops if something else has changed the file
   in the meantime. *From here on, the online installer installs the new version.*

Every release gets the same `PatchTrayInstaller.exe`. Don't build it again: a new
one needs its own number, review, signature and record.
`canonical-launcher-v1.json` is only there for the history.

### Signing: what is easy to break

- Don't sign `patchtray.exe` between `tauri build --no-bundle` and `tauri bundle`.
  Tauri changes the file right before packing it, and that breaks the signature.
  [`prepare-release.mjs`](../scripts/release/prepare-release.mjs) sets a
  `signCommand`, which Tauri runs at the right moment.
- That command is written as an object, with the full path of the script. Tauri
  splits a command written as text at every space, also inside quotes.
- Tauri also passes the DLLs of its WiX tools to that command.
  [`sign-artifact.ps1`](../scripts/release/sign-artifact.ps1) skips them.
- The workflow first signs a throwaway copy of the app. If that fails, the log
  shows the whole reason. Tauri would only say that the command failed.
- After packing, Tauri puts the unsigned `patchtray.exe` back. That is why
  [`verify-signed-msi.ps1`](../scripts/release/verify-signed-msi.ps1) checks the
  app inside the `.msi`.
- `installer/build.ps1 -PrepareOnly` prepares the files of the setup program and
  stops, so that `PatchTrayInstaller.dll` can be signed. `-SkipPublish` then
  builds the setup from those files. Without either of them, the script does
  everything at once. That is for local builds.
- The signing tool may only use the sign-in of the Azure CLI. Otherwise it tries
  other sources first, and stops at one that does not work on the runner.

## Cut a release

1. **Test.** The workflow does not run the tests of the app. Run the ones for
   `src-tauri`, `src` and `src-cpp` yourself, as described in
   [Test your change](../CONTRIBUTING.md#test-your-change). Also
   [try an update by hand](#windows-updater-install-behavior).
2. **Set the version.** It has to be higher than every version before it. Only
   `X.Y.Z` works, without an ending such as `-beta.1`.

   ```powershell
   npx tsx scripts/bump-version.ts X.Y.Z
   ```

   This changes `package.json`, `package-lock.json`, `src-tauri/Cargo.toml`,
   `src-tauri/Cargo.lock` and `src-tauri/tauri.conf.json`. The workflow stops if
   they don't match. Merge the change into `main`.
3. **Check the workflow on your computer.** You need one finished release build,
   for example from `npm run tauri -- build`.

   ```powershell
   npm run test:workflow
   ```

   This checks all workflow files, runs the tests of the release scripts, and has
   Tauri pack your build into an `.msi` with a stand-in for the Azure signer. It
   compiles no Rust and does not contact Azure.
4. **Rehearse.** Open **Actions → Beta release → Run workflow** and run it on
   `main`. This builds and signs everything and checks what would be published.
   It never publishes. Its files stay with the run for up to 30 days, and anybody
   who is signed in to GitHub can download them.
5. **Push the tag, and only the tag.** Do this on an up-to-date `main`.

   ```powershell
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

   Don't create the release on GitHub's website. It would be marked as Latest
   without any files, and installed apps could not look for updates until it is
   gone.
6. **Look at the result.** The release is marked as Latest and has all the files
   [listed above](#what-a-release-is). An older version finds the update, and the
   online installer offers the new version.

## If a release fails

Open the run under **Actions** and find the job that failed.

| What happened | What to do |
| --- | --- |
| A download, a runner or a service failed | Choose **Re-run failed jobs** within 7 days. Finished jobs keep their files. Don't choose **Re-run all jobs**, because that makes new files. |
| The code needs a fix, and no release is out yet | Fix it on `main`, set a higher version and push a new tag. Leave the old tag where it is. |
| The release is out, but the last job failed | Installed apps already get the new version. The online installer still installs the one before. Fix the cause and choose **Re-run failed jobs**. That runs the same code again, so if the code itself needs a fix, publish a higher version instead. |
| A draft of the release is left over, because a job was stopped | Delete the draft, then choose **Re-run failed jobs**. |
| The first job says that the tag already has a published release | If somebody made it on GitHub's website, delete that release, keep the tag, and choose **Re-run failed jobs**. If all jobs ran again after the release was out, publish a higher version. |

## Refresh the installer feed

[`refresh-installer-feed.yml`](workflows/refresh-installer-feed.yml) runs every
Monday at 03:17 UTC. It downloads the current feed and setup program and checks
their signatures, publisher, hashes and version again. They also have to belong to
the release marked as Latest. Then it signs and publishes a new feed for the same
setup program, which is valid for another 90 days. If one of these checks fails,
it signs nothing, and the current feed stays.

To run it by hand, open **Actions → Refresh stable installer feed → Run
workflow** and choose `main`. You need to do that in two cases:

- **The feed has expired.** A day later, the online installer stops working, and
  only `PatchTraySetup.exe` still installs PatchTray. The weekly run fails, so that
  somebody notices. Only a run by hand renews an expired feed, and it still checks
  everything else.
- **GitHub has switched the workflow off.** It does that with scheduled workflows
  of a public repository after 60 days without activity. Choose
  **Enable workflow** first.

Both Workers have to [know this repository by its current name](#cloudflare).

## Emergencies

Never overwrite or delete a published file, a feed or a record. Stop what is
running, and then go forward.

- **A version has a serious fault.** Publish a fixed one with a higher number.
  Until it is out, you can mark the release before it as Latest, and installed
  apps no longer offer the faulty one. The online installer keeps installing it,
  because the workflows never go back to an older version. It also remembers the
  newest version it has seen on a computer, so an older feed would not help
  everyone.
- **Somebody else may have a signing key.** Switch off **Beta release** and
  **Refresh stable installer feed**, and remove the key from its environment.
  Keep all signed files and records. The
  [trust policy](../installer/PHASE0_TRUST_POLICY.md#key-custody-and-incidents)
  says what comes next for each key.
- **Somebody else may have access to the broker or to R2.** Switch off the same
  two workflows. Revoke the parent R2 tokens in Cloudflare, which ends every
  credential made from them. Deploy the broker again from reviewed code, with new
  tokens. Then compare the stored files and records with what was published. Never
  publish around the broker, for example in the Cloudflare dashboard.

## Windows updater install behavior

When somebody installs an update, PatchTray downloads `PatchTraySetup.exe`,
checks its signature, stops the audio, and hands the file to the Tauri updater.
On Windows, the updater starts the setup program and ends PatchTray in the same
moment. PatchTray never learns whether the setup program really started.

So it writes down beforehand that an update is under way. If the old version
starts again, it knows that the update was interrupted and says so. It does not
count this as a failed start of the new version.

No automatic test installs a real update. Try these by hand before a release:

- an update from an older version while audio runs and plug-in windows are open
- a download that is interrupted, and a setup program that cannot start

## Microsoft Store packaging

`src-tauri/tauri.microsoftstore.conf.json` has the publisher and the offline
WebView2 installer for the Microsoft Store. Use it only for the installer that is
submitted through Partner Center. A normal release leaves it out, because it
makes the download much bigger.

Build it in the same two steps as the workflow: `tauri build --no-bundle
--no-sign`, then `tauri bundle --bundles msi` with both the release overlay and
the Store file merged in. Don't pass `--no-sign` to the second command, or Tauri
skips the `signCommand`. Submit an HTTPS address that contains the version and
never changes, and keep the updater argument in `src-tauri/tauri.conf.json` at
`/passive`.
