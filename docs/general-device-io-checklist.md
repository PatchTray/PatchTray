# General Device I/O Regression Checklist

**Status:** Complete
**Last consolidated:** 2026-08-02
**Feature branch:** `feat/general-device-io`
**Detailed design:** [`general-device-io-plan.md`](general-device-io-plan.md)
**Current cadence contract:** [`wasapi-exclusive-advisory-cadence-policy.md`](wasapi-exclusive-advisory-cadence-policy.md)

This is the durable acceptance record. Completed debugging narratives and
temporary implementation plans have been removed. For a new release gate,
rerun the relevant section and replace the result on that line instead of
appending a chronological diary.

Result legend: **PASS** = exercised successfully, **N/A** = not safely
exercisable on the test rig, **OPEN** = still requires implementation or manual
verification.

## Test environment

- [x] ENV-01 — Branch: `feat/general-device-io`.
- [x] ENV-02 — Windows: 25H2 (`26200.8655`).
- [x] ENV-03 — PatchTray: current `0.4.4` worktree; final audio checks used an optimized Release build.
- [x] ENV-04 — Interface: Scarlett Solo 4th Gen, firmware 2188, driver `4.144.0.362`.
- [x] ENV-05 — VoiceMeeter: Potato.
- [x] ENV-06 — VST3 coverage: Alt Denoiser and Kilohearts plugins.
- [x] ENV-07 — `%APPDATA%\io.patchtray.desktop` backed up before destructive persistence tests.
- [x] ENV-08 — Monitoring volume reduced; no live broadcast or recording in progress.

## 1. Startup and device catalog

- [x] MV-01 — **PASS:** fresh setup shows the no-device flow; a saved configuration restores only its exact persisted device.
- [x] MV-02 — **PASS:** Settings groups installed devices under ASIO, Windows Audio, and DirectSound.
- [x] MV-03 — **PASS:** capture-only and render-only entries stay visible as unavailable and explain the full-duplex requirement.
- [x] MV-04 — **PASS:** selecting a full-duplex row probes its channels and formats without opening unrelated ASIO drivers.
- [x] MV-05 — **N/A:** the rig has no duplicate or sufficiently similar friendly names; identity handling is covered automatically.
- [x] MV-06 — **PASS:** applying a device opens one complete graph at the selected format without an audible intermediate route.

## 2. Basic routing and channel bindings

- [x] MV-07 — **PASS:** a Device Input accepts and persists any valid mono channel.
- [x] MV-08 — **PASS:** stereo input choices are canonical pairs only (`1+2`, `3+4`, and so on).
- [x] MV-09 — **PASS:** Device Output enforces the same mono/stereo binding rules.
- [x] MV-10 — **PASS:** Device Input → VST3 → Device Output routes cleanly on the selected absolute channels.
- [x] MV-11 — **PASS:** deleting the final input or output is blocked because a runnable graph requires both directions.

## 3. Multiple I/O chains

- [x] MV-12 — **PASS:** additional Device Input and Device Output nodes can be added without disturbing existing IDs or tutorial targets.
- [x] MV-13 — **PASS:** duplicate input bindings are allowed.
- [x] MV-14 — **PASS:** duplicate physical output ownership is disabled or rejected with V9.
- [x] MV-15 — **PASS:** two independent input → plugin → output chains work on distinct channel pairs.
- [x] MV-16 — **PASS:** distinguishable signals show no cross-chain bleed.
- [x] MV-17 — **PASS:** muting, bypassing, or changing one plugin does not affect the other chain.
- [x] MV-18 — **PASS:** a binding change produces one muted atomic transition with no transient wrong route.

## 4. Tutorial with generated I/O nodes

- [x] MV-19 — **PASS:** the guide can start and replay while additional I/O nodes exist.
- [x] MV-20 — **PASS:** tutorial input/output configuration targets the intended generated nodes.
- [x] MV-21 — **PASS:** the guide accepts routing through any valid Device Input and Device Output.
- [x] MV-22 — **PASS:** saving and completing the guide preserves the expanded graph.

## 5. Presets and persistence

- [x] MV-23 — **PASS:** a two-chain graph saves as a schema-v2 preset.
- [x] MV-24 — **PASS:** restart and preset load restore the canvas even before an audio session is open.
- [x] MV-25 — **PASS:** both chains retain isolated, clean audio after reload.
- [x] MV-26 — **PASS:** [`fixtures/general-device-io-out-of-range-preset.json`](fixtures/general-device-io-out-of-range-preset.json) reports the stale channel binding clearly instead of silently rebasing it.
- [x] MV-27 — **PASS:** `settings.json` uses schema v2 with structured `audio_device` identity and no legacy `selected_device` field.

## 6. Plugin lifecycle and format changes

- [x] MV-28 — **PASS:** plugin editor state and parameters survive ordinary graph activity.
- [x] MV-29 — **PASS:** 48 kHz ↔ 44.1 kHz changes reprepare the same plugin instances cleanly.
- [x] MV-30 — **PASS:** advertised buffer-size changes reprepare the graph without replacing plugins.
- [x] MV-31 — **PASS:** Reload Plugin affects only the target slot, restores its state, and closes its editor safely.
- [x] MV-32 — **N/A:** Windows would not allow the disposable loaded VST3 to be renamed safely; the failure path remains covered automatically.

## 7. VoiceMeeter Banana/Potato

- [x] VM-01 — **PASS:** VoiceMeeter A1 and PatchTray run at 48 kHz; tested Insert buffer was 128 samples.
- [x] VM-02 — **PASS:** Potato Insert is selected by exact driver identity.
- [x] VM-03 — **PASS:** Remote observation reports Potato type 3, A1 identity/rate, engine state, and all 34 insert flags.
- [x] VM-03A — **PASS:** reopening Settings during active audio does not churn the session or graph.
- [x] VM-04 — **PASS:** all 17 Potato stereo-pair labels map correctly from HW1 through VAIO3 7/8.
- [x] VM-05 — **PASS:** enabling HW2/HW3 PATCH INSERT is observed correctly.
- [x] VM-06 — **PASS:** distinct HW2/HW3 signals stay isolated through their chains.
- [x] VM-07 — **PASS:** a missing routed return produces the precise V18 warning for the affected channels.
- [x] VM-08 — **PASS:** restoring the edge clears the route issue; disabling PATCH INSERT is observed.
- [x] VM-09 — **PASS:** a half-enabled pair identifies the exact disabled channel.
- [x] VM-10 — **PASS:** an A1/Insert sample-rate mismatch produces V19 and does not persist the rejected candidate.
- [x] VM-11 — **PASS:** live 48 kHz ↔ 44.1 kHz VoiceMeeter changes recover on the exact Insert identity with clean audio.
- [x] VM-12 — **PASS:** stopping the VoiceMeeter engine produces one V17 warning, mutes all routes/meters, and preserves the graph.
- [x] VM-13 — **PASS:** restarting VoiceMeeter automatically restores the exact session and both bindings without a duplicate apply.
- [x] VM-14 — **N/A:** Remote-unavailable hardware testing was skipped rather than modifying the installed VoiceMeeter DLL; fallback behavior is covered automatically.

## 8. Generic hardware ASIO

- [x] ASIO-01 — **N/A:** this Focusrite driver is multi-client, so VoiceMeeter and PatchTray can open it concurrently; single-client V16 handling is covered automatically.
- [x] ASIO-02 — **PASS:** the exact Focusrite ASIO session opens and runs cleanly.
- [x] ASIO-03 — **PASS:** device default, 44.1 kHz, 48 kHz, 128 samples, and 256 samples all start correctly.
- [x] ASIO-04 — **PASS:** mono channels 1/2, stereo 1+2, and loopback 3+4 route to their absolute channels without bleed.
- [x] ASIO-05 — **PASS:** driver-panel rate/buffer changes mute, reprepare, and resume in place without plugin replacement.
- [x] ASIO-06 — **PASS:** unplugging mutes the graph and never substitutes another device.
- [x] ASIO-07 — **PASS:** reconnect reopens the exact ASIO identity and restores the previous graph automatically.

## 9. Windows audio backends

- [x] WIN-01 — **PASS:** a same-container WASAPI Shared pair opens and routes the expected channels.
- [x] WIN-02 — **PASS:** sustained Shared-mode routing shows no swaps, hangs, or growing latency.
- [x] WIN-03 — **PASS:** Shared, Exclusive, Low Latency, and DirectSound open with their correct explicit/default format semantics.
- [x] WIN-04 — **PASS:** unavailable periods and busy endpoints produce a clear error and transactionally restore the prior session.
- [x] WIN-05 — **PASS:** DirectSound opens as a clearly labeled legacy/high-latency option and reports negotiated format changes.
- [x] WIN-06 — **PASS:** DirectSound mono and stereo routing remains channel-correct.
- [x] WIN-07 — **PASS:** endpoint pairing uses stable physical identity; unrelated devices are never combined into a duplex row.
- [x] WIN-08 — **PASS:** disconnect promptly mutes the graph and produces one interruption notification.
- [x] WIN-09 — **PASS:** endpoint arrival wakes one immediate exact-identity recovery attempt and restores audio.
- [x] WIN-10 — **PASS:** Windows pairs use one full-duplex JUCE device. WASAPI Exclusive cadence is advisory: the selected driver-advertised buffer remains active and persisted even when it crackles, and PatchTray does not silently substitute another buffer.
- [x] WIN-11 — **PASS:** a failed device apply completes only after rollback and never persists the failed candidate.
- [x] WIN-12 — **PASS:** two rapid DirectSound unplug/replug cycles mute promptly, recover quickly, avoid duplicate error ownership, and produce no false healthy-stream `isPlaying` transitions.

## 10. Diagnostics and UI states

- [x] UI-01 — **PASS:** Settings and Copy Diagnostics show actual sample rate, buffer size, and endpoint-reported latency.
- [x] UI-02 — **PASS:** per-node meters follow absolute bound channels.
- [x] UI-03 — **PASS:** aggregate I/O meters include every active channel.
- [x] UI-04 — **PASS:** clip indicators latch on clipping and clear when clicked.
- [x] UI-05 — **PASS:** muted/reconnecting state is understandable without logs.
- [x] UI-06 — **PASS:** Copy Diagnostics includes device and VoiceMeeter state without license keys or other secrets.
- [x] UI-07 — **PASS:** common status, telemetry, latency, and settings wording is backend-neutral.
- [x] UI-09 — **PASS:** usable devices sort first; unavailable rows are hidden by default and can be revealed with the session-local toggle.

## 11. WASAPI Exclusive advisory contract

These checks replace the retired cadence qualification, blacklist, fallback,
and automatic recovery policies.

- [x] CAD-01 — **PASS:** all driver-advertised buffers are available immediately; no multi-second qualification gate runs.
- [x] CAD-02 — **PASS:** startup opens the persisted rate/buffer exactly once unless the driver no longer advertises it.
- [x] CAD-03 — **PASS:** a manual format is persisted only after that exact apply commits.
- [x] CAD-04 — **PASS:** sustained under-delivery keeps the graph Running and emits advisory V34 instead of muting or changing format.
- [x] CAD-05 — **PASS:** V34 is limited to one toast per actual rate/buffer residency; duplicate events and same-format reconnects do not spam.
- [x] CAD-06 — **PASS:** a real rate/buffer change re-arms one warning; returning to a previous format creates a new residency.
- [x] CAD-07 — **PASS:** raw WASAPI discontinuity counters remain diagnostic-only.
- [x] CAD-08 — **PASS:** 48 kHz / 480 samples is clean on the Focusrite rig; lower buffers may audibly degrade and remain under user control.

## 12. Updater UX checks

- [x] UPD-01 — **PASS:** an available update shows the dismissible floating card first; dismissal reveals the persistent status-bar action, a user recheck re-arms the card, and installation removes the action.
- [x] UPD-02 — **PASS:** the revealed status-bar action opens Settings → About with version, release notes, Check, and Install controls.

## Durable regression contracts

Keep these invariants covered when changing device/session code:

1. Device identity and apply completion are transactional; failure never changes the committed request.
2. Automatic reconnect uses the exact committed identity and format. It never chooses a default device or safer buffer.
3. Plugin instances survive ordinary rate/buffer changes and are reprepared only after the new device format is known.
4. Windows endpoint pairs use one full-duplex JUCE device and one engine callback; the retired split FIFO/V33 bridge must not return.
5. WASAPI Exclusive cadence never rejects, blacklists, substitutes, mutes, or rewrites settings. V34 is advisory and rate-limited once per format residency.
6. VoiceMeeter Remote data improves diagnostics but is never a hard dependency for generic ASIO or Windows audio.
7. Free/Pro multi-I/O limits are enforced by backend authority, not only by frontend controls.

## Last recorded automated verification

- Updater Chromium E2E (`npm run e2e -- e2e/tests/updater.spec.ts`): **9/9 PASS**.
- TypeScript compile and Vite production build (`npm run build`): **PASS**.
- Whitespace validation (`git diff --check`): **PASS**.

Previously recorded device I/O acceptance:

- Native C++ Release build and complete native test suite: **PASS**.
- Rust test suite: **PASS**; hardware-only tests ignored as designed.
- Focused Chromium device-picker and startup coverage, including advisory cadence and toast-rate limiting: **29/29 PASS**.
