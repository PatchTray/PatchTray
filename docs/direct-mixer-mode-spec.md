# Direct Mode + Mixer Mode Architecture Specification

**Status:** proposed target architecture; not yet implemented  
**Baseline:** PatchTray 0.5.4 working tree, 2026-08-08  
**Applies to:** product behavior, native audio engine, Rust authorization and
persistence, frontend routing UX, virtual audio transport, installer, and
verification

## 1. Authority and relationship to existing contracts

This document defines PatchTray's transition from one logical full-duplex audio
session to a two-mode product:

- **Direct Mode** preserves the current single-device, single-callback path for
  minimum latency and maximum driver compatibility.
- **Mixer Mode** introduces a canonical mixer timeline, multiple independently
  clocked physical endpoints, PatchTray-owned virtual Windows audio endpoints,
  arbitrary graph routing, and first-class VST3 processing.

[`general-device-io-plan.md`](general-device-io-plan.md) remains authoritative
for the existing device catalog, endpoint identity, Direct Mode device opening,
absolute channel bindings, transaction safety, and reconnect behavior. Its
NG1, NG2, NG7, V4, and other single-logical-device restrictions continue to
apply in Direct Mode. This specification supersedes those restrictions only for
Mixer Mode.

[`midi-support-architecture-spec.html`](midi-support-architecture-spec.html)
remains authoritative for MIDI source identity, timestamping, routing, panic,
and schema-v3 behavior. Mixer Mode consumes that MIDI timeline; it does not
define a competing MIDI system.

This is a target contract, not a statement that Mixer Mode or a PatchTray
virtual audio driver exists in the current build.

## 2. Product definition

PatchTray is a modular visual audio mixer and VST3 routing platform. A user can
choose the operating model that fits the task:

| Mode | User promise | Internal model |
| --- | --- | --- |
| Direct | The shortest dependable path through one logical device. | One full-duplex logical device drives the existing graph callback directly. |
| Mixer | Route physical devices and Windows applications through a persistent visual mixer. | One canonical mixer timeline processes the graph; independently clocked endpoint adapters feed and drain it. |

Mixer Mode is intended to remove any requirement for VoiceMeeter in ordinary
PatchTray workflows. VoiceMeeter remains a supported compatibility endpoint in
Direct Mode while users migrate existing presets; it is never an architectural
dependency of Mixer Mode.

The canvas remains the product. Mixer Mode does not replace the graph with a
fixed bank of channel strips. Hardware channels, application buses, mix buses,
VST3 processors, and outputs are visible nodes connected by explicit cables.

### 2.1 Representative Mixer Mode workflows

- Microphone hardware input -> noise removal -> EQ -> compressor -> PatchTray
  virtual microphone -> Discord.
- Game application -> PatchTray virtual input -> EQ -> headphone hardware
  output.
- Microphone + game + music -> stream bus -> limiter -> PatchTray virtual
  output -> OBS.
- Microphone -> separate monitor and broadcast processing chains.
- Several hardware inputs -> independent VST chains -> one or more physical or
  virtual outputs.

## 3. Terminology

| Term | Meaning |
| --- | --- |
| Logical device | One driver/session object. An ASIO driver is one logical device. A same-container WASAPI/DirectSound capture/render pair may be one logical duplex device. |
| Endpoint | One source or sink addressable by the graph, such as hardware input channels, hardware output channels, a virtual application input, or a virtual application output. |
| Source | Audio entering the PatchTray graph. Windows calls a virtual source-facing device a render/playback endpoint because an application renders into it. |
| Sink | Audio leaving the PatchTray graph. Windows calls a virtual sink-facing device a capture/recording endpoint because an application captures from it. |
| Device session | An open logical device plus its callbacks, actual format, lifecycle, channel layout, and one or more directional adapters. |
| Canonical format | Mixer Mode's single sample rate, fixed processing quantum, channel sample type, and monotonic sample position. Every VST3 instance is prepared against it. |
| Mixer timeline | The monotonically increasing canonical sample position on which the graph is processed exactly once. |
| Clock authority | The endpoint or internal fallback that paces advancement of the mixer timeline. |
| Adapter | A bounded real-time boundary that reblocks, buffers, timestamps, and when necessary adaptively resamples between an endpoint clock and the mixer timeline. |
| Virtual bus | A PatchTray-owned application-facing source or sink exposed as a stable Windows audio endpoint. |
| Endpoint slot | A preset-local logical role such as `microphone`, `headphones`, or `stream-out` that resolves to a configured physical endpoint or stable virtual bus. |

## 4. Goals

1. **G1 — VoiceMeeter-independent application routing.** Applications can send
   audio into PatchTray and receive processed audio from PatchTray through
   PatchTray-owned virtual Windows audio endpoints.
2. **G2 — Preserve the proven direct path.** Direct Mode retains one logical
   device, one driver callback, no PatchTray sample-rate conversion, and no
   inter-device ring buffer.
3. **G3 — Stable cross-device routing.** Mixer Mode supports sources and sinks
   whose nominal rates, actual hardware clocks, callback periods, and callback
   scheduling differ.
4. **G4 — First-class VST3 hosting.** VST3 effects and instruments are native
   graph processors, not an external insert afterthought. They retain editor,
   state, parameter, MIDI, latency, bypass, and recovery behavior in both modes.
5. **G5 — Process the graph exactly once.** One real-time owner advances every
   graph node and VST instance for each canonical quantum. Device callbacks
   never concurrently process the graph.
6. **G6 — Explicit arbitrary routing.** Any compatible source channel may feed
   any graph path and any compatible physical or virtual sink, subject to graph
   acyclicity, channel-shape validation, and entitlements.
7. **G7 — Persistent virtual mixer.** Hiding or closing the editor window does
   not stop audio. Device loss degrades only affected endpoints whenever the
   remaining graph can continue safely.
8. **G8 — Bounded latency and memory.** Every queue, resampler, delay line,
   control message, graph object, and telemetry path has an explicit bound and
   a nonblocking real-time policy.
9. **G9 — Honest synchronization.** PatchTray reports actual buffering and
   estimated drift and never promises phase-coherent independent hardware
   outputs without a shared hardware clock.
10. **G10 — Transactional configuration.** Mode switches, format changes,
    endpoint changes, graph publication, and preset loads either commit a
    coherent generation or leave the prior generation running.
11. **G11 — Backward-compatible migration.** Existing settings and graph-v1,
    v2, and MIDI-v3 presets load as Direct Mode without silently changing
    device or channel meaning.
12. **G12 — Actionable degraded states.** Missing devices, stopped virtual
    transport, excessive drift, bridge xruns, plugin failures, and clock-source
    changes are attributable to a specific endpoint or node.

## 5. Non-goals for the first Mixer Mode release

1. PatchTray does not promise sample-accurate or phase-coherent playback across
   independent hardware devices. Hardware word clock, a vendor aggregate
   driver, or another shared clock is required for that promise.
2. PatchTray is not a DAW. It has no arrangement timeline, multitrack recorder,
   offline bounce, comping, or project-tempo authority in this phase.
3. Network audio, remote collaboration, and cross-machine clock recovery are
   out of scope.
4. Dynamic installation of an unbounded number of Windows endpoints is out of
   scope. The driver exposes a small fixed maximum with stable identities.
5. Per-process Windows audio-session assignment is not required initially.
   Users may select PatchTray endpoints through Windows or application device
   settings. A future session router may automate that selection.
6. Virtual-endpoint exclusive mode is not required initially. PatchTray virtual
   endpoints target reliable shared-mode application compatibility.
7. Arbitrary surround layouts and implicit upmix/downmix remain out of scope.
   Mono and stereo nodes compose larger layouts; explicit utility nodes perform
   conversions.
8. Out-of-process plugin isolation is not a prerequisite for the first Mixer
   Mode release. The architecture must not prevent it, and a plugin crash must
   remain distinguishable from a device failure where the host survives.
9. Loading several unrelated ASIO drivers simultaneously is not a launch
   requirement until a driver compatibility matrix demonstrates that the
   combination is supportable. One ASIO logical device plus multiple Windows
   Audio sessions is the initial supported ceiling.

## 6. Mode contract

### 6.1 Direct Mode

Direct Mode is the current general-device-I/O architecture, not Mixer Mode with
features disabled.

It has these invariants:

- Exactly one logical audio session is open.
- ASIO uses one `juce::AudioDeviceManager` device and one
  `AudioEngineCallback`.
- WASAPI and DirectSound use one full-duplex JUCE device for a validated
  same-container endpoint pair and drive that same callback directly.
- The device callback owns graph execution.
- Plugins are prepared at the actual device sample rate and block size.
- PatchTray performs no sample-rate conversion, adaptive drift correction, or
  capture-to-render FIFO bridging.
- Every audio I/O node binds absolute channels on the selected logical device.
- Loss of that logical device mutes the whole audio session and invokes the
  existing reconnect policy.
- Existing latency, CPU, metering, MIDI, graph-snapshot, plugin-identity, and
  apply-result behavior remains compatible.

Mixer work must not add an adapter, extra audio-thread handoff, or mandatory
resampler to this path. A Direct Mode performance or stability regression is a
release blocker for Mixer Mode.

### 6.2 Mixer Mode

Mixer Mode has these invariants:

- One canonical mixer format is active for the entire graph.
- One mixer real-time thread is the only owner that calls VST processing and
  mutates graph working buffers.
- Zero or more physical device sessions and zero or more virtual bus sessions
  attach through bounded directional adapters.
- Each independently clocked non-authority endpoint is adaptively reconciled to
  the mixer timeline.
- Device callbacks only move bounded audio blocks, publish clock observations,
  and update lock-free counters. They never call VSTs or traverse the graph.
- Missing source endpoints contribute silence. Missing sink endpoints discard
  their routed output. Both remain visibly degraded and eligible for exact-
  identity reconnect.
- A failure of the clock authority triggers an explicit clock transition; it
  never causes the sample position to move backward or silently elects an
  unrelated device.
- Graph and endpoint configuration use one generation-aware transaction.

### 6.3 Mode selection and switching

- The persisted engine mode is exactly `direct` or `mixer`. There is no
  persisted `auto` mode.
- Existing installations migrate to `direct`.
- A new installation defaults to Direct Mode unless onboarding explicitly asks
  the user to enable Mixer Mode.
- A graph requiring more than one logical device or any PatchTray virtual bus
  is a Mixer Mode graph.
- Loading a graph whose required mode differs from the active mode requires an
  explicit user confirmation. The engine never silently changes modes.
- A mode switch is an all-or-nothing transaction: ramp active outputs to
  silence, quiesce the old runtime, preserve reusable plugin instances and
  state, construct and prime the candidate runtime, publish one new generation,
  and ramp up. Failure restores the old runtime when restoration is possible.
- The default transition ramp is 10 ms and is performed outside plugin state;
  an implementation may tune the duration within a click-free 5–20 ms range.

## 7. User-visible signal model

### 7.1 Node roles

Mixer Mode supports these graph roles:

| Role | Purpose |
| --- | --- |
| Audio input | Reads one mono channel or stereo pair from a physical source or PatchTray virtual source bus. |
| Audio output | Writes one mono channel or stereo pair to a physical sink or PatchTray virtual sink bus. |
| Mix bus | Explicit fan-in/fan-out point with gain, pan/balance, mute, solo, latency alignment, and metering. |
| VST3 plugin | Effect, instrument, or MIDI-capable processor hosted on the canonical timeline. |
| MIDI input | Existing stable MIDI hardware binding and timestamped event source. |
| Utility | Explicit mono/stereo conversion, channel split/merge, gain, polarity, delay, and other built-in processing. |

The initial implementation may build mix buses and utilities as engine-native
processors behind the same graph-node contract. They must not require a third-
party VST installation.

### 7.2 Routing semantics

- Audio connections remain per-channel and the graph remains a directed
  acyclic graph. Feedback requires a future explicit delayed-feedback node.
- Fan-out is allowed: one source or bus may feed several consumers.
- Fan-in sums 32-bit floating-point audio. PatchTray does not insert an implicit
  limiter; meters and textual clip state expose overload.
- Several input nodes may intentionally tap the same source channel. The
  endpoint is captured once and the canonical block is shared or copied inside
  the graph.
- Two output nodes may not bind the same physical or virtual sink channel.
  Intentional summing must happen before one sink node.
- Channel-shape conversion is never implicit. Incompatible connections are
  rejected or require an explicit utility node.
- Gain, pan, mute, solo, and bypass transitions are smoothed and click-free.
- Solo is a graph control state compiled into the active processing plan; it is
  not implemented by reconnecting cables or opening devices.

### 7.3 Endpoint presentation

Every I/O node shows:

- endpoint or virtual-bus name;
- absolute channel name and index;
- source/sink role;
- active, waiting, degraded, or failed state as text and color/shape;
- current adapter latency in Mixer Mode;
- drift and bridge-xrun warning when abnormal;
- a remap action when the preset's endpoint slot is unresolved.

## 8. Mixer Mode audio architecture

### 8.1 Topology

```mermaid
flowchart LR
    subgraph Sources["independent source clocks"]
        HI["hardware inputs"]
        VI["PatchTray virtual inputs"]
    end

    subgraph BoundaryIn["source adapters"]
        IF["bounded FIFOs"]
        IR["reblock + adaptive SRC"]
    end

    subgraph Canonical["canonical mixer timeline"]
        MT["single mixer RT thread"]
        GR["immutable graph plan"]
        VP["VST3 + buses + utilities"]
    end

    subgraph BoundaryOut["sink adapters"]
        OR["adaptive SRC + reblock"]
        OF["bounded FIFOs"]
    end

    subgraph Sinks["independent sink clocks"]
        HO["hardware outputs"]
        VO["PatchTray virtual outputs"]
    end

    HI --> IF
    VI --> IF
    IF --> IR --> MT --> GR --> VP --> OR --> OF
    OF --> HO
    OF --> VO
```

### 8.2 Runtime components

The native engine evolves toward these ownership boundaries:

| Component | Responsibility |
| --- | --- |
| `DirectRuntime` | Wraps the current one-device callback path without Mixer adapters. |
| `MixerRuntime` | Owns canonical format, scheduler, graph processor, endpoint sessions, adapter registry, and Mixer telemetry. |
| `GraphProcessor` | Compiles and executes graph snapshots independent of a JUCE device callback. Direct and Mixer runtimes reuse it. |
| `MixerScheduler` | Advances the canonical sample position in fixed quanta on one real-time thread. |
| `ClockAuthority` | Converts primary endpoint consumption/production observations or the fallback clock into scheduler demand. |
| `EndpointSession` | Owns one logical physical device or virtual transport, actual format, lifecycle, and directional callbacks. |
| `InputAdapter` | Converts one endpoint source timeline into canonical blocks. |
| `OutputAdapter` | Converts canonical blocks into one endpoint sink timeline. |
| `VirtualAudioTransport` | Exchanges bounded float audio and stream state with the signed PatchTray virtual audio driver. |

`AudioEngine::Impl` may initially host both runtimes in the existing process,
but only one runtime is active. The abstraction must permit a future per-user
engine-host process without changing graph, settings, or driver data contracts.

### 8.3 Canonical mixer format

Mixer Mode uses one explicit format:

- sample type: non-interleaved 32-bit float inside the engine;
- sample rate: default 48,000 Hz; supported choices initially 44,100, 48,000,
  and 96,000 Hz when all enabled processors support them;
- processing quantum: default 128 samples; supported choices initially 64,
  128, 256, and 512 samples;
- sample position: unsigned monotonic 64-bit canonical frame counter;
- wall-clock correlation: monotonic high-resolution time only, never civil or
  adjustable wall clock.

The canonical format is a Mixer setting, not a property inferred from every
connected endpoint. A hardware format change therefore reconfigures that
endpoint adapter without automatically repreparing every VST. Changing the
canonical format is a full Mixer transaction and legally reprepares all plugin
instances in place.

### 8.4 Clock authority and scheduling

Mixer Mode requires exactly one active clock authority:

1. Prefer the user-selected primary physical sink when it is running.
2. If no physical sink is selected, a running PatchTray virtual sink may be the
   authority.
3. If the configured authority is unavailable, an internal monotonic fallback
   keeps virtual routing, plugin state, and the canonical sample position alive.

The authority is persisted by stable endpoint/session identity. Fallback is a
visible degraded state, not a silent permanent reassignment. When the configured
authority returns, the scheduler recenters buffers and relocks with a muted or
ramped transition before declaring it active.

The mixer thread, not the authority's device callback, processes the graph.
Authority callbacks publish cumulative frame-position/timestamp observations
and bounded demand signals. The scheduler renders ahead to the configured
target without blocking a device callback. A differing callback block size is
absorbed by reblocking; it does not become the VST processing quantum.

### 8.5 Endpoint adapters

For a physical or virtual source:

1. The endpoint callback writes actual-format frames and a sequence/timestamp
   observation to a preallocated SPSC ring.
2. The input adapter estimates the endpoint-to-canonical rate relationship.
3. The mixer thread pulls exactly one canonical quantum through a variable-ratio
   resampler and writes it into graph input buffers.

For a physical or virtual sink:

1. The mixer thread converts canonical graph output through the sink adapter.
2. Device-rate frames are written to a preallocated SPSC ring.
3. The endpoint callback drains exactly the number of frames requested by the
   driver and never waits for the mixer thread.

One full-duplex physical logical device may share a clock estimator and lifecycle
between its source and sink directions. It still exposes separate directional
adapters to the graph.

Every adapter has:

- fixed channel count while active;
- bounded ring capacity and target occupancy;
- actual and nominal rate;
- callback period observations;
- smoothed effective ratio;
- underflow, overflow, discontinuity, and recenter counters;
- startup/transition gain ramp;
- endpoint generation and canonical generation;
- estimated queue, resampler, and device latency.

### 8.6 Nominal conversion, drift, and jitter

Mixer Mode treats these as separate problems:

1. **Nominal rate conversion:** for example, 44.1 kHz input to a 48 kHz
   canonical timeline. This establishes the base conversion ratio.
2. **Clock drift:** two devices may both advertise 48 kHz while their physical
   clocks differ by parts per million. A fixed 1:1 ratio eventually exhausts or
   fills a finite queue.
3. **Callback jitter and reblocking:** callbacks arrive on unrelated threads,
   at unrelated phases, and with different or varying block sizes.

The adaptive controller uses timestamp/frame-position evidence when reliable
and ring occupancy as the final stability signal. It applies a low-pass/
bounded control law to the resampling ratio. It must not chase individual
scheduler-jitter events or audibly modulate pitch.

Normal steady-state correction uses continuous resampling. PatchTray does not
drop or duplicate individual frames as routine drift compensation. A true
driver discontinuity may require a controlled reset: ramp to silence, clear and
re-prime the affected adapter, reset its estimator, and ramp back.

The controller's exact gains, correction range, and slew limits are tuning
constants validated by simulation and hardware. The release tests must cover at
least ±500 ppm sustained clock error plus injected callback jitter. An endpoint
outside the supported correction envelope becomes `unstable`; it does not drive
the ring into repeated uncontrolled xruns.

### 8.7 Buffering and latency profiles

Mixer Mode exposes three understandable profiles rather than raw FIFO sizes:

| Profile | Initial target | Intended use |
| --- | --- | --- |
| Low | At least 2 canonical quanta per asynchronous boundary | Stable local wired devices with small periods. |
| Balanced | At least 4 canonical quanta per asynchronous boundary | Default for ordinary streaming and mixed hardware. |
| Safe | At least 8 canonical quanta per asynchronous boundary | Bursty, wireless, legacy, or otherwise unstable endpoints. |

The actual target also accounts for endpoint period, resampler filter history,
measured callback jitter, and a bounded safety margin. PatchTray displays the
resulting milliseconds; the profile name must never conceal unexpectedly large
latency.

Changing profile or canonical quantum is transactional. The engine primes new
buffers before the crossfade and never resizes an active ring from a real-time
thread.

### 8.8 Synchronization guarantee

- Streams on the canonical timeline are sample-aligned inside the graph after
  declared delay compensation.
- A sink adapter maintains stable long-term correspondence to the canonical
  timeline.
- Independent physical outputs are not promised to have the same analog sample
  leave their converters at the same instant.
- PatchTray may offer manual endpoint offsets and loopback calibration, but it
  labels the result `time aligned`, never `hardware phase locked`.
- When exact phase coherence matters, the UI recommends one multichannel
  interface or hardware-synchronized devices.

## 9. First-class VST3 hosting contract

The VST graph is shared conceptually between Direct and Mixer modes; its
preparation clock differs.

### 9.1 Processing and lifecycle

- Direct Mode prepares every plugin at the actual logical-device rate and block
  size and processes it from the one device callback.
- Mixer Mode prepares every plugin at the canonical sample rate and maximum
  canonical processing quantum and processes it only from the mixer thread.
- A device reconnect or endpoint format change in Mixer Mode does not reprepare
  plugins because it does not change the canonical format.
- A canonical format change follows the legal VST3 order already required by
  PatchTray: stop processing, deactivate, set up processing, activate, restart,
  and reset as appropriate.
- A plugin instance is reused across graph/device transactions only when node
  identity, path, audio bus shape, and relevant MIDI capability contract remain
  compatible.
- Plugin creation, destruction, state restore, scanning, editor operations, and
  memory allocation never occur on an audio callback or the Mixer real-time
  processing section.

### 9.2 State, editors, parameters, and MIDI

- Plugin component/controller state remains captured in presets subject to the
  existing size and canonical-base64 limits.
- Native plugin editors remain owned windows associated with their graph node.
- Parameter changes are ordered and applied no later than the next canonical
  quantum; future sample-offset automation may refine this without changing the
  device architecture.
- MIDI events are converted from monotonic timestamps to canonical sample
  offsets and retain the existing bounded queue, filter, panic, and capability
  rules.
- VST instruments may generate audio without a hardware audio input.
- A plugin that does not accept a routed MIDI connection remains a validation
  error rather than silently discarding the route.

### 9.3 Latency compensation

Mixer Mode requires actual graph delay compensation, not only latency
reporting:

- At every fan-in, PatchTray delays shorter upstream paths to the longest
  declared path before summing.
- Plugin-declared latency changes rebuild bounded delay plans outside the
  real-time section and publish them as a graph generation.
- Bypass preserves timing. A bypassed plugin contributes the latency required by
  the active compensation plan until the plan is safely replaced.
- Endpoint reported latency, adapter target fill, resampler group delay, and
  user calibration offset are included in route-latency presentation.
- Delay memory is preallocated and limited. A graph exceeding the maximum
  compensable latency is rejected with the responsible path identified.

Direct Mode may retain its current latency reporting during early Mixer
implementation, but the final common `GraphProcessor` should use the same
bounded compensation plan in both modes where doing so does not add a device
handoff.

### 9.4 Failure behavior

- A C++ exception from one plugin marks that node failed, silences its output,
  and keeps unrelated routes running when the process survives.
- A failed plugin never causes PatchTray to reinterpret a device xrun as a
  plugin failure or vice versa.
- Reloading a failed plugin is explicit and restores state only on an
  unpublished replacement.
- Out-of-process crash isolation is a separately scoped hardening phase. The
  graph and endpoint IDs must remain stable enough to reconnect a future plugin
  worker without changing presets.

## 10. PatchTray virtual audio endpoints

### 10.1 Required endpoint pair

The first virtual-driver milestone installs one stable stereo pair:

| User-facing endpoint | Windows category | Graph role | Data direction |
| --- | --- | --- | --- |
| `PatchTray App In 1` | Playback/render device | Source | Application -> PatchTray |
| `PatchTray App Out 1` | Recording/capture device | Sink | PatchTray -> application |

Names may receive final product copy before implementation, but the direction
must be unambiguous in PatchTray and documentation. Stable underlying endpoint
and bus IDs must not depend on a localized or user-edited display name.

The target driver may expose up to eight source buses and eight sink buses with
fixed stable identities. The installer does not need to activate all of them in
the first release. Adding buses within the installed maximum must not require a
new graph schema or regenerate existing IDs.

### 10.2 Driver boundary

- The virtual audio driver contains no graph, VST, licensing, preset, or UI
  logic.
- Audio transport between driver and engine uses bounded shared memory or an
  equivalent nonblocking kernel/user boundary with explicit sequence numbers,
  stream generation, format, channel count, and frame position.
- Transport audio is 32-bit float where supported internally; Windows client
  formats are negotiated or converted at the endpoint boundary.
- Malformed sizes, stale generations, unavailable mappings, and client teardown
  are validated before memory access.
- Driver callbacks never call Tauri IPC, allocate unbounded memory, wait on the
  UI, or load plugin code.
- If the PatchTray engine is absent, the playback endpoint consumes/discards
  input without blocking applications and the recording endpoint supplies
  silence. Reconnection is generation-based and click-free.
- Shared-mode multi-client mixing is delegated to the Windows audio engine in
  the initial release. PatchTray receives or supplies the endpoint mix stream,
  not one graph node per application.

### 10.3 Runtime and installation behavior

- The signed driver package is installed, repaired, updated, and removed by the
  PatchTray installer with explicit user consent and recoverable failure
  reporting.
- Installation does not silently make a PatchTray endpoint the Windows default.
- The PatchTray tray process owns the Mixer runtime initially. Closing or hiding
  the editor window does not stop that process or its audio.
- Explicit `Quit` stops the engine; virtual playback then drains and virtual
  capture returns silence rather than wedging clients.
- Engine/driver protocol versions are negotiated. An incompatible version
  fails closed with an actionable repair/update message.
- A future per-user engine host may separate the audio lifetime from the Tauri
  shell. The transport and control schemas defined here must support that split.

## 11. Device catalog and support policy

### 11.1 Catalog views

Direct Mode continues selecting one `DeviceDescriptor`, including the existing
same-container duplex pairing rules.

Mixer Mode adds a directional endpoint view:

- capture-only and render-only Windows endpoints are selectable;
- a source node and sink node may reference endpoints from different container
  IDs because they become independent sessions, not a fabricated duplex pair;
- endpoint ID, container ID, backend, and current creation token retain their
  existing identity rules;
- names remain presentation data, never identity evidence;
- several graph nodes referencing channels on the same logical device share one
  `EndpointSession`;
- when both directions of the same hardware/backend are enabled, PatchTray
  prefers one true duplex device session where the backend supports it rather
  than opening the hardware twice.

The retired two-device `SplitDuplexSession` FIFO design must not be restored.
Within one same-container Windows logical device, JUCE continues to own the
combined duplex synchronization. Mixer adapters exist between complete logical
device sessions and the canonical timeline.

### 11.2 Staged backend matrix

| Backend | Direct Mode | Mixer Mode initial support | Long-term target |
| --- | --- | --- | --- |
| ASIO | Existing supported path | One ASIO logical device may participate and may be clock authority | Certified multiple-driver combinations only |
| WASAPI shared | Existing same-container duplex path | Required for multiple directional physical sessions | Required |
| PatchTray virtual shared endpoints | Not used | Required | Multiple stable buses |
| WASAPI exclusive | Existing supported path | Optional/experimental secondary session; not launch-critical | Supported where hardware testing passes |
| WASAPI low latency | Existing supported path | Optional/experimental | Supported where hardware testing passes |
| DirectSound | Existing compatibility path | Not launch-critical | Best-effort legacy adapter |
| VoiceMeeter Insert ASIO | Existing compatibility path | Not required | Compatibility only; no Mixer dependency |

PatchTray must not advertise a backend/device combination as supported merely
because JUCE enumerates it. Mixer support requires multi-session, drift,
disconnect, and soak coverage.

## 12. Persistence and schema evolution

### 12.1 Settings schema v3

Settings v3 separates Direct and Mixer configuration while preserving both:

The following is the routing-relevant excerpt; unrelated existing preferences,
plugin directories, tutorial state, keybindings, and preset fields remain in
the full settings document.

```json
{
  "schema_version": 3,
  "engine_mode": "mixer",
  "direct": {
    "audio_device": null
  },
  "mixer": {
    "engine_format": {
      "sample_rate_hz": 48000,
      "quantum_samples": 128
    },
    "latency_profile": "balanced",
    "clock_authority_session_id": "session-headphones",
    "device_sessions": [
      {
        "id": "session-microphone",
        "descriptor": {},
        "directions": ["source"],
        "requested_sample_rate_hz": null,
        "requested_buffer_size_samples": null,
        "auto_reconnect": true,
        "calibration_offset_samples": 0
      }
    ],
    "virtual_buses": [
      {
        "id": "app-in-1",
        "role": "source",
        "enabled": true,
        "channels": 2,
        "display_name": "PatchTray App In 1"
      },
      {
        "id": "app-out-1",
        "role": "sink",
        "enabled": true,
        "channels": 2,
        "display_name": "PatchTray App Out 1"
      }
    ]
  }
}
```

The empty `{}` descriptor above abbreviates the existing normalized identity
fields; the real schema requires the backend-specific fields and bounds.

`device_sessions[].id` is a stable settings-local UUID used for references such
as clock authority. It is never treated as hardware identity, never derived
from a display name, and is not reused after that configured session is removed.
The embedded descriptor remains the authority for resolving actual hardware.

Migration rules:

1. v1/v2 settings migrate to v3 with `engine_mode: "direct"`.
2. The existing `audio_device` becomes `direct.audio_device` without changing
   identity, requested format, layout fingerprint, or reconnect behavior.
3. Mixer configuration is initialized but inactive and does not open devices.
4. The original file is backed up before the first successful v3 write, using
   the existing fail-closed migration policy.
5. Unknown future versions are never rewritten.

### 12.2 Preset graph schema v4

The current working tree uses graph schema v3 for MIDI. Mixer Mode therefore
uses graph schema v4 rather than competing for v3.

A v4 preset declares its required mode and preset-local endpoint slots:

```json
{
  "schema_version": 4,
  "engine_mode": "mixer",
  "engine_affinity": {
    "sample_rate_hz": 48000,
    "quantum_samples": 128
  },
  "endpoint_slots": [
    {
      "id": "microphone",
      "role": "source",
      "kind": "physical",
      "required": true,
      "affinity": {}
    },
    {
      "id": "discord-mic",
      "role": "sink",
      "kind": "virtual",
      "required": true,
      "virtual_bus_id": "app-out-1"
    }
  ],
  "nodes": [
    {
      "id": "mic-in",
      "type": "input",
      "num_inputs": 0,
      "num_outputs": 1,
      "endpoint_binding": {
        "slot_id": "microphone",
        "mode": "mono",
        "channels": [0]
      }
    },
    {
      "id": "mic-plugin",
      "type": "plugin",
      "path": "C:\\Program Files\\Common Files\\VST3\\Example.vst3",
      "num_inputs": 1,
      "num_outputs": 1,
      "state": ""
    },
    {
      "id": "virtual-mic-out",
      "type": "output",
      "num_inputs": 1,
      "num_outputs": 0,
      "endpoint_binding": {
        "slot_id": "discord-mic",
        "mode": "mono",
        "channels": [0]
      }
    }
  ],
  "connections": [
    {
      "kind": "audio",
      "source": "mic-in",
      "source_channel": 0,
      "target": "mic-plugin",
      "target_channel": 0
    },
    {
      "kind": "audio",
      "source": "mic-plugin",
      "source_channel": 0,
      "target": "virtual-mic-out",
      "target_channel": 0
    }
  ]
}
```

Rules:

- A node binds to a preset-local `slot_id`, not directly to a transient catalog
  index or settings-array position.
- Physical slot affinity stores the same stable backend identity evidence used
  by the current device contract. It warns and assists remapping; it never
  trusts a display name as identity.
- Virtual slots bind a stable driver bus ID.
- Slot resolution occurs before native graph compilation. Unresolved required
  slots block a manual apply unless the user explicitly chooses degraded start.
  Runtime loss after a successful apply degrades only affected slots.
- `engine_affinity` warns when a preset was authored at a different canonical
  format. It does not silently rewrite global Mixer settings.
- Existing v1/v2/v3 presets migrate in memory to v4 Direct Mode. The current
  `device_affinity` becomes the Direct endpoint affinity, and per-node absolute
  channel indices are preserved exactly.
- Loading never rewrites the source file. The next explicit save writes v4.

## 13. Apply transaction and authorization

The existing Rust authorization chokepoint and exactly-once native completion
contract remain mandatory.

`APPLY_AUDIO_SESSION` evolves to a discriminated payload rather than gaining an
unauthorized parallel path:

```json
{
  "payload_version": 2,
  "mode": "mixer",
  "configuration": {},
  "graph": {}
}
```

The Rust layer supplies entitlement limits from trusted license state, validates
settings/preset shape, resolves endpoint slots against current catalog evidence,
and forwards the complete candidate. The frontend cannot assert its own plugin,
device-session, virtual-bus, or channel limits.

Candidate apply order:

1. Parse and structurally validate the complete payload with size limits.
2. Revalidate every physical identity, capability revision, direction, channel,
   requested format, virtual bus, canonical format, and entitlement.
3. Compile the candidate graph and bounded memory plan without publishing it.
4. Determine reusable device sessions and plugin instances.
5. Quiesce only the resources that must change; maintain a rollback snapshot.
6. Open or reconfigure candidate endpoint sessions on the required JUCE/COM
   thread, never on an audio callback.
7. Allocate and prime adapters and delay lines.
8. Publish endpoint registry, graph snapshot, mode, and generation as one commit.
9. Ramp candidate sinks up and retire old resources only after real-time readers
   have crossed the generation boundary.
10. Emit exactly one terminal apply result. On failure, finish rollback before
    reporting the result.

A manual candidate apply is strict: failure to create its required configuration
does not partially replace the active graph. A runtime disconnect is different:
it preserves the active Mixer graph generation, marks affected endpoints
degraded, substitutes silence/discard behavior, and reconnects that exact
identity independently.

## 14. Threading and real-time rules

| Thread/context | Allowed work |
| --- | --- |
| Control thread | Commands, validation orchestration, reconnect scheduling, telemetry aggregation, apply completion. |
| JUCE message thread | Driver scan/open/close/control-panel calls, plugin construction/destruction/state operations, editor ownership. |
| Direct device callback | Direct Mode graph and plugin processing plus bounded telemetry, as today. |
| Mixer real-time thread | Canonical graph/VST processing, adapter pulls/pushes, precompiled delay compensation, bounded MIDI drain. |
| Mixer endpoint callback | Ring read/write, timestamp/position publication, gain ramp, bounded counters; no graph traversal or plugin call. |
| Frontend/event pump | Presentation and replaceable telemetry; never audio transport. |

Normative real-time rules:

- No allocation, deallocation, file I/O, logging, mutex acquisition, driver
  enumeration, plugin lifecycle call, civil-clock query, or unbounded loop in a
  real-time processing section.
- Each SPSC queue has exactly one producer and one consumer. Existing global
  telemetry/meter SPSC structures cannot accept several endpoint callbacks;
  use per-producer queues drained by the control thread or a separately proven
  bounded MPSC design.
- Graph working buffers and VST instances are touched only by the active graph
  processing owner: Direct callback or Mixer thread, never both.
- Mixer graph reclamation uses mixer render epochs/generations, not completion
  counters from arbitrary device callbacks.
- Endpoint callbacks never wait for the Mixer thread. Underflow emits bounded
  silence. An active ring never overwrites unread data: a failed write drops the
  incoming block, latches one discontinuity, and requests a muted clear/re-prime
  handshake outside the callback.
- All active memory is preallocated from a validated plan before publication.

## 15. Bounds and safety limits

Initial hard ceilings are:

- 16 configured physical logical device sessions;
- 1 concurrently open ASIO logical device until the certified support matrix is
  expanded;
- 64 channels per direction per physical device, preserving the existing limit;
- 128 active physical/virtual source channels in aggregate;
- 128 active physical/virtual sink channels in aggregate;
- 8 installed virtual source buses and 8 installed virtual sink buses maximum;
- 2 channels per virtual bus in the first release;
- existing 128 graph nodes and 512 graph connections;
- 500 ms maximum ring capacity per adapter;
- a separately bounded maximum graph delay-compensation duration and aggregate
  delay memory, fixed before implementation from benchmark evidence.

The engine validates aggregate memory and CPU-relevant shape before device open.
Hitting a limit produces a stable error naming the exceeded resource; it never
truncates channels, routes, plugin state, or queues silently.

## 16. Latency, meters, and diagnostics

### 16.1 Latency model

For every source-to-sink path, PatchTray can account for:

```text
source device latency
+ input adapter target/fill
+ input SRC group delay
+ graph and VST compensated latency
+ output SRC group delay
+ output adapter target/fill
+ sink device latency
+ user calibration offsets
```

Reported values distinguish driver-reported, configured, estimated, and
measured/calibrated contributions. One global `latency_samples` number is not
sufficient for a graph with several endpoints.

### 16.2 Required telemetry

Global Mixer telemetry:

- active mode, canonical rate and quantum;
- clock authority and fallback state;
- mixer render duration, budget, CPU ratio, missed quanta, and graph generation;
- total active source/sink channels and session count.

Per endpoint session:

- stable session/descriptor identity and lifecycle state;
- actual rate, block sizes observed, channel layout, and driver latency;
- callback count, latest/max arrival gap, native xrun count, and reconnect state;
- authority/non-authority role.

Per adapter:

- fill frames and milliseconds, target, capacity, and recent min/max;
- nominal and effective conversion ratio;
- estimated drift in ppm and estimator confidence/state;
- underflow, overflow, recenter, and discontinuity counters;
- current estimated adapter latency.

Per node/path:

- meters and textual clip state;
- VST latency and failure state;
- unresolved or degraded endpoint slot;
- compensated path latency where relevant.

Telemetry publication is bounded and replaceable. Health state transitions and
terminal apply results remain authoritative/non-droppable under their existing
contracts.

### 16.3 Stable failure classes

At minimum, Mixer Mode distinguishes:

| Code family | Meaning | Default behavior |
| --- | --- | --- |
| `MIXER_MODE_MISMATCH` | Graph requires a different engine mode. | Block pending explicit switch. |
| `MIXER_ENDPOINT_UNRESOLVED` | Preset slot cannot resolve to configured hardware or virtual bus. | Block apply or start explicitly degraded. |
| `MIXER_ENDPOINT_UNAVAILABLE` | Previously active endpoint disappeared or cannot reopen. | Silence/discard affected direction; retry exact identity. |
| `MIXER_FORMAT_UNAVAILABLE` | Endpoint cannot open at a usable actual format. | Fail candidate or degrade runtime endpoint. |
| `MIXER_CLOCK_FALLBACK` | Configured authority is unavailable. | Continue on visible internal fallback. |
| `MIXER_ADAPTER_UNDERRUN` | Sink/source adapter could not supply a requested block. | Bounded silence plus counter and recovery. |
| `MIXER_ADAPTER_OVERFLOW` | Producer exceeded bounded capacity. | Documented bounded drop plus recenter. |
| `MIXER_DRIFT_UNSTABLE` | Required correction exceeds supported range or fails to converge. | Mute affected endpoint and request intervention. |
| `MIXER_VIRTUAL_TRANSPORT` | Driver/engine protocol or transport is unavailable. | Virtual source drains; virtual sink supplies silence. |
| `MIXER_PLUGIN_FAILED` | One plugin failed while the process survived. | Silence failed node; keep unrelated graph paths. |
| `MIXER_LATENCY_LIMIT` | Required compensation exceeds bounded memory/time. | Reject candidate with path details. |

Warnings are rate-limited by endpoint generation and format residency. Repeated
adapter xruns increment counters without flooding the frontend.

## 17. UX contract

### 17.1 Settings

Settings provide:

- explicit Direct/Mixer mode selector with latency and restart implications;
- Direct device picker unchanged in Direct Mode;
- Mixer device list with add/remove/enable, direction, backend, actual format,
  reconnect, calibration offset, and clock-authority selection;
- canonical sample rate, quantum, and Low/Balanced/Safe latency profile;
- virtual bus enablement and user-visible labels;
- per-session diagnostics and a copy-diagnostics action.

The user cannot accidentally construct a cross-container fake duplex device.
They add independent source/sink sessions and bind graph nodes to them.

### 17.2 Canvas

- Adding an audio I/O node in Mixer Mode first chooses physical/virtual and
  source/sink, then endpoint slot, then channel(s).
- A node retains its endpoint slot when hardware is absent and presents a remap
  control rather than changing to the first available device.
- Device and virtual-bus failures are visible on affected nodes and cables.
- The canvas does not become a mandatory fixed mixer-strip view. A compact
  overview/meter panel may summarize buses, but it is derived from the graph.
- Mode, canonical format, authority/fallback, worst adapter warning, and Mixer
  CPU are visible without opening settings.

### 17.3 Safety and accessibility

- State always uses text plus color/shape under the existing product contract.
- PatchTray warns when a graph appears to route a virtual bus back toward itself
  or when an external application may create a loop; it cannot guarantee
  detection of acoustic or external software feedback.
- Enabling virtual endpoints or changing the Windows default remains an
  explicit user action.
- A mode switch while streams are active explains the brief mute and offers
  cancel before the transaction starts.

## 18. Verification plan

### 18.1 Deterministic unit tests

- Ring wrap, exact capacity, generation reset, and one-producer/one-consumer
  invariants.
- Reblocking across 64, 128, 144, 256, 480, 512, 960, and varying callback
  frame counts.
- Fixed-rate conversion among 44.1, 48, and 96 kHz.
- Resampler passband ripple no greater than 0.1 dB through the usable audio
  band, at least 90 dB stop-band rejection for the certified conversions, no
  NaN/Inf output, and equivalent spectral quality while slewing within the
  supported adaptive range.
- Adaptive convergence for at least -500, -200, -50, +50, +200, and +500 ppm.
- Callback jitter, bursts, missed periods, timestamp noise, and estimator
  fallback to occupancy.
- No steady-state drop/duplicate correction after convergence.
- Controlled underrun, overflow, discontinuity reset, re-prime, and ramp.
- Clock-authority loss, monotonic fallback, and relock without sample-position
  reversal.
- Graph processed exactly once per canonical quantum regardless of endpoint
  callback count.
- No concurrent VST entry with several fake endpoints.
- Fan-in latency compensation, dynamic plugin latency change, bypass timing,
  and bounded delay rejection.
- Settings v1/v2 -> v3 and graph v1/v2/v3 -> v4 migration without channel
  rebasing or automatic source-file rewrite.
- Endpoint-slot exact resolution, unresolved behavior, and explicit remap.
- Exactly-once apply completion across validation failure, open failure,
  rollback, shutdown, and exception boundaries.

### 18.2 Native integration tests

Use fake devices with independent virtual clocks to prove:

- 44.1 kHz / 128-frame source -> 48 kHz / 128-frame Mixer -> 48 kHz /
  480-frame sink remains stable;
- two same-nominal-rate devices with sustained drift keep bounded occupancy;
- several source/sink callbacks never process the graph or write a shared SPSC
  FIFO concurrently;
- one endpoint disconnects while unrelated physical and virtual routes continue;
- reconnect restores the exact endpoint and ramps without replacing plugin
  objects;
- canonical format change reprepares each plugin once and device format change
  does not;
- Direct Mode still opens one callback/device and contains no Mixer adapter;
- a failed Mixer candidate restores the active Direct or Mixer runtime.

### 18.3 Virtual driver tests

- Windows enumerates stable playback and recording endpoint identities across
  reinstall/upgrade rules defined by the installer.
- Multiple shared-mode clients can open the virtual endpoint as allowed by the
  Windows audio engine.
- Engine absent, engine restart, stale shared-memory generation, client format
  change, and client crash never hang or fault the driver.
- Playback input reaches the correct graph source; graph sink reaches capture
  clients with correct channel order and polarity.
- Driver/engine protocol mismatch fails closed and reports repair guidance.
- Uninstall and upgrade handle applications holding endpoints without silent
  corruption.

### 18.4 Hardware and soak matrix

Before general availability, run at least:

- one ASIO interface plus one independent WASAPI source/sink;
- two independent USB audio devices;
- built-in audio plus USB interface;
- shared-mode application input plus physical output;
- physical microphone plus virtual microphone output;
- device unplug/replug, sleep/resume, default-device change, rate change, and
  app client restart;
- Low, Balanced, and Safe profiles;
- 44.1, 48, and 96 kHz canonical formats where supported;
- an eight-hour drift soak and a four-hour representative stream with VST and
  MIDI load.

The matrix records device/driver/OS version, actual periods, drift estimate,
adapter fill extrema, xruns by source, Mixer CPU, and route latency.

## 19. Release acceptance criteria

Mixer Mode is not generally available until all of the following are true:

1. Direct Mode passes its existing native, Rust, frontend, E2E, and hardware
   regression suite with no mandatory adapter/SRC path and no material latency
   regression.
2. PatchTray performs the representative workflows in section 2.1 on a machine
   with no VoiceMeeter installation.
3. One physical source, one virtual application source, one physical sink, and
   one virtual application sink can run simultaneously through independent VST
   chains.
4. The graph is processed exactly once per canonical quantum and no VST instance
   is concurrently entered.
5. Sustained ±500 ppm simulated drift remains bounded without steady-state
   underflow, overflow, or frame-drop/duplicate correction after convergence.
6. The eight-hour hardware soak has no uncontrolled FIFO growth, deadlock,
   use-after-free, or silent endpoint substitution.
7. Unplugging a non-authority endpoint degrades only its routes; reconnect
   restores exact identity without replacing compatible VST instances.
8. Losing the authority visibly enters fallback without reversing the timeline;
   recovery is click-free and generation-safe.
9. Route latency presentation includes endpoint, adapter, SRC, plugin, and
   calibration contributions and distinguishes estimates from measured values.
10. Virtual endpoints remain stable for applications while the editor window is
    hidden, and fail safely to drain/silence when the engine quits.
11. The virtual driver package is signed, installer-integrated, repairable,
    upgradeable, and removable under the supported Windows release process.
12. Real-time audit and instrumentation demonstrate no allocation, mutex,
    blocking wait, logging, or UI/IPC dependency in Mixer processing or endpoint
    callbacks.
13. Existing presets migrate to Direct Mode without channel rebasing, device
    substitution, plugin-state loss, or automatic file rewrite.
14. Missing devices, excessive drift, virtual transport failure, bridge xruns,
    and plugin failure have distinct user-visible states and diagnostics.
15. Documentation explicitly states that independent hardware outputs are not
    phase locked.

## 20. Delivery sequence

### Phase 0 — Freeze contracts and build measurement fixtures

- Ratify this mode, clock, endpoint-slot, schema-v4, and virtual-bus contract.
- Add independent-clock fake devices, jitter injection, ratio/quality
  benchmarks, and real-time allocation/lock instrumentation.
- Measure current Direct Mode latency, callback cost, plugin cost, and hardware
  behavior as the regression baseline.

Exit: deterministic tests can reproduce drift, cadence mismatch, overflow,
underflow, and authority loss without physical hardware.

### Phase 1 — Separate graph processing from device ownership

- Extract reusable `GraphProcessor` behavior while leaving the existing Direct
  callback behavior unchanged.
- Introduce the `DirectRuntime`/`MixerRuntime` ownership boundary and
  discriminated apply envelope.
- Move graph retirement to an execution-owner epoch abstraction.

Exit: Direct Mode is behaviorally equivalent and all existing tests pass.

### Phase 2 — Canonical Mixer runtime with synthetic endpoints

- Implement Mixer scheduler, canonical format, adapter rings, reblocking,
  adaptive SRC, clock authority/fallback, Mixer telemetry, and bounded memory
  plans.
- Run graph/VST/MIDI processing only on the Mixer thread.

Exit: deterministic multi-clock tests and long synthetic soak pass.

### Phase 3 — Physical cross-device beta

- Add directional Mixer catalog, multiple endpoint sessions, exact-identity
  reconnect, settings v3, preset v4, endpoint slots, and Mixer device UI.
- Initially support WASAPI shared sessions plus at most one ASIO logical device.

Exit: physical input A -> VST graph -> physical output B works without
VoiceMeeter and survives the hardware matrix.

### Phase 4 — First virtual endpoint pair

- Implement signed driver transport, `PatchTray App In 1`, `PatchTray App Out
  1`, installer integration, protocol negotiation, and engine-absent behavior.
- Add virtual source/sink nodes and onboarding.

Exit: application -> PatchTray -> hardware and hardware -> PatchTray ->
application workflows pass without VoiceMeeter.

### Phase 5 — Mixer primitives and latency completion

- Add mix bus, gain/pan/mute/solo, explicit channel utilities, route delay
  compensation, calibration offsets, and route-latency UI.
- Complete degraded-state UX and per-endpoint diagnostics.

Exit: representative stream/monitor mixes are expressible without fixed channel
strips or external VST wrappers.

### Phase 6 — Reliability, release, and expansion

- Complete driver signing/update/repair operations, soak matrix, sleep/resume,
  crash recovery, accessibility, docs, and support tooling.
- Expand enabled virtual buses and certify additional backends/ASIO
  combinations only from evidence.

Exit: all section 19 criteria pass and Mixer Mode can leave beta.

## 21. Open decisions that do not block the core architecture

1. Final Windows endpoint display names and how many of the eight fixed bus
   slots are enabled in the first installer.
2. Virtual driver implementation framework and the exact signed distribution
   workflow.
3. Whether Mixer Mode or additional buses are paid entitlements. Enforcement
   must remain in the existing Rust/native chokepoints regardless of pricing.
4. The maximum compensable graph delay and aggregate delay-memory ceiling after
   benchmarks.
5. Which additional ASIO driver combinations graduate from experimental to
   supported.
6. Whether the per-user audio engine becomes a separate executable after the
   first release. The editor-hidden lifetime is required either way.
7. A future per-application Windows session-assignment UI. It is additive and
   not required for the virtual endpoint/audio engine contract.

## 22. Settled decisions

1. PatchTray has two explicit modes; Mixer Mode does not replace or silently
   burden Direct Mode.
2. Direct Mode retains one device callback and no PatchTray SRC/bridge.
3. Mixer Mode has one canonical format and exactly one graph-processing owner.
4. Independently clocked endpoints use bounded adapters and adaptive SRC.
5. Routine drift correction never relies on dropping or duplicating frames.
6. PatchTray-owned Windows virtual endpoints are required to remove the
   VoiceMeeter dependency for application audio.
7. VST3 processing remains central and executes on the canonical timeline in
   Mixer Mode.
8. Mixer Mode uses graph schema v4 so it composes with the current MIDI-v3 work.
9. Runtime endpoint loss degrades affected routes; manual configuration apply
   remains transactional.
10. Independent physical outputs are stable but not advertised as hardware
    phase locked.
11. The canvas remains the primary mixer interface; fixed channel strips are
    optional derived views, not routing authority.
12. VoiceMeeter is a compatibility option, not a required component of the
    target product.

## 23. Current-worktree implementation map

This table anchors the proposed boundaries to the 2026-08-08 working tree. It
is descriptive and does not authorize implementing Mixer behavior through a
second, unvalidated path.

| Current seam | Current invariant | Required evolution |
| --- | --- | --- |
| `src-cpp/src/engine/AudioEngineImpl.h` | One `AudioEngineCallback`, one `AudioDeviceManager`, one `active_device_identity`, one reconnect scheduler, and at most one `SplitDuplexSession`. | Own a discriminated Direct/Mixer runtime. Direct retains these singular owners; Mixer owns a bounded endpoint-session registry and one scheduler. |
| `src-cpp/include/AudioEngineCallback.h` and `src-cpp/src/AudioEngineCallback.cpp` | Device lifecycle, graph processing, meters, and callback telemetry share one callback object. | Keep the object as the Direct adapter; extract graph execution into a reusable single-owner processor for the Mixer thread. |
| `src-cpp/include/GraphTypes.h` | `DeviceBinding` contains absolute channels but no device identity; `DeviceIoLayout` and compiled callback slots describe one device. `GraphSnapshot` contains mutable audio/MIDI work buffers. | Graph v4 adds endpoint-slot bindings and compiles source/sink adapter slots. Mutable work buffers remain exclusive to one graph-processing owner. |
| `src-cpp/src/engine/AudioEngineSplitDuplex.*` | One same-container Windows duplex JUCE device supplies both directions with no PatchTray bridge. | Reuse unchanged inside a logical Mixer device session when both directions are needed. Do not restore its retired two-device FIFO design. |
| `src-cpp/include/TelemetryFIFO.h` and `src-cpp/include/IOMeterFIFO.h` | Bounded SPSC publication assumes one audio producer. | Give each Mixer producer its own bounded queue or introduce a separately tested bounded multi-producer fan-in outside graph processing. |
| `src-tauri/src/audio_config.rs` and `json_schema/settings.schema.json` | Settings v2 persist one `AudioDeviceConfig`. | Settings v3 persist explicit mode plus independent Direct and Mixer configuration and migrate v2 to Direct. |
| `src/types.ts`, `json_schema/preset.schema.json`, and `src-cpp/src/engine/AudioEngineGraph.cpp` | The current tree writes graph schema v3 for MIDI; audio I/O nodes bind channels on one global device affinity. | Graph v4 composes MIDI v3 with preset-local endpoint slots and per-node endpoint bindings. |
| `src-tauri/src/state.rs` and `src-tauri/src/bridge.rs` | One authorized `APPLY_AUDIO_SESSION` chokepoint and one exactly-once result channel protect native construction. | Retain the chokepoint and result semantics; add a versioned mode-discriminated payload rather than a parallel command. |
| `src/components/DevicePicker.tsx` and graph I/O node UI | One selected logical device supplies all audio node channel choices. | Direct keeps the picker; Mixer adds a session list and endpoint-slot/channel selection without using catalog indices as identity. |
| Installer | No PatchTray virtual audio driver package or engine/driver protocol exists. | Add the signed fixed-endpoint package, bounded transport, protocol negotiation, repair/update/uninstall behavior, and engine-absent silence/drain contract. |
