# Evergreen Online Installer Specification

**Status:** Proposed

**Target:** Windows x64

**Public artifact:** `PatchTrayInstaller.exe`

**Versioned install payload:** `PatchTraySetup.exe`

**Last updated:** 2026-08-12

## 1. Decision

PatchTray will add a small, stable, Authenticode-signed online installer named
`PatchTrayInstaller.exe`. This executable is the primary consumer download and
is built, signed, timestamped, and published once for each launcher generation.
Normal PatchTray releases do not rebuild or re-sign it.

The stable launcher does not install PatchTray itself. It acquires the current
versioned `PatchTraySetup.exe`, authenticates it through independent release and
Windows trust mechanisms, then starts it without command-line arguments. The
existing Burn bundle remains the only component that owns installation,
elevation, user consent, progress, Add/Remove Programs registration, repair,
uninstall, upgrade behavior, and post-install application launch.

Every normal release continues to produce and sign all current artifacts:

- the installed `patchtray.exe` and other project-owned executable payloads;
- the Tauri-generated MSI;
- the managed Burn bootstrapper assembly;
- the detached Burn engine;
- the final versioned Burn bundle, `PatchTraySetup.exe`; and
- the Tauri updater signature for `PatchTraySetup.exe`.

The stable launcher changes the browser-facing acquisition path. It does not
remove any existing release-signing or updater security control.

## 2. Context

The current Burn bundle embeds the release-specific signed MSI with
`Compressed="yes"`; its bundle version, manifest, payload hashes, application
payloads, and Authenticode signature therefore change on every release. That
behavior is correct for an offline versioned installer, but it gives each public
download a new file hash.

Microsoft Defender SmartScreen considers both publisher reputation and exact
file-hash reputation. Consistent signing can preserve publisher reputation, but
a newly built bundle always has a new hash. A byte-for-byte stable public
launcher allows one file hash to accumulate download history while the actual
application and installer payloads continue to change and remain fully signed.

The current architecture has several constraints that this design preserves:

- `latest.json` points at the versioned Burn bundle, not the bare MSI, because
  installing a bare MSI over a bundle-owned installation makes Burn and Windows
  Installer registration incoherent.
- The Tauri updater verifies the bundle's updater signature before installation.
- Burn owns a single visible ARP entry and hides its chained MSI dependency.
- The Burn bootstrapper already supports clean install, major upgrade, repair,
  uninstall, cancellation, files-in-use handling, passive/silent updater runs,
  and relaunching PatchTray in the signed-in user's session.
- Authenticode signing is performed from the inside out, and all relevant
  signatures use RFC 3161 timestamps.

This specification extends those contracts rather than replacing them.

## 3. Goals

The implementation must:

1. Make one immutable signed executable the primary browser-facing Windows
   download across ordinary PatchTray releases.
2. Preserve the existing signed Burn bundle as the install and OTA payload.
3. Ensure no downloaded code executes until all required integrity,
   authenticity, publisher, and version checks pass.
4. Preserve the current Burn install, upgrade, maintenance, ARP, and relaunch
   behavior without duplicating it in the launcher.
5. Require no .NET, WebView2, PowerShell, package manager, or previously
   installed PatchTray runtime before the launcher can run.
6. Run without elevation until the verified Burn bundle requests the existing
   installation elevation.
7. Continue to support the standalone versioned Burn bundle as an offline
   fallback and the MSI as an enterprise deployment artifact.
8. Make normal release automation incapable of accidentally rebuilding,
   modifying, or re-signing the canonical launcher.
9. Fail closed with clear recovery guidance when metadata or payload
   verification fails.
10. Keep the launcher useful across hosting migrations by compiling a
    PatchTray-owned stable endpoint rather than a repository-specific endpoint.

## 4. Non-goals

Version 1 of the launcher will not:

- replace Burn, Windows Installer, or the Tauri updater;
- install a permanently embedded old PatchTray version and immediately update it;
- dynamically chain an unpinned MSI as a Burn remote payload;
- provide offline installation;
- register itself in Add/Remove Programs;
- repair, uninstall, or directly modify an installed PatchTray instance;
- silently install PatchTray for enterprise automation;
- request administrator privileges itself;
- guarantee a particular SmartScreen decision on every Windows machine;
- suppress Windows Defender, Smart App Control, UAC, or enterprise policy;
- self-update in place;
- add client analytics, a machine identifier, or remote crash reporting; or
- solve key recovery for every already-installed historical PatchTray client.

Enterprise automation continues to use the signed MSI or signed versioned Burn
bundle. Store distribution remains a separate channel.

## 5. Terminology

| Term | Meaning |
| --- | --- |
| Stable launcher | The canonical `PatchTrayInstaller.exe` downloaded by a user. It is a distinct artifact from the managed Burn BA `PatchTrayInstaller.dll` embedded in the versioned bundle; release tooling and documentation must use the full filename to disambiguate the two. |
| Managed Burn BA | The existing managed Burn bootstrapper assembly, built as `PatchTrayInstaller.dll` and embedded in the versioned bundle. Its name is fixed by current WiX output and it has no relation to the stable launcher executable. |
| Launcher generation | A deliberately published launcher line such as v1. A new generation has a new file hash and reputation history. |
| Versioned bundle | The release-specific signed `PatchTraySetup.exe` built by WiX Burn. |
| Feed | Signed metadata describing the current stable versioned bundle. |
| Feed signature | Detached Minisign-compatible signature over the exact feed bytes, made with a launcher-feed key. |
| Feed ID | The lowercase SHA-256 of the exact `manifest.json` bytes. |
| Channel pointer | Small mutable object that names the production feed ID. It is routing metadata, not a trust root. |
| Delivery Worker | Read-only Cloudflare Worker that exposes the approved public URL surface and reads private R2 buckets. |
| Updater signature | The existing Tauri/Minisign signature over the exact versioned bundle bytes. |
| Canonical launcher | The one signed and timestamped byte sequence approved for public distribution for a launcher generation. |
| Handoff | Successful creation of the verified versioned Burn process. It does not mean installation has completed. |

## 6. Architecture

```text
PatchTray website or GitHub release
  |
  | browser download; same filename and same bytes across app releases
  v
PatchTrayInstaller.exe                         stable launcher, asInvoker
  |
  | HTTPS GET fixed first-party feed URL
  v
installer/v1/manifest.json + detached signature
  |
  | verify feed signature, schema, expiry, version, and URL policy
  v
versioned PatchTraySetup.exe                   private random temp directory
  |
  | verify size + SHA-256
  | verify Tauri updater signature
  | verify Authenticode trust + expected publisher
  | verify Burn file/bundle version
  v
CreateProcessW(PatchTraySetup.exe)             no untrusted arguments
  |
  v
Existing branded Burn installer
  |
  | consent, UAC, install/upgrade, ARP, launch
  v
Installed PatchTray
  |
  | future releases
  v
Existing Tauri OTA updater -> versioned PatchTraySetup.exe
```

### 6.1 Ownership boundaries

The stable launcher owns only:

- single-instance coordination;
- feed download and validation;
- payload download and cryptographic verification;
- a small acquisition progress/error UI;
- secure temporary storage;
- starting the verified versioned bundle; and
- local diagnostic logging.

The versioned Burn bundle continues to own:

- install consent;
- elevation and UAC ownership;
- MSI planning and execution;
- close-app/files-in-use behavior;
- rollback and cancellation during apply;
- ARP registration and cached bundle state;
- repair and uninstall;
- install result UI; and
- launching PatchTray after a successful interactive install.

The installed application and Tauri updater continue to own:

- background and manual update checks;
- update availability UX;
- safe audio-engine teardown;
- updater payload verification;
- silent/passive update installation;
- interrupted-update state; and
- post-update health and recovery checks.

No component may partially assume another component's responsibilities.

### 6.2 Delivery and publication planes

The public download service separates release publication from download
serving:

```text
GitHub Actions release jobs
  |
  | short-lived, bucket-scoped S3 credentials
  | immutable PUTs first; one channel-pointer PUT last
  v
private Cloudflare R2 buckets
  |
  | read-only R2 bindings
  v
Cloudflare Worker on download.patchtray.io
  |
  | strict GET/HEAD routes only
  v
browser, stable launcher, updater, and release verification probes
```

The public Worker has no upload, delete, object-listing, signing, or promotion
API. CI uploads directly to R2's S3-compatible endpoint. Consequently, a bug
in the download request router cannot grant storage write access, and release
CI never needs a general Cloudflare account or Worker-deployment credential.

The complete Cloudflare topology, object layout, credential exchange, and
publication transaction are specified in sections 14.6 through 14.13.

## 7. Stable launcher artifact contract

### 7.1 Name and identity

The consumer artifact is always named `PatchTrayInstaller.exe`. The internal
product name may be `PatchTray Online Installer`; the public filename must not
include the application version, date, architecture, Git commit, or channel.
This executable is a different artifact from the managed Burn BA
`PatchTrayInstaller.dll` (section 5); release tooling and documentation must
disambiguate by full filename and must never sign, stage, or publish one under
the other's name.

Launcher v1 has these fixed properties:

- Windows GUI subsystem executable;
- x86-64 target;
- `asInvoker` requested execution level;
- no compatibility setting that implicitly requests elevation;
- no external runtime requirement;
- no mutable sidecar configuration required to start;
- no plugins, scripting host, WebView, or dynamic code loading;
- one embedded PatchTray icon and native version resource;
- one compiled launcher semantic version; and
- compiled feed URL, public verification keys, URL policy, and publisher policy.

The launcher version describes the acquisition protocol implementation, not the
PatchTray application version.

### 7.2 Implementation technology

Launcher v1 will be a standalone native Rust crate under
`installer/launcher/`, targeting `x86_64-pc-windows-msvc`. It will use Windows
APIs for networking, process creation, signature validation, filesystem
security, DPI, and its native window.

The launcher must not use Tauri or ship WebView2. It must not use the existing
self-contained WPF Burn bootstrapper payload because doing so would turn the
small acquisition launcher into another large framework bundle.

Required build characteristics:

- committed `Cargo.lock`;
- pinned direct dependency versions;
- release profile with link-time optimization and `panic = "abort"`;
- debug symbols excluded from the public executable but archived privately;
- Windows GUI subsystem entry point;
- statically linked MSVC CRT (or equivalent) so the launcher declares no VC
  redistributable runtime dependency on the target system;
- no network library that requires OpenSSL or a separately shipped DLL;
- no dependency that executes build-time downloaded code outside Cargo's normal
  locked dependency resolution; and
- a crate tree that is inventoried by the THIRD_PARTY_NOTICES/license CI, which
  currently generates Rust notices only for `src-tauri` and must be extended to
  cover `installer/launcher` before launcher freeze (section 14.4).

WinHTTP using the operating system's Schannel policy is the preferred network
backend. `WinVerifyTrust` with `WINTRUST_ACTION_GENERIC_VERIFY_V2` is the
required Authenticode trust decision, applied with the fixed semantics of
section 9.4.

### 7.3 Immutability rules

After launcher v1 is declared canonical:

1. Its exact bytes are archived under a dedicated immutable, content-addressed
   launcher key and mirrored to a dedicated GitHub launcher release that sets
   `make_latest` to `false` (or the equivalent platform setting). The GitHub
   release is a mutable mirror, never a trust anchor (section 14.4).
2. Its SHA-256, file size, signer durable identity and normalized signer
   subject (section 9.4), timestamp, launcher version, and canonical URLs are
   recorded in a checked-in canonical-artifact record (section 14.5).
3. Normal app release CI obtains that artifact only from the canonical archive
   and verifies its recorded SHA-256 before staging it.
4. Normal app release CI does not obtain the canonical launcher until all Azure
   Artifact Signing steps are complete, and no signing step accepts its path.
5. The website and any copied GitHub release asset serve the exact canonical
   bytes. Recompression, wrapping, resource editing, or additional signing is
   prohibited.
6. A source change under `installer/launcher/` does not alter the public v1
   artifact. Publishing changed source requires a new launcher generation.
7. The v1 URL remains available after a later generation is introduced.

The canonical executable may be copied byte-for-byte into each app release for
discoverability. It must never be rebuilt for that purpose.

### 7.4 When a new generation is allowed

A new launcher generation is justified only by:

- a security vulnerability in the launcher or one of its compiled dependencies;
- required verification-key replacement that v1 cannot express;
- an unavoidable hosting or trust-policy migration not supported by the stable
  first-party endpoint;
- loss of OS compatibility needed by supported PatchTray systems; or
- a protocol change that cannot be represented by the v1 feed schema.

Brand refreshes, copy changes, routine dependency upgrades, app features, and
ordinary PatchTray releases do not justify replacing the canonical launcher.

## 8. Feed protocol

### 8.1 Stable endpoints

Before launcher v1 is frozen, PatchTray must provision and prove control of a
domain it owns. Phase 0 must verify that the organization controls the
`patchtray.io` zone before the launcher freezes with its compiled endpoints
(section 20). The compiled endpoints are:

```text
https://download.patchtray.io/installer/v1/manifest.json
https://download.patchtray.io/installer/v1/manifest.json.sig
```

The Worker additionally serves strict read-only content-addressed routes for
the exact immutable feed pair, used by pre-promotion verification
(sections 14.8 and 14.12):

```text
https://download.patchtray.io/installer/v1/feeds/<feed-id>/manifest.json
https://download.patchtray.io/installer/v1/feeds/<feed-id>/manifest.json.sig
```

The production origin is a read-only Cloudflare Worker backed by private R2
buckets. These URLs must not redirect to an R2 development URL or directly to
GitHub. The public contract is the PatchTray-owned hostname, which allows the
storage implementation to change without replacing the frozen launcher.

The two HTTP requests are bound to the same immutable feed as follows:

1. `manifest.json` resolves the current channel pointer, returns the selected
   manifest, and supplies `X-PatchTray-Feed-Id: <feed-id>`.
2. The launcher requires that header to be exactly 64 lowercase hexadecimal
   characters and equal the SHA-256 of the downloaded manifest bytes.
3. The launcher requests
   `manifest.json.sig?feed=<feed-id>`; the Worker serves the signature from the
   same content-addressed feed directory without consulting the current pointer.
4. A signature request without `feed` may resolve the current pointer for human
   inspection and monitoring, but launcher v1 always supplies the feed ID.

CI publishes the content-addressed manifest and signature before it changes the
single channel pointer. This design remains pair-consistent even when promotion
occurs between the launcher's two requests. Pair consistency depends on the
indefinite locked retention of published feed pairs (section 14.7). A missing,
malformed, or mismatched feed ID is a protocol error, not a reason to accept
the current signature; when the pointer refers to a missing or inconsistent
content-addressed pair, the Worker reports an infrastructure fault (`503`),
which clients retry only as a transient condition (section 8.6) and the Worker
never substitutes another pair for it.

Feed responses use `Cache-Control: no-cache` or stricter revalidation. Versioned
payload responses may be immutable and long-lived.

### 8.2 Manifest schema

`manifest.json` is UTF-8 without a byte-order mark, uses LF line endings, ends
with one LF, and follows the declared stable key order of section 14.2. The
final canonical bytes are produced exactly once by the feed generator, parsed
by the launcher's test parser for acceptance, and then signed and published
byte-identically; no step reserializes them after signing or after validation,
and "round-trip" in release tooling means byte identity, never structural
equivalence. The detached signature covers those exact bytes; the launcher does
not reserialize JSON before verification.

Schema v1 is:

```json
{
  "schema_version": 1,
  "channel": "stable",
  "published_at": "2026-08-09T18:30:00Z",
  "expires_at": "2026-11-07T18:30:00Z",
  "minimum_launcher_version": "1.0.0",
  "payload": {
    "architecture": "x86_64",
    "version": "0.5.6",
    "url": "https://download.patchtray.io/releases/0.5.6/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/PatchTraySetup.exe",
    "size": 64533122,
    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "updater_signature": "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUldRYWJjMTIzKy89CnRydXN0ZWQgY29tbWVudDogdGltZXN0YW1wOjEgZmlsZTpQYXRjaFRyYXlTZXR1cC5leGUKUldRZGVmNDU2Ky89Cg=="
  }
}
```

`payload.updater_signature` is the canonical standard-Base64 encoding of the
four-line Minisign envelope produced for the bundle (section 9.3); the raw
four-line envelope is never the manifest field value.

Field requirements:

| Field | Contract |
| --- | --- |
| `schema_version` | Integer exactly `1`. |
| `channel` | String exactly `stable`. The consumer launcher never follows beta or prerelease feeds. |
| `published_at` | RFC 3339 UTC timestamp ending in `Z`. |
| `expires_at` | RFC 3339 UTC timestamp ending in `Z`, later than `published_at` and no more than 92 days later. This 92-day figure is the parser's hard maximum; the publication policy is 90 days (section 8.4). |
| `minimum_launcher_version` | Stable semantic version. If newer than the running launcher, the launcher refuses acquisition and directs the user to the fixed PatchTray download page. |
| `payload.architecture` | String exactly `x86_64` for launcher v1. |
| `payload.version` | Stable semantic version with no prerelease or build component. |
| `payload.url` | Absolute HTTPS URL satisfying the compiled URL policy. |
| `payload.size` | Positive integer byte count, no larger than the compiled 500,000,000-byte (500 MB decimal) payload cap (section 8.6). |
| `payload.sha256` | Exactly 64 lowercase hexadecimal characters. |
| `payload.updater_signature` | A canonical standard-Base64 token (RFC 4648 alphabet, canonical padding, no whitespace, no larger than 8 KiB) whose UTF-8 decoding is exactly the four-line Minisign envelope that is the Tauri updater signature for the referenced bundle (section 9.3). The raw four-line envelope must never appear as the field value. |

The parser must reject:

- invalid UTF-8;
- a byte-order mark;
- duplicate JSON object keys at any level; a parser or pre-deserialization
  wrapper must detect duplicates before normal deserialization because
  last-wins deserialization is nonconforming (section 18.1);
- non-integer numeric encodings for integer fields;
- missing required fields;
- `null` in place of a required value;
- nesting deeper than the implemented schema;
- a manifest larger than 64 KiB;
- a signature response larger than 8 KiB;
- an unknown schema version;
- a non-stable or non-canonical semantic version;
- unknown `architecture` or `channel` values; and
- control characters or NULs in strings; and
- `payload.updater_signature` that is empty, is not canonical standard Base64
  (strict alphabet, canonical padding, no whitespace), does not decode to valid
  UTF-8, or whose decoding is not exactly the four-line Minisign envelope with
  LF line endings, one trailing LF, no trailing data, and no larger than 8 KiB.

Unknown fields may be ignored only after the exact schema version is accepted.
They must never affect URL selection, process arguments, paths, or verification.

### 8.3 Feed signature

`manifest.json.sig` is a detached Minisign-compatible signature over the exact
downloaded `manifest.json` bytes. It uses a launcher-feed signing key distinct
from the Tauri updater payload key.

Launcher v1 embeds:

- the active feed public key;
- an offline emergency feed public key;
- the accepted key identifiers; and
- no private or symmetric key material.

The active private feed key is stored in the protected `production-feed-signing` CI
environment. The emergency private key is generated before launcher freeze,
kept offline, and is not present in GitHub or Azure. A feed signature from
either compiled public key is acceptable. Every accepted signature records its
key identifier in the local log.

The implementation must use a maintained Minisign/Ed25519 verifier and fixtures
produced by the same signing CLI used in release automation. It must not
implement Ed25519 or the Minisign envelope format from scratch.

### 8.4 Freshness and rollback policy

Launcher v1 compiles a minimum acceptable PatchTray payload version equal to
the current stable release at launcher freeze.

After feed signature verification, the launcher rejects a feed when:

- `payload.version` is lower than the compiled minimum;
- `payload.version` is lower than the highest successfully verified version
  recorded for this Windows user;
- local time is more than 24 hours before `published_at`, which rejects
  substantially behind clocks while tolerating ordinary clock skew; or
- local time is more than 24 hours after `expires_at`.

The highest verified version is stored under a launcher-specific HKCU registry
key only after the signed feed, payload signatures, and bundle version have all
been verified. The launcher attempts that write after full verification and
before handoff. If the write fails for access or policy reasons, the launcher
logs a stable warning and continues the handoff; persisted rollback protection
is explicitly best-effort for sessions where the HKCU write fails, and the
condition is a diagnostic, never a fatal Error screen. The launcher never
permits a command-line downgrade override.

Feed metadata expires 90 days after publication; this is the publication
policy, while the parser's hard maximum for `expires_at - published_at` is 92
days (section 8.2), so a scheduled refresh that runs a few days late still
validates. If no app release occurs, a
scheduled metadata-refresh workflow republishes a newly dated and signed feed
for the same already-signed payload at least every 30 days. This workflow does
not modify or re-sign the payload or launcher.

This limits, but cannot eliminate, first-run replay: a fresh machine can accept
an unexpired signed feed at or above the compiled minimum. Eliminating that
case would require a separately trusted transparency or trusted-time service
and is outside v1.

### 8.5 URL policy

The feed and payload requests must:

- use HTTPS;
- reject embedded credentials;
- reject URL fragments;
- reject non-default or unapproved ports;
- reject literal loopback, link-local, multicast, and private-network IP hosts;
- accept only hosts in a compiled PatchTray-controlled delivery allowlist;
- disable automatic redirect following or intercept each redirect before the
  next request is sent, validating every hop for HTTPS, allowlisted host,
  port, and IP policy before it is contacted;
- follow at most five redirects per request;
- reject HTTPS-to-HTTP redirects; and
- resolve each contacted host through normal OS DNS and TLS validation.

The preferred policy is to serve both metadata and payload through the
`download.patchtray.io` Worker backed by private R2. This keeps storage
migration outside the frozen client and avoids a redirect to a changing
repository URL. TLS certificate pinning is prohibited; the launcher follows the
operating system's trusted-root and Schannel policy.

### 8.6 Network behavior

The launcher uses WinHTTP automatic proxy discovery and system proxy policy.
Where OS policy permits, it uses Windows integrated credentials for an
authenticated proxy. It never displays, stores, or prompts for proxy
credentials and never implements a custom proxy setting. When the configured
proxy requires an authentication scheme the launcher cannot use under OS
policy, acquisition fails with a stable network error whose recovery copy
points to the offline installer or the local administrator.

Required request behavior:

- GET and HEAD only;
- no cookies;
- no ambient application authentication token;
- `Accept-Encoding: identity` on every request, and rejection of any response
  whose `Content-Encoding` is not `identity` or absent, so signed byte and
  size checks are unambiguous;
- fixed `User-Agent` containing only product and launcher version;
- 10-second connection timeout for metadata;
- 30-second metadata response timeout;
- 60-second payload idle timeout;
- maximum 500,000,000-byte (500 MB decimal) payload size in launcher v1,
  safely below the documented 512 MB Worker Cache API limit (section 14.8);
- no retry for signature, hash, publisher, schema, expiry, freshness, version,
  or policy failures; a feed/signature cryptographic mismatch is never treated
  as an atomic-publication race;
- retry only for defined transient transport conditions: HTTP 429 (honoring
  `Retry-After` when present), connection resets, transient 5xx responses, and
  the Worker's `503` pair-consistency fault for a missing content-addressed
  manifest or signature (section 8.1), up to two retries each;
- bounded exponential backoff with jitter on every retry;
- cancellation that closes outstanding WinHTTP handles promptly; and
- a non-identity `Content-Encoding` treated as a size/encoding failure, never
  as a hint to decode differently.

The manifest request must also require `X-PatchTray-Feed-Id` and bind the
signature request to that value as specified in section 8.1. An HTTP cache must
not be allowed to substitute a signature selected from a different channel
pointer generation.

HTTP success requires status 200. A `Content-Length`, when present, must match
the signed size for the payload and must remain below the cap. Chunked payloads
are allowed, but the launcher stops after the signed byte count plus one byte
and treats that condition as a size failure.

## 9. Payload acquisition and verification

### 9.1 Temporary directory

Each run creates a cryptographically random directory beneath:

```text
%LOCALAPPDATA%\PatchTray\Installer\Temp\<random-id>\
```

The directory DACL grants access only to the current user SID, `SYSTEM`, and
`Administrators`; inherited write access from broader principals is removed.
The directory also receives a Medium mandatory-integrity label so
low-integrity processes cannot write into it. It contains a launcher-owned
marker file identifying it as created by launcher v1, which deferred cleanup
requires (section 11). The payload path is fixed by the launcher as
`PatchTraySetup.exe`. A filename from a URL or HTTP header is never used.

The download initially uses `PatchTraySetup.exe.part`, opened with create-new
semantics and without shared write or delete access. The launcher computes
SHA-256 while streaming, flushes the completed file, checks its final size,
then atomically renames it to `PatchTraySetup.exe` within the same directory.

The launcher never executes a partial file.

### 9.2 Mandatory verification order

All of these checks must pass in order before process creation:

1. Verify the detached feed signature.
2. Parse and validate the feed schema and freshness policy.
3. Validate the signed payload URL policy, size, hash syntax, and version.
4. Download the payload into the private temporary directory.
5. Verify exact file size against the signed manifest.
6. Verify SHA-256 against the signed manifest using constant-time byte
   comparison for the digest.
7. Verify the embedded `updater_signature` over the exact payload bytes using
   the compiled Tauri updater public-key ring.
8. Call `WinVerifyTrust` with `WINTRUST_ACTION_GENERIC_VERIFY_V2` using the
   fixed semantics of section 9.4, off the UI thread.
9. Derive the signer identity from the state data returned by that accepted
   trust decision (never by independently parsing an unverified signature) and
   compare it with the compiled expected PatchTray publisher policy.
10. Read and normalize the bundle's verified Windows ProductVersion, authored
    from the Burn Bundle Version, and require its normalized stable
    three-part semantic version to equal `payload.version`.
11. Recheck the file's size and SHA-256 immediately before process creation.
12. Start that exact path with no manifest-controlled arguments.

A failure at any step deletes the partial or completed payload when possible,
records a local diagnostic, and does not call `CreateProcess`, `ShellExecute`,
`msiexec`, PowerShell, or a command interpreter.

For step 10, the launcher accepts only a canonical `major.minor.patch` text
form or a numeric `major.minor.patch.0` form: the fourth component must be
zero when present, and comparison uses the normalized stable three-part
semantic version against `payload.version`. Release tooling must validate the
same rule against the bundle before generating the feed (section 14.2).

### 9.3 Tauri updater signature

The payload updater signature is the same signature already produced for
`PatchTraySetup.exe` and consumed by `tauri-plugin-updater`. The launcher uses
the same public key and signature semantics so the browser acquisition path and
OTA path authenticate identical bytes.

In the feed manifest, `payload.updater_signature` is the canonical
standard-Base64 encoding of the four-line Minisign envelope. This matches the
repository-established format used by the release workflow, `latest.json`, and
the `.sig` file: the manifest field is Base64 whose UTF-8 decoding is the
envelope (`untrusted comment:` line, signature line, `trusted comment:` line,
global signature line, each LF-terminated, one trailing LF). The launcher
decodes the field, validates the canonical Base64 form and the decoded
envelope, then verifies the decoded envelope over the exact payload bytes.
Release tooling must derive the feed's field value and `latest.json`'s
signature value from the same parsed `.sig` envelope (section 14.2); the raw
four-line envelope is never the manifest field value.

Before launcher v1 freezes, a dormant recovery updater public key must be
compiled into its accepted key ring and its private key stored offline. The
active key remains the one compiled into current PatchTray application builds.
Using the recovery key for new installs does not by itself migrate historical
installed clients; that event requires a separate updater incident plan.

The launcher must test its verifier against:

- the actual `tauri signer sign` output used by the release workflow,
  canonical-Base64-encoded exactly as the release scripts encode it;
- the same envelope with CRLF line endings, which the manifest field must
  reject because the canonical form is LF-only;
- non-canonical Base64: missing or excess padding, embedded whitespace,
  URL-safe alphabet, and re-encoded envelopes differing from the canonical
  token;
- wrong-key signatures;
- modified trusted and untrusted comments;
- truncated signatures and truncated Base64; and
- one-byte payload mutations.

### 9.4 Authenticode and publisher policy

Updater signatures authenticate release authorization. Authenticode separately
authenticates the Windows publisher and permits Windows trust, UAC, application
control, and security products to evaluate the real package.

The launcher must require a successful Windows Authenticode trust decision
using `WINTRUST_ACTION_GENERIC_VERIFY_V2` with these fixed semantics:

- `WTD_UI_NONE` and no interactive trust window handle, so the decision is
  fully non-interactive;
- online revocation checking for the signer certificate and intermediate
  certificates, excluding the root certificate; revocation and Windows
  code-signing policy must not be disabled, and cache-only revocation
  retrieval must not be forced;
- only an exact return value of zero counts as success; the API returns a
  `LONG`, not an `HRESULT`, so the implementation compares directly with zero
  and never applies `SUCCEEDED` or other HRESULT interpretation;
- the trust call runs on a non-UI worker thread because it can block on
  network revocation retrieval;
- the state action is `WTD_STATEACTION_VERIFY` for the decision, and any state
  data returned by the call is always released with `WTD_STATEACTION_CLOSE`,
  including when verification returns a nonzero failure code;
  and
- no lifetime-signing behavior is set that would defeat RFC 3161 timestamp
  longevity for the signed payload.

The signer identity compared below is derived from the state data returned by
the accepted trust decision (via `WTHelperProvDataFromStateData`), never from
an independent parse of the unverified signature.

The launcher must then require the verified end-entity certificate to carry the
exact production Azure Artifact Signing durable identity: the compiled policy
anchor is the value of the extended key usage under the Microsoft-owned
`1.3.6.1.4.1.311.97.*` arc that identifies the durable identity, captured from
production Artifact Signing results before launcher freeze. The normalized
subject distinguished name is recorded and logged as a secondary, diagnostic
signal; it is not the sole pin.

The policy must not pin:

- any leaf certificate thumbprint or public key;
- a timestamping certificate thumbprint;
- any intermediate CA or root certificate; or
- a string taken from unverified PE version resources.

Extraction and comparison rules must have fixtures from at least two
separately issued daily production Artifact Signing certificates to prove that
normal short-lived certificate rotation does not break the launcher.

The launcher must fail when a payload is:

- unsigned;
- signed after mutation;
- signed by an untrusted or expired-without-valid-timestamp certificate;
- explicitly revoked by Windows trust policy;
- validly signed by an unrelated trusted publisher, or by a certificate
  lacking the compiled Artifact Signing durable identity; or
- validly Authenticode-signed but missing the accepted updater signature.

### 9.5 Mark-of-the-Web boundary

The browser-facing stable launcher is expected to carry the browser's normal
zone metadata and be evaluated normally by Windows. The launcher does not
remove or rewrite its own zone metadata.

The versioned bundle is newly acquired by WinHTTP into a private directory. The
launcher must not copy zone metadata from another file, must not synthesize a
zone identifier, and must not contain code that strips zone metadata from an
existing user-provided file. Its security decision is the explicit feed,
updater-signature, Authenticode, publisher, version, and hash pipeline above.

Windows security products remain free to inspect or block either process. The
implementation and release claims must not describe this boundary as bypassing
SmartScreen or Defender.

## 10. User experience

### 10.1 Window

The launcher uses a small native window with PatchTray branding and operating
system accessibility support. It must:

- render correctly at 100%, 150%, 200%, and 300% scaling;
- expose window title, status, progress, buttons, and errors to UI Automation;
- support keyboard-only operation and visible focus;
- respect high-contrast mode and reduced-motion expectations;
- use system text rendering and not require a web font at runtime; and
- remain usable at the minimum supported Windows display size.

It is an acquisition surface, not a second install wizard. It does not display
an EULA or claim installation has begun. The Burn UI remains the consent and
installation surface.

### 10.2 State machine

```text
Starting
  -> Checking
      -> Downloading
          -> Verifying
              -> StartingInstaller
                  -> HandedOff

Any nonterminal state -> Cancelled
Any fallible state     -> Error -> Retry -> Checking
```

Required states and primary copy:

| State | User-facing behavior |
| --- | --- |
| Starting | Create log, acquire single-instance mutex, initialize native services. |
| Checking | “Finding the latest PatchTray installer…” with Cancel. |
| Downloading | “Downloading PatchTray {version}…” with byte/percentage progress when total is known and Cancel. |
| Verifying | “Verifying the installer…” with indeterminate progress; Cancel may be disabled during the final short trust call. |
| StartingInstaller | “Opening PatchTray Setup…” |
| HandedOff | Hide and exit after the Burn process is successfully created. |
| Cancelled | Delete temporary data where possible and exit without starting Burn. |
| Error | Plain-language summary, stable error ID, Retry, Close, and a fixed “offline installer” help link where relevant. |

The launcher begins checking immediately when opened. The user has already
chosen to acquire PatchTray by launching the downloaded file. Actual install
consent remains the explicit Install action in the versioned Burn window.

### 10.3 Errors

UI errors never expose stack traces, certificate blobs, private paths belonging
to other users, proxy credentials, full signatures, or raw HTTP response bodies.
They include a stable ID that maps to detailed local logs.

| ID range | Category |
| --- | --- |
| `PTI-1xx` | Feed network, schema, signature, clock, or freshness failure. |
| `PTI-2xx` | Payload download, size, hash, updater signature, Authenticode, publisher, or version failure. |
| `PTI-3xx` | Filesystem, process creation, or handoff failure. |
| `PTI-9xx` | Enumerated internal invariants and platform failures only. Every `PTI-9xx` code is a named invariant in the central error-ID register; `PTI-9xx` is not a catch-all for unclassified failures. |

Every error ID is unique and stable across launcher builds and is documented
once in a checked-in, centrally owned error-ID register that maps each ID to
its invariant, recovery guidance, and log detail. New failures receive new
IDs; existing IDs never change meaning.

Security failures must not recommend bypassing Windows protection. Recovery
copy says to retry or download the signed offline installer from the fixed
PatchTray download page. It never instructs the user to disable SmartScreen,
Defender, Smart App Control, certificate checking, or TLS validation.

### 10.4 Single instance

Only one launcher v1 acquisition may run per interactive logon session. A named
`Local\` mutex enforces this; because a `Local\` mutex is session-scoped, the
guarantee is one acquisition per interactive logon session, not per machine or
per user across sessions. Starting a second copy activates the existing
launcher window and exits with the dedicated success code 11 (section 12)
without starting another download.

This mutex is separate from the PatchTray app's single-instance mechanism and
must not block the versioned Burn process.

## 11. Burn handoff

After all verification succeeds, the launcher calls `CreateProcessW` with:

- `lpApplicationName` set to the fully qualified verified payload path;
- a correctly quoted command line containing only that executable path;
- no feed-derived or URL-derived arguments;
- handle inheritance disabled;
- working directory set to the private payload directory; and
- the current unelevated user token.

Launcher v1 passes none of these updater or automation arguments:

- `/UPDATE`;
- `/ARGS`;
- `/quiet`;
- `/passive`;
- MSI properties; or
- Burn internal switches.

As a result, the existing Burn BA opens in full interactive mode and retains
the existing user-consent, install, maintenance, and Finish behavior. Burn
requests elevation at the normal point and owns the UAC relationship.

The committed application updater configuration sets `installerArgs:
["/passive"]`, so OTA updates start the bundle passive; Burn itself still
supports both quiet and passive vectors. Any updater documentation that still
describes `/quiet` as the committed argument must be reconciled to `/passive`
(section 21) without claiming Burn lost quiet support.

Once process creation succeeds, the launcher records handoff, closes its
window, and exits with code 0. It does not report installation success because
it does not own or await the complete Burn clean-room/elevated process tree.

The verified payload directory is retained for deferred cleanup. Burn may still
need the original path while establishing its clean room or cache. A later
launcher run removes only launcher-created random directories that carry the
launcher v1 ownership marker (section 9.1) and are older than seven days. That
cleanup acquires the same session mutex as acquisition and is skipped whenever
another launcher is active. Deletion relies on Windows sharing semantics to
reject files still held open by Burn; any deletion failure is logged and
nonfatal. The versioned Burn cache and all other `%LOCALAPPDATA%\PatchTray`
data are owned by other components and are never touched by the launcher.

## 12. Command line and exit codes

Launcher v1 is an interactive consumer tool. Its public command line supports:

```text
PatchTrayInstaller.exe
PatchTrayInstaller.exe --help
PatchTrayInstaller.exe --version
```

There is no `--quiet`, `--passive`, custom feed, custom URL, custom public key,
skip-verification, downgrade, output-path, proxy, or installer-argument option.
Unknown arguments produce an error and do not access the network.

Exit codes describe launcher outcome only:

| Code | Meaning |
| --- | --- |
| `0` | Verified Burn process created (handoff). |
| `10` | User cancelled before handoff. |
| `11` | Second invocation activated the existing launcher window; no download started. |
| `20` | Feed network or HTTP failure. |
| `21` | Feed signature, schema, freshness, clock, or policy failure. |
| `22` | Payload network or filesystem failure. |
| `23` | Payload size, hash, updater signature, or version failure. |
| `24` | Authenticode or publisher policy failure. |
| `25` | Unsupported Windows version, architecture, or launcher version. |
| `26` | Verified bundle process could not be created. |
| `30` | Unexpected internal failure. |

Enterprise scripts must not infer installation success from launcher exit
codes 0 or 11. They continue to use MSI/Burn deployment interfaces.

## 13. Local data and logging

Launcher-owned state is stored beneath:

```text
%LOCALAPPDATA%\PatchTray\Installer\
  Logs\
  Temp\
```

The highest verified version is stored in:

```text
HKCU\Software\PatchTray\Installer\v1
```

Logs include:

- launcher version and executable SHA-256;
- Windows version and process architecture;
- state transitions and elapsed durations;
- feed key ID and manifest version;
- payload version, declared size, and SHA-256;
- HTTP status and redirect hosts without query strings;
- verification stage and Windows error/HRESULT values;
- normalized Authenticode publisher match result, not the full certificate;
- process-creation result; and
- cleanup outcomes.

Logs exclude:

- private signing keys;
- complete signature envelopes unless diagnostic builds explicitly redact them;
- proxy credentials or authorization headers;
- stable machine, hardware, account, or installation identifiers;
- arbitrary server response bodies; and
- user documents or application configuration.

During startup cleanup, first delete launcher log files older than 30 days,
then retain only the newest ten remaining launcher log files. Failure to write
a log does not weaken verification and does not prevent installation, but the
in-memory error still reaches the UI.

Launcher v1 sends no analytics or crash report. Web/CDN aggregate access logs
may measure downloads under the existing PatchTray privacy policy.

## 14. Release and signing integration

### 14.1 Normal PatchTray release

The existing inside-out signing order remains authoritative:

1. Build the application.
2. Sign the Tauri-patched installed executable and signed MSI.
3. Publish and sign the project-owned managed Burn BA assembly.
4. Verify all other PE payload signatures.
5. Build the versioned Burn bundle from signed payloads.
6. Detach and Authenticode-sign the Burn engine with an RFC 3161 timestamp.
7. Reattach the engine and Authenticode-sign the final versioned bundle with an
   RFC 3161 timestamp.
8. Verify the MSI and final bundle with SignTool.
9. Create the existing Tauri updater signature over the final bundle bytes.
10. Generate the existing `latest.json`, still pointing at
    `PatchTraySetup.exe`, embedding the canonical Base64 form of the parsed
    updater signature envelope.
11. Generate the release asset `installer-manifest-v1.json` from the same bundle
    bytes and updater signature. Its `payload.updater_signature` field and
    `latest.json`'s signature value must derive from the same parsed `.sig`
    envelope (sections 8.2 and 9.3).
12. Sign the exact feed bytes with the distinct launcher-feed private key.
13. Compute the feed ID from the exact signed-feed bytes and construct the
    immutable R2 object plan.
14. In a downstream staging job that begins only after all signing jobs and
    signing credentials have ended, retrieve the canonical launcher from its
    first-party URL and require its recorded SHA-256 before it enters the
    workspace. Signing input allowlists never accept the canonical launcher
    path, and no signing wrapper can receive it (section 18.4).
15. Stage the versioned bundle, MSI, updater signature, Tauri manifest,
    `installer-manifest-v1.json`, its detached `.sig`, checksums, and the
    checksum-pinned canonical launcher.
16. Upload and re-verify every immutable publication-plan object through its
    approved path — public Worker routes for publicly routed objects and scoped
    direct R2 `GetObject` for internal records — and verify every GitHub release
    asset before conditionally advancing the one stable channel pointer
    (sections 14.8, 14.11, and 14.12).

`latest.json` must never point at `PatchTrayInstaller.exe`. Installed clients
need the versioned Burn bundle, which understands silent/passive updater launch
markers and owns bundle registration. The stable launcher is only the
interactive acquisition entry point.

### 14.2 Feed generation

A dedicated release script generates the feed. It must derive rather than
accept by hand:

- payload size from the final bundle;
- payload SHA-256 from the final bundle;
- the `payload.updater_signature` field by parsing the final bundle's `.sig`
  and canonical-Base64-encoding the four-line envelope exactly as `latest.json`
  does (section 9.3);
- application version from the validated release version;
- URL from the approved stable delivery base and release version; and
- timestamps from UTC at generation time.

The script fails unless:

- exactly one final versioned bundle is present;
- the Tauri signature exists, is non-empty, and parses as a four-line envelope;
- SignTool verification of the bundle has already passed;
- the bundle's verified Windows ProductVersion normalizes to the release
  version under the same rule the launcher applies (section 9.2);
- the release version is stable;
- the URL is HTTPS and satisfies release-side host policy; and
- the exact generated bytes are accepted by the launcher's test parser.

The feed signer runs after generation. The generator writes each field in a
declared stable key order with UTF-8, LF line endings, and exactly one
trailing LF; the generated bytes are final the moment they are written, are
parsed once for acceptance, and are then signed and published byte-identically.
Nothing reserializes or reformats the feed after signing or after validation.
Any change to signed feed bytes requires
a new feed signature, but never a new Authenticode signature on the already
finished bundle.

### 14.3 Feed refresh without an app release

A scheduled production workflow runs at least every 30 days. It:

1. Resolves the currently published stable bundle and updater signature.
2. Re-verifies their hashes, Tauri signature, Authenticode signature, publisher,
   and bundle version.
3. Generates a new feed with refreshed publication and expiry timestamps; the
   payload tuple (URL, size, hash, updater signature, version) is identical to
   the current feed's.
4. Signs the feed with the active feed key.
5. Publishes the new content-addressed feed pair.
6. Publicly verifies the exact pair, then conditionally advances the stable
   channel pointer under the same promotion rules as a normal release
   (section 14.12): a scheduled refresh differs from the current feed only in
   feed metadata and feed ID.

It must not rebuild, edit, timestamp, or re-sign the bundle or launcher. If
verification fails, the workflow halts, raises an alert, and does not extend
the current feed's expiry.

### 14.4 Launcher freeze workflow

Launcher publication is a separate manually dispatched workflow protected by
the `launcher-freeze` environment (section 14.10) and an explicit approval. It
is never triggered by an app version tag.

The workflow:

1. Validates the launcher source, committed lockfile, licenses, and unit tests,
   and proves the `installer/launcher` crate tree is included in the
   THIRD_PARTY_NOTICES/license CI, which currently generates Rust notices only
   for `src-tauri` (section 7.2).
2. Builds the unsigned x64 release candidate on a clean pinned Windows runner.
3. Verifies PE subsystem, `asInvoker` manifest, version resources, dependency
   closure, static CRT linkage with no VC redistributable dependency, and
   absence of unexpected sidecar requirements; an imported-DLL allowlist check
   runs against a clean snapshot of the oldest supported Windows build.
4. Runs static analysis, dependency audit, Defender scan, and launcher protocol
   integration tests.
5. Signs the candidate once using Azure Artifact Signing Public Trust with
   SHA-256 and the Artifact Signing RFC 3161 timestamp service.
6. Verifies Authenticode, timestamp, durable identity, and file version with
   SignTool and an independent PowerShell check.
7. Runs the signed VM acceptance matrix. Separately named test-only binary
   targets (`patchtray-installer-test-*.exe`) exercise the staging feed and
   negative cases; the exact production candidate runs only against the
   already-provisioned live production feed (section 14.13) plus environmental
   failure cases that need no trust injection, such as offline start, DNS
   failure, invalid clock, and cancellation.
8. Records exact size, SHA-256, signer durable identity, normalized signer
   subject, signing timestamp, and launcher version, and inspects the release
   feature and dependency closure to prove that the production target contains
   no override feature, environment variable, registry key, sidecar, or key
   slot and that only the production target is signed and published.
9. Uploads the exact bytes to the locked content-addressed launcher key and the
   dedicated GitHub launcher release, which sets `make_latest` to `false` (or
   the equivalent platform setting) so the app updater's
   `/releases/latest/download/latest.json` continues to resolve to current
   updater metadata. The GitHub launcher release is a mutable mirror, never a
   trust anchor, and CI must prove after publication that
   `/releases/latest/download/latest.json` still resolves to the current
   updater metadata (section 18.4).
10. After separate infrastructure approval maps the first-party stable URL to
    that exact key, downloads all copies again, and requires byte-for-byte
    SHA-256 equality.
11. Produces the checked-in canonical-artifact record in a follow-up reviewed
    change.

The workflow never signs a second build and calls it the same generation. If
the candidate is rejected after signing, the next candidate is a new candidate;
only the explicitly approved canonical bytes are distributed.

### 14.5 Canonical artifact record

After signing, the repository records data equivalent to:

```json
{
  "schema_version": 1,
  "launcher_generation": 1,
  "launcher_version": "1.0.0",
  "file_name": "PatchTrayInstaller.exe",
  "size": 1234567,
  "sha256": "...",
  "authenticode_durable_identity": "<production Artifact Signing durable identity EKU value>",
  "authenticode_subject": "<normalized production subject, diagnostic only>",
  "signed_at": "<RFC 3339 UTC timestamp>",
  "canonical_url": "https://download.patchtray.io/PatchTrayInstaller.exe",
  "archive_url": "<immutable content-addressed launcher URL>"
}
```

The durable identity and the normalized subject are stored and compared
separately (section 9.4). Normal release CI validates this record before it
copies the canonical launcher.

### 14.6 Production hosting decision

Deploy the public endpoint as a Cloudflare Worker in the Cloudflare account that
owns the `patchtray.io` zone. Store every object in private Cloudflare R2
buckets in that same account. The Worker is the origin for a Custom Domain:

```text
production: https://download.patchtray.io
staging:    https://download-staging.patchtray.io
```

The R2 buckets must not have an `r2.dev` URL or an R2 Custom Domain enabled.
Only the Worker Custom Domain is public. Cloudflare creates the DNS record and
edge certificate for the Worker Custom Domain; `workers.dev` and preview URLs
are disabled for production.

Use three production buckets and three separate staging buckets:

| Bucket | Contents | Mutability |
| --- | --- | --- |
| `patchtray-launcher-production` | Canonical launcher generations | Content-addressed and locked |
| `patchtray-releases-production` | Versioned Burn/MSI artifacts, signed feeds, and immutable promotion records | Content-addressed and locked |
| `patchtray-channels-production` | Current stable feed pointer | One conditionally mutable object |
| `patchtray-launcher-staging` | Test launcher candidates | Replaceable test data |
| `patchtray-releases-staging` | Test payloads and feeds | Replaceable test data |
| `patchtray-channels-staging` | Staging channel pointer | Replaceable test data |

Staging and production must not share bucket names, channel objects, feed
private keys, or deployment environments. A production launcher never accepts
the staging hostname or staging feed key through command-line, environment, DNS
alias, or sidecar override.

The download Worker has R2 bindings for the three buckets in its environment.
"Read-only Worker" means its implemented HTTP contract and code paths perform
only `head` and `get`; R2 bindings themselves are not treated as an IAM
read-only boundary. Bucket locks, signature verification, separate deployment
credentials, code review, and the absence of public mutation routes provide the
defense in depth.

This service belongs in this repository under `infra/downloads/`. The installer
protocol, release publisher, and serving behavior can then change in one
reviewed repository while infrastructure credentials remain outside source.
It must not be coupled to the website deployment or the license-service Worker.

### 14.7 R2 object namespace and retention

All executable, MSI, signature, feed, and audit objects are immutable. Their
keys include the relevant SHA-256 or a unique promotion identifier:

```text
# patchtray-launcher-production
launcher/v1/<launcher-sha256>/PatchTrayInstaller.exe

# patchtray-releases-production
releases/<version>/<bundle-sha256>/PatchTraySetup.exe
releases/<version>/<bundle-sha256>/PatchTraySetup.exe.sig
releases/<version>/msi/<msi-sha256>/PatchTray_<version>_x64_en-US.msi
feeds/v1/<feed-id>/manifest.json
feeds/v1/<feed-id>/manifest.json.sig
records/releases/<version>/<record-sha256>/release-record.json
records/promotions/stable/v1/<utc>-<feed-id>-<run-id>.json

# patchtray-channels-production
stable/v1.json
```

`<feed-id>` is the SHA-256 of the exact manifest bytes. `<version>` is the
validated canonical semantic version without a leading `v`; object-key
construction rejects slashes, backslashes, percent encoding, dot segments,
control characters, and noncanonical versions.

Every immutable upload sets and later verifies:

| Metadata | Required value |
| --- | --- |
| `Content-Type` | PE executable, MSI, JSON, or UTF-8 text type appropriate to the object |
| `Content-Length` | Exact local byte count |
| `Cache-Control` | `public, max-age=31536000, immutable` for immutable public bytes |
| `Content-Disposition` | Safe fixed filename for executable and MSI downloads |
| `x-amz-meta-sha256` | Lowercase SHA-256 of the exact object |
| `x-amz-meta-release-version` | Canonical app version where applicable |
| `x-amz-meta-github-run-id` | Publishing run ID for audit only |
| `x-amz-meta-github-run-attempt` | Publishing run attempt for audit only |

ETags are concurrency tokens and cache validators; CI must not assume an R2
ETag is a SHA-256 digest.

Before production use, apply indefinite R2 bucket-lock rules to
`launcher/v1/`, `feeds/v1/`, and the two `records/` prefixes. Apply an approved
long-term lock to `releases/`; v1 should use indefinite retention so every
published payload remains reproducible and every unexpired signed feed remains
resolvable. Bucket locks prevent overwrite and deletion but still permit new
content-addressed keys. Do not apply a lock to `stable/v1.json`, because that
single pointer is the intended mutable state.

Lifecycle rules may abort incomplete multipart uploads, but must never expire a
locked production prefix. Staging may expire test objects after 30 days.

### 14.8 Public Worker route contract

The Worker implements an allowlist, not a general R2 proxy:

| Public request | R2 resolution | Cache contract |
| --- | --- | --- |
| `GET/HEAD /PatchTrayInstaller.exe` | One v1 launcher object key hard-coded in reviewed Worker configuration | One year, immutable |
| `GET/HEAD /installer/v1/manifest.json` | Read `stable/v1.json`, then `feeds/v1/<feed-id>/manifest.json` | `no-store` |
| `GET/HEAD /installer/v1/manifest.json.sig?feed=<feed-id>` | `feeds/v1/<feed-id>/manifest.json.sig` | `no-store` |
| `GET/HEAD /installer/v1/manifest.json.sig` | Resolve the current pointer for diagnostics only | `no-store` |
| `GET/HEAD /installer/v1/feeds/<feed-id>/manifest.json` | `feeds/v1/<feed-id>/manifest.json` directly, without consulting the channel pointer | `no-store` |
| `GET/HEAD /installer/v1/feeds/<feed-id>/manifest.json.sig` | `feeds/v1/<feed-id>/manifest.json.sig` directly, without consulting the channel pointer | `no-store` |
| `GET/HEAD /releases/<version>/<sha256>/PatchTraySetup.exe` | Exact validated release key | One year, immutable |
| `GET/HEAD /releases/<version>/<sha256>/PatchTraySetup.exe.sig` | Exact validated signature key | One year, immutable |
| `GET/HEAD /releases/<version>/msi/<sha256>/<fixed-name>.msi` | Exact validated MSI key | One year, immutable |

`/PatchTrayInstaller.exe` permanently maps to the canonical v1 hash. A later
launcher generation uses a new public filename or generation-specific path;
the v1 route is never silently repointed. This lets the v1 browser-facing URL
and response bytes stay cacheable and reputation-stable.

The strict content-addressed feed routes exist so pre-promotion verification
can read the exact future feed pair over the public surface before the channel
pointer moves (sections 14.11 and 14.12). Immutable audit and promotion
records under `records/` are internal objects: they are verified through
scoped direct R2 `GetObject`, and this specification must not claim that every
stored object is publicly routable.

The Worker must:

- accept only `GET` and `HEAD`, returning `405` with `Allow: GET, HEAD` for all
  other methods;
- reject noncanonical paths, encoded separators, dot segments, unexpected
  query parameters, and values outside strict length limits;
- expose no bucket listing, arbitrary key lookup, upload, copy, delete,
  metadata-edit, or channel-promotion route;
- return `404` for an unknown approved-shaped immutable object and `503` when a
  valid channel pointer refers to a missing or inconsistent feed object; this
  pair-consistency fault is an infrastructure failure that clients retry only
  as a transient condition (section 8.6), and the Worker never substitutes a
  different pair for it;
- set `X-Content-Type-Options: nosniff`, a fixed safe `Content-Disposition`,
  `Content-Length`, `ETag`, and `Last-Modified` where applicable;
- return `X-PatchTray-Feed-Id` on both manifest `GET` and `HEAD` responses;
- require the manifest object's `x-amz-meta-sha256` to equal the pointer feed ID
  before serving it;
- omit CORS by default; if website JavaScript later requires `HEAD`, allow only
  the exact PatchTray website origin and only `HEAD`; and
- never return storage credentials, internal bucket names, R2 error bodies, or
  stack traces.

For a full immutable-object `GET`, the Worker checks `caches.default`, obtains a
stream from R2 on a miss, returns it without buffering the whole file, and uses
`waitUntil` to store a response clone. The compiled 500,000,000-byte payload cap
stays below the documented 512 MB Cache API limit so full objects remain
cacheable (section 8.6).
`cache.put` failure, including `413`, is logged and nonfatal; the Cache API is
per-PoP, so a failed put never blocks serving. Feed and error responses are
never put in cache. Cache use is enabled only on the Custom Domain; behavior
observed on a `workers.dev` preview is not considered a cache test.

For `Range` requests, a cached full response satisfies the range through
normal Cache API range semantics, which returns `206`. On a cache miss, the
Worker validates one byte range, performs a ranged R2 `get`, returns `206`
with correct `Content-Range`, `Accept-Ranges: bytes`, and `Content-Length`,
and never caches the partial response; a `206` is never written to cache.
Invalid or multi-range requests return `416`. `HEAD` uses the GET-normalized
cache lookup or an R2 head and returns the same metadata as `GET` without an
object body.

Do not place Cloudflare Access, an interactive challenge, CAPTCHA, or browser
cookie requirement on these public routes: WinHTTP and enterprise deployment
clients cannot complete them. WAF and rate-limit rules may block malformed or
clearly abusive traffic, but must preserve ordinary `GET`, `HEAD`, and `Range`
requests from shared corporate networks.

### 14.9 Stable channel pointer

The only mutable storage object is `stable/v1.json` in the channels bucket. Its
maximum size is 4 KiB and its schema is:

```json
{
  "schema_version": 1,
  "channel": "stable",
  "feed_id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "version": "0.5.6",
  "promoted_at": "2026-08-09T18:35:00Z",
  "source_repository": "PatchTray/PatchTray-Source",
  "source_commit": "0123456789abcdef0123456789abcdef01234567",
  "github_run_id": "1234567890",
  "github_run_attempt": 1
}
```

The pointer is not a cryptographic trust object. Compromise of it can select an
already stored feed, but the launcher still requires a valid feed signature,
expiry, version floor, highest-seen policy, payload hash, updater signature,
Authenticode signature, publisher identity, and bundle version.

The Worker reads the pointer through its R2 binding with no edge caching. R2's
strong read-after-write consistency makes the new pointer visible after a
successful promotion write. The content-addressed feed ID in the manifest
response then binds the separate signature request as specified in section 8.1.

Before writing the mutable pointer, CI writes an equivalent immutable promotion
record under `records/promotions/`. That record contains the previous pointer
ETag and feed ID, new pointer bytes and SHA-256, actor, workflow identity, UTC
time, and verification results. It contains no secrets. The first promotion
record uses null values for the previous ETag and feed ID, meaning "no previous
pointer existed"; its conditional write uses `If-None-Match: *`
(section 14.12).

### 14.10 CI identity and least privilege

The preferred production design uses GitHub Actions OIDC plus a separate,
minimal credential-broker Worker at:

```text
POST https://release-auth.patchtray.io/v1/r2-credentials
```

The broker does not serve downloads, has no download-domain route, and is not
deployed with the public delivery Worker. It validates the GitHub OIDC JWT
against GitHub's issuer and current JWKS and requires all of:

- exact issuer and audience chosen for PatchTray release publication;
- valid signature, `nbf`, `iat`, and `exp`;
- the immutable repository owner and repository IDs in the dedicated
  `repository_owner_id` and `repository_id` claims;
- the exact GitHub environment in the `environment` claim where one is used;
- an allowlisted `job_workflow_ref` (immutable
  `owner/repo/.github/workflows/name@ref` form), event, `ref_type`, and `ref`;
  each requested role is bound to the allowed workflow, ref, and environment
  for that role, so no role can be requested from an unapproved workflow or
  ref;
- a stable semver tag for an app release, the default branch for a scheduled
  feed refresh, or an approved manual launcher-freeze run as appropriate; and
- a requested role, bucket, prefixes, object keys, and TTL allowed for that
  workflow identity.

The broker must accept the actual `sub` claim formats GitHub issues rather than
requiring a plain repository name in `sub`. Implementation must support and
document the legacy `repo:owner/name:ref` form and the post-2026-07-15
immutable forms (repository IDs and structured claims) in use at implementation
time, and must always validate against the dedicated owner/repository ID claims
above, never only against a `sub` string match.

After validation, the broker issues locally signed R2 temporary S3 credentials
derived from a bucket-scoped parent credential held only as a Worker secret.
Local signing is required so each session can permit only `PutObject`,
`HeadObject`, and `GetObject`, with no list or delete action. Scope each session
to the exact object or release/feed prefixes and use these maximum lifetimes:

| Role | Bucket and path | Maximum TTL |
| --- | --- | --- |
| `release-objects` | One version prefix, one feed-ID prefix, and one exact immutable release-record key in releases production | 20 minutes |
| `channel-promotion` | Exact `stable/v1.json` object in channels production | 5 minutes |
| `promotion-record` | One exact immutable promotion-record key in releases production | 5 minutes |
| `feed-refresh-objects` | One new feed-ID prefix in releases production | 10 minutes |
| `launcher-freeze` | One exact content-addressed launcher key in launcher production | 20 minutes |

These values are PatchTray-side maxima, not an assumption that the platform
guarantees every requested lifetime. Phase 0 must validate the current R2
locally signed credential behavior for each value. If R2 permits a shorter
lifetime, reduce the role TTL and split long operations across sequential,
separately authorized sessions. The broker returns the actual expiration, and
publication tooling must fail before starting an operation that cannot finish
within the remaining credential lifetime.

A normal release or feed refresh obtains its immutable-object session first.
Only after public verification does promotion obtain separate
`channel-promotion` and `promotion-record` sessions for the exact pointer and
record keys. One R2 temporary credential is never used across buckets.

The broker returns access key ID, secret access key, session token, expiration,
bucket, and permitted paths. GitHub masks the three credential values, keeps
them only in the publishing process environment, and never writes them to a
workflow artifact, cache, step summary, command trace, or repository secret.
Revoking a parent credential invalidates its derived temporary credentials.

If the OIDC broker is deferred during bootstrap, the only permitted interim
fallback is a separate R2 Object Read & Write token scoped to one production
bucket and stored in its environment-scoped GitHub secrets. It must not be a global
Cloudflare API token, must be rotated at least every 90 days, and must be
replaced by short-lived credentials before general availability.

Use these GitHub environments and keep their privileges disjoint:

| Environment | Holds or may obtain | Must not hold |
| --- | --- | --- |
| `production-authenticode` | Azure Artifact Signing OIDC identity only | Updater key, feed key, R2 parent credentials, Worker deploy tokens |
| `production-updater-signing` | Tauri updater private key | Authenticode identity, feed key, R2 parent credentials, Worker deploy tokens |
| `production-feed-signing` | Active feed private key | Authenticode identity, updater key, R2 parent credentials, Worker deploy tokens |
| `production-downloads` | OIDC permission to request release-object and channel sessions | Any signing private key, launcher-bucket role, Worker deploy tokens |
| `launcher-freeze` | Launcher signing identity and one launcher-upload session after approval | Release/channel role, any Worker deploy token |
| `download-worker-infrastructure` | Narrow Cloudflare token for only the public delivery Worker, its Custom Domains, and R2 binding configuration | Credential-broker deploy token or secrets; artifact, updater, and feed signing keys |
| `release-credential-infrastructure` | Narrow Cloudflare token for only the credential-broker Worker and its Custom Domain; separately approved bootstrap/rotation may set broker secrets | Public delivery Worker deploy token; artifact, updater, and feed signing keys |

No single job or runner may receive the Azure Authenticode authority, the Tauri
updater key, and the feed private key together; the signing work is split into
the separate environment-scoped jobs above (section 14.12). Offline
emergency feed and updater recovery private keys exist outside CI entirely and
appear in no environment. The public delivery Worker and the credential broker
each have their own deployment identity and token, and no identity may deploy
both. A credential-broker deployment identity can replace the broker's code, so
it is protected at the same level as the R2 parent-secret access itself.

The public delivery Worker contains no secrets. The credential broker's parent
R2 credentials are set as Worker secrets by a separately approved bootstrap or
rotation procedure, not by normal app-release CI.

### 14.11 Direct R2 upload contract

After receiving a temporary session, CI talks directly to the R2 S3-compatible
endpoint:

```text
endpoint: https://<cloudflare-account-id>.r2.cloudflarestorage.com
region:   auto
auth:     AWS access key + secret key + session token
```

Implement uploads in a repository-owned Node script such as
`scripts/release/r2-publish.mjs`, using a pinned S3-compatible client. Do not
upload production artifacts with an unpinned marketplace action, a dashboard,
the public Worker, or a shell loop that silently overwrites objects.

The script accepts a generated publication-plan JSON, not arbitrary source and
destination arguments in the production workflow. The plan records each local
path, expected size, SHA-256, target bucket, exact object key, headers, and
custom metadata. It is archived with the release after secrets are excluded.

For every immutable object, the publisher:

1. Re-hashes the local file immediately before upload.
2. Issues `PutObject` with `If-None-Match: *`, exact `Content-Length`, and the
   approved HTTP/custom metadata.
3. Treats `412 Precondition Failed` as "object may already exist," not success.
4. On `412`, performs `HeadObject` and then downloads and hashes the existing
   object; it accepts idempotent retry only when size, SHA-256 metadata, and
   downloaded SHA-256 all match.
5. Performs `HeadObject` after a successful PUT and validates every stored
   header and metadata value.
6. Downloads the public URL through `download.patchtray.io`, computes SHA-256,
   and compares the response length, headers, and bytes with the local source.
   Objects without a documented public route — immutable audit and promotion
   records under `records/` — are verified through scoped direct R2 `GetObject`
   with the same session; only objects with a route in section 14.8 are
   verified through the public Worker.

No production code path issues `DeleteObject`, overwrites an immutable key, or
uses a wildcard key assembled from a filename. Every R2 request handles per-key
HTTP 429 with bounded backoff and jitter; persistent 429s raise an operator
alert and abort the publication, never a silent partial success. Current
PatchTray artifacts fit in a single `PutObject`; if a future payload requires
multipart upload, the release script must add explicit complete/abort handling
and preserve the same post-upload public hash gate before that larger payload
is accepted.

### 14.12 Publication transaction and failure behavior

The release workflow is split into signing, immutable publication, and channel
promotion jobs. The signing jobs are further split across the separate
environment-scoped jobs of section 14.10 so no single runner receives more than
one signing authority. The promotion job uses a global concurrency group such as
`production-installer-stable-v1`, with `cancel-in-progress: false`; a group that
includes the tag name is insufficient because two different version tags could
otherwise race.

The transaction is:

1. Build, sign, and verify the application, MSI, Burn payload, Burn bundle,
   updater signature, and feed as specified in section 14.1.
2. Generate and validate the immutable publication plan.
3. Upload the content-addressed Burn bundle, updater signature, MSI, release
   record, feed, and feed signature directly to their production R2 buckets.
4. Re-verify every R2 publication-plan object through its approved path. Use
   the delivery Worker for publicly routed objects, including the strict
   content-addressed feed routes
   (`/installer/v1/feeds/<feed-id>/manifest.json` and its `.sig`) to verify
   the exact feed pair that will become current, byte-for-byte and
   signature-first, before the pointer moves. Verify internal records through
   scoped direct R2 `GetObject` (section 14.11).
5. Create and verify the public GitHub release and `latest.json` mirror using
   the same already verified local bytes. `latest.json` remains a Burn URL.
6. After public verification completes but before the pointer is read, acquire
   two independent exact-key sessions: `channel-promotion` for
   `stable/v1.json` in the channels bucket and `promotion-record` for one
   immutable record key in the releases bucket. Use the channel session to read
   the current pointer bytes and ETag directly from R2 within its five-minute
   TTL; neither session can access the other bucket.
7. Enforce the monotonic promotion rule against that read: a normal release
   candidate must have a version strictly greater than the current pointer's
   version; a scheduled refresh must carry the identical payload tuple and
   version and differ only in feed metadata and feed ID; any lower promotion
   requires a separate, explicitly approved incident workflow. The initial
   production promotion is the only no-current-pointer case and follows the
   separately approved bootstrap sequence in section 14.13.
8. Use the separate `promotion-record` session to write and read back the
   immutable promotion record capturing that exact prior pointer state before
   the pointer write.
9. PUT the new pointer with `If-Match: <old-etag>`, or with
   `If-None-Match: *` for the first production pointer.
10. Treat `412` as a conflicting publisher, stop without retrying blindly, and
    require an operator to inspect the new current pointer.
11. Fetch the stable manifest, require its feed-ID header and detached
    signature, download the referenced bundle, and repeat all launcher-visible
    verification from an external production probe.
12. Mark the release complete only after both the stable launcher feed and the
    existing GitHub updater manifest identify the intended final bundle bytes.

The pointer write is the commit point for the online installer. R2's strong
consistency ensures a direct R2 reader sees that successful write immediately;
the stable feed is explicitly non-cacheable so an old channel response is not
retained at the edge.

Expected failure behavior is:

| Failure point | Result and recovery |
| --- | --- |
| Build, signing, or feed signing fails | Nothing is uploaded or promoted. |
| Immutable R2 upload fails | No pointer change; retry is idempotent by key and hash. |
| Public R2 verification fails | No pointer change; retain objects for diagnosis. |
| GitHub release publication fails | No pointer change; immutable R2 objects are harmless orphans and may be reused after exact verification. |
| Promotion-record write or read-back fails | No pointer change; retain immutable release objects for diagnosis and retry only after obtaining new exact-key sessions. |
| Pointer conditional write returns `412` | Another promotion won; stop and reconcile, never last-writer-wins silently. |
| Production probe fails after promotion | Alert immediately and freeze publication; conditionally restore the previous pointer only after explicit incident approval. |
| Credential broker is unavailable | Preserve signed workflow artifacts and publish nothing. Do not fall back to a public upload endpoint. |

A channel rollback can help fresh clients only while the previous feed remains
valid and above their floor. A launcher that already recorded a higher verified
version will reject a downgrade, so a defective signed release that was widely
distributed generally requires shipping a fixed, strictly higher version;
lower promotion is available only through the separate explicitly approved
incident workflow (step 7). Never overwrite or delete the bad release to make
its URL mean something else.

### 14.13 Infrastructure deployment and ownership

Add production-shaped infrastructure as separate projects:

```text
infra/
  downloads/
    package.json
    wrangler.jsonc
    src/index.ts
    test/index.test.ts
    bucket-locks.production.json
    README.md
  release-credentials/
    package.json
    wrangler.jsonc
    src/index.ts
    test/oidc.test.ts
    README.md
scripts/release/
  generate-installer-feed.mjs
  r2-publication-plan.mjs
  r2-publish.mjs
  verify-publication.mjs
```

`infra/downloads/wrangler.jsonc` defines explicit staging and production
environments, three R2 bindings per environment, `workers_dev: false`, disabled
preview URLs for production, and the exact Custom Domain. The compatibility date
is pinned to the date reviewed during implementation and changes only through a
tested infrastructure pull request. The configuration hard-codes the canonical
launcher object key for each published generation.

`infra/release-credentials` is a separately named Worker, route, deployment,
and secret set. A token allowed to deploy the public Worker cannot read or
change broker secrets, and the normal release workflow cannot deploy either
Worker. Production log redaction tests must prove the broker never emits OIDC
JWTs, R2 parent keys, or temporary session credentials.

Use two independently authorized workflows:

- `deploy-download-worker.yml` uses only the
  `download-worker-infrastructure` environment and owns the public delivery
  Worker, delivery Custom Domains, and R2 bindings; and
- `deploy-release-credentials.yml` uses only the
  `release-credential-infrastructure` environment and owns the credential
  broker and `release-auth.patchtray.io` route.

A shared unprivileged dispatcher may invoke both workflows, but it holds no
deployment token. No deployment job, environment, or token may deploy both
Workers, and credentials or secrets are never passed between their jobs. The
workflows collectively:

1. Run route (including content-addressed feed routes), path-parser, header,
   cache, range, malformed-pointer, and missing-object tests for the delivery
   Worker, and OIDC-claim, role/path/action-scope, TTL, and redaction tests for
   the broker.
2. Deploy each Worker to staging with its own identity and run live contract
   tests against staging-only data.
3. Produce separate reviewed diffs of routes, bindings, compatibility dates,
   bucket-lock policy, broker claim allowlists, and requested action scopes.
4. On the private repository's GitHub Free plan, require a fresh manual
   `workflow_dispatch` from the designated release owner's immutable GitHub
   actor ID on `main` before each production deployment. Production reruns and
   every other actor, event, or ref fail closed. This is a single-owner manual
   authorization rather than an independently enforced environment review; if
   PatchTray later requires independent approval, move this gate to a platform
   that supports required reviewers for private repositories.
5. Deploy each Worker with a pinned Wrangler version and its own narrowly
   scoped Cloudflare token.
6. Run production `GET`, `HEAD`, feed-pair, range, cache, TLS, and negative
   method/path probes without changing the channel pointer, plus a
   non-mutating broker authorization probe that cannot obtain production
   credentials.

The first production rollout order is:

1. Create private production and staging buckets.
2. Apply production bucket locks and staging lifecycle rules.
3. Deploy and test the credential broker.
4. Deploy the public Worker and both Custom Domains with no production pointer.
5. Publish and verify one production release/feed through direct R2 upload.
6. Create the initial production pointer conditionally.
7. Build and qualify launcher v1 against the live production feed.
8. Upload the canonical launcher to its locked content-addressed key.
9. Merge and deploy the reviewed Worker mapping for
   `/PatchTrayInstaller.exe`.
10. Re-download the stable launcher URL, verify its canonical SHA-256 and
    Authenticode timestamp, then enable the website link.

Worker rollback deploys a previously reviewed Worker version; it does not move
or delete objects. Bucket-lock removal, parent-token rotation, domain removal,
and channel rollback are separate incident actions requiring explicit approval.

## 15. Threat model

### 15.1 Protected scenarios

The design must prevent execution when:

- a network intermediary changes feed or payload bytes;
- the CDN or release storage returns corrupt or partial content;
- an unsigned feed redirects to an arbitrary executable;
- a valid old payload is relabeled as a newer version after the launcher has
  already observed a higher verified version;
- a payload is signed by an unrelated but globally trusted code-signing
  publisher;
- an attacker possesses only the feed key;
- an attacker possesses only the Tauri updater key;
- an attacker possesses only access to the Artifact Signing profile;
- a URL or HTTP header attempts path traversal or command-line injection;
- another local user or a low-integrity process replaces or reads a downloaded
  file in the launcher's private temporary directory;
- an oversized response attempts memory or disk exhaustion beyond configured
  bounds; or
- a release automation error pairs a manifest with the wrong bundle.

Requiring the signed feed, signed payload, and expected Authenticode publisher
means compromise of one release trust mechanism alone is insufficient to make
the launcher execute arbitrary code. These feed and payload checks protect
execution only after an authentic canonical launcher has already started:
initial browser acquisition of the launcher itself relies on the canonical
hash and route, Authenticode, and website/mirror controls and monitoring.

### 15.2 Explicit limitations

Launcher v1 does not protect against:

- compromise of enough independent signing systems to satisfy every gate;
- a combined launcher-signing and distribution compromise that serves a
  malicious but fully signed canonical launcher: the feed and payload checks
  protect execution only after an authentic canonical launcher has started,
  and initial browser acquisition instead relies on the canonical hash and
  route, Authenticode, and website/mirror controls and monitoring;
- compromise of the offline recovery keys;
- a compromised Windows kernel, trusted-root store, current user, or local
  administrator; protecting the private temp directory against the
  compromised current user is out of scope — the directory is protected
  against other users and low-integrity processes only;
- denial of service by DNS, TLS, hosting, proxy, firewall, or security policy;
- a first-run replay of an unexpired feed at or above the compiled minimum;
- malicious behavior introduced into legitimately reviewed and signed PatchTray
  code;
- Microsoft revoking the publisher certificate or changing platform trust
  policy; or
- SmartScreen or antivirus false positives against otherwise valid artifacts.

### 15.3 Key incidents

| Incident | Required response |
| --- | --- |
| Feed key lost, not compromised | Sign feeds with the compiled offline emergency feed key; provision a new primary for a later launcher generation. |
| Feed key suspected compromised | Stop feed publication, switch to emergency key, shorten metadata lifetime, investigate, and publish a new launcher generation if the compromised key remains accepted by v1. Authenticode and payload signature gates remain mandatory. |
| Tauri updater key lost | Use a compiled recovery updater key for new launcher installs if available; historical installed clients require a separately planned transition. |
| Tauri updater key compromised | Stop releases and updater feed immediately. Authenticode and signed-feed gates still protect the launcher, but installed-client remediation is a separate security incident. |
| Artifact Signing access compromised | Disable the certificate profile and stop feed advancement. Feed and updater signature gates remain mandatory. Follow Microsoft revocation guidance. |
| Protected release runner or signing job identity compromised | Revoke the affected environment's credentials and keys, stop publication, and audit every artifact that environment produced; signing domains are isolated (section 14.10), so one compromised signing environment cannot alone satisfy the remaining gates. |
| Credential-broker deployment identity compromised | Treat it like compromised R2 parent-secret access: rotate the parent credentials and every derived session, redeploy a reviewed broker, and audit all recent promotions; the broker deployer can replace broker code and is protected accordingly. |
| Launcher vulnerability | Remove it as the recommended download, keep versioned signed setup available, publish a new launcher generation, and never overwrite the v1 bytes at its archival URL. |

## 16. SmartScreen and reputation invariants

These invariants are central to the project goal:

1. `PatchTrayInstaller.exe` is byte-for-byte identical across ordinary app
   releases.
2. It keeps the same canonical filename.
3. The primary download URL remains stable for its launcher generation.
4. Its Authenticode signature includes an RFC 3161 timestamp.
5. No tool modifies resources, appends data, wraps, compresses, or re-signs it
   after canonical signing.
6. The publisher identity used for all versioned artifacts remains consistent,
   anchored on the Artifact Signing durable identity (section 9.4).
7. All downloaded executable payloads remain fully signed even though users do
   not acquire them directly through a browser in the normal path.
8. Release notes and the website recommend the stable launcher, while labeling
   the versioned setup as the offline installer and the MSI as the enterprise
   artifact.

This architecture is expected to improve the stable file's hash-reputation
continuity. It does not promise that SmartScreen will never warn. Microsoft
controls reputation decisions and may also consider publisher, URL, traffic,
malware history, policy, Smart App Control, and other signals.

The Microsoft Store remains the only documented distribution route that
guarantees no SmartScreen download warning. PatchTray may offer it in parallel
without changing this installer contract.

## 17. Compatibility, migration, and rollback

### 17.1 Existing users

Existing installations are unchanged. Their compiled updater endpoint continues
to return `latest.json`, and that manifest continues to reference the current
versioned Burn bundle. No stable-launcher file is installed on the system.

### 17.2 New users

The website's primary Windows action changes from the versioned setup to the
canonical launcher only after:

- the production feed is live;
- the canonical signed launcher passes the VM matrix;
- a clean machine installs the current release through the complete path;
- ARP and post-install launch behavior match the current direct Burn install;
  and
- the versioned offline installer remains available.

### 17.3 MSI-only and older bundle installations

The launcher always obtains the newest Burn bundle. The existing Burn/MSI major
upgrade and migration logic handles an older MSI-only or bundle installation.
The launcher must not inspect product codes or attempt MSI migration itself.

### 17.4 Operational rollback

If launcher or feed acquisition fails in production:

1. Stop advancing the launcher feed.
2. Change the website's primary link back to the current signed versioned Burn
   bundle.
3. Keep `latest.json` and OTA updates operating normally.
4. Preserve the canonical launcher and logs for diagnosis.

This rollback may reintroduce a fresh file-hash reputation warning for direct
downloads, but it does not modify installed systems or ARP state.

### 17.5 Launcher generation transition

A v2 launcher uses a new filename or generation-specific URL during rollout;
v1's canonical bytes and endpoints remain available. The generic website link
may move to v2 only after v2 has passed its own freeze gates. The feed field
`minimum_launcher_version` can retire v1 only for a security or compatibility
reason, and v1 then points users to a fixed download-page URL compiled into v1.

## 18. Verification strategy

### 18.1 Unit tests

Unit coverage must include:

- strict manifest parsing and every rejected field class;
- duplicate-key rejection, with duplicate fixtures at every object level (top
  level and nested), and a parser or pre-deserialization wrapper that detects
  duplicates before normal deserialization;
- stable semantic-version parsing and ordering;
- publication/expiry clock skew;
- highest-seen rollback behavior;
- URL and redirect policy;
- size caps and integer overflow;
- feed signature fixtures for active, emergency, wrong, truncated, and mutated
  cases;
- payload updater-signature fixtures produced by `tauri signer`;
- SHA-256 streaming and mismatch behavior;
- version-resource normalization, including the `major.minor.patch.0`
  fourth-component-zero rule;
- publisher identity normalization and comparison;
- state-machine transitions, cancellation, and retry;
- error-ID and exit-code mapping;
- log redaction; and
- cleanup ownership and age policy.

### 18.2 Integration tests

Tests with a controllable HTTPS test server must cover:

- valid feed and payload;
- automatic proxy behavior;
- redirect chains and forbidden downgrade redirects;
- 404, 429, 5xx, connection reset, timeout, and truncated responses;
- absent, wrong, and misleading `Content-Length`;
- feed/signature pair-consistency fault (`503` for a missing content-addressed
  pair) followed by bounded retry, and a cryptographic feed/signature mismatch
  with no retry;
- payload larger and smaller than signed size;
- disk-full and access-denied conditions;
- cancellation during metadata and payload download;
- current-version, lower-version, expired, and future-dated feeds;
- valid Tauri signature plus wrong Authenticode publisher;
- valid Authenticode signature plus wrong Tauri signature;
- process-creation failure after successful verification; and
- second-instance activation producing exit code 11 without a new download.

Test-only endpoint or key injection must be compiled only into separately
named test-only binary targets (`patchtray-installer-test-*.exe`). Those
artifacts may exercise staging and negative cases but can never enter the
freeze publication plan, and the freeze workflow proves only the production
target is signed and published (section 14.4). The production launcher exposes
no environment variable, registry value, command-line switch, DNS override,
feature, or sidecar that changes trust roots or feed selection.

### 18.3 Signed VM matrix

The final signed candidate is tested on clean snapshots for:

- the oldest x64 Windows release supported by PatchTray at launcher freeze;
- every other supported Windows x64 release, including a fresh Windows 11
  system where Smart App Control evaluation is available;
- standard user and administrator accounts;
- a domain-joined machine with AppLocker or WDAC policy where supported;
- a Windows LTSC build where supported;
- UAC default and maximum notification levels;
- Edge, Chrome, and Firefox browser acquisition;
- direct website and GitHub mirror acquisition;
- no proxy, automatic proxy, and authenticated enterprise proxy;
- offline start, interrupted network, slow network, and DNS failure;
- incorrect system clock;
- UAC approval and denial;
- clean install;
- upgrade from the oldest supported MSI-only installation;
- upgrade from the oldest supported Burn-owned installation;
- invocation when the current release is already installed; when the installed
  version equals the feed version this must reach maintenance, and when the
  installed version is older it must upgrade;
- PatchTray running idle;
- PatchTray running with an audio device and plugins active; and
- cancellation in the launcher and in Burn.

For each successful install, verify:

- no launcher elevation occurs;
- only the expected Burn UAC prompt occurs;
- the expected PatchTray publisher appears in Windows trust UI;
- Burn displays its full interactive consent window;
- exactly one visible PatchTray ARP entry exists;
- the installed application version equals the signed feed version;
- PatchTray launches through the existing Finish action;
- repair and uninstall work from Windows Settings;
- the installed updater detects the next test release; and
- launcher temp data is cleaned on a later run without touching Burn's cache.

SmartScreen production reputation cannot be created in a private VM, and a
warning decision is policy-dependent, so "no second SmartScreen warning" is an
observed result per tested system, not an unconditional release criterion. The
matrix records and reports the SmartScreen outcome of each clean-snapshot run,
including any warning or block; a policy-dependent warning does not block
release acceptance, but every such outcome is logged and reported. Production
monitoring validates reputation over time.

### 18.4 Release regression gates

Every normal release must prove:

- `PatchTraySetup.exe` remains the `latest.json` updater payload;
- the feed and `latest.json` reference identical final bundle bytes;
- both updater-signature verification paths accept those bytes, and the feed's
  Base64 token decodes to the same envelope as `latest.json`'s signature value;
- feed size, hash, version, and URL match staged artifacts;
- Authenticode and timestamps validate on the MSI and bundle;
- the feed signature validates with a public key embedded in canonical launcher
  v1;
- the canonical launcher staged SHA-256 equals its checked-in record;
- the canonical launcher is fetched only in a downstream job after all signing
  jobs and signing credentials have ended, explicit signing input allowlists
  exclude the canonical launcher, and its fetched path cannot be passed to any
  signing wrapper; the workflow graph and inputs are validated structurally
  rather than by asserting absence in an external signing log; and
- after any launcher archive publication, the GitHub API still resolves
  `/releases/latest/download/latest.json` to the current updater metadata
  (section 14.4).

## 19. Acceptance criteria

### 19.1 Functional

- A user downloads one stable `PatchTrayInstaller.exe`, runs it, and reaches the
  current branded Burn installer without manually downloading another file.
- A clean connected machine installs the latest stable PatchTray release.
- An older supported installation upgrades through the existing Burn path.
- A current installation whose installed version equals the feed version
  reaches the existing Burn maintenance UI; an older installation upgrades
  instead.
- The launcher never appears in ARP and leaves no installed executable copy.
- Offline and enterprise artifacts remain available and behave as before.

### 19.2 Security

- No payload process is created before every verification stage passes.
- Feed metadata is authenticated independently from the payload.
- Payload bytes require a valid Tauri updater signature.
- Windows requires valid Authenticode trust and the expected PatchTray publisher.
- Manifest version, PE/Burn version, payload hash, and payload size agree.
- Temporary data is private to the user, SYSTEM, and administrators and
  carries a Medium mandatory-integrity label.
- Production trust roots and endpoints cannot be overridden at runtime.
- Tamper, replay-below-floor, wrong-publisher, wrong-key, expired-feed, and
  redirect-policy tests fail closed.

### 19.3 Release

- Two consecutive ordinary PatchTray releases publish the exact same canonical
  launcher SHA-256.
- Each release publishes a newly signed versioned Burn bundle and matching feed.
- Normal release CI retrieves the stable launcher only in a downstream job
  after Artifact Signing completes, with signing input allowlists that exclude
  the canonical launcher path and no signing wrapper able to receive it,
  validated by workflow graph and input inspection.
- Launcher archive publication preserves `/releases/latest/download/latest.json`
  resolution to the current updater metadata.
- The canonical launcher at every documented mirror matches the recorded hash.
- Feed refresh succeeds without rebuilding or re-signing app payloads.

### 19.4 Installer coherence

- `latest.json` never points at the stable launcher.
- Direct launcher installs and later OTA updates leave one coherent Burn ARP
  entry.
- Repair, uninstall, major upgrade, close-app handling, updater relaunch, and
  post-update recovery retain their current verified behavior.

### 19.5 Reputation objective

- The primary browser-facing filename, URL, bytes, signature, and timestamp stay
  stable across app releases.
- Release copy does not promise guaranteed warning-free execution.
- Production tracks download volume, signature failures, and support reports to
  determine whether warnings decline as the stable hash accumulates history.

## 20. Implementation plan

### Phase 0 — Provision trust and delivery

- Verify the organization controls the `patchtray.io` zone, then provision the
  three private production R2 buckets and separate staging buckets, bucket
  locks, and staging lifecycle rules.
- Deploy the read-only-by-contract download Worker at
  `download.patchtray.io` and the isolated OIDC credential broker at
  `release-auth.patchtray.io`.
- Provision the staging Worker/domain and prove direct S3-compatible upload,
  content-addressed serving, conditional pointer promotion, and feed-ID binding.
- Validate R2 locally signed temporary-credential action/path scoping and
  actual TTL behavior for every role in section 14.10; reduce TTLs or split
  operations if the platform permits less than the PatchTray-side maxima.
- Generate active and offline emergency feed key pairs.
- Generate a dormant updater recovery key pair before launcher freeze.
- Define secure storage, CI access, rotation, and incident ownership for each
  private key.
- Capture and validate the production Artifact Signing durable identity EKU
  and normalized subject from at least two separately issued daily production
  certificates.
- Reconcile or deliberately document the existing Burn
  `Manufacturer="CyR1en"` value against the user-visible PatchTray publisher
  identity before the publisher policy freezes.
- Choose the app version that becomes launcher v1's compiled minimum.
- Record PatchTray's minimum supported Windows build for the launcher and VM
  matrix.

**Gate:** endpoint, keys, publisher policy, the `Manufacturer` reconciliation
decision, and release ownership are reviewed before production launcher code
embeds them.

### Phase 1 — Native launcher core

Create:

```text
installer/launcher/
  Cargo.toml
  Cargo.lock
  src/
    main.rs
    app.rs
    feed.rs
    network.rs
    download.rs
    minisign.rs
    wintrust.rs
    process.rs
    storage.rs
    logging.rs
    ui.rs
  tests/
  fixtures/
```

Implement strict feed parsing, WinHTTP acquisition, signed payload verification,
publisher validation, private temp storage, rollback state, logging, and safe
process creation before styling the UI.

- Extend the THIRD_PARTY_NOTICES/license CI to inventory the
  `installer/launcher` Rust crate tree (section 7.2).

**Gate:** all negative verification tests demonstrate that process creation was
never reached.

### Phase 2 — UX and Burn handoff

- Implement accessible native progress and error UI.
- Implement cancellation and single-instance activation.
- Handoff to the current Burn bundle without arguments.
- Confirm UAC, full interactive Burn behavior, Finish launch, maintenance,
  upgrade, and deferred temp cleanup.

**Gate:** local and VM runs match direct Burn behavior from the consent screen
onward.

### Phase 3 — Feed and release automation

Add:

- a deterministic installer-feed generation script and tests;
- a distinct feed-signing step;
- immutable R2 publication-plan and direct-upload scripts;
- GitHub OIDC exchange for short-lived, path-scoped R2 credentials;
- global promotion concurrency, conditional channel-pointer writes, and the
  monotonic promotion rule (section 14.12);
- public byte-for-byte verification before channel promotion;
- scheduled feed refresh;
- canonical-launcher fetch and checksum enforcement in normal release staging;
- release notes and website links that recommend the stable launcher; and
- release verification proving `latest.json` still targets the versioned bundle.

Update `.github/RELEASE_SETUP.md` with key custody, signing order, freeze,
refresh, rollback, and incident runbooks.

**Gate:** a workflow-dispatch rehearsal stages a release and production-shaped
feed without publishing a GitHub release or advancing the production feed.

### Phase 4 — Freeze and signed qualification

- Run dependency and source review.
- Build and sign one candidate through the dedicated manual workflow.
- Complete the signed VM matrix.
- Publish canonical bytes to immutable archive and stable URL.
- Re-download, hash, and record the canonical artifact.

**Gate:** the exact signed production bytes, not a locally rebuilt
approximation and not a staging-trust build, pass the acceptance tests against
the live production feed; test-only targets with staging trust never enter the
publication plan.

### Phase 5 — Controlled rollout

- Attach or mirror the canonical launcher without modifying it.
- Add it as a secondary website download first.
- Monitor feed availability, aggregate download behavior, support reports, and
  install completion reports that arise through normal application startup.
- Promote it to the primary Windows download.
- Keep the versioned offline installer one click away.

**Gate:** no unexplained verification failures, ARP regressions, or material
increase in failed first installs during the observation window.

## 21. Required documentation updates

Implementation is incomplete until these documents agree:

- `docs/README.md` lists this specification as the canonical stable-launcher
  contract.
- `docs/burn-bootstrapper-installer-plan.md` states that Burn remains the
  versioned install/OTA payload behind the stable launcher.
- `.github/RELEASE_SETUP.md` documents feed signing, canonical launcher custody,
  normal release invariants, refresh, rollback, and key incidents.
- Public release notes recommend `PatchTrayInstaller.exe`, call
  `PatchTraySetup.exe` the offline installer, and call the MSI the enterprise
  deployment artifact.
- Support documentation explains that the online installer requires a network
  connection and never recommends disabling Windows protections.
- Updater documentation that still describes `/quiet` as the committed updater
  argument is reconciled to the committed `installerArgs: ["/passive"]` while
  preserving the fact that Burn supports both quiet and passive vectors.
- Release tooling and documentation disambiguate `PatchTrayInstaller.exe`
  (stable launcher) from `PatchTrayInstaller.dll` (managed Burn BA).

## 22. Operational monitors

Each monitor below has a named operational owner and an escalation path
documented in the operations runbook; feed-expiry alerts in particular must
name an on-call owner and an escalation that does not depend on the release
engineer of the day.

At minimum, production operations monitor:

- HTTPS and TLS health for launcher, feed, feed signature, and current payload;
- the current channel pointer, feed-ID response header, and pointer-to-feed
  object consistency;
- feed expiry remaining, alerting at 45, 30, 14, and 7 days;
- feed and payload signature verification from an external Windows probe;
- canonical launcher SHA-256 at every mirror;
- current payload SHA-256, size, Authenticode, timestamp, publisher, and file
  version against the feed;
- `latest.json` continuing to point at the versioned Burn bundle;
- scheduled feed-refresh success; and
- credential-broker authorization failures, temporary-credential issuance
  failures, Worker exceptions, R2 read failures, per-key R2 429 volume,
  content-addressed feed route pair availability and `503` pair-consistency
  volume, and unexpected `405` volume;
- GitHub API resolution of `/releases/latest/download/latest.json` to current
  updater metadata after any launcher archive publication; and
- support reports categorized by launcher error ID and SmartScreen surface.

An external probe may download and verify artifacts but must not automatically
execute or install them on production workstations.

## 23. Risks and mitigations

| Risk | Mitigation |
| --- | --- |
| Stable launcher has a future vulnerability | Keep it minimal, native, dependency-locked, non-elevated, and narrowly scoped; publish a new generation only when necessary. |
| Feed endpoint becomes unavailable | Use a PatchTray-owned domain with replaceable origin, monitor it, and retain the offline installer. |
| Immutable client prevents key rotation | Compile active and offline recovery keys before freeze; document that some incidents still require a new generation. |
| Feed replay serves an old vulnerable installer | Compile a version floor, persist highest seen version, sign metadata, expire it, and refresh it regularly. |
| Child bundle produces another Windows warning | Keep it fully Authenticode-signed and timestamped, acquire it programmatically after explicit verification, and test Windows/browser/security-policy combinations. Do not promise a result controlled by Microsoft. |
| Normal CI accidentally changes launcher bytes | Fetch only the canonical archived artifact and enforce its checked-in SHA-256; provide no normal-release launcher signing step. |
| Launcher and `latest.json` diverge | Derive both from the same final bundle and updater signature and verify byte identity in release CI. |
| Publisher pin breaks on Artifact Signing certificate rotation | Anchor on the durable identity EKU, not an ephemeral leaf thumbprint or public key; treat the normalized subject as diagnostic; test multiple daily-issued production certificates before freeze. |
| Two-stage UI confuses users | Keep launcher copy limited to acquisition, close it on handoff, and let the familiar Burn window remain the only consent/install wizard. |
| Feed expiry blocks installs after a quiet release period | Refresh signed metadata every 30 days and alert well before the 90-day expiry. |
| Public Worker bug exposes an unintended object | Use an exact route allowlist, private buckets, no listing/proxy behavior, negative path tests, and separate deployment approval. |
| Public delivery Worker deployment credential is compromised | Keep it separate from the credential-broker deployer and all signing/release identities; the public Worker holds no secrets or mutation route, while bucket locks and feed/payload signatures still gate execution. |
| Credential-broker deployment identity is compromised | Protect it like R2 parent-secret access, rotate parent credentials and derived sessions, audit recent promotions, and redeploy reviewed broker code with its separate identity (sections 14.10 and 15.3). |
| Release CI credential is exfiltrated | Exchange GitHub OIDC for short-lived bucket/path-scoped R2 sessions; keep the launcher role unavailable to normal releases. |
| Two releases race to promote | Use one global concurrency group and an ETag-conditioned pointer write; treat `412` as a blocking conflict. |
| Manifest and detached-signature requests straddle promotion | Return the manifest SHA-256 as the feed ID and require the launcher to request that exact content-addressed signature. |
| CDN serves stale mutable metadata | Mark stable feed routes `no-store`; cache only immutable content-addressed artifacts and the permanently fixed launcher-generation route. |
| Launcher signing and distribution are both compromised | Accept as an explicit limitation (section 15.2); detect via canonical hash checks at every mirror plus monitoring, and remediate with a new launcher generation. |

## 24. Authoritative references

Repository contracts:

- [`burn-bootstrapper-installer-plan.md`](burn-bootstrapper-installer-plan.md)
- [`burn-bootstrapper-handoff.md`](burn-bootstrapper-handoff.md)
- [`../installer/bundle.wxs`](../installer/bundle.wxs)
- [`../installer/src/CustomBA.cs`](../installer/src/CustomBA.cs)
- [`../installer/src/ViewModels/InstallerViewModel.cs`](../installer/src/ViewModels/InstallerViewModel.cs)
- [`../src-tauri/src/updater.rs`](../src-tauri/src/updater.rs)
- [`../scripts/release/stage-release.mjs`](../scripts/release/stage-release.mjs)
- [`../.github/RELEASE_SETUP.md`](../.github/RELEASE_SETUP.md)
- [`../.github/workflows/beta-release.yml`](../.github/workflows/beta-release.yml)

External platform references:

- [SmartScreen reputation for Windows app developers](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)
- [Time Stamping Authenticode Signatures](https://learn.microsoft.com/en-us/windows/win32/seccrypto/time-stamping-authenticode-signatures)
- [Artifact Signing integrations and timestamping](https://learn.microsoft.com/en-us/azure/artifact-signing/how-to-signing-integrations)
- [WinVerifyTrust](https://learn.microsoft.com/en-us/windows/win32/api/wintrust/nf-wintrust-winverifytrust)
- [About WinHTTP](https://learn.microsoft.com/en-us/windows/win32/winhttp/about-winhttp)
- [WiX Burn bundles](https://docs.firegiant.com/wix/tools/burn/)
- [WiX Payload schema](https://docs.firegiant.com/wix/schema/wxs/payload/)
- [WiX signing packages and bundles](https://docs.firegiant.com/wix/tools/signing/)
- [Tauri updater API](https://v2.tauri.app/reference/javascript/updater/)
- [Cloudflare Workers Custom Domains](https://developers.cloudflare.com/workers/configuration/routing/custom-domains/)
- [Cloudflare R2 public-bucket and Custom Domain behavior](https://developers.cloudflare.com/r2/buckets/public-buckets/)
- [Cloudflare R2 S3-compatible API](https://developers.cloudflare.com/r2/api/s3/api/)
- [Cloudflare R2 temporary credentials](https://developers.cloudflare.com/r2/api/s3/temporary-credentials/)
- [Cloudflare R2 consistency model](https://developers.cloudflare.com/r2/reference/consistency/)
- [Cloudflare R2 bucket locks](https://developers.cloudflare.com/r2/buckets/bucket-locks/)
- [Cloudflare R2 Workers API](https://developers.cloudflare.com/r2/api/workers/workers-api-reference/)
- [Cloudflare R2 Cache API example](https://developers.cloudflare.com/r2/examples/cache-api/)
- [Cloudflare Workers Cache API](https://developers.cloudflare.com/workers/runtime-apis/cache/)
- [GitHub Actions OpenID Connect reference](https://docs.github.com/en/actions/reference/security/oidc)
