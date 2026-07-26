# Phase 2 Implementation Plan: Machine-Bound Lease v2

Companion to `docs/crack-resistance-hardening-plan.md` (Phase 2). Phase 1 is
implemented in the working tree; this plan assumes it lands first.

## Why the current binding does not hold

Every device check today reads a value the attacker also controls.

| Hole | Location | Effect |
| --- | --- | --- |
| Entitlement compares two fields carried in the same blob | `license_manager.rs:236` — `state.device_hash == payload.dev` | `payload.dev` is `HMAC(service_secret, device_id)`, which the client cannot recompute. The check only proves the blob is self-consistent, and a transplanted blob satisfies it by construction. |
| Hardware check trusts an unsigned stored field | `license_manager.rs:257` — `state.machine_uid != current_machine_uid()` | `machine_uid` is plaintext inside the blob. Rewrite it to B's MachineGuid and the check passes. DPAPI is per-user, so re-protecting the JSON under the attacker's account is not a barrier. |
| Refresh impersonates the original activation | `license_manager.rs:496` — sends `state.device_id` | A clone renews leases forever using A's identifiers; the service never learns it is talking to B. |
| No domain separation in the device digest | `license_manager.rs:245` — `SHA256(machine_uid)` | Any other product hashing MachineGuid produces the same digest, enabling cross-application correlation. |

Net result: nothing in the *signed* payload is independently recomputable by the
client, so signature verification cannot establish which machine the lease
belongs to.

## Scope

In scope: the desktop client (`src-tauri`), the lease payload contract, the
license Worker request/response schema and D1 migration, one optional field on
the frontend `LicenseInfo` DTO, and the test matrix.

Out of scope: clock-rollback resistance (Phase 3), though this plan reserves the
payload field for it so a v3 lease is not needed later.

The license service is not in this repository. Service work is a separate
deployment lane and must ship before the client can require v2.

## Design decisions

### D1 — Device commitment

```text
cdev = lowercase_hex(SHA256(UTF8("PatchTray-Device-v1." || normalized_machine_uid)))
normalized_machine_uid = machine_uid::get()?.trim().to_ascii_lowercase()
```

The trailing dot mirrors the existing `LEASE_DOMAIN_PREFIX` convention at
`license_manager.rs:16`. Normalization is mandatory, not cosmetic: registry
casing differences across Windows versions would otherwise lock legitimate users
out of their own license. Pin this in a cross-language test vector before either
side is written.

### D2 — Lease payload v2

Bump `LEASE_SCHEMA_VERSION` to `2` and add three fields:

| Field | Type | Purpose |
| --- | --- | --- |
| `cdev` | string, 64 lowercase hex | Client-recomputable device commitment. The binding anchor. |
| `dev` | string | Retained. Service-side `HMAC(service_secret, cdev)`, used for D1 lookups and abuse signals. Never an authorization input on the client. |
| `sat` | int | Authoritative server time at signing. Consumed by Phase 3's watermark. |

`dev` changes meaning: it is now keyed on `cdev`, not on the raw
`SHA256(machine_uid)` the client sends today as `device_id`. The client must stop
treating it as anything but opaque.

`sat` gets one concrete Phase 2 check so the field cannot ship silently
unpopulated and strand Phase 3: reject a v2 lease unless `sat` is within
`CLOCK_SKEW_SECS` of `iat`. Both values come from the same signing operation, so
any real disagreement is a service bug.

### D3 — Wire protocol

`device_id` on the wire carries `cdev`. Keep the field name so the Worker's
existing request validation and rate-limit keys do not churn; the value is what
changes. Add `lease_schema: 2` to activate, validate, and recovery-confirm
requests so the Worker knows the client can consume v2. The Worker issues v1 to
clients that omit it, which lets old builds keep refreshing during rollout.

### D4 — One chokepoint, and it is `verify_lease`

Verification collapses to one rule: **after signature verification, require
`payload.cdev == device_commitment()`, computed live from hardware.** No stored
field participates.

The gate belongs in `verify_lease` (`:665`), not `verify_lease_at` (`:699`).
Binding is time-independent, so it sits naturally with the schema and signature
checks, and `verify_lease` is the *only* function every path actually traverses:

| Caller | Function it calls |
| --- | --- |
| `is_entitled_at:231` | `verify_lease_at` → `verify_lease` |
| `state_from_lease_response:602` | `verify_lease_at` → `verify_lease` |
| `load_local_license:270` | `verify_lease` **directly** |
| `LicenseInfo::from_state:111` | `verify_lease` **directly** |

Placing the gate in `verify_lease_at` would leave loading and the status-string
path unbound. That is the single most important correction to make against a
naive reading of the parent plan's "verify everywhere."

Two useful consequences fall out of this placement. `state_from_lease_response`
needs no separate issue-time binding assertion — it already calls
`verify_lease_at`. And `state.rs:150`'s `has_pro_license` is covered without
touching `state.rs`.

`machine_uid`, `device_id`, and `device_hash` are demoted to diagnostics. They
stay in `LocalLicenseState` for support and for the deactivate call, but no
control-flow branch may read them for an authorization decision.

### D5 — Typed lease rejection

`verify_lease` currently returns `Result<_, String>`, which makes "the lease is
bound to another machine" indistinguishable from "the signature is bad" at every
call site. Phase 5's migration note requires the device case to be
distinguishable, so introduce a minimal enum:

```rust
pub enum LeaseError {
    DeviceMismatch,
    Other(String),
}
impl From<LeaseError> for String { /* Display text */ }
```

`From<LeaseError> for String` keeps `?` working unchanged in `verify_lease_at`
and every `Result<_, String>` caller. This is the smallest change that satisfies
Phase 5 of the parent plan and it moves toward Phase 4.4's redacted diagnostic
codes rather than against them.

Note the correct cross-reference for the multi-boundary requirement: it is
**Phase 6** (`crack-resistance-hardening-plan.md:209`), not Phase 5. Phase 2
deliberately ships one correct chokepoint rather than several incorrect ones;
multiplying enforcement boundaries is Phase 6 work and depends on this landing
first.

## Work breakdown

### Step 1 — Device identity module (client)

New file `src-tauri/src/device_identity.rs`:

- `pub fn device_commitment() -> Result<String, String>` — normalize + hash, per D1.
- A process-lifetime `OnceLock` cache that stores **successes only**. A transient
  registry failure must retry on the next call rather than poison the process,
  and the cache must never be writable from a deserialized blob.
- `#[cfg(test)] pub fn override_for_test(value: &str)` so tests can simulate a
  different machine without touching the registry.

Fail-closed is the correct behaviour when the registry read fails: no
commitment means no entitlement. Surface it as `LeaseError::Other`, not
`DeviceMismatch`, so a broken read never tells a legitimate user their hardware
changed.

Register the module in `src-tauri/src/lib.rs` alongside `graph_policy` and
`preset_policy`.

Tests: the pinned vector from D1; case and whitespace normalization;
determinism; and that the digest differs from bare `SHA256(machine_uid)` — which
proves domain separation is actually applied.

### Step 2 — Lease verification (client)

In `src-tauri/src/license_manager.rs`:

1. `LEASE_SCHEMA_VERSION` → `2`; add `LEASE_SCHEMA_VERSION_LEGACY: u32 = 1`.
2. Extend `LeasePayload` (`:144`) with `cdev: Option<String>` and
   `sat: Option<i64>`. Optional so a v1 payload still deserializes during the
   grace window; a v2 payload missing either field is rejected.
3. Introduce `LeaseError` per D5 and change `verify_lease`'s error type.
4. Replace the `payload.v != LEASE_SCHEMA_VERSION` equality at `:678` with a
   match, placed after signature verification so an unsigned payload can never
   steer the branch:

```rust
match payload.v {
    2 => {
        let cdev = payload.cdev.as_deref().ok_or(LeaseError::Other(
            "v2 lease is missing its device commitment".into(),
        ))?;
        if cdev.len() != 64 || !cdev.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(LeaseError::Other("device commitment is malformed".into()));
        }
        let sat = payload.sat.ok_or(LeaseError::Other(
            "v2 lease is missing its server timestamp".into(),
        ))?;
        if (sat - payload.iat).abs() > CLOCK_SKEW_SECS {
            return Err(LeaseError::Other("lease timestamps disagree".into()));
        }
        // Comparison need not be constant-time — both sides are public
        // digests — but it must not be skippable when the field is absent,
        // which the ok_or above guarantees.
        if cdev != device_identity::device_commitment().map_err(LeaseError::Other)? {
            return Err(LeaseError::DeviceMismatch);
        }
    }
    1 => { /* binding cryptographically unavailable; gated by Step 5 */ }
    _ => return Err(LeaseError::Other("unsupported lease schema version".into())),
}
```

5. Rewrite `is_entitled_at` (`:223`). Delete
   `state.device_hash.as_deref() == Some(payload.dev.as_str())` — it is the
   broken check. The remaining `aid` / `valid_until` / `refresh_after`
   equalities stay: they detect a blob whose cached policy fields disagree with
   the signed lease. Binding is `verify_lease`'s responsibility now, so
   `is_entitled_at` gains no new field reads.

### Step 3 — Local state, loading, and requests (client)

Still in `license_manager.rs`:

1. `LOCAL_STATE_SCHEMA_VERSION` → `3`.
2. Delete `device_id_for_machine` (`:245`) outright. Its only callers are
   `:473` and `:571`, both of which move to `device_commitment()`. Removing the
   function rather than leaving it unused closes the D4 correlation hole at the
   root instead of leaving a loaded gun for a future caller.
3. Rewrite `load_local_license` (`:250`):
   - Delete the `state.machine_uid != current_machine_uid()` guard at `:257`.
     It reads an attacker-writable field, and its replacement is the `cdev` gate
     that `verify_lease` now applies at `:270`. Keeping both invites the mistake
     of treating the weaker one as meaningful.
   - Change the error type to `LeaseError` so `lib.rs` can distinguish a device
     mismatch. Its non-lease errors (DPAPI, JSON, provider, schema) become
     `LeaseError::Other`. This function has exactly one caller (`lib.rs:175`),
     so the change is contained.
   - Accept `schema_version` of `2` or `3`. On `2`, verify normally, then
     normalize in memory to `3` with `device_id` set to the live commitment and
     best-effort re-save. A failed rewrite is non-fatal for the session — the
     next successful save reconciles it — matching how `lib.rs:219` handles a
     failed settings persist. Reject `1`.
4. Extract pure request builders so the wire shape is testable without I/O:

```rust
fn validate_request<'a>(state: &'a LocalLicenseState, cdev: &'a str) -> ValidateRequest<'a>
fn deactivate_request<'a>(state: &'a LocalLicenseState, cdev: &'a str) -> DeactivateRequest<'a>
```

   `validate_patchtray_license` (`:493`) and `deactivate_patchtray_license`
   (`:519`) call these with a freshly computed commitment instead of
   `state.device_id` (`:496`, `:520`). Without this extraction the clone-refresh
   acceptance criterion cannot be asserted — the existing request-shape tests at
   `:868` only serialize hand-built structs and would happily pass while the
   real call sites still sent the stored value.
5. Add `lease_schema: u32` to `ActivateRequest`, `ValidateRequest`, and
   `RecoveryConfirmRequest`.
6. `state_from_lease_response` (`:595`): rename the `device_id` parameter to
   `cdev`, store it in `device_id`, and drop
   `payload.dev != response.device_hash` from the consistency block at `:604` —
   `dev` is opaque now. Add one new rule: if the response's lease is v1 while
   the client declared `lease_schema: 2`, reject the response rather than store
   it. No issue-time binding check is needed; `verify_lease_at` at `:602`
   already applies the gate.
7. `machine_uid` stays populated for support diagnostics, with a comment stating
   it is non-authoritative. Reviewers will otherwise re-add a check against it.

### Step 4 — Surfacing the failure (client + frontend)

Step 5's migration story requires telling a user with genuinely changed hardware
to use recovery. There is currently nowhere for that message to go:
`lib.rs:175-178` collapses the load result with `_ => None`, discarding the
error, and `get_license_info` (`commands.rs:101`) then returns
`LicenseInfo::free()` with `status: None`. The user sees a silent downgrade to
Free.

Minimum plumbing:

1. `state::AppLicenseState` gains `load_rejection: RwLock<Option<String>>`.
2. `lib.rs:175` matches `Err(LeaseError::DeviceMismatch)` and records a stable
   code (`"device_changed"`); other errors record nothing, preserving today's
   quiet behaviour for corrupt or foreign blobs.
3. `LicenseInfo` (`:74`) gains `blocked_reason: Option<String>`, populated from
   `load_rejection` when there is no live state. Add
   `blocked_reason?: string | null` to `src/types.ts:32`.
4. The activation view reads `blocked_reason` and points at the existing
   recovery flow (`license_manager.rs:566`) instead of showing a bare
   "PatchTray Free".

Because the DTO field is optional, `e2e/mocks/tauri-ipc.ts:14-46` stays valid
unchanged — its literal responses simply omit it. The mocks return only
`LicenseInfo` shapes and never embed a lease, so `license-activation.spec.ts` is
unaffected by the payload change. If the new copy needs review, route it through
the orchestrator and any visual treatment through @designer rather than editing
component styling inline.

### Step 5 — Service (separate repository)

Sequenced first; the client cannot require v2 until this is live.

1. Accept `lease_schema` on activate, validate, and recovery-confirm. Absent →
   issue v1. `2` → issue v2.
2. Treat the incoming `device_id` value as `cdev`. Validate shape (64 lowercase
   hex) and reject anything else with `invalid_device_id`.
3. Compute `dev = HMAC(service_secret, cdev)` for storage. This changes the
   derivation, so existing `activations.device_hash` rows will not match a
   re-activating device.
4. D1 migration on `activations`: add `device_hash_v2` and
   `device_commitment_version`. Backfill is impossible — the service never saw
   `cdev`, and SHA-256 is not invertible. Populate `device_hash_v2` lazily on
   the first v2 validate for an activation, matched by `activation_id` +
   `license_key`, and treat that as a same-slot upgrade rather than a new
   activation. Skipping this detail is the likeliest way to silently burn every
   customer's activation allowance on upgrade day.
5. Match on the column the client's declared schema implies: `lease_schema: 2`
   compares `device_hash_v2`, an absent `lease_schema` compares the legacy
   `device_hash`. Keep both columns populated. This is what makes a client
   rollback survivable — without it, a user who upgrades and then reverts to an
   older build hits `device_mismatch` on a machine that never changed.
6. Sign `cdev` and `sat` into the payload. Keep `kid` rotation as-is
   (`license_manager.rs:639`); Phase 2 needs no new key.
7. Emit `device_mismatch` (already terminal on the client at `:189`) when a
   validate arrives with a `cdev` that differs from the activation's stored
   commitment.

### Step 6 — Migration

Two independent migrations run concurrently: the lease schema (v1 → v2) and the
local blob schema (v2 → v3, covered in Step 3.3). Keep them separate in code;
conflating them makes the grace-window logic untestable.

Lease migration, per the parent plan's rules:

- A stored v1 lease is honoured until its own `exp`, and no further. It is never
  extended, and `refresh_after` still governs when a refresh is attempted.
- A v1 lease grants entitlement without a device check, because the binding is
  cryptographically unavailable. This is the accepted cost of not force-logging
  out every existing customer. Bound it with `V1_LEASE_SUNSET_UNIX`, a
  compile-time constant set to the rollout date plus the maximum `valid_until`
  window the service issues. Past that instant a v1 lease is rejected regardless
  of its own `exp`.
- The sunset bounds the v1 *acceptance window*; it is not a defense against a
  hoarded lease. An attacker who can transplant a blob can also set the clock
  back, so a v1 lease plus a frozen clock survives the sunset until Phase 3
  ships the trusted-time watermark. Do not describe the sunset as closing that
  hole.
- A successful validate always returns v2, because the client always sends
  `lease_schema: 2`. There is no v1 → v1 refresh path (Step 3.6).
- If the upgrade validate fails while offline, the v1 lease keeps working until
  `exp` or the sunset, whichever is first.

One user-visible consequence worth stating explicitly: a legitimate hardware
change (motherboard replacement, or a Windows reinstall that regenerates
MachineGuid) now invalidates the lease where previously the `machine_uid` check
could be survived by editing the blob. The recovery flow at
`license_manager.rs:566` already handles this — rotate the key, deactivate prior
devices, reactivate — so no new flow is needed, but Step 4 is what makes it
discoverable.

## Test matrix

Rust unit tests in `license_manager.rs` and `device_identity.rs`. The existing
suite already pins leases as base64url string constants (`:789`), so v2 fixtures
follow the same pattern: generate them once with the `test-fixed` key (`:647`)
and commit the literals.

Fixtures, all signed with `test-fixed`:

| Fixture | Shape |
| --- | --- |
| `V2_LEASE_THIS_DEVICE` | `v:2`, `cdev` = the test override commitment, `sat == iat` |
| `V2_LEASE_OTHER_DEVICE` | `v:2`, `cdev` = a different valid commitment |
| `V2_LEASE_MISSING_CDEV` | `v:2`, `cdev` absent |
| `V2_LEASE_UPPERCASE_CDEV` | `v:2`, `cdev` in uppercase hex |
| `V2_LEASE_MISSING_SAT` | `v:2`, `sat` absent |
| `V2_LEASE_SKEWED_SAT` | `v:2`, `sat` far from `iat` |
| `V1_LEASE` | reuse the existing `VALID_LEASE` at `:789` |
| `V3_LEASE` | `v:3`, otherwise valid |

Binding:

1. `V2_LEASE_THIS_DEVICE` verifies and entitles.
2. `V2_LEASE_OTHER_DEVICE` fails with `LeaseError::DeviceMismatch` even though
   the signature, status, entitlement, and window are all valid. This is the
   transplant test and the acceptance criterion for the phase.
3. Transplant end-to-end: build a `LocalLicenseState` from
   `V2_LEASE_OTHER_DEVICE` with `machine_uid`, `device_id`, and `device_hash`
   set to the *local* values — an attacker who edited every unsigned field.
   `is_entitled_at` must be false. This is the "editing unsigned device fields
   cannot restore entitlement" criterion, and it passes today.
4. All four chokepoint callers from D4 reject `V2_LEASE_OTHER_DEVICE`:
   `is_entitled_at`, `state_from_lease_response`, `load_local_license`, and
   `LicenseInfo::from_state`. Assert each one, or the next refactor silently
   reintroduces an unbound path.

Shape and schema:

5. `V2_LEASE_MISSING_CDEV` is rejected, not silently treated as unbound.
6. `V2_LEASE_UPPERCASE_CDEV` is rejected — shape enforcement prevents a
   case-folding bypass.
7. `V2_LEASE_MISSING_SAT` and `V2_LEASE_SKEWED_SAT` are rejected.
8. `V3_LEASE` is rejected as an unknown future schema.

Migration:

9. `V1_LEASE` entitles before `V1_LEASE_SUNSET_UNIX` and is rejected after it,
   with `exp` held constant across both assertions.
10. A validate response carrying a v1 lease to a v2-capable client is rejected
    by `state_from_lease_response`.
11. A `schema_version: 2` blob deserializes, entitles, and normalizes to `3`
    with `device_id` rewritten to the live commitment. A `schema_version: 1`
    value is rejected.

Requests and failure surfacing:

12. `validate_request` and `deactivate_request` serialize the live commitment
    against a state whose stored `device_id` is deliberately a different value.
    This is the clone-refresh criterion; it is only reachable because of the
    Step 3.4 extraction.
13. All three request builders emit `lease_schema: 2`.
14. `load_local_license` returns `LeaseError::DeviceMismatch` for
    `V2_LEASE_OTHER_DEVICE` and `LeaseError::Other` for a corrupt blob — the two
    must not collapse, or Step 4 shows the wrong message.
15. A `device_commitment()` failure yields `LeaseError::Other`, never
    `DeviceMismatch`.

Device identity:

16. The normalization vector set from Step 1.

Update the `#[ignore]`d staging round-trip at `:894` to assert the refreshed
lease is v2 and its `cdev` matches the live commitment.

## Rollout sequence

Order is not negotiable — a client requiring v2 before the Worker can issue it
locks out every paying user.

1. Deploy the Worker to staging with dual-schema issuance. Old clients keep
   getting v1.
2. Run the staging round-trip test (`:894`) against it with a throwaway key.
   Confirm the issued lease is v2 and that a second activation from the same
   machine reuses the same activation slot rather than consuming a new one.
3. Deploy the Worker to production. Still dual-schema. No client change is live
   yet, so production traffic continues on v1 and nothing observable changes.
4. Ship the client. From here new activations and every refresh produce v2.
5. Let the v1 grace window drain. Every active license refreshes to v2 on its
   own `refresh_after` cadence.
6. After `V1_LEASE_SUNSET_UNIX` passes, delete the v1 acceptance branch, the
   `LEASE_SCHEMA_VERSION_LEGACY` constant, and the `Option` wrappers on `cdev`
   and `sat` in a follow-up commit.

Set `V1_LEASE_SUNSET_UNIX` from the real `valid_until` window the Worker issues.
Reading it off the deployed policy rather than guessing is the difference between
a silent no-op and a mass lockout.

Phase 3 (clock rollback) should ship in the same release per the parent plan's
sequencing at `crack-resistance-hardening-plan.md:236`; `sat` exists for it. If
Phase 3 slips, v2 alone stops copy-to-another-machine attacks and does not stop
freeze-the-clock attacks.

## Verification

```bash
cargo test --manifest-path src-tauri/Cargo.toml license_manager
```

```bash
cargo test --manifest-path src-tauri/Cargo.toml device_identity
```

```bash
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Full `cargo test` in `src-tauri` triggers the C++/JUCE build through `build.rs`
and is slow; scope to the two modules while iterating.

Manual checks no unit test can cover:

- Activate on machine A. Copy `%LOCALAPPDATA%\...\license.dat` to machine B.
  Expect Free on B with the `device_changed` message, Pro still working on A.
- Same copy, but on B log in as a same-named local user and re-protect the blob
  through DPAPI after rewriting `machine_uid` to B's. Expect Free. This is the
  attack the current build does not stop.
- Pull the network on A. Expect Pro until `exp`.
- Deactivate from B using A's stored identifiers. Expect rejection, A unaffected.

## Acceptance criteria

The parent plan's criteria restated as test outcomes:

| Criterion | Evidence |
| --- | --- |
| Transplanting and re-encrypting a lease on another machine fails | Cases 2, 3, 4 and both manual copy checks |
| Editing unsigned device fields cannot restore entitlement | Case 3 |
| Cloned clients cannot refresh while impersonating the original activation | Case 12 and the manual deactivate check |
| Key and lease-schema migration tests exist | Cases 8 through 11 |

## Risks

| Risk | Mitigation |
| --- | --- |
| The binding gate is placed in `verify_lease_at`, leaving `load_local_license` and `from_state` unbound | D4's caller table; case 4 asserts all four paths independently |
| `machine_uid` instability across Windows updates silently invalidates leases for real customers | Normalize aggressively (D1); Step 4 names the recovery flow; watch `device_mismatch` rates after rollout |
| Lazy `device_hash_v2` backfill mis-matches and consumes a second activation slot per user | Match on `activation_id` + `license_key` and treat as an upgrade; verify on staging at rollout step 2 before production |
| A user rolls back to a pre-v2 build and is locked out | Step 5.5 keeps both hash columns and selects by declared schema |
| `V1_LEASE_SUNSET_UNIX` set too early | Derive from the deployed `valid_until` policy, not the release date alone |
| A reviewer re-adds a `machine_uid` equality check because it looks like a missing safety net | The comment required by Step 3.7, plus case 3 failing loudly if binding regresses to a stored field |
| Estimate slips because the service is a separate repository and deploy | Sequence service work first; the client change is a day of the 3–5 day estimate, migration and staging validation are the rest |
