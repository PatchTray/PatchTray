# PatchTray Documentation

PatchTray is free and open source, under the [AGPL-3.0](../LICENSE). The
[main README](../README.md) says what it does, how to build it and what each
folder is for, and [CONTRIBUTING.md](../CONTRIBUTING.md) explains how to test
and send a change.

This folder has the details. Start with
[PatchTray for Windows in Rune](rune.md) for the native app: how to use it,
supported routes, build steps, settings migration and rollback.

## Where the code is

This repository has two apps on one audio engine. The released app, 0.5.x, has
a window made with React inside a Tauri app. The next version is a native app
made with Rune, and it uses many of the same Rust modules.

| Part | Good places to start reading |
| --- | --- |
| The next version | [`src-rune/app.rs`](../src-rune/app.rs) holds the state of the window, and [`src-rune/ui.rs`](../src-rune/ui.rs) draws it. [Native components](rune.md#native-components) describes the rest |
| The released app | [`src/App.tsx`](../src/App.tsx) is the window. [`src-tauri/src/lib.rs`](../src-tauri/src/lib.rs) starts the app and lists the commands that the window can call |
| Shared Rust code | [`src-core/controls.rs`](../src-core/controls.rs) carries out what either window asks for. [`src-tauri/src/graph_policy.rs`](../src-tauri/src/graph_policy.rs) checks every patch before the engine gets it |
| The audio engine | [`src-cpp/src/bridge.cpp`](../src-cpp/src/bridge.cpp) leads from Rust into C++. Devices, plug-ins, MIDI and the live patch are in [`src-cpp/src/engine`](../src-cpp/src/engine) |
| Presets and settings | [`json_schema`](../json_schema) describes both kinds of file |

## What is current and what is history

Every entry below begins with the state of the document:

- **Current** describes how PatchTray works now.
- **Proposed** is a design or an idea. None of it is built, or only a part.
- **History** records finished work. It is kept for its reasons and test
  results, and details in it can be out of date.

Many documents are older than the native app, so they name files of the
released one. What they say about the audio engine holds for both. The `.html`
files are pages to open in a browser, because GitHub shows only their source.

## Audio and routing

- [`general-device-io-plan.md`](general-device-io-plan.md) — **current.**
  Architecture, persistence schemas, backend rules, error contracts, and
  release criteria for audio devices and for several inputs and outputs in one
  patch.
- [`general-device-io-checklist.md`](general-device-io-checklist.md) —
  **history.** Acceptance record of that plan with its test results. The
  checks can be run again for a release.
- [`fixtures/general-device-io-out-of-range-preset.json`](fixtures/general-device-io-out-of-range-preset.json)
  — a preset for one of those checks. It uses channels that the device does
  not have.
- [`wasapi-exclusive-advisory-cadence-policy.md`](wasapi-exclusive-advisory-cadence-policy.md)
  — **current.** Authority for WASAPI Exclusive buffer and instability
  behavior.
- [`voicemeeter-audio-pipeline.html`](voicemeeter-audio-pipeline.html) —
  **current.** Visual VoiceMeeter/PatchTray signal-flow guide.
- [`independent-device-routing-spec.md`](independent-device-routing-spec.md) —
  **proposed,** and built in part. Independent device/backend routing
  (including ASIO to Windows Audio) with simultaneous headphone monitoring,
  nominal-rate conversion, drift correction, persistence/IPC contracts, and
  release verification; no custom driver required.
  [Device support](rune.md#device-support) says what the native app has of it.
- [`direct-mixer-mode-spec.md`](direct-mixer-mode-spec.md) — **proposed.**
  Target architecture for preserving the current low-latency Direct Mode while
  adding a canonical multi-device Mixer Mode, PatchTray virtual audio
  endpoints, and first-class VST3 routing without a VoiceMeeter dependency.
- [`claude-main-monitor-audio-crackle-investigation.md`](claude-main-monitor-audio-crackle-investigation.md)
  — **history.** Why audio crackled on Windows 11 while the window of
  PatchTray was covered or hidden, with the measurements and the fix.

## MIDI and plug-ins

- [`midi-support-architecture-spec.html`](midi-support-architecture-spec.html)
  — **current** for MIDI input, **proposed** for the rest. Real-time event
  pipeline, graph schema, mapping boundary, failure contracts, rollout, and
  visual architecture diagrams. Instruments, MIDI output, SysEx and MIDI 2.0
  are not built.
- [`midi-host-control-bindings-spec.md`](midi-host-control-bindings-spec.md) —
  **current.** MIDI learn and host-binding settings, preset schema v4
  persistence, bounded non-real-time control path, safety budgets, rollout,
  and acceptance contract for parameter and bypass/mute host control.
- [`plugin-parameter-discovery-ux-plan.md`](plugin-parameter-discovery-ux-plan.md)
  — **current.** Implemented architecture and remaining measured release gate
  for responsive VST3 graph construction, globally scheduled parameter
  discovery, progressive metadata delivery, and plugin-node skeleton states.

## Product and interface

- [`PRODUCT.md`](../PRODUCT.md) — **current.** Who PatchTray is for, how it
  should look and feel, and its accessibility goals.
- [`design-system.html`](../design-system.html) — **current.** Colors, type,
  spacing and controls, with examples to try.
- [`graph-state-relocation-spec-v3.md`](graph-state-relocation-spec-v3.md) —
  **current,** for the released app only. Implemented relocation of graph
  `nodes`/`edges` state out of `App` into an external store with split
  structure/position revisions, so a node drag stops rerendering the whole
  application tree on every pointer move. Includes the call-site inventory,
  phased migration, live-audio risk register, and measured acceptance
  criteria.
- [`live-performance-gap-roadmap.md`](live-performance-gap-roadmap.md) —
  **proposed.** Ideas for playing live, such as scenes, set lists and changing
  presets without a gap, compared with Cantabile and MainStage.

## Installer and release

- [`evergreen-online-installer-spec.md`](evergreen-online-installer-spec.md) —
  **current.** Canonical immutable browser-facing launcher, signed-feed and
  payload trust model, Cloudflare R2/Worker delivery, direct CI publication,
  migration, and production acceptance contract.
- [`download-links.md`](download-links.md) — **current.** Addresses of the
  online installer and of the files of version 0.5.7.
- [`burn-bootstrapper-installer-plan.md`](burn-bootstrapper-installer-plan.md)
  — **history.** How the setup program of the released app was designed, built
  and tested.
- [`burn-bootstrapper-handoff.md`](burn-bootstrapper-handoff.md) —
  **history.** Short state of that work, with the manual installer checks that
  were open then.

These guides are next to the code they are about:

- [Packaging the native build](../packaging/rune/README.md), and
  [its updates](../packaging/rune/updates/README.md)
- [Release setup](../.github/RELEASE_SETUP.md) for the released app
- [Checks for the native app](../testing/rune-checks/README.md)
- [Download Worker](../infra/downloads/README.md) and
  [release credential broker](../infra/release-credentials/README.md)

## Maintenance rule

Prefer updating one of the canonical documents above over creating another
handoff. If a temporary investigation document is necessary, give it an
explicit removal condition and delete it when the outcome is reflected here,
in the relevant contract, or in automated coverage. If the state of a document
changes, change it in this index too.
