# PatchTray Documentation

Start with [PatchTray for Windows in Rune](rune.md) for the native preview, supported routes, build steps, settings migration and rollback.

This directory contains durable product contracts, implementation plans that
still describe live systems, and release/security work that still has open
follow-ups. Temporary session handoffs, superseded designs, and raw regression
logs should be removed once their conclusions are captured in a canonical
document or automated test.

## Audio and routing

- [`independent-device-routing-spec.md`](independent-device-routing-spec.md) —
  proposed independent device/backend routing (including ASIO to Windows Audio)
  with simultaneous headphone monitoring, nominal-rate conversion, drift correction,
  persistence/IPC contracts, and release verification; no custom driver required.
- [`direct-mixer-mode-spec.md`](direct-mixer-mode-spec.md) — proposed target
  architecture for preserving the current low-latency Direct Mode while adding
  a canonical multi-device Mixer Mode, PatchTray virtual audio endpoints, and
  first-class VST3 routing without a VoiceMeeter dependency.
- [`general-device-io-plan.md`](general-device-io-plan.md) — architecture,
  persistence schemas, backend rules, error contracts, and release criteria.
- [`general-device-io-checklist.md`](general-device-io-checklist.md) — concise
  acceptance record and automated verification results.
- [`wasapi-exclusive-advisory-cadence-policy.md`](wasapi-exclusive-advisory-cadence-policy.md)
  — current authority for WASAPI Exclusive buffer and instability behavior.
- [`claude-main-monitor-audio-crackle-investigation.md`](claude-main-monitor-audio-crackle-investigation.md)
  — instrumented VoiceMeeter Insert ASIO callback-starvation investigation for
  native-maximized windows on the primary NVIDIA display path.
- [`voicemeeter-audio-pipeline.html`](voicemeeter-audio-pipeline.html) — visual
  VoiceMeeter/PatchTray signal-flow guide.
- [`midi-support-architecture-spec.html`](midi-support-architecture-spec.html) —
  proposed MIDI input routing, real-time event pipeline, graph schema, mapping
  boundary, failure contracts, rollout, and visual architecture diagrams.
- [`midi-host-control-bindings-spec.md`](midi-host-control-bindings-spec.md) —
  proposed MIDI learn and host-binding settings, preset schema v4 persistence,
  bounded non-real-time control path, safety budgets, rollout, and acceptance
  contract for parameter and bypass/mute host control.
- [`plugin-parameter-discovery-ux-plan.md`](plugin-parameter-discovery-ux-plan.md)
  — implemented architecture and remaining measured release gate for responsive
  VST3 graph construction, globally scheduled parameter discovery, progressive
  metadata delivery, and plugin-node skeleton states.
- [`fixtures/general-device-io-out-of-range-preset.json`](fixtures/general-device-io-out-of-range-preset.json)
  — manual stale-binding acceptance fixture.

## Frontend architecture

- [`graph-state-relocation-spec-v3.md`](graph-state-relocation-spec-v3.md) —
  implemented relocation of graph `nodes`/`edges` state out of `App` into an
  external store with split structure/position revisions, so a node drag stops
  rerendering the whole application tree on every pointer move. Includes the
  call-site inventory, phased migration, live-audio risk register, and measured
  acceptance criteria.

## Installer and release

- [`evergreen-online-installer-spec.md`](evergreen-online-installer-spec.md) —
  canonical immutable browser-facing launcher, signed-feed and payload trust
  model, Cloudflare R2/Worker delivery, direct CI publication, migration, and
  production acceptance contract.
- [`burn-bootstrapper-installer-plan.md`](burn-bootstrapper-installer-plan.md) —
  implemented Burn architecture plus remaining release follow-ups.
- [`burn-bootstrapper-handoff.md`](burn-bootstrapper-handoff.md) — concise state
  and outstanding manual installer checks.

## Licensing and hardening

- [`cloudflare-licensing-plan.mdx`](cloudflare-licensing-plan.mdx) — licensing
  service architecture and rollout record.
- [`crack-resistance-hardening-plan.md`](crack-resistance-hardening-plan.md) —
  desktop hardening roadmap.
- [`phase-2-machine-bound-lease-v2-plan.md`](phase-2-machine-bound-lease-v2-plan.md)
  — machine-bound lease design for hardening phase 2.

## Maintenance rule

Prefer updating one of the canonical documents above over creating another
handoff. If a temporary investigation document is necessary, give it an
explicit removal condition and delete it when the outcome is reflected here,
in the relevant contract, or in automated coverage.
