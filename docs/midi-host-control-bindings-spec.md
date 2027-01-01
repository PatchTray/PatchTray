# PatchTray MIDI Host-Control Bindings Specification

**Status:** Implemented (2026-08-16)
**Date:** 2026-08-10
**Version:** 1.0
**Applies to:** PatchTray desktop — Tauri 2 + React 19 frontend, Rust trust/persistence layer, C++/JUCE engine (Windows)
**Cross-references:**
- [`midi-support-architecture-spec.html`](midi-support-architecture-spec.html) §08 "Mapping boundary" — routing vs. binding separation, the shared ingress callback with an optional second control queue, and the device-registry lifecycle rules this spec extends.
- [`live-performance-gap-roadmap.md`](live-performance-gap-roadmap.md) §1.1 "Host-action binding service" — this document is the implementation-ready contract for the v1 slice of that roadmap item (curated plugin parameters plus node bypass/mute). Preset/scene navigation, panic, gain, transport, and Performance Mode bindings remain roadmap items and are explicitly deferred here.

**Normative language:** MUST, MUST NOT, SHOULD, SHOULD NOT, and MAY are used per RFC 2119. This document is a product/architecture contract, not code. Where a requirement names an existing file, the file is the implementation anchor; where it names a new module, the module name is a suggestion that implementers MAY rename.

---

## 1. Status and decision summary

PatchTray already routes physical MIDI input to MIDI-aware VST3 plugins through a real-time, bounded, panic-safe pipeline (see `midi-support-architecture-spec.html`). This spec adds the **host-control binding layer**: learnable mappings that turn MIDI events into PatchTray-owned control actions — setting curated plugin parameters and toggling node bypass/mute — without disturbing real-time routing.

Decisions pinned in this version:

| # | Decision |
| --- | --- |
| D1 | First release ships **preset-scoped** bindings for curated/assigned automatable plugin parameters and the node actions `bypass` and `mute`. Global bindings, preset/scene navigation, panic, transport, MIDI output/feedback, 14-bit CC/NRPN, SysEx, MIDI 2.0, and multi-target mappings are **not** implemented. Extension points are reserved and the list is restated as deferred in §14. |
| D2 | A new Settings tab labeled `midi control`, positioned immediately after `keyboard` (`src/components/SettingsDialog.tsx`, `TABS` at line 110). It edits the **active preset**, states `saved with this preset` explicitly, applies edits to the running session immediately, marks the preset dirty, and persists only through the existing Save/Save As flow. Existing unsaved-change protection applies. |
| D3 | Mapping cap is **128 per preset**. One exact source tuple maps to one target, and one target has one mapping. Reassignment requires explicit conflict confirmation. Missing devices and dangling targets remain persisted, inert, and visible; the app MUST NOT auto-rebind by display name and MUST NOT silently delete user intent. |
| D4 | Learn flow is target-first with the state machine `idle -> selecting_target -> capturing_source -> confirming -> committed | cancelled | expired`, detailed in §4. |
| D5 | Persistence bumps the preset schema to **v4** with a new root array `midi_control_bindings`, distinct from the per-node `midi_binding` routing field. New builds accept v1–v4 and migrate only in memory; saves write v4; >v4 rejects fail-closed (§7). |
| D6 | The control path reuses the JUCE `MidiDeviceRegistry` and the existing ingress callback; there is no Web MIDI and no second MIDI backend. Matching/transform runs on the C++ engine control thread. Raw MIDI never crosses C++/Rust FFI or Tauri (§8). |
| D7 | All budgets and invariants are measurable and fixed; they are listed in §9. An overflow drops control intent and increments a counter; it never triggers the routing panic path. |

### 1.1 Relationship to existing MIDI routing

The routing architecture (`midi-support-architecture-spec.html` §08) establishes: *"Routing and mapping may observe the same controller, but they are not the same graph operation."* This spec implements the orange "Host bindings — later" lane of that boundary diagram:

- Routing stays the sample-accurate, timestamped path from the ingress queue to MIDI-aware VST3 plugins. Mapping is a separate, control-rate path.
- The JUCE ingress callback MAY duplicate accepted short packets into a second bounded SPSC queue — the **control-tap queue** — but only while binding/learn is active (§8.2). The routing queue is untouched.
- The device registry already opens "the union of exact MIDI identifiers referenced by the active graph and, later, active host bindings" (`midi-support-architecture-spec.html` §07 lifecycle rule). This spec defines that later union exactly: graph routes ∪ enabled bindings ∪ temporary learn sources (§8.1).
- Mapping targets reuse the native `SET_PARAM` command path for parameters and a new shared runtime-control fast path for bypass/mute (§8.5). Neither path re-enters the real-time routing pipeline.

---

## 2. Goals, non-goals, terminology

### 2.1 Goals

- A performer can operate PatchTray without touching the graph or plugin editors: move a hardware control to set a curated parameter; press a button to bypass or mute a node.
- A reliable, accessible **learn** flow that is target-first, non-destructive, and safe under hardware churn.
- Full editability after learning: enable/disable, retarget, channel, transform/behavior, relearn, clear — all inside the `midi control` Settings tab.
- A contract that stays memory-efficient and real-time-safe at fixed, published limits, consistent with the existing safety-limits model (`src-cpp/include/SafetyLimits.h`).

### 2.2 Non-goals (v1)

- Global (non-preset) bindings; preset/scene navigation; panic; transport/clock; MIDI output or feedback/echo; 14-bit CC/NRPN; SysEx; MIDI 2.0; velocity zones/splits/curves; multi-target mappings; automatic rebinding by display name. All are deferred work, not bugs (§14).
- Plugin-owned MIDI learn (a plugin's own MIDI learn UI/state) remains the plugin/JUCE routing responsibility and is not duplicated or managed by this host-binding service.

### 2.3 Terminology

| Term | Meaning |
| --- | --- |
| mapping | One user-facing row: a MIDI source tuple wired to one target with transform/behavior options. |
| binding | The persisted record for a mapping (`midi_control_bindings[]` entry). "Mapping" and "binding" are interchangeable in this spec; "binding" is used where persistence or the compiled table is meant. |
| source tuple | Exact device identifier + protocol (`midi1`) + channel (1..16 or any) + message kind + number where applicable. |
| target | Either `node_param` (node_id + param_id) or `node_action` (node_id + `bypass` \| `mute`). |
| eligible control | A UI surface in the main app that can become a target during learn (§4.3). |
| learn session | A single native token-bound capture attempt (§4.5). |
| control-tap queue | The bounded SPSC queue duplicating accepted short packets for the binding/learn path (§8.2). |
| compiled binding table | The immutable, Rust-validated, C++-revalidated table the engine control thread matches against (§8.4). |
| control thread | A dedicated C++ `std::thread` — the `control_thread` member in `src-cpp/src/engine/AudioEngineImpl.h:655`, running `AudioEngine::Impl::control_loop` in `src-cpp/src/AudioEngine.cpp:859`. Never the audio callback, never the JUCE message thread. |
| continuous target | A plugin parameter driven by normalized [0,1] values. |
| discrete target | A plugin parameter with steps (including stepped params) triggered by edges, plus the actions bypass/mute. |

---

## 3. User experience — the `midi control` Settings tab

### 3.1 Placement and scope framing

- The Settings tab list gains `{ id: "midi", label: "midi control" }` **immediately after** `keyboard` in `TABS` (`src/components/SettingsDialog.tsx:110`), and `SettingsTab` gains `"midi"` (line 52).
- The tab header and a persistent inline banner MUST state: **"Controls the active preset — mappings are saved with this preset."**
- Every edit in this tab applies to the running session immediately, marks the preset dirty, and persists only when the user invokes Save/Save As in the existing flow. The existing unsaved-change protection (preset switch/close prompts; `isPresetDirty` in `src/app/hooks/usePresets.ts:273` with `presetFingerprint` in `src/utils/graphUtils.ts:671`) MUST cover binding edits (§7.4).
- The tab is always reachable; bindings are session/preset-scoped, so on a blank/unsaved session edits are held in session state and saved with the first Save/Save As, exactly like graph edits.

### 3.2 Tab layout (top to bottom)

1. **Device status** — the **complete bounded MIDI catalog** from the registry (≤ `kMidiCatalogEntries` = 256, `src-cpp/include/SafetyLimits.h`) plus synthesized rows for referenced identifiers absent from the catalog. A catalog-only device is shown as `available` / `closed`; an open handle shows its `MidiSourceState` (`opening` / `connected` / `error`); an absent referenced identifier shows `missing`. Every row identifies why it is open/referenced (graph route, enabled binding, or active learn session) without pretending an unopened device is connected.
2. **Mapping list** — filterable (text filter over node label, target name, source name), grouped by node, each group headed by the node label.
   - Each row shows **target + source** (e.g. `Chorus → Depth · Knob 1 · CC 74 · ch 1`), an enable/disable switch, and an availability badge (`device offline`, `target unavailable`, `error`).
   - Row actions: target change through an **eligible-target selector**, channel exact/any, transform/behavior edits, `[ relearn ]`, `[ clear ]`.
   - Row `[ clear ]` is immediate and MUST emit an accessible announcement ("mapping cleared for …"). `[ clear all ]` MUST require confirmation.
3. **Toolbar** — mapping count (`n / 128`), `[ learn ]` (opens the learn flow, §4), `[ clear all ]` (confirmed).
4. **Empty state** — "No MIDI mappings for this preset" plus a `[ learn ]` CTA and a one-line how-it-works hint.
5. **Offline/error states** — bindings referencing a missing device or a dangling target remain visible and editable, marked inert (§6.4, §10). A device in `error` shows the registry error code.

### 3.3 Row edit semantics

- **Enable/disable**: disabled bindings are persisted, not deleted, and produce no control actions and no source-open requirement.
- **Target change**: the selector lists eligible targets — parameters assigned to any curated page plus bypass/mute — across all nodes and pages in the current graph (§4.3). Choosing a target that already has a mapping triggers the conflict confirmation (§10.2) before replacement.
- **Channel**: exact 1..16 or `any`.
- **Continuous options** (continuous targets only): `mode` (`absolute`, `relative_twos_complement`, `relative_binary_offset`), `pickup` (default **on** for absolute), `invert`, normalized `min`/`max`, `relative sensitivity` where applicable. All bounds per §7.6.
- **Action/discrete behavior** (discrete targets and bypass/mute): `toggle` (default), `momentary`, `on_only`, `off_only` (§6.5).
- **`[ relearn ]`**: enters the learn flow with the row's target preselected; capture/confirm then replaces the row's source tuple (§4.9).

---

## 4. Learn UX and state machine

### 4.1 State machine

```text
idle ──[learn]──────────────────────────────► selecting_target ──[eligible control chosen]──► capturing_source
idle ──[relearn on a row]──────────────────────────────────────────────────────────────────► capturing_source
capturing_source ──[distinct candidate settles 400 ms]──► confirming
confirming ──[use this]─────────────────────────────────► committed ──► idle (Settings reopened)
confirming ──[retry]────────────────────────────────────► capturing_source
selecting_target / capturing_source / confirming ──[cancel]─────────► idle (writes nothing)
capturing_source / confirming ──[60 s inactivity expiry]────────────► idle (writes nothing)
any state ──[preset switch | window blur | window minimize]─────────► idle (writes nothing)
```

- `committed` is the only transition that writes (creates or replaces one mapping, atomically).
- Exit rules: `cancel`, `expiry`, `preset switch`, `window blur`, `window minimize` all exit safely and write nothing. `cancel`/`expiry` reopen Settings on the `midi control` tab (learn was initiated there) and restore focus; `preset switch`/`blur`/`minimize` exit without reopening Settings.

### 4.2 Entering learn (`[ learn ]`)

- Pressing `[ learn ]` in the Settings `midi control` tab closes Settings, returns to the main app, and starts `selecting_target`.
- While learn is active:
  - Normal graph shortcuts are suppressed (the graph keymap layer in `src/components/PatchNode.tsx` and the global shortcut listener are bypassed for the session).
  - A status-bar **mode chip/coach** shows `learning — pick a control` with a `Cancel` button; it also carries the instruction text and `[ learning ]` marker.
  - **Available**: pan/zoom, node selection, parameter-page navigation, inspector open/close.
  - **Inert**: unrelated destructive/action surfaces — node delete/duplicate/rename, connection creation/removal, meters, ports, node GUI, and parameter-page editing. Clicking an inert control shows a coach hint ("not an eligible control") and does nothing else.
- Keyboard: `Tab`/arrow keys move among eligible controls, `Enter`/`Space` selects, `Escape` cancels the session.

### 4.3 Eligible controls

- **Eligible**: enabled automatable plugin parameters (VST3 `kCanAutomate` reflected in `ParamDescriptor.flags`, `src/types.ts:549`) **assigned to any curated page** (the `paramPages`/`paramGrid` model, `MAX_PARAM_PAGES` and `PARAM_GRID_SLOTS` in `src/types.ts`), plus **bypass and mute** (`src/components/PatchNode.tsx`, `src/components/SemanticNodeInspector.tsx`, `src/components/controls/ParamWidget.tsx`).
- **Eligibility ≠ visibility**: during learn only the currently visible page/presentation is highlighted; navigating to another parameter page exposes that page's eligible params **while learn remains active**. The Settings target selector (§3.3) lists eligible targets across **all assigned pages**, not merely the currently visible page.
- **Not eligible**: GUI/open-editor, delete, rename, meter, port, and connection surfaces; unassigned or non-automatable parameters.

### 4.4 Highlight requirements (accessibility)

The highlight MUST NOT rely on color alone. All of the following MUST be present:

- Orange outline plus dimming of non-eligible content (visual, non-color channel: outline shape + brightness change).
- Text/status instruction line in the coach chip; `[ learning ]` marker or equivalent text.
- Focus state on the currently selected eligible control (keyboard target selection, §4.2).
- ARIA: `aria-describedby` pointing at the instruction text, `role="status"` chip, live announcements (`aria-live`) for candidate arrival, selection, and session exit.
- Reduced-motion behavior: under `prefers-reduced-motion`, outline and dimming render statically with no animation.

### 4.5 Learn session token and capture

- A **single native learn session token** (monotonic generation) is minted per session. A second session supersedes the first: events carrying a stale token are ignored. The token gates both capture and candidate forwarding.
- Capture listens to the MIDI catalog inputs opened for the learn session: learn normally opens **all available catalog inputs** temporarily, and hotplugged inputs join while capture is active (subject to the 32-source union cap, §8.1). Accepted message kinds: **CC, Note, Pitch Bend, Channel Pressure, Program Change** (acceptance per compatibility, §6.2).
- MUST ignore: clock, active sensing, system realtime, SysEx, and any other message kinds. A Note On with velocity 0 is a Note Off.
- The UI shows only a **coalesced typed candidate summary**: device display name, message kind, number (where applicable), channel — never a raw event stream.

### 4.6 Candidate settle and confirmation

- While capturing, the latest **distinct** candidate is shown; a 400 ms settle window elapses before the candidate is offered for confirmation. A distinct candidate arriving within the window replaces the previous one and restarts the window.
- The confirmation bar offers `[ use this ]`, `[ retry ]`, `[ cancel ]`. `[ retry ]` clears the candidate and returns to capture. There is no auto-commit.
- Existing host bindings are suppressed while capturing (their actions do not fire), so capturing a source already in use does not double-trigger the old mapping. Normal real-time MIDI routing to plugins is **not** interrupted.

### 4.7 Commit

- `[ use this ]` atomically creates the mapping (or, after the conflict confirmation in §10.2, removes every displaced mapping and inserts the proposed one), exits learn, reopens Settings on the `midi control` tab, scrolls to and focuses the new/changed row, and announces success ("mapping learned for …").
- The committed source tuple is taken from the **confirmed candidate only** — the exact device identifier is captured at the native layer; the display name is retained only for UI (§6.1).

### 4.8 Exit safety

Cancel, expiry, preset switch, window blur, and window minimize MUST exit safely: the learn session token is invalidated, the temporary learn source set is released if nothing else references it, nothing is written, and (for cancel/expiry) the `midi control` tab reopens with focus restored.

### 4.9 Relearn

`[ relearn ]` on a row enters the same flow with the row's target preselected: it goes straight to `capturing_source`, and confirmation replaces the row's source tuple. All other rules are identical.

### 4.10 Precedent

The recorder pattern in `src/components/KeybindSettings.tsx` (window capture-phase keydown, Escape cancels, live announcement on cancel/commit) is the interaction precedent; the MIDI flow extends it to native hardware capture with token-bound expiry.

---

## 5. Goals vs. scope table (traceability)

| User requirement | Section |
| --- | --- |
| New MIDI configuration section in Settings | §3 |
| `[ learn ]` closes Settings, returns to the main app, highlights eligible controls incl. node params and toolbar bypass/mute | §4.2–§4.4 |
| After learning, the mapping is editable in MIDI Settings | §3.3 |
| Memory-efficient and safe implementation | §8, §9 |

---

## 6. Target/source compatibility and mapping behavior

### 6.1 Source identity persistence

A persisted source identity is the exact tuple:

- `device_identifier` — exact native identifier (selection authority). Bounded per `kMidiIdentifierBytes` (1024).
- `protocol` — `"midi1"` in v1 (extension point for future protocols).
- `channel` — integer 1..16 or `null` = any.
- `message` — `{ "kind": "cc" | "note" | "pitch_bend" | "channel_pressure" | "program_change", "number": 0..127 }`; `number` applies to cc/note/program_change only.
- A bounded display name (`device_name`, ≤ `kMidiNameBytes` = 256) is retained **only for UI**; it is never used for matching or rebinding.

### 6.2 Source × target compatibility

| Source kind | Number range | Continuous param | Discrete param | Bypass/mute | Notes |
| --- | --- | --- | --- | --- | --- |
| `cc` | 0–127 | yes | yes | yes | absolute or relative; edges via hysteresis (§6.5) |
| `note` | 0–127 | no | yes | yes | Note On vel > 0 = press; vel 0 = Note Off |
| `pitch_bend` | −8192..8191 | yes | no | no | continuous only |
| `channel_pressure` | 0–127 | yes | no | no | continuous only |
| `program_change` | 0–127 | no | yes | yes | trigger only; no release |

A binding whose message kind is incompatible with its target (e.g. pitch bend driving bypass/mute) is invalid at validation time (§7.6) and cannot be created through the UI.

### 6.3 Continuous parameter semantics

- CC, pitch bend, and channel pressure drive continuous targets in **normalized [0,1]**.
- **Absolute processing** (CC, pitch bend, channel pressure): normalize the raw value to v ∈ [0,1] → optional invert (1−v) → scale to the output range [min, max] (default 0..1). **Pickup/soft takeover**: `pickup` (default on) compares the transformed controller value against the parameter's current value and acquires once the incoming value crosses it or falls within a fixed ±2/127 deadband; until acquisition the parameter is untouched. The controller cannot reach a current value outside [min, max], so the end nearest to it counts instead. With pickup off, the mapping writes directly.
- **Relative processing** (CC only): decode the signed delta per the dialect below → optional invert reverses the delta's sign → `current = clamp(current + delta * sensitivity / 100, min, max)`, where `sensitivity` is **percentage points per encoder unit** (default 1.0, bounds [0.01, 4.0] per §7.6). Pickup is ignored for relative modes.
- **Relative dialects** (CC value): `relative_twos_complement` — 0x00=0, 0x01..0x3F=+1..+63, 0x40=−64, 0x41..0x7F=−63..−1; `relative_binary_offset` — 0x40=0, 0x41..0x7F=+1..+63, 0x3F..0x00=−1..−64.
- Stepped parameters remain addressable in continuous mode; **plugin step quantization is authoritative** — the host dispatches the normalized value through the existing `SET_PARAM` semantics and never pre-quantizes.
- Per-target coalescing: only the latest continuous value per target per control-loop tick is dispatched (§8.3).

### 6.4 Discrete and action semantics

- Note/CC/program-change may trigger discrete parameters and bypass/mute.
- **Toggle** (default): triggers on a **rising edge with hysteresis** — high threshold 64, re-arm below 32. For notes the edge is Note On (vel > 0) and re-arm is Note Off/vel-0; for CC the edge is a value crossing from <64 to ≥64 and re-arm is a value <32; for program change every received program is an edge (no re-arm needed).
- **Endpoint semantics (discrete plugin parameters)**: off = `min` (default 0) and on = `max` (default 1), passed through `SET_PARAM` so plugin quantization remains authoritative (the host never pre-quantizes). Toggle alternates the two endpoints; momentary/on_only/off_only set those endpoints. Bypass/mute use boolean false/true.
- **Momentary**: press sets the target state, release restores it. Requires a release notion — notes have Note Off; CC derives release from value <32. **Unavailable for sources without a release** (program change; momentary is not offered for it).
- **on_only / off_only**: explicitly set the target state on the triggering edge.
- **Warn, do not prohibit**: when the same source is also MIDI-routed into the target plugin (the graph route reaches the plugin's own MIDI input), the Settings row shows a warning that the plugin-owned mapping may also react to the same events.

### 6.5 Behavior availability by source

| Behavior | `cc` | `note` | `program_change` |
| --- | --- | --- | --- |
| continuous | yes | no | no |
| toggle (default) | yes | yes | yes |
| momentary | yes (derived release) | yes | no |
| on_only | yes | yes | yes |
| off_only | yes | yes | yes |

---

## 7. Persistence and schema v4

### 7.1 Version policy

- **Bump `PRESET_SCHEMA_VERSION` from 3 to 4** (`src-tauri/src/presets.rs:14`).
- New root field `midi_control_bindings: []` — distinct from the per-node `midi_binding` routing field (`MidiBinding` in `src/types.ts`, used by `midi_input` nodes). The two are independent: routing binds a device to a node; host control binds a source tuple to a parameter/action.
- **Absent on v1–v3 means empty.** A v1–v3 file loads with an in-memory empty array.
- **v4 requires `midi_control_bindings`** (including an empty array) in validated v4 documents; v1–v3 default it to `[]` in memory when absent.
- **Loads migrate only in memory and never rewrite the file.** This matches the existing `migrate_preset_graph` contract (`src-tauri/src/presets.rs:50`), which mutates the in-memory document only. The source file is written only by explicit Save/Save As.
- **New builds accept v1–v4.** `migrate_preset_graph` accepts `version <= 4`; for v1–v3 it inserts the default empty `midi_control_bindings` in memory only when absent — a hand-added field on a v1–v3 file is preserved and its records validated exactly like v4 records.
- **>v4 rejects fail-closed** — same behavior as today's `version > PRESET_SCHEMA_VERSION` error path (`presets.rs:60`); the file is left untouched and the load is refused.
- **Explicit saves write v4** via `inject_preset_schema` (`presets.rs:99`).

### 7.2 Why v4 is required

A v3 additive field would be silently destroyed by pre-feature builds: those builds rebuild preset JSON from known roots — `merge_ui_graph` (`presets.rs:238`) overlays only `device_affinity`/`nodes`/`connections` before writing, and `format_preset_json` normalizes the document — so a round-trip through an old build would strip the unknown root and the user's mappings would vanish on the next save. v4 makes old builds **reject** the file instead (their `version > 3` check fails) and leave it untouched, so a downgrade cannot corrupt data. This is the same reasoning that already protects v1/v2/v3 boundaries, and it is the contract for every future additive root field.

### 7.3 Record schema

```json
{
  "$schema": "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/preset.schema.json",
  "schema_version": 4,
  "nodes": [ /* unchanged */ ],
  "connections": [ /* unchanged */ ],
  "device_affinity": { /* unchanged */ },
  "midi_control_bindings": [
    {
      "id": "mb-01",
      "enabled": true,
      "source": {
        "device_identifier": "mmi:00000000-0000-0000-0000-000000000000",
        "protocol": "midi1",
        "device_name": "AKAI MPK mini"
      },
      "match": {
        "channel": 1,
        "message": { "kind": "cc", "number": 74 }
      },
      "transform": {
        "mode": "absolute",
        "pickup": true,
        "invert": false,
        "min": 0.0,
        "max": 1.0,
        "sensitivity": 1.0
      },
      "target": {
        "type": "node_param",
        "node_id": "plugin-7",
        "param_id": 3
      }
    },
    {
      "id": "mb-02",
      "enabled": true,
      "source": {
        "device_identifier": "mmi:00000000-0000-0000-0000-000000000000",
        "protocol": "midi1",
        "device_name": "AKAI MPK mini"
      },
      "match": {
        "channel": null,
        "message": { "kind": "note", "number": 60 }
      },
      "transform": {
        "behavior": "toggle"
      },
      "target": {
        "type": "node_action",
        "node_id": "plugin-7",
        "action": "bypass"
      }
    }
  ]
}
```

Field rules:

| Field | Rules |
| --- | --- |
| `id` | Unique within the root array; bounded UTF-8 ≤ 64 bytes; generated by the frontend; stable across edits (row identity). |
| `enabled` | Boolean; default true. |
| `source.device_identifier` | Non-empty, ≤ `kMidiIdentifierBytes` (1024). Matching authority. |
| `source.protocol` | `"midi1"` in v1 (enum, extensible). |
| `source.device_name` | Optional, ≤ `kMidiNameBytes` (256), UI-only. |
| `match.channel` | Integer 1..16 or `null` (= any). |
| `match.message.kind` | `cc` \| `note` \| `pitch_bend` \| `channel_pressure` \| `program_change`. |
| `match.message.number` | Integer 0..127; required for cc/note/program_change; absent for pitch_bend/channel_pressure. |
| `transform` (continuous targets) | `mode` ∈ {`absolute`, `relative_twos_complement`, `relative_binary_offset`}; `pickup` bool; `invert` bool; `min`/`max` finite with 0 ≤ min < max ≤ 1; `sensitivity` finite in [0.01, 4.0] (relative only; ignored for absolute). |
| `transform` (discrete/action targets) | `behavior` ∈ {`toggle`, `momentary`, `on_only`, `off_only`}; `momentary` invalid for `program_change`. |
| `target` (discriminated) | `{ "type": "node_param", "node_id", "param_id" }` or `{ "type": "node_action", "node_id", "action": "bypass" \| "mute" }`. `node_id` ≤ `kNodeIdBytes` (128); `param_id` integer ≥ 0. |

Defaults on creation: continuous target → `absolute`, `pickup: true`, `invert: false`, `min: 0`, `max: 1`, `sensitivity: 1`; discrete/action target → `behavior: "toggle"`.

### 7.4 Required implementation changes (persistence)

1. **Frontend serialization** carries `midi_control_bindings` in the session graph JSON sent to Rust (alongside nodes/connections/device_affinity).
2. **`merge_ui_graph`** (`src-tauri/src/presets.rs:238`) explicitly overlays `engine["midi_control_bindings"] = ui["midi_control_bindings"]` from UI authority — the same pattern as `device_affinity` (line 264) — so native capture can never clobber or resurrect binding state.
3. **Dirty fingerprint** — `presetFingerprint` (`src/utils/graphUtils.ts:671`, used by `isPresetDirty` in `src/app/hooks/usePresets.ts:273`) includes `midi_control_bindings`, so binding edits mark the preset dirty and trigger unsaved-change protection.
4. **Schema and docs** — `json_schema/preset.schema.json` gains `midi_control_bindings` (required at v4, empty array allowed) with `schema_version` enum `[1, 2, 3, 4]`; the schema's conditional rules extend the existing device-affinity requirements to v2–v4 and the typed-connection requirements to v3–v4; this document is the authoritative contract; fixtures for v1–v4 acceptance and v5 rejection are added (§12).
5. **Rust validators** cover the full record shape and bounds (§7.6).

### 7.5 Invalid records and fail-closed vs. inert

- An invalid preset **version** (>v4) fails closed: the load is refused, nothing is written.
- Invalid **binding records** do NOT block the audio graph: the graph loads and runs; the invalid records are preserved verbatim, marked inert, and shown with a visible `error` badge in the `midi control` tab with the stable error code (§10). The user must explicitly correct or remove them; the app MUST NOT silently discard them.

### 7.6 Duplicate and conflict validation

- **Duplicate/overlapping source** — conflict is computed over the full tuple (protocol, device_identifier, channel, message.kind, message.number). Exact-channel bindings on different channels do not conflict. An `any` (`null`) channel selector overlaps **every** exact channel for the same device/protocol/message kind/number and MUST conflict with each of them; `null` is not treated as distinct. This preserves deterministic one-source behavior.
- **Duplicate target** — another record with the same (target.type, node_id, param_id|action).
- **Cap** — >128 records rejected (`BIND_LIMIT_REACHED`).
- Both duplicate kinds require explicit user confirmation before replacement in the UI (§10.2). Validation runs in Rust (authority) and is revalidated in C++ (guard).

### 7.7 Binding root vs. audio-session graph

The binding root is **not** part of the audio-session graph apply contract: Rust extracts `midi_control_bindings` from the UI graph before the graph payload is sent through `apply_audio_session`, and publishes the bindings separately through the dedicated compiled-table command (§8.4). The engine's graph publication path is untouched by binding contents.

---

## 8. System architecture, data flow, and lifecycle

### 8.1 Source lifecycle (registry union)

- Reuse `MidiDeviceRegistry` (`src-cpp/include/MidiDeviceRegistry.h`); **no Web MIDI, no second backend**.
- Required-open sources = **union of**: (a) MIDI graph routes (existing), (b) enabled bindings' device identifiers, (c) temporary learn sources (while a learn session is capturing).
- **Learn source set**: learn normally opens **all available catalog inputs** temporarily, and hotplugged inputs join while capture is active — a performer can wiggle any connected device.
- **Union cap**: the total union of distinct route + enabled-binding + temporary-learn source identifiers MUST stay ≤ 32 (`kMidiControlSources`). If opening all available learn inputs would exceed 32, the app MUST require the user to narrow/select learn sources (a picker in the learn coach); it MUST NOT silently truncate the set. A capacity error writes nothing (§10.4).
- Missing devices remain valid inert sources (`MidiSourceState::Missing`), per the existing registry contract.
- When a source is no longer referenced by any route, enabled binding, or learn session, it is closed (default policy per `midi-support-architecture-spec.html` §07: "The default should close unused devices").
- `MidiSourceHandle` sharing is unchanged: multiple references to one identifier share one native input and one ingress queue.

### 8.2 Control-tap queue (ingress duplication)

- The JUCE ingress callback (`MidiSourceHandle::handleIncomingMidiMessage`, `src-cpp/include/MidiTypes.h`) MAY duplicate an accepted short packet into a second bounded SPSC **control-tap queue** — **only while binding/learn is active** (any enabled binding referencing the source, or a learn session capturing it).
- Capacity: 1,024 short packets per source (`kMidiControlTapPacketsPerSource`). Overflow of the tap queue drops control intent and increments a tap-overflow counter; it MUST NOT trigger the routing panic path and MUST NOT affect the routing queue.
- The routing path (existing queue → audio callback → plugins) is untouched; the tap queue is drained by the C++ engine control thread, never the audio callback.

### 8.3 Control thread processing

- Matching and transforms run on the **C++ engine control thread** (dedicated `std::thread`, `AudioEngine::Impl::control_loop`) — never on the audio callback, never in Rust, never in the WebView, never on the JUCE message thread.
- Plugin APIs that require the JUCE message thread keep using the existing `SET_PARAM`/message-thread handoff semantics; the control thread never calls plugin APIs directly.
- Per control-loop tick: continuous values are coalesced to the latest value per target; edge actions are retained in a bounded FIFO (capacity 64) and dispatched in order.
- Outputs are bounded **semantic** events only: parameter/action dispatch intents and, during learn, typed candidate summaries.

### 8.4 Compiled binding table

- On preset load and on any binding edit, **Rust validates** the records (authority) and publishes them through a dedicated bounded command (`kApplyMidiControlBindings`) — **not** through `apply_audio_session`.
- **C++ revalidates** the payload and builds an immutable compiled binding table; the control thread swaps a `shared_ptr<const>` atomically. Every edit publishes a fresh table; the table is replaced atomically on preset/edit changes.
- The frontend never receives or references the compiled table — it interacts with semantic state events only.
- The command queue capacity and payload ceilings follow the existing bounded command model (`kQueuedCommands`, `kCommandPayloadBytes` in `src-cpp/include/SafetyLimits.h`).

### 8.5 Target dispatch

- **Parameters**: reuse native `SET_PARAM` semantics (`cmd_kind::SET_PARAM`, `src-tauri/src/state.rs:44`) and the existing bounded parameter-change feedback path — no new parameter plumbing.
- **Bypass/mute**: a shared native **runtime-control fast path** used by both mouse and MIDI: control-thread writes to per-node atomics (`bypass_active`, `mute_active`) that the audio callback reads; an authoritative event updates frontend state without feedback loops and without full graph reapply. **Hard-bypass panic**: before a MIDI-routed node enters hard bypass, the shared runtime path MUST deliver/schedule the existing per-node panic/reset so held notes cannot stick; panic processing remains available while the node is bypassed, and bypass must not interrupt the routing panic path.

### 8.6 Learn data flow

- **Native owns the learn session**: it mints the monotonic token, holds capture state, enforces supersession (a second session supersedes the first), and enforces the 60-second inactivity expiry. **Rust** starts/cancels sessions, tells native which sources to open for capture, validates typed candidates, and drops stale-token events as defense in depth. The frontend mirrors UI state only.
- Native forwards coalesced typed candidates (device identifier+display name, message kind, number, channel, token) as bounded events; Rust validates and redacts them; the frontend renders the summary (§4.5–§4.6).
- `[ use this ]` commits through Rust: validate → conflict check → replace/create → publish compiled table → event to reopen Settings.

### 8.7 Event path

Typed event channels follow the existing `event_pump.rs` pattern (replaceable-event coalescing, `src-tauri/src/event_pump.rs`), with new kinds for: binding list changes, control activity/state, device state, learn candidates, and learn session lifecycle.

---

## 9. Concurrency, memory, safety/security/failure contracts

### 9.1 Measurable budgets

| # | Contract | Bound | Enforced at |
| --- | --- | --- | --- |
| B1 | Bindings per preset | 128 | Rust + C++ validation |
| B2 | Distinct union of route + enabled-binding + learn source identifiers | ≤ 32; learn beyond it requires explicit narrowing | Rust + registry |
| B3 | Control-tap queue per source | 1,024 short packets | C++ (fixed array) |
| B4 | Continuous coalescing | latest per target per control-loop tick | C++ control thread |
| B5 | Edge action FIFO | 64 entries | C++ control thread |
| B6 | Overflow behavior | drop control intent + increment counter; never routing panic | C++ |
| B7 | Allocation on MIDI/audio callbacks | zero | C++ (review + tests) |
| B8 | Blocking locks on MIDI/audio callbacks | zero | C++ |
| B9 | WebView wakeups when no binding/learn active | zero (tap queue unarmed; no events) | C++ + Rust |
| B10 | Added steady-state native memory at supported limits | ≤ 1 MiB | C++ (measured) |
| B11 | Raw MIDI across C++/Rust FFI or Tauri | zero | architecture + tests |
| B12 | Semantic frontend cadence | ≤ 1 coalesced update per 30 ms per semantic event channel/kind | C++ coalescing + `event_pump.rs` |
| B13 | Control-to-target latency | ≤ 50 ms under supported load | C++ (measured) |
| B14 | Device identifiers in logs | hashed/redacted; no per-message logs | Rust + C++ |

### 9.2 Invariants

- **I1** — Zero allocation and zero blocking locks on MIDI/audio callbacks, including the tap duplication.
- **I2** — The binding path is fully inert when no enabled binding and no learn session exists: tap queues unarmed, no sources opened for bindings, no WebView wakeups (B9).
- **I3** — Raw MIDI never crosses FFI or Tauri (B11); only bounded semantic state, activity, and learn-candidate events cross.
- **I4** — Matching/transforms execute on the engine control thread only.
- **I5** — The compiled binding table is immutable and atomically replaced; the frontend has no direct reference to it.
- **I6** — Overflow never triggers the routing panic path and never affects routing queues.
- **I7** — Bypass/mute via the runtime-control fast path preserves panic/stuck-note safety (no stuck notes after disconnect, overflow, graph replacement, or plugin failure); entering hard bypass delivers the existing per-node panic/reset before the node goes silent, and panic processing remains available while bypassed.
- **I8** — Every persisted/untrusted value is validated in Rust and revalidated in C++ with stable `BIND` error codes (§10.1), bounded UTF-8 fields, enums/ranges/finite numbers, target existence/capability, duplicate checks, and size/count ceilings.

### 9.3 Security posture

- Persisted records are untrusted input: validation in Rust is authority; C++ revalidation is the guard at the engine boundary. Overlong, malformed, or non-finite fields are rejected with `BIND_*` codes, never truncated into matching behavior.
- Device identifiers stay local; log emission uses hashed/redacted identifiers (B14).
- Learn candidate events are typed and bounded; the frontend cannot request raw event capture through any API exposed by this feature.

---

## 10. Error and conflict behavior

### 10.1 Stable `BIND` error codes

| Code | Meaning | UI presentation |
| --- | --- | --- |
| `BIND_INVALID_ROOT` | parseable document with a wrong `midi_control_bindings` root/record container | tab-level error; audio graph may still load |
| `BIND_UNSUPPORTED_VERSION` | `schema_version` > 4 | load refused, file untouched |
| `BIND_INVALID_RECORD` | record violates shape/bounds | inert record + error badge |
| `BIND_LIMIT_REACHED` | > 128 records | toolbar + row error |
| `BIND_DUPLICATE_SOURCE` | source tuple overlaps an existing mapping (incl. any-channel overlap) | conflict confirmation |
| `BIND_DUPLICATE_TARGET` | target already mapped | conflict confirmation |
| `BIND_UNKNOWN_NODE` | node_id not in active graph | inert + `target unavailable` |
| `BIND_PARAM_NOT_ELIGIBLE` | param missing / not automatable / not on a curated page | selector hides it; row error |
| `BIND_ACTION_UNSUPPORTED` | action not bypass/mute or node type unsupported | row error |
| `BIND_SOURCE_MISMATCH` | message kind incompatible with target/behavior | validation error at commit |
| `BIND_BAD_RANGE` | channel/number/transform bounds violated | inline field error |

A wholly malformed preset JSON (an unparseable document) fails through the existing preset loader before any row can render; it is not a BIND case. `BIND_INVALID_ROOT` covers a parseable document whose `midi_control_bindings` root/record container is wrong, which can still leave the audio graph loadable and shows a tab-level error. Invalid individual records remain preserved and inert (§7.5).

### 10.2 Conflict confirmation

- A learn/retarget operation can collide with **one mapping by source and a different mapping by target simultaneously**. The confirmation MUST list **every displaced mapping** (all source overlaps and all target overlaps). Confirm atomically removes all conflicting rows and then inserts/updates the proposed mapping; cancel changes nothing. No auto-replace ever occurs silently.

### 10.3 Inert-but-visible guarantees

- Missing device → row inert, `device offline` badge, editable; the binding still loads and saves.
- Dangling target (node deleted, param removed) → row inert, `target unavailable` badge with `BIND_UNKNOWN_NODE`/`BIND_PARAM_NOT_ELIGIBLE`; if the node returns (e.g. undo), the mapping reactivates without user action.
- Never auto-rebind by display name; never silently delete records. Correction/removal is always explicit.
- Learn expiry, blur, minimize, preset switch, and cancel produce no writes (§4.8).

### 10.4 Limit enforcement at learn time

- Confirming a learn candidate when 128 mappings exist and the target is unmapped fails with `BIND_LIMIT_REACHED` and an announcement; the user must clear or replace a mapping first. Confirming a candidate that displaces one or more existing mappings removes them first and then inserts the proposed mapping, so the net count never exceeds the cap.
- Opening learn sources beyond the 32-source union cap fails with a capacity error and writes nothing; the user must narrow/select the learn source set (§8.1).

---

## 11. Implementation work plan

### 11.1 Native (C++/JUCE)

| Item | Likely files |
| --- | --- |
| Fixed capacities (`kMidiControlBindings=128`, `kMidiControlSources=32`, `kMidiControlTapPacketsPerSource=1024`, `kMidiControlEdgeFifo=64`) | `src-cpp/include/SafetyLimits.h` |
| Binding/transform/candidate/error types | `src-cpp/include/MidiControlTypes.h` (new) |
| Control-tap duplication in the ingress callback (armed only while binding/learn active) | `src-cpp/include/MidiTypes.h` (`MidiSourceHandle`) |
| Required-source union incl. bindings + learn; close when unreferenced | `src-cpp/include/MidiDeviceRegistry.h` + `src-cpp/src/engine/MidiDeviceRegistry.cpp` |
| Control thread: matching, transforms, coalescing, edge FIFO, learn session manager (token, expiry, settle) | `src-cpp/src/engine/MidiControlEngine.{h,cpp}` (new) |
| Compiled-table command + C++ revalidation + atomic swap | `src-cpp/src/AudioEngine.cpp`, `src-cpp/src/engine/AudioEngineImpl.h` |
| Runtime-control fast path for bypass/mute (atomics + authoritative event) | `src-cpp/src/engine/` runtime-control module |
| Parameter dispatch reuse of `SET_PARAM` | existing parameter path |

### 11.2 Rust (trust/persistence layer)

| Item | Likely files |
| --- | --- |
| `PRESET_SCHEMA_VERSION = 4`; accept v1–v4 in `migrate_preset_graph` (in-memory default `[]`); >v4 fail-closed | `src-tauri/src/presets.rs` |
| Overlay `midi_control_bindings` from UI authority in `merge_ui_graph` | `src-tauri/src/presets.rs:238` |
| Strip binding root before `apply_audio_session`; publish via dedicated command | `src-tauri/src/state.rs`, command dispatch |
| Record validation with `BIND_*` codes (shape/bounds/duplicates/cap/target existence) | `src-tauri/src/midi_control.rs` (new) or `state.rs` |
| Binding list/upsert/delete/clear commands; learn session start/cancel commands; candidate validation and stale-token drop as defense in depth | `src-tauri/src/midi_control.rs` (new) |
| Typed event kinds + coalescing for binding state, control activity, learn candidates | `src-tauri/src/event_pump.rs`, `src-tauri/src/state.rs` |
| Log redaction/hashing of device identifiers | logging module |

### 11.3 Frontend (React 19)

| Item | Likely files |
| --- | --- |
| `"midi"` tab after `"keyboard"`; tab wiring | `src/components/SettingsDialog.tsx` |
| Tab body: device status, grouped filterable list, row editor, count, `[ clear all ]` confirmation, empty/offline/error states | `src/components/MidiControlSettings.tsx` (new) |
| Learn overlay: coach chip, highlight/dimming, keyboard selection, ARIA/live announcements, reduced-motion | `src/components/LearnMode.tsx` (new) + CSS in `src/index.css` (learn-mode styles) |
| Learn state machine hook (idle → selecting → capturing → confirming → committed/cancelled/expired) | `src/app/hooks/useLearnSession.ts` (new) |
| Eligible-control registration + learn-mode behaviors in node surfaces | `src/components/PatchNode.tsx`, `src/components/SemanticNodeInspector.tsx`, `src/components/controls/ParamWidget.tsx` |
| Types: `SettingsTab` extension, `MidiControlBinding` records, `ParamDescriptor` eligibility read | `src/types.ts` |
| Binding store following the per-key pattern | `src/stores/midiControlStore.ts` (new), mirroring `src/stores/parameterStore.ts` |
| Fingerprint/dirty integration | `src/utils/graphUtils.ts:671` (`presetFingerprint`), `src/app/hooks/usePresets.ts:273` |
| Graph shortcut suppression during learn | keymap/global shortcut layer (`src/components/PatchNode.tsx` keymap handling) |

### 11.4 Schema

| Item | Likely files |
| --- | --- |
| `midi_control_bindings` root array (required at v4, empty allowed); `schema_version` enum `[1, 2, 3, 4]`; conditionals extended (device-affinity requirements apply to v2–v4, typed connections to v3–v4) | `json_schema/preset.schema.json` |
| Migration fixtures: v1–v3 accepted (empty default), v4 with populated and empty binding arrays, v5 rejected | `docs/fixtures/` |
| Update the existing canonical schema document/description; the canonical `$schema` URL remains stable | `json_schema/preset.schema.json` |

### 11.5 Tests

See §12.

---

## 12. Test plan

### 12.1 Automated

- **Rust unit** (`src-tauri`): migration accepts v1–v4 and rejects 0/v5; in-memory-only migration (file bytes untouched); v4 requires `midi_control_bindings` (empty allowed) while v1–v3 default it in memory; `merge_ui_graph` overlays binding root from UI authority; record validation matrix (bounds, overlap incl. any-channel vs exact-channel, two-sided conflicts, cap, unknown targets, `BIND_*` codes incl. `BIND_INVALID_ROOT`); binding root stripped from `apply_audio_session` payload; `event_pump` coalescing cadence; learn session start/cancel commands with native token ownership (Rust drops stale-token events as defense in depth).
- **C++ native tests** (`PATCHTRAY_NATIVE_TESTS`, test backend of `MidiDeviceRegistry`): tap duplication arming rules; match/transform correctness per §6 (absolute normalize→invert→min/max with ±2/127 pickup deadband, relative dialect decoding incl. sensitivity bounds, hysteresis edges 64/32, Note On vel 0 → Note Off, momentary release rules, discrete endpoint semantics); coalescing and edge FIFO ordering; tap overflow → counter, no panic; hard-bypass panic delivery before a MIDI-routed node goes silent; learn token minting/supersession/staleness and 60 s expiry owned by native; zero-allocation assertions on the callback path.
- **Frontend unit**: learn state machine transitions; conflict confirmation listing every displaced mapping (source overlap + target overlap); eligibility vs. visibility (selector lists all assigned pages, learn highlights only the visible page); row edits → dirty fingerprint change.
- **E2E** (`e2e/tests/midi-host-control.spec.ts`, new; virtual/looped MIDI device or test backend): settings tab presence and ordering; complete catalog plus absent referenced sources shown with accurate available/closed/open/missing state and reference reason; learn closes Settings, highlights eligible controls, suppresses shortcuts; candidate settle + confirm/reopen/scroll/focus; learn-source narrowing when the union would exceed 32 (capacity error writes nothing); relearn; clear/clear-all + announcements; persistence round-trip via Save/Save As; v5 preset rejection.

### 12.2 Manual

- Real controller: learn CC, note, pitch bend, channel pressure, program change against curated params and bypass/mute; verify toggle hysteresis and momentary (including derived CC release); absolute pickup behavior incl. the ±2/127 deadband; relative encoders (two's-complement and binary-offset with sensitivity in percentage points).
- Hotplug: unplug a device mid-session → the binding becomes inert (`device offline` badge); if the source is also routed, the existing routing panic/reset MUST occur exactly once via the routing path; the binding control-tap path must not create an extra panic or disturb routing; replug same identifier → reactivation.
- Learn-source narrowing: with routes + bindings near the 32-source union cap, start learn → the app requires explicit source selection; a capacity error writes nothing.
- Conflict: retarget onto a mapped target → confirmation; learn a duplicate/overlapping source (including `any`-channel overlap) → confirmation; a candidate colliding by source with one mapping and by target with another → one confirmation listing both displaced mappings, atomically applied on confirm.
- Cap: fill 128 → `BIND_LIMIT_REACHED` on new target.
- Learn exits: cancel, 60 s expiry, window blur/minimize, preset switch — nothing written, MIDI tab reopened where specified, focus restored.
- Downgrade safety: save v4 with bindings, open with a pre-feature build → load refused, file untouched.
- Latency: control-to-target ≤ 50 ms at supported load (measured); memory ≤ 1 MiB added (measured).

---

## 13. Normative acceptance criteria

Traceable to the four user requirements (§5). All MUST hold for release.

**AC-1 — Settings section.** A `midi control` tab exists immediately after `keyboard`; it states `saved with this preset`; edits apply to the running session immediately; the preset is marked dirty; persistence occurs only through Save/Save As; unsaved-change protection covers binding edits; empty/offline/error states render correctly; the complete bounded device catalog plus absent referenced sources are shown with accurate available/closed/open/missing state and reference reason; count is shown with the 128 cap; `[ clear all ]` requires confirmation.

**AC-2 — Learn flow.** `[ learn ]` closes Settings and returns to the main app; eligible controls — enabled automatable parameters assigned to any curated page plus bypass/mute — are highlighted on the currently visible page/presentation without reliance on color alone (outline + dimming, text instructions, `[ learning ]` marker, focus state, ARIA description/live announcements, keyboard selection, reduced-motion); pan/zoom, node selection, page navigation (exposing another page's eligible controls while learn stays active), and inspector open/close remain available; unrelated destructive/action surfaces are inert; normal graph shortcuts are suppressed; capture opens all available catalog inputs (hotplugged inputs join) and accepts CC/Note/Pitch Bend/Channel Pressure/Program Change where compatible while ignoring clock/active sensing/system realtime/SysEx; Note On vel 0 is Note Off; when the route ∪ binding ∪ learn union would exceed 32 sources, the app requires explicit narrowing and a capacity error writes nothing; the UI shows only a coalesced typed candidate summary; a single native token enforces 60 s expiry and session supersession; the 400 ms settle window and explicit `[ use this ]`/`[ retry ]`/`[ cancel ]` are present; existing host bindings are suppressed while capturing; real-time MIDI routing to plugins is not interrupted; confirm atomically creates the mapping (removing every displaced mapping after conflict confirmation), exits learn, reopens the MIDI tab, scrolls/focuses the row, and announces success; cancel/expiry/preset switch/blur/minimize exit safely writing nothing and restore context; `[ relearn ]` uses the same flow with the target preselected.

**AC-3 — Editable after learning.** Every mapping row supports enable/disable, target change through the eligible-target selector listing all assigned pages (with conflict confirmation), channel exact/any, transform/behavior edits (continuous: mode, pickup default-on for absolute, invert, normalized min/max, relative sensitivity in percentage points; actions: toggle default, momentary, on-only, off-only), `[ relearn ]`, and `[ clear ]` with accessible announcement; edits apply immediately, mark dirty, and persist through Save/Save As; source-overlap and target-overlap replacements (including `any`-channel overlap and two-sided collisions) require one confirmation listing every displaced mapping, atomically applied on confirm and no-op on cancel; missing devices and dangling targets stay persisted, inert, and visible with never silent deletion or name-based rebinding.

**AC-4 — Memory-efficient and safe.** All §9 budgets hold: 128 bindings, ≤32-source union (learn beyond it requires explicit narrowing), 1,024-tap queue, 64-edge FIFO, zero allocation and zero blocking locks on MIDI/audio callbacks, zero WebView wakeups when inactive, ≤1 MiB added steady-state memory, zero raw-MIDI IPC, ≤1 coalesced semantic update per 30 ms per event channel/kind, ≤50 ms control-to-target latency, hashed/redacted device identifiers, no per-message logs; tap overflow drops control intent, increments a counter, and never triggers routing panic; hard bypass delivers the existing per-node panic/reset before a MIDI-routed node goes silent and panic processing remains available while bypassed; all persisted/untrusted values validate in Rust and revalidate in C++ with stable `BIND` codes; invalid records never block the audio graph and are preserved inert with visible errors; >v4 presets reject fail-closed.

---

## 14. Deferred work and open product decisions

**Deferred (explicitly out of v1):**

- Global (non-preset) bindings.
- Preset/scene navigation bindings (roadmap §1.1 items: load preset/scene, next/previous).
- Panic bindings; transport/clock bindings.
- MIDI output and feedback/echo; MIDI-driven UI state echo.
- 14-bit CC/NRPN; SysEx; MIDI 2.0; multi-target mappings.
- Velocity zones, splits, layers, transpose, curves, conditional routes (roadmap Phase 2 "Musical MIDI").
- Gain bindings and Performance Mode bindings (roadmap §1.1, later phases).
- Automatic rebinding by display name (explicitly prohibited in v1 and SHOULD remain prohibited).

**Open product decisions (do not block implementation):**

- **Free/Pro entitlement** for host-control bindings may remain open. It MUST NOT weaken any safety limit, budget, or fail-closed behavior in §9; an entitlement gate, if any, is purely a UI-level affordance layered on top of this contract.
- Whether an optional "also route to plugin" shortcut appears in the conflict warning (§6.4) — the warning itself is required, the shortcut is not.

---

## 15. Review checklist (self-review anchors)

- Settings vs. preset persistence: §3.1/§3.3 vs. §7 — edits are session/preset-scoped, dirty-marking, Save/Save As only; no global store.
- Raw-event boundary vs. semantic learn candidates: §4.5/§8.6 vs. B11/I3 — candidates are coalesced, typed, token-bound summaries owned by native; Rust validates and drops stale tokens as defense in depth; raw bytes never cross FFI/Tauri.
- Learn capture vs. normal MIDI routing: §4.6/§8.2 — tap duplication only while active; routing queue and plugin delivery uninterrupted; on disconnect the routing panic/reset fires exactly once via the routing path, never from the binding tap (§8.5, §12.2).
- Schema v4 fail-closed: §7.1/§7.2/§7.5 — >v4 rejects and leaves files untouched; v1–v3 default `midi_control_bindings` to `[]` in memory; v4 requires the root (possibly empty); saves write v4; schema enums and conditionals cover v1–v4.
- Learn-source cap vs. catalog: §3.2/§4.5/§8.1/B2 — the complete catalog is shown with open/referenced marking; the route ∪ binding ∪ learn union is capped at 32 with explicit narrowing, never silent truncation; a capacity error writes nothing.
- Source overlap determinism: §7.6/§10.2 — `any`-channel overlaps every exact channel on the same device/protocol/kind/number; two-sided conflicts are removed atomically in one confirmation; cancel changes nothing.
- Token ownership: §4.5/§8.6/§11.2 — native mints the token and enforces supersession and 60 s expiry; Rust starts/cancels sessions and validates; the frontend mirrors UI state only.
