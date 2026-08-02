# General Device I/O — Continuation Handoff

**Snapshot:** 2026-08-01
**Repository:** `D:\Documents\Projects\PatchTray-Org\PatchTray-Source`
**Branch:** `feat/general-device-io`
**HEAD:** `71e7c44`
**Current state:** device I/O work is accepted; only updater UX items UPD-01 and UPD-02 remain
**Remove this handoff when:** UPD-01/UPD-02 pass, the feature is committed, and the durable checklist is updated

## Start here

1. Read [`../general-device-io-checklist.md`](../general-device-io-checklist.md).
   It is the authoritative acceptance record; every device I/O item is complete.
2. Read [`../wasapi-exclusive-advisory-cadence-policy.md`](../wasapi-exclusive-advisory-cadence-policy.md)
   before changing any WASAPI Exclusive behavior.
3. Use [`../general-device-io-plan.md`](../general-device-io-plan.md) for the
   architecture, schemas, backend rules, error contracts, and implementation map.
4. Continue with UPD-01, then UPD-02. Do not reopen cadence qualification or
   automatic buffer fallback unless the product decision changes explicitly.

## Worktree safety

The feature is intentionally uncommitted and the worktree is heavily dirty:
47 tracked files are modified and many new implementation/test/docs files are
untracked. These changes belong to the user. Do not reset, checkout, clean, or
overwrite them. No commit or branch operation was performed during this work.
Run `git status --short` before editing and preserve all unrelated changes.

The current uncommitted work spans:

- native C++ device/session/graph/plugin/telemetry code and tests;
- Rust IPC, settings, graph policy, VoiceMeeter observation, updater, and tests;
- React device picker, port configuration, meters, tutorial integration, and E2E coverage;
- schema v2 settings/preset contracts and documentation.

## Implemented feature state

### Device/session architecture

- PatchTray supports ASIO, WASAPI Shared, WASAPI Exclusive, WASAPI Low
  Latency, and DirectSound.
- One logical device owns the session. Windows capture/render endpoints must
  belong to the same physical identity; unrelated endpoints are never paired.
- Windows endpoint pairs use one full-duplex JUCE `AudioIODevice` and one
  engine callback. The old two-device capture/render FIFO and production V33
  drift path are retired and must not return accidentally.
- Multiple Device Input/Output nodes bind absolute mono channels or canonical
  stereo pairs. Duplicate inputs are allowed; duplicate physical output
  ownership is rejected. Multiple I/O is backend-authorized as a Pro feature.
- Format and device applies are transactional. The IPC promise resolves only
  after native open, graph publication, and any rollback finish. A failed
  candidate is never committed to Rust state or `settings.json`.
- Automatic recovery keeps the exact committed device identity and format. It
  never substitutes a default device or another buffer. Endpoint arrival may
  wake one immediate retry; continuing failures return to bounded backoff.
- Plugin instances and editors survive ordinary sample-rate/buffer changes.
  The graph is muted, instances are reprepared in place, and audio resumes only
  after the new format is ready. Reload Plugin remains an explicit per-slot
  recovery action.

### Persistence and presets

- `settings.json` schema v2 persists a structured nullable `audio_device`.
- Preset schema v2 persists `device_affinity` and a `device_binding` on every
  input/output node.
- V1 settings and presets retain read migration; stale/out-of-range bindings
  are reported rather than silently rebased.
- Presets can restore to the canvas before a device session is open.
- Manual device/format selections are saved only after the exact apply commits.

### VoiceMeeter

- Banana/Potato Insert support remains optional and is not a dependency for
  generic ASIO or Windows audio.
- The installed VoiceMeeter Remote API is loaded dynamically for engine, A1,
  edition, and PATCH INSERT observation. Missing Remote support degrades to
  callback/driver checks rather than blocking audio.
- Fixed Banana/Potato channel maps, V17 engine-stop behavior, V18 insert-route
  warnings, V19 rate mismatch, stop/restart recovery, and exact bindings were
  hardware-accepted.

## Final WASAPI Exclusive cadence contract

The original empirical qualification/cache/rejection/recovery design caused
long probes, rejected valid user choices, automatic fallback, settings/runtime
divergence, Idle/Muted startup failures, and repeated recovery behavior. That
policy is retired.

The current user-approved contract is:

1. Publish all driver-advertised sample rates and buffers immediately.
2. Open the exact selected rate/buffer without a qualification stream.
3. On startup, apply the persisted format exactly once.
4. Persist a manual format only after that exact apply commits.
5. Never reject, blacklist, substitute, mute, recover to another buffer, or
   rewrite settings because of cadence or native discontinuity measurements.
6. Sustained callback under-delivery emits a Running `EVENT_DEVICE_STATE` with
   `error_code = "V34"`; the graph remains active and reconnect stays unarmed.
7. Emit at most one instability toast per actual rounded sample-rate/buffer
   residency. Duplicate events and same-format reconnects are suppressed. A
   real format change re-arms one warning, including a later return to a
   previously used format.
8. Raw WASAPI discontinuity counters remain telemetry only.
9. Real transport failures may mute/reconnect, but only to the exact committed
   identity and format.
10. The sole automatic format repair is a persisted buffer the current driver
    no longer advertises; use the advertised default and persist only after a
    successful apply.

Hardware observations that motivated this decision:

- Focusrite WASAPI Exclusive at 48 kHz / 480 samples is clean.
- 48 kHz / 256 samples produces audible crackling on this rig.
- 48 kHz / 288 samples was usable without audible crackling, although the old
  enforcement policy later recovered it to 480 based on noisy runtime signals.
- Driver-advertised small periods can be time-varying. The user, not PatchTray,
  now chooses the latency/stability tradeoff, matching normal pro-audio tools.
- Manually returning to 480 clears the observed degradation.

### Dormant compatibility code

`AudioEngineCadenceProbe.{h,cpp}`, legacy cache/qualification structures,
legacy error strings, and their deterministic tests remain in the tree for
compatibility. Production capability, apply, startup, and recovery paths do
not call the qualification helpers. Do not infer active policy from their
symbol names, and do not reconnect them to production paths.

V34 has one contextual nuance: a Running `EVENT_DEVICE_STATE` V34 is the
cadence advisory above, while an `EVENT_ERROR` message ending in `(V34)` can
still represent a plugin reprepare/reload failure. Event kind and state, not
the text code alone, distinguish the cases.

## Important regressions already fixed

- Device bindings were lost while graph snapshots were copied, producing live
  raw input meters but no compiled route. Bindings now survive validation and
  publication.
- Plugins were prepared with graph scratch capacity rather than the real
  callback size and were reprepared while active. Lifecycle/order now matches
  the actual device format and preserves instances safely.
- The old two-device Windows FIFO overflowed at small exclusive periods. One
  full-duplex JUCE device replaced it.
- Failed device applies returned success too early and could poison persisted
  identity. The native/Rust result-bearing transaction now owns commit and
  rollback completion exactly once.
- DirectSound reconnects could remain visibly Active after callback freeze,
  wait through long backoff after endpoint return, or duplicate interruption
  toasts. Health authority, notification ownership, and arrival wake-up were
  separated and hardware-verified through two rapid unplug/replug cycles.
- Cadence qualification/fallback could leave settings and runtime on different
  buffers and strand the next startup. The entire enforcement path was replaced
  by the advisory, user-authoritative policy above.

## Verification already completed

Last recorded verification before this handoff:

- native C++ Release build: PASS;
- complete native test suite: PASS, including transactional apply, exact
  reconnect, advisory cadence, rate limiting, raw-xrun telemetry, and dormant
  cached-verdict exact-apply cases;
- Rust tests: PASS; hardware-only tests ignored as designed;
- TypeScript compile and Vite production build: PASS;
- focused Chromium device-picker + app-boot suite: 29/29 PASS;
- hardware acceptance across routing, multi-I/O, presets, plugins,
  VoiceMeeter, ASIO, all Windows backends, reconnect, meters, diagnostics, and
  advisory cadence: complete, with explicit N/A cases recorded in the checklist.

After the documentation cleanup, local Markdown links and `git diff --check`
passed. No runtime tests were rerun because that cleanup changed documentation
and source comments only.

Useful verification commands:

```powershell
npm run build
npm run e2e -- e2e/tests/updater.spec.ts
cargo test --manifest-path src-tauri/Cargo.toml
cmake -S src-cpp -B src-cpp/build -DPATCHTRAY_BUILD_TESTS=ON
cmake --build src-cpp/build --config Release
ctest --test-dir src-cpp/build -C Release --output-on-failure
```

## Remaining work

### UPD-01 — implement and verify card-first updater availability

Desired flow is A→B, never simultaneous A+B:

1. An available update initially shows the dismissible floating update card.
2. While that card is visible, the status-bar update action is hidden.
3. Dismissing the card removes it and reveals the status-bar action.
4. The status-bar action remains until update state changes or installation
   begins.
5. A user-initiated recheck resets `dismissed` and may show the card again.

Current defect: [`../../src/App.tsx`](../../src/App.tsx) passes
`updateVersion` whenever `updateUi.phase === "available"`, so the status action
is visible at the same time as the card. Gate it on `updateUi.dismissed` as
well. `UpdateUi.tsx` already hides the card when dismissed.

Update [`../../e2e/tests/updater.spec.ts`](../../e2e/tests/updater.spec.ts): its
`Update available` case still asserts that no floating card appears. Replace
that stale assertion with:

- card visible and status action absent;
- click `[ dismiss ]`;
- card absent and status action visible.

Then run the updater E2E file and `npm run build`.

### UPD-02 — verify the status-bar action

Continue the same E2E after dismissing the card:

1. Click `[ update 0.2.0 available ]` in the status bar.
2. Confirm Settings opens on About.
3. Confirm version `0.2.0`, release notes, `[ check for updates ]`, and
   `[ install update ]` are visible.

The click wiring already exists in `App.tsx` and `StatusBar.tsx`; the existing
test helper `openAvailableUpdateSettings()` already verifies most of this and
should be reused after the new dismissal step. A live updater trigger is still
the final manual confirmation if available.

After both checks pass, mark only UPD-01 and UPD-02 complete in the checklist,
record the verification commands/results concisely, and remove this handoff.

## Documentation state

[`../README.md`](../README.md) indexes the retained canonical documents. The
checklist was reduced from roughly 134 KB to 13 KB by replacing debugging
diaries with final outcomes and durable regression contracts.

The following obsolete, untracked documents were deleted after their durable
conclusions were consolidated:

- `CADENCE-CACHE-BUG-HANDOFF.md`;
- `exclusive-cadence-probe-plan.md`;
- `general-device-io-handoff.md`;
- `one-juce-duplex-device.md`;
- `wasapi-exclusive-startup-fallback-plan.md`;
- `win-11-apply-completion-plan.md`.

Thirteen transient files under the former `docs/logs/` directory were also
deleted, and the empty directory was removed. Those files were untracked and
cannot be restored from Git; their conclusions are preserved in the checklist,
architecture plan, current cadence policy, and automated tests. Do not expect a
`docs/logs` directory or historical raw captures in this worktree.
