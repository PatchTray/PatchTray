# PatchTray Documentation

This directory contains durable product contracts, implementation plans that
still describe live systems, and release/security work that still has open
follow-ups. Temporary session handoffs, superseded designs, and raw regression
logs should be removed once their conclusions are captured in a canonical
document or automated test.

## Audio and routing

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
- [`fixtures/general-device-io-out-of-range-preset.json`](fixtures/general-device-io-out-of-range-preset.json)
  — manual stale-binding acceptance fixture.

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
