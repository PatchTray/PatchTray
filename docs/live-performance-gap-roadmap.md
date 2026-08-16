# PatchTray Live-Performance Gap Roadmap

**Status:** Product roadmap
**Updated:** 2026-08-16
**Baseline:** PatchTray 0.5.7, including MIDI routing and host-control bindings

## Executive summary

PatchTray is currently a capable Windows VST3 host and visual live-audio patchbay. Cantabile and MainStage extend the same foundation into complete live-performance environments through rig organization, host-level control bindings, seamless patch switching, performance-focused interfaces, musical MIDI transformation, transport, and stage-management tools.

The primary gap is therefore not basic plugin hosting or audio routing. It is the control, recall, and performance layer around the graph.

The fastest route to meaningful competitive parity is:

1. Host-action MIDI bindings.
2. Scenes and ordered set lists.
3. Seamless, preloaded switching.
4. A focused Performance Mode.
5. Mixer utility nodes and parallel-path latency compensation.
6. Musical MIDI transforms and external MIDI.
7. Tempo, playback, recording, and show tools.

PatchTray should not attempt to reproduce every MainStage or Cantabile feature. It should preserve its differentiation: a literal, inspectable node graph; strong Windows device support; VoiceMeeter integration; and a compact system-tray workflow.

## Current PatchTray baseline

PatchTray already provides:

- A node-based, per-channel audio graph.
- Multiple input and output nodes on the selected logical device.
- ASIO, WASAPI shared/exclusive/low-latency, and DirectSound backends.
- VoiceMeeter Patch Insert awareness and channel mapping.
- VST3 scanning, hosting, native editors, state persistence, bypass, and mute.
- Curated plugin parameter pages with up to five six-control pages per node.
- Flat presets with save, save-as, rename, delete, autoload, and dirty-state protection.
- Editable graph keyboard shortcuts, undo/redo, copy/paste, and node duplication.
- Aggregate CPU, deadline headroom, latency, xrun, and I/O meter telemetry.
- MIDI input nodes with exact device binding, hot-plug recovery, activity indication, channel allow-lists, fan-out, and panic recovery.
- Defensive real-time limits and immutable graph publication.

The MIDI baseline described above is included in PatchTray 0.5.7.

## Competitive gap matrix

| Area | PatchTray today | Cantabile/MainStage behavior | Priority |
| --- | --- | --- | --- |
| Rig organization | One flat preset list | Concert/set/patch or setlist/song/state hierarchies | Critical |
| Host control | Keyboard shortcuts; MIDI only enters plugins | Learnable MIDI mappings for parameters, host actions, patch changes, gains, and transport | Critical |
| Switching | Graph and plugin state are recalled on load | Fast or preloaded switching, controlled tails, and sustained-note policies | Critical |
| Live interface | The graph editor is the primary surface | Dedicated Live/Perform views with large controls and current/next patch information | Critical |
| Musical MIDI | MIDI channel allow-list | Note and velocity zones, splits, layers, transpose, curves, conditional routes, and transforms | High |
| Mixing | Graph summing and global input/output gain | Route gain, pan, mute/solo, sends, auxes, buses, sidechains, and utility processing | High |
| Reuse | Copy/paste nodes and complete presets | Shared racks, nested graphs, aliases, and concert-level processing | High |
| Engine scale | Sequential graph processing and aggregate metrics | Multi-core scheduling, detailed profiling, and mature large-rig workflows | High |
| Tempo and transport | No host tempo or transport | Patch/song tempo, tap tempo, metronome, MIDI clock, and Ableton Link | Medium-high |
| Media | No native playback or recording | Backing tracks, markers, loops, recording, and sometimes offline rendering | Medium-high |
| Stage information | No set view or show notes | Set lists, notes, lyrics/PDFs, ticker bars, and countdowns | Medium |
| External control | No MIDI output or feedback | External instruments, controller feedback, remote control, and Stream Deck integration | Medium |
| Plugin ecosystem | VST3 effects host on Windows | Cantabile supports a broader legacy VST ecosystem; MainStage includes Audio Units and a large sound library | Strategic/non-parity |

## Product model

The roadmap should evolve the current preset model rather than replace it.

### Proposed hierarchy

```text
Set list
└── Preset (complete graph and plugin instances)
    └── Scene (lightweight performance state)
```

- A **preset** remains the authoritative graph: nodes, connections, device affinity, plugin states, parameter layouts, and MIDI routes.
- A **scene** stores lightweight changes within that graph: parameter values, bypass/mute, route enabled state, gains, plugin programs, and performance-control values.
- A **set list** is an ordered collection of presets with optional breaks, notes, program numbers, and a preferred opening scene.

This model covers the most valuable parts of Cantabile songs/states and MainStage sets/patches without requiring a large new project abstraction immediately.

## Phase 0 — Complete the MIDI routing foundation

**Objective:** Merge and ship the current MIDI input routing work without weakening audio stability.

### Scope

- Verify the integrated MIDI routing and host-control regression suite.
- Verify representative instrument and effect VST3 plugins.
- Validate device disconnect/reconnect, overflow panic, sustained notes, channel filtering, and preset restoration.
- Document the initial boundary: physical MIDI input to a MIDI-capable VST3 plugin.
- Preserve plugin-returned MIDI for diagnostics, but keep plugin MIDI output edges disabled until Phase 3.

### Exit criteria

- No stuck notes after disconnect, overflow, graph replacement, or plugin failure.
- MIDI activity does not regress audio callback timing at supported limits.
- MIDI nodes and routes round-trip through preset schema v3.
- Missing MIDI hardware produces a recoverable state rather than an invalid preset.

## Phase 1 — Performance control core

**Objective:** Allow a performer to operate PatchTray without touching the graph or plugin editors.

### 1.1 Host-action binding service

Create a control path separate from real-time MIDI routing.

Initial binding targets:

- Load a preset or scene.
- Next/previous preset and scene.
- Toggle or explicitly set node bypass and mute.
- Global and per-node panic.
- Set master and future node/route gain.
- Set a curated plugin parameter.
- Open or close Performance Mode.

Required interaction behavior:

- Learn a MIDI source by moving or pressing a hardware control.
- Support note, CC, program change, pitch bend, and channel pressure sources where appropriate.
- Support absolute controls, momentary buttons, toggles, relative encoders, pickup/soft takeover, inversion, and min/max ranges.
- Allow preset-scoped and global bindings with explicit precedence.
- Show live activity, conflicts, source device status, and the resolved target.
- Never execute host actions on the audio callback.

### 1.2 Scenes

- Capture named states inside a preset.
- Recall parameter, bypass, mute, route-enabled, and gain changes without rebuilding the graph.
- Allow next/previous and direct selection from keyboard or MIDI bindings.
- Support locked scenes so live adjustments do not silently overwrite the saved state.
- Provide an explicit update/capture command.

### 1.3 Ordered set lists

- Create, rename, duplicate, reorder, import, and delete set lists.
- Add presets and optional breaks to a set list.
- Assign optional MIDI program numbers.
- Store the preferred initial scene for each entry.
- Warn about missing plugins, MIDI devices, audio bindings, or presets before performance.

### Exit criteria

- A user can navigate a complete set and change core controls from one MIDI controller.
- Scene recall does not reconstruct unchanged plugin instances.
- Global bindings can be overridden intentionally at preset scope.
- Set-list verification identifies every broken dependency before entering Performance Mode.

## Phase 2 — Seamless switching and Performance Mode

**Objective:** Make PatchTray safe and legible during a live performance.

### 2.1 Preload and transition engine

- Preload at least the current and next set-list entries within a configurable memory budget.
- Reuse stable plugin instances and shared resources where safe.
- Publish scene changes atomically at an audio-block boundary.
- Define per-preset transition behavior:
  - preserve previous tails;
  - immediately silence previous audio;
  - short configurable crossfade.
- Define MIDI transition behavior for held notes, sustain, panic, and deferred switching.
- Report preload progress, memory use, missing dependencies, and failures before a switch is attempted.

### 2.2 Performance Mode

Build a constrained performance surface rather than a free-form MainStage layout editor.

Default surface:

- Current preset and scene.
- Next preset and scene.
- Large previous/next controls.
- Eight to sixteen pinned controls derived from the existing parameter-page system.
- Master and active-I/O meters.
- Audio device, MIDI device, xrun, headroom, and preload health.
- Panic and mute-all controls.
- Optional notes panel.

Requirements:

- Full-screen and windowed operation.
- Keyboard, MIDI, mouse, and touch operation.
- No destructive graph editing.
- No modal save prompts during performance.
- Large, high-contrast state indicators that do not rely on color alone.
- Screen-saver and power-state guidance suitable for a live Windows machine.

### Exit criteria

- A complete performance can be run without opening the graph editor.
- Switching a preloaded set entry does not cause an audible gap under the supported test rig.
- Transition behavior remains deterministic with sustained MIDI notes and long plugin tails.
- All critical failures remain visible in full-screen mode.

## Phase 3 — Mixer and musical MIDI depth

**Objective:** Close the core routing and keyboard-performance gaps.

### 3.1 Mixer vocabulary

Add explicit graph-native controls:

- Gain/trim.
- Pan/balance.
- Mute and solo.
- Polarity inversion.
- Mono/stereo split and merge.
- Channel mapping.
- Sample delay.
- Send and return.
- Meter and analyzer utility nodes.

Add parallel-path plugin delay compensation. Current latency measurement is useful telemetry, but it does not prevent phase misalignment when dry and processed paths are summed.

### 3.2 MIDI transforms

- Note-range and velocity-range filters.
- Transpose and octave shift.
- Source-to-target channel remapping.
- Velocity curves and fixed velocity.
- CC allow/block/remap.
- Program and bank filtering.
- Conditional routes controlled by a pedal or other binding state.
- A visible keyboard-range overview for splits and layers.

### 3.3 MIDI output

- Plugin-to-plugin MIDI routes.
- Physical MIDI output nodes.
- External-instrument definitions.
- Bounded SysEx support after an explicit storage and safety policy is adopted.
- Reverse bindings for LED rings, controller displays, and motorized faders.

### Exit criteria

- Common keyboard splits and layers can be built without a helper plugin.
- Parallel audio paths remain time aligned within the declared compensation limits.
- External MIDI devices can participate in presets and scenes with deterministic recovery.
- Controller feedback cannot form uncontrolled feedback loops.

## Phase 4 — Tempo, media, and stage tools

**Objective:** Cover complete-song performance workflows.

### 4.1 Tempo and transport

- Global, preset, and scene tempo.
- Time signature.
- Tap tempo.
- Configurable metronome and output routing.
- MIDI clock input/output.
- Evaluate Ableton Link after MIDI clock behavior is stable.

### 4.2 Media and recording

- Audio-file playback nodes with markers, looping, gain, fades, and scene/set-list triggers.
- Optional MIDI-file playback after host MIDI output exists.
- Stereo master recording first, followed by selected stems.
- Automatic recording triggered by engine, preset, or transport state.

### 4.3 Show information

- Per-preset and per-scene notes.
- Lyrics, images, and PDF pages.
- Elapsed and remaining timers.
- Current/next item ticker.
- Set-list verification and printable/exportable summaries.

### Exit criteria

- A performer can run backing tracks, tempo-synchronized plugins, notes, and recording from Performance Mode.
- Media continues or stops across scene/preset changes according to an explicit scope policy.
- Missing media is detected during set-list verification.

## Phase 5 — Scale, resilience, and remote operation

**Objective:** Support large professional rigs and unattended operation.

Potential work:

- Per-plugin and per-path performance profiling.
- Multi-core processing of independent graph branches.
- Automatic backup and last-known-good recovery.
- Startup safe mode for a crashing plugin or corrupt preset.
- Missing-plugin relinking and controlled substitution.
- Out-of-process plugin isolation where the latency and compatibility tradeoffs are acceptable.
- Stream Deck integration.
- Local web or tablet remote control.
- OSC support if demanded by show-control users.
- The separately specified Direct Mixer Mode for multiple independently clocked devices and PatchTray-owned virtual endpoints.

Direct Mixer Mode is a major platform expansion and should not block the earlier performance-control milestones.

## Reliability requirements across all phases

Every performance feature must preserve the existing real-time safety direction.

- No filesystem, network, device enumeration, plugin lifecycle, or unbounded work on the audio callback.
- All live graph and scene changes are validated and prepared before atomic publication.
- Every queue and retained state has a documented size limit and overflow policy.
- A failed preload or scene application leaves the currently audible state intact.
- MIDI uncertainty triggers bounded panic behavior.
- Performance Mode exposes device state, headroom, xruns, missing dependencies, and recovery progress.
- Preset and set-list migrations preserve original files until an explicit successful save.
- Long-duration soak tests cover device hot-plug, UI occlusion, preset switching, MIDI bursts, and plugin editor activity.

## Explicitly deferred work

The following should not be required for the first competitive performance release:

- A bundled instrument and effect library comparable to MainStage.
- macOS Audio Unit hosting.
- VST2 support.
- A completely free-form performance-layout designer.
- A piano roll, sequencer, or DAW timeline.
- Preset morphing and randomization.
- Offline rendering.
- Network collaboration.
- Arbitrary surround formats.
- Unrestricted SysEx or MIDI 2.0/UMP guarantees.

These items can be reconsidered when product demand is demonstrated, but they do not address the present control-and-recall gap.

## Recommended release grouping

### Performance Foundation

- MIDI routing merged and hardened.
- Host-action MIDI learn and bindings.
- Scenes.
- Basic ordered set lists.

### Stage Ready

- Preloaded switching and transition policies.
- Performance Mode.
- Set-list verification.
- Gain/pan/mute/solo utility nodes.
- Parallel-path latency compensation.

### Musician Workflow

- MIDI transforms, splits, and layers.
- Reusable subgraphs/racks.
- Tempo, metronome, and clock.
- Backing tracks and recording.
- Notes and timers.

### Professional Rig

- External MIDI and controller feedback.
- Advanced diagnostics and multi-core scheduling.
- Remote and Stream Deck control.
- Plugin isolation/recovery hardening.
- Direct Mixer Mode, if it remains aligned with the product strategy.

## Strategic product boundary

PatchTray's current product definition focuses on Windows creators, streamers, and live-input processing rather than exclusively on keyboard performers. That focus should determine how far parity work proceeds.

For the existing creator/live-effects audience, the highest-value subset is:

- host bindings;
- scenes;
- seamless recall;
- a simplified performance surface;
- mixer utility nodes;
- remote control;
- recording.

For an explicit Cantabile replacement position, PatchTray must additionally deliver:

- musical MIDI transforms;
- instruments and external MIDI workflows;
- reusable racks;
- set lists and show notes;
- tempo, clock, and backing tracks;
- large-rig performance and recovery tooling.

The first subset strengthens PatchTray's current identity. The second expands it into a full live-performance workstation.

## Reference material

- [Cantabile Guides](https://www.cantabilesoftware.com/guides/)
- [Cantabile Bindings](https://www.cantabilesoftware.com/guides/bindings)
- [Cantabile MIDI Route Settings](https://www.cantabilesoftware.com/guides/midiRoutes)
- [Cantabile Racks](https://www.cantabilesoftware.com/guides/racks)
- [Cantabile Song and Rack States](https://www.cantabilesoftware.com/guides/states)
- [Cantabile Set Lists](https://www.cantabilesoftware.com/guides/setLists)
- [Cantabile Live Mode](https://www.cantabilesoftware.com/guides/liveMode)
- [MainStage 4.3 User Guide](https://support.apple.com/guide/mainstage/welcome/mac)
- [MainStage layers and splits](https://support.apple.com/guide/mainstage/overview-of-layers-and-splits-mstg00d8b689/mac)
- [MainStage screen-control multimapping](https://support.apple.com/guide/mainstage/map-a-screen-control-to-multiple-parameters-mstgaa5e4076/mac)
- [MainStage Perform mode](https://support.apple.com/guide/mainstage/use-perform-mode-mstg83736df9/mac)
- [MainStage Playback in performance](https://support.apple.com/guide/mainstage/the-playback-plug-in-in-performance-mstgb23bc9fc/mac)
- PatchTray `docs/midi-support-architecture-spec.html`
- PatchTray `docs/direct-mixer-mode-spec.md`
- PatchTray `docs/general-device-io-plan.md`
