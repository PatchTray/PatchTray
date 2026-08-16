# Launcher v1 Phase 0 trust policy

This is the canonical review record for the values that launcher v1 will later
compile. The machine-readable companion is `phase0-trust-policy.json`.

## Frozen decisions

- The first feed release and launcher v1 compiled floor is **0.5.6**. Builds
  through 0.5.5 remain on the existing GitHub updater path and cannot be selected
  by the new launcher.
- The x64 launcher requires Windows build **10.0.19044** or newer, and the
  installed edition must still receive Microsoft security updates through its
  normal, LTSC, or ESU channel. This includes Windows 10 Enterprise LTSC 2021
  while rejecting older Windows 10 builds.
- The Burn `Manufacturer="CyR1en"` value is intentionally retained for launcher
  v1 as historical product/ARP branding. It is not a trust anchor and must not
  be presented as the certificate subject. Windows trust displays `Ethan
  Bacurio`; launcher policy requires Windows trust plus the production Artifact
  Signing durable-identity EKU and treats the normalized subject as diagnostic
  only.
- Production download and broker endpoints are fixed to
  `download.patchtray.io` and `release-auth.patchtray.io`. Their staging peers
  are `download-staging.patchtray.io` and
  `release-auth-staging.patchtray.io`.

Microsoft records Windows 10 LTSC 2021 as build 19044 and Windows 10 22H2 as
19045. The Windows 11 matrix follows builds 22631 (23H2), 26100 (24H2), and
26200 (25H2). Recheck servicing status immediately before a launcher release;
changing the compiled minimum is a launcher-generation policy change, not a
routine feed change:

- <https://learn.microsoft.com/windows/release-health/release-information>
- <https://learn.microsoft.com/windows/release-health/windows11-release-information>

## Publisher anchor and evidence

The compiled publisher anchor is the exact production Azure Artifact Signing
durable-identity EKU:

```text
1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704
```

The diagnostic normalized subject is:

```text
CN=Ethan Bacurio, O=Ethan Bacurio, L=Denver, S=CO, C=US, PostalCode=80231
```

`trust-fixtures/artifact-signing-evidence.json` records two valid public release
artifacts signed by separate short-lived certificates, with different
thumbprints, serial numbers, issuers, and daily validity windows. The checked-in
DER fixtures contain the same durable identity. Validate them with:

```powershell
./installer/trust-fixtures/verify-artifact-signing.ps1
```

Leaf thumbprints, public keys, Microsoft intermediates, roots, timestamp
certificates, and PE version-resource strings are explicitly not pinned.

## Key custody and incidents

The key registry in `phase0-trust-policy.json` is authoritative for public key
IDs and storage. The checked-in public-key envelopes are validated independently
from all private custody material with:

```powershell
./installer/trust-fixtures/verify-phase0-keys.ps1
```

Private material is never committed or printed. The Phase 0 key ceremony on
2026-08-14 generated and signature-tested the three new installer feed and
recovery keys, and imported and registered the pre-existing active updater key.
Their frozen IDs are:

| Purpose | Key ID | State |
| --- | --- | --- |
| launcher feed active | `E8789DFBA32A981A` | active; protected CI environment and encrypted operator recovery |
| launcher feed emergency | `6101711CCD385885` | encrypted operator custody outside CI |
| updater active | `ED033C690E578AE8` | active; protected CI environment and encrypted operator recovery |
| updater recovery | `C697C4189A26B73A` | dormant encrypted operator custody outside CI |

- The active feed key is available only to the protected
  `production-feed-signing` GitHub environment. Its encrypted operator recovery
  copy is outside the repository. Rotate it for a new launcher generation or
  immediately after suspected disclosure; launcher v1 cannot silently forget a
  compiled key.
- The emergency feed key remains outside CI in encrypted operator custody. A
  lost active key triggers an approved emergency-feed signing procedure. A
  suspected active-key compromise freezes publication before emergency use.
- The active updater key is the existing Tauri updater verification key from
  `src-tauri/tauri.conf.json`, matching key ID `ED033C690E578AE8`. It was
  imported and registered on 2026-08-14 using CI secret `TAURI_SIGNING_PRIVATE_KEY`
  and password secret `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
- The updater recovery key remains dormant and outside CI. Losing or
  compromising the live updater key is a release-stop incident; historical
  installed clients require a separately planned transition.
- Ethan Bacurio is the primary release owner and incident commander. A
  credential-broker deployer compromise is treated as R2 parent-credential
  compromise: freeze promotion, revoke every configured parent credential,
  redeploy reviewed code, and audit immutable objects and channel records.

## Release authority separation

| GitHub environment | Sole authority |
| --- | --- |
| `production-authenticode` | Azure Artifact Signing OIDC variables |
| `production-updater-signing` | Existing Tauri updater private key |
| `production-feed-signing` | Active installer-feed private key |
| `production-downloads` | OIDC permission to request release/channel sessions |
| `launcher-freeze` | Approved launcher signing/upload and private-symbol custody ceremony |
| `download-worker-infrastructure` | Per-Worker download Deploy Hooks only |
| `release-credential-infrastructure` | Per-Worker broker Deploy Hooks and approved secret rotation only |
| `downloads-staging` | Disposable staging proof OIDC identity |

Phase 4 pins the oldest upgrade fixtures to the public v0.4.2 MSI and v0.4.3
Burn bundle, including their GitHub release SHA-256 digests, in
`phase0-trust-policy.json`.

The two infrastructure workflows have different environment-scoped secrets,
Cloudflare Deploy Hooks, Worker names, routes, and responsibilities. Cloudflare
Workers Scripts API tokens are account-scoped, so they are not exposed to
GitHub. Instead, each GitHub secret is a Workers Builds Deploy Hook tied to one
Worker and `main`; the separately named build token remains inside Cloudflare.
The reviewed build settings and deliberately unmatched automatic-build watch
path are recorded in `infra/workers-builds.bootstrap.json`. Normal release jobs
can deploy neither Worker family, and an exposed hook for one family cannot
trigger the other. R2 parent credentials live only as broker Worker secrets;
release jobs receive locally signed sessions with one bucket, exact paths,
`PutObject`/`HeadObject`/`GetObject`, and a bounded lifetime.

All four Workers Builds tokens use the same tested minimum dashboard policy:

| Resource | Permission | Level | Scope |
| --- | --- | --- | --- |
| Account | Workers R2 Storage | Edit | PatchTray Cloudflare account |
| Account | Workers Scripts | Edit | PatchTray Cloudflare account |
| Account | Account Settings | Read | PatchTray Cloudflare account |
| User | Memberships | Read | Current Cloudflare user |
| User | User Details | Read | Current Cloudflare user |
| Zone | Workers Routes | Edit | `patchtray.io` only |

Cloudflare cannot restrict Workers Scripts permission to one Worker. The four
tokens therefore remain separated by Workers Builds project, Worker, Deploy
Hook, GitHub environment, and exact-commit activation probe. On 2026-08-14,
each narrowed token completed its corresponding staging or production deploy
and live probe before Phase 0 was accepted.

The private repository remains on GitHub Free, where required environment
reviewers are unavailable. Each production path therefore accepts only a fresh
`workflow_dispatch` on `main` whose immutable `github.actor_id` is `20752426`
(`CyR1en` is diagnostic only). Reruns fail closed and require a new dispatch.
This is an owner authorization, not independent dual control; adopting an
independent-review policy later requires a deployment gate that supports it for
private repositories.

## Phase 4 qualification target

Launcher v1's initial publication gate is a signed-chain smoke qualification on
Windows 11 25H2 (build 26200) x64. The compiled minimum remains Windows 10 build
19044, but Windows 10, older Windows 11, LTSC, enterprise-policy, proxy, upgrade,
and maintenance combinations are not prequalified for this first rollout. They
remain supported targets and are handled through the offline installer fallback
and post-launch compatibility reports.

The committed qualification record must identify the exact signed candidate and
prove valid Authenticode, a clean Defender scan, bare launch against the live
production feed, arrival at Burn's consent UI, cancellation without installation,
and cleanup of a launcher-cancelled partial download. It must not claim coverage for a Windows
version or scenario that was not exercised. ARM64 and Windows 11 26H1 ARM-only
devices remain outside launcher v1's x64 scope.
