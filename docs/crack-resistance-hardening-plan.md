# Crack-Resistance Hardening Plan

## Objective

PatchTray cannot be made completely uncrackable while its paid features run locally. The practical objective is to eliminate no-patch bypasses, make binary modification significantly more expensive, prevent one license from being cloned broadly, and preserve a reasonable experience for legitimate offline users.

The current estimated crack resistance is approximately **3/10**. Completing Phases 1 through 5 should raise it to roughly **6/10**: casual and intermediate bypasses become substantially harder, while experienced reverse engineers may still patch a fully local application.

## Phase 1: Close direct entitlement bypasses

**Priority:** Release blocker  
**Estimate:** 1–2 days

### 1. Remove the generic `send_command` IPC command

- Replace its legitimate `set_gain` use with a typed `set_gain` command.
- Do not expose raw engine command identifiers or arbitrary payload forwarding.
- Ensure `SET_GRAPH` can only be reached through the authorized graph API.

### 2. Centralize graph authorization

- Create one Rust function, such as `apply_authorized_graph`.
- Route canvas updates, preset loads, startup restoration, and future import functions through it.
- Calculate an effective policy: Free permits four VST3 nodes; Pro permits the native safety limit.
- Pass the effective limit into the C++ engine and validate it again there.

### 3. Fix preset enforcement

- Remove `active_preset` from the frontend-writable settings DTO.
- Keep a separate internal operation for changing it after an authorized save or load.
- For Free, if one preset exists, allow only overwriting that exact preset.
- Do not use frontend-provided or otherwise mutable selection state as authorization.

### 4. Add regression tests for every alternate path

#### Acceptance criteria

- No frontend IPC command can send arbitrary native commands.
- Every graph entering C++ carries and obeys an authorized node limit.
- Free users cannot create, load, or enumerate a second preset by manipulating settings.
- Tests explicitly exercise the former `send_command("set_graph")` bypass.

## Phase 2: Introduce machine-bound lease v2

**Priority:** High  
**Estimate:** 3–5 days across the desktop and license service

### 1. Define a client-verifiable device identifier

- Derive an application-specific identifier from the current machine.
- Include a versioned salt or domain prefix to prevent cross-application correlation.
- Do not expose the raw Windows machine identifier.

For example:

```text
cdev = SHA-256("PatchTray-Device-v1" || machine_uid)
```

### 2. Change the signed lease payload

- Add the client-verifiable device commitment as a signed field.
- The service may continue storing `HMAC(service_secret, cdev)` in D1 for privacy.
- The lease must contain a value the client can independently recompute.

### 3. Verify device binding everywhere

- Recompute `cdev` during license loading and every entitlement check.
- Require `payload.cdev == current_device_id` after signature verification.
- Never trust `machine_uid`, `device_id`, or `device_hash` merely because it came from the DPAPI blob.
- Validation requests must use the freshly computed identifier rather than the stored one.

### 4. Migrate safely

- Issue only v2 leases after deploying the updated service.
- Accept existing v1 leases only until their original expiration.
- Never refresh a v1 lease as v1; successful validation must upgrade it to v2.
- Add key and lease-schema migration tests.

#### Acceptance criteria

- Transplanting and re-encrypting a lease on another machine fails.
- Editing unsigned device fields cannot restore entitlement.
- Cloned clients cannot refresh while impersonating the original activation.

## Phase 3: Add clock-rollback resistance

**Priority:** High  
**Estimate:** 2–3 days

### Work

1. Include authoritative server time in every signed lease.
2. Store a DPAPI-protected `latest_trusted_time` watermark.
3. On startup, reject the lease or require online validation when:
   - Local time is materially earlier than the trusted watermark.
   - Local time is earlier than lease issuance.
   - The watermark is missing while an existing license file remains.
   - Clock movement is otherwise implausible.
4. Use a monotonic clock while the app is running.
5. On suspicious rollback, temporarily downgrade to Free unless online validation succeeds.

This protection remains patchable, but prevents the simple “block the network and freeze the clock” technique.

#### Acceptance criteria

- Moving the clock backward cannot extend a lease offline.
- Legitimate small clock corrections remain tolerated.
- A successful online refresh recovers automatically.

## Phase 4: Strengthen distribution and application integrity

**Priority:** Medium-high  
**Estimate:** 2–4 days plus certificate setup

### 1. Authenticode-sign and timestamp release artifacts

- `patchtray.exe`
- MSI package
- Installer or bootstrapper
- Any future plug-in-host executable

Keep the separate Tauri updater signature. Authenticode and updater signing solve different problems.

### 2. Add release-pipeline enforcement

Fail the pipeline when:

- A release executable or installer is unsigned.
- The signer identity is unexpected.
- Timestamp verification fails.
- Updater signatures are missing or invalid.

### 3. Harden release compilation

Evaluate this release profile:

```toml
[profile.release]
lto = "fat"
codegen-units = 1
strip = "symbols"
panic = "abort"
```

Validate `panic = "abort"` carefully around the C++/Rust boundary before adopting it.

### 4. Reduce useful reverse-engineering metadata

- Avoid exposing detailed license internals in production error strings.
- Return stable, redacted diagnostic codes to the frontend.
- Keep detailed diagnostics out of release binaries where practical.

#### Acceptance criteria

- Windows shows PatchTray as the verified publisher.
- Modifying an official executable invalidates its signature.
- CI cannot publish an unsigned stable release.

## Phase 5: Reduce the webview attack surface

**Priority:** Medium  
**Estimate:** 1–2 days

### 1. Configure a restrictive CSP

Start with a policy equivalent to:

```text
default-src 'self';
script-src 'self';
connect-src 'self' ipc: http://ipc.localhost;
img-src 'self' asset: data:;
style-src 'self' 'unsafe-inline';
```

Adjust only for sources PatchTray demonstrably requires. Do not permit remote scripts or `unsafe-eval`.

### 2. Narrow Tauri capabilities

- Remove `tauri-plugin-opener` if it remains unused.
- Otherwise replace `opener:default` with narrowly scoped URL permissions.
- Review every permission in the main-window capability.

### 3. Restrict commands by window

- The main window receives normal application commands.
- Editor title-bar windows receive only close, minimize, drag, and required editor operations.
- Editor windows must not invoke licensing, settings, preset, or graph APIs.

### 4. Treat every IPC command as an untrusted public endpoint

#### Acceptance criteria

- An injected script receives the smallest possible command set.
- No remote content can execute inside the privileged webview.
- Editor windows cannot invoke licensing, settings, preset, or graph APIs.

## Phase 6: Add defense in depth and abuse detection

**Priority:** Medium  
**Estimate:** 2–4 days

- Rate-limit activation and validation by key fingerprint, activation, and IP.
- Detect one activation refreshing from implausibly many locations.
- Rotate a license key after confirmed cloning.
- Record only privacy-preserving abuse signals.
- Add a server-side minimum supported client version for emergency licensing fixes.
- Keep lease verification in multiple meaningful policy boundaries instead of one easily patched Boolean function.
- Add internal adversarial tests against every production build.

Avoid invasive anti-debugging, kernel drivers, or aggressive packers initially. They create antivirus and support problems while generally adding less protection than fixing authorization flaws.

## Phase 7: Evaluate out-of-process VST3 hosting

**Priority:** Long-term architectural work  
**Estimate:** Several weeks

Run plug-ins in a separate restricted process so arbitrary VST3 code cannot directly patch the licensing process.

```mermaid
flowchart LR
    UI["Tauri UI"] --> Broker["Signed PatchTray broker"]
    Broker -->|"Authorized graph and effective limits"| Host["VST3 host process"]
    Host --> Plugins["Third-party VST3 plug-ins"]
    Broker --> License["License service"]
```

The broker should own licensing, preset policy, and graph authorization. The host should receive only an already-authorized runtime graph.

This improves both crack resistance and crash containment, but it requires careful work on audio IPC, shared memory, latency, editor windows, and plug-in recovery.

## Recommended release sequence

1. Ship Phase 1 immediately.
2. Deploy lease v2 and clock protection together.
3. Require signed releases before wider public distribution.
4. Tighten CSP and capabilities in the same release cycle.
5. Add server abuse detection.
6. Decide whether the security and stability benefits justify out-of-process VST hosting.

## Test matrix

At minimum, automated and manual testing should cover:

- Direct and alternate graph-update paths under Free and Pro.
- Graphs containing exactly four and more than four VST3 nodes.
- Preset creation, overwrite, rename, import, deletion, and load under both tiers.
- Frontend attempts to mutate internal preset state.
- Corrupted, altered, expired, wrongly signed, v1, and v2 leases.
- Lease copying between Windows users and between machines.
- Clock rollback before issue time, refresh time, and expiration.
- Network loss throughout the permitted offline grace period.
- Subscription expiration, refund, dispute, and manual revocation.
- Production CSP behavior and command availability for every window type.
- Authenticode and updater-signature validation in CI.
- Malformed IPC and graph payloads at all size boundaries.

## Guiding principle

Cryptography should establish entitlement, but every path that performs a paid action must enforce that entitlement. No mutable frontend state, stored local metadata, generic IPC bridge, or native plug-in should become an implicit source of authorization.
