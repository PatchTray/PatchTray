# PatchTray Documentation

PatchTray is free and open source, under the [AGPL-3.0](../LICENSE). The
[main README](../README.md) says what it does, how to build it and what each
folder is for, and [CONTRIBUTING.md](../CONTRIBUTING.md) explains how to test
and send a change.

This folder has the details. Start with [PatchTray for Windows](rune.md): how to
use the app, supported routes, build steps, settings migration and rollback.

## Where the code is

| Part | Good places to start reading |
| --- | --- |
| The app | [`src-rune/app.rs`](../src-rune/app.rs) holds the state of the window, and [`src-rune/ui.rs`](../src-rune/ui.rs) draws it. [Native components](rune.md#native-components) describes the rest |
| The core | [`src-core/controls.rs`](../src-core/controls.rs) carries out what the window asks for. [`src-core/graph_policy.rs`](../src-core/graph_policy.rs) checks every patch before the engine gets it |
| The audio engine | [`src-cpp/src/bridge.cpp`](../src-cpp/src/bridge.cpp) leads from Rust into C++. Devices, plug-ins, MIDI and the live patch are in [`src-cpp/src/engine`](../src-cpp/src/engine) |
| Presets and settings | [`json_schema`](../json_schema) describes both kinds of file |

### The app before 0.6

Versions up to 0.5.7 had a window made with React inside a
[Tauri](https://tauri.app) app. Its code, its installers and its download service
are no longer on `main`, but they are in the history:

- The tag [`v0.5.7`](https://github.com/PatchTray/PatchTray/tree/v0.5.7) has the
  source of the last version.
- Commit
  [`a2ef321`](https://github.com/PatchTray/PatchTray/tree/a2ef321f4f884c6768706895daf32bf79f69b85e)
  is the last one with that app. There it is under the AGPL-3.0 and has no limits.

## What is current and what is history

Every entry below begins with the state of the document:

- **Current** describes how PatchTray works now.
- **Proposed** is a design or an idea. None of it is built, or only a part.
- **History** records finished work. It is kept for its reasons and test
  results, and details in it can be out of date.

Many documents are older than this app, so they name files of
[the one before it](#the-app-before-06), in `src` and `src-tauri`. Several Rust
files from `src-tauri/src` are in `src-core` now. What these documents say about
the audio engine holds for both apps. The `.html` files are pages to open in a
browser, because GitHub shows only their source.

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
  [Device support](rune.md#device-support) says what the app has of it.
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
- [`live-performance-gap-roadmap.md`](live-performance-gap-roadmap.md) —
  **proposed.** Ideas for playing live, such as scenes, set lists and changing
  presets without a gap, compared with Cantabile and MainStage.

## Building, testing and releases

These guides are next to the code they are about:

- [Checks for the app and the engine](../testing/rune-checks/README.md)
- [PatchTray Voice](../src-voice/README.md)
- [Packaging](../packaging/rune/README.md),
  [updates](../packaging/rune/updates/README.md) and
  [third-party notices](../packaging/rune/notices/README.md)
- [Release setup](../.github/RELEASE_SETUP.md)

## Maintenance rule

Prefer updating one of the canonical documents above over creating another
handoff. If a temporary investigation document is necessary, give it an
explicit removal condition and delete it when the outcome is reflected here,
in the relevant contract, or in automated coverage. If the state of a document
changes, change it in this index too.
