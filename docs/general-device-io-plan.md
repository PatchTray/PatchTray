# General Device I/O and Multi-Node Routing Plan

**Status:** implemented; retained as the durable architecture and data-contract specification
**Baseline verified:** 2026-08-01 against the current `0.4.4` working tree
**Delivery units:** Workstream 1 — general full-duplex devices; Workstream 2 —
multiple I/O nodes on one device

**Mode scope (2026-08-08):** this document is the implemented authority for
Direct Mode. The proposed [`direct-mixer-mode-spec.md`](direct-mixer-mode-spec.md)
supersedes the arbitrary-bridge, SRC, and multiple-logical-device non-goals only
inside Mixer Mode; it does not weaken the one-device Direct Mode contract.

Acceptance status lives in [`general-device-io-checklist.md`](general-device-io-checklist.md).
For WASAPI Exclusive cadence behavior, the newer
[`wasapi-exclusive-advisory-cadence-policy.md`](wasapi-exclusive-advisory-cadence-policy.md)
takes precedence over historical implementation details in this plan.

## Decision log

| Revision | Settled decision |
| --- | --- |
| 2026-07-28 A | Original design: same-container WASAPI and DirectSound endpoints used a lock-free capture→render FIFO. This was replaced on 2026-07-30 by one full-duplex JUCE device after hardware testing exposed period drift. |
| 2026-07-28 B | VoiceMeeter observability uses an optional dynamically loaded Remote API module. Missing DLL/install state degrades to generic Insert-driver checks and never blocks non-VoiceMeeter use. |
| 2026-07-28 C | Rate/buffer changes reconfigure existing plugin instances in place with `prepareToPlay`; automatic format-change teardown/state restore is prohibited. Full reload exists only as an explicit per-slot recovery action. |
| 2026-07-29 D | Multiple I/O nodes are a Pro entitlement. Free graphs may contain one input node and one output node; Rust rejects larger Free graphs from every session source. |
| 2026-08-01 E | WASAPI Exclusive buffer selection is user-authoritative. Cadence is advisory only: never qualify, blacklist, substitute, mute, recover to another buffer, or rewrite settings; warn at most once per actual format residency. |

## 1. Goals and non-goals

### 1.1 Goals

1. **G1 — One general audio session.** PatchTray opens one logical input/output
   session. ASIO uses one JUCE device/callback; WASAPI and DirectSound open one
   full-duplex JUCE device over one same-container capture endpoint plus one
   render endpoint, with JUCE owning input/output synchronization on one
   callback thread. Supported Windows backends are ASIO, the JUCE WASAPI
   variants, and DirectSound.
2. **G2 — General ASIO.** Preserve VoiceMeeter Insert support while making a
   hardware ASIO interface, such as a Focusrite interface used directly, a
   first-class configuration rather than a VoiceMeeter-shaped special case.
3. **G3 — Multiple graph endpoints.** A Pro graph may contain `1..N` input nodes
   and `1..N` output nodes. Free graphs contain exactly one of each. Each I/O
   node binds one mono channel or one stereo pair from the single selected
   logical device.
4. **G4 — Correct absolute-channel routing.** Device bindings are persisted as
   zero-based absolute device channel indices. The engine maps them to JUCE's
   dense callback slots outside the real-time thread.
5. **G5 — Safe activation.** The active input and output masks are the sorted
   union of all graph bindings, never a mask supplied independently by the UI.
6. **G6 — Transactional changes.** A device switch, format change, channel-mask
   change, or graph publication must never expose a graph compiled for a
   different callback layout.
7. **G7 — Actionable failure states.** Device-in-use, missing endpoint,
   VoiceMeeter-not-running, format mismatch, unplug, stale binding, and invalid
   graph states have stable messages and recovery actions.
8. **G8 — Device-aware labels and meters.** Use driver channel names where they
   are useful, overlay the verified Banana/Potato strip map only when positively
   detected, and meter every active physical channel so each I/O node can show
   its own signal.
9. **G9 — Backward-compatible persistence.** Existing unversioned
   `settings.json` and presets with `selected_device`, `portType`, and
   `selectedChannels` migrate without silently changing channel assignments.

### 1.2 Non-goals

1. **NG1 — No arbitrary input/output bridge.** The user cannot choose an input
   endpoint from one logical device and an output endpoint from another.
2. **NG2 — No PatchTray SRC or adaptive drift compensation in v1.** The
   same-container WASAPI/DirectSound path runs one full-duplex JUCE device;
   PatchTray does not resample, stretch, drop, or duplicate frames to chase
   clocks. WASAPI shared-mode conversion performed by Windows is an OS backend
   behavior, not a PatchTray resampler. (Superseded: the original two-device
   design bridged the endpoints with a lock-free FIFO; WIN-10 hardware testing
   showed it loses ~15% of blocks at 144-frame exclusive periods, and it was
   replaced by the one-device model on 2026-07-30.)
3. **NG3 — No Kernel Streaming.** JUCE has no KS `AudioIODeviceType` in this
   build; KS remains out of scope.
4. **NG4 — No more than stereo per I/O node in this phase.** Multichannel
   devices are represented by multiple mono/stereo nodes. Arbitrary 3+ channel
   node ports and surround layout negotiation are deferred.
5. **NG5 — No implicit upmix/downmix.** Mono is not duplicated to stereo and
   stereo is not folded to mono. Such conversion requires an explicit future
   utility node.
6. **NG6 — No mandatory VoiceMeeter dependency or automatic control.** The
   optional Remote API module reads engine/A1/insert state from the user's own
   installation. PatchTray never redistributes the DLL, changes PATCH INSERT or
   A1, or makes observability a prerequisite for bare-ASIO operation.
7. **NG7 — No multiple logical devices.** A Windows split-backend catalog row
   combines two endpoints in one container into one full-duplex JUCE device and
   one callback. Different-container pairing,
   multiple concurrent logical sessions, and user-selectable device-to-device
   routing remain excluded.

## 2. Verified current state

| Area | Current behavior and consequence |
| --- | --- |
| Device ownership | `AudioEngine::Impl` owns one `juce::AudioDeviceManager` at `src-cpp/src/engine/AudioEngineImpl.h:138-152`; `AudioEngineCallback` implements `juce::AudioIODeviceCallback` at `src-cpp/include/AudioEngineCallback.h:14-30`. This remains the ASIO path; split WASAPI/DirectSound adds separately owned capture/render JUCE devices and two callbacks under the same engine. |
| Device type | `AudioEngineDevice.cpp:42,165-190,312-332` finds and selects only the JUCE type named `ASIO`. It enumerates **all installed ASIO driver names**; there is no VoiceMeeter driver-name allowlist today. Generic ASIO is therefore partially present, while WASAPI and DirectSound are unreachable. |
| Probe and format | The first-open probe reads the raw channel-name counts but caps each side with `jmin(2, ...)` at `AudioEngineDevice.cpp:128-146,334-346`. `sampleRate = 0.0` and `bufferSize = 0` at `:390-397` ask `AudioDeviceManager` to choose the current/supported rate and default buffer; they are not persisted user choices. |
| Channel masks | The open payload can already carry JSON `input_channels` and `output_channels`; masks are set at `AudioEngineDevice.cpp:208-239,352-388`. The frontend sends that JSON at `src/App.tsx:1329-1352`. The string at `App.tsx:1334` is only a React dependency key, not the IPC payload. |
| Callback routing | `AudioEngineCallback.cpp:179-362` clears/processes outputs. Every input node copies callback slots `0..num_outputs-1` at `:443-457`; every output route uses its graph-local target channel as the callback slot at `:491-504`. This works for one selected pair because the current serializer rebases it to dense slots, but it cannot distinguish two I/O nodes bound to different pairs. |
| Graph snapshot | `NodeKind` is `Input / Plugin / Output` at `src-cpp/include/GraphTypes.h:22-26`; `GraphSnapshot` owns immutable nodes, compiled incoming routes, device-output routes, and preallocated buffers at `:122-167`. Candidate compilation/publication is in `AudioEngineGraph.cpp:264-714`. Keep this immutable RT model. |
| Existing output overlap | `AudioEngineCallback.cpp:498-503` deliberately adds every route targeting a callback output. Two output nodes can therefore sum accidentally today. This plan rejects overlapping physical output bindings while retaining intentional fan-in *inside* one output node. |
| Canvas | `src/App.tsx:765-796` creates one `asio-input` and one `asio-output`, both `deletable: false`. Reachability, channel-mask derivation, and serialization use `find(...)` and therefore only the first node (`App.tsx:841-877,1329-1334`; `src/utils/graphUtils.ts:288-292,370-374,454-458`). |
| Channel UI | The eight labels in `src/constants.ts:1-14` and the four-pair grid in `src/App.tsx:2677-2925` are VoiceMeeter-shaped. `PatchNode.tsx:106-121,155-170` only displays the selected channels; channel picking is not implemented there. |
| Presets | `graphUtils.ts:288-367` persists `portType` and `selectedChannels`, but C++ does not parse or capture those fields. `src-tauri/src/presets.rs:114-169` overlays them from the UI graph after engine capture. Presets have no graph schema version or device affinity (`json_schema/preset.schema.json`). |
| Settings and IPC | `src-tauri/src/settings.rs:124-213` and `src/types.ts:84-138` persist one `selected_device: String`. The schema describes it as an ASIO driver at `json_schema/settings.schema.json:8-20`. `commands.rs:267-285` forwards asynchronous enumerate/open/close commands without typed device validation. |
| Device events | Event 6 is a JSON string array and event 7 identifies only `driver_name`, rate, buffer, and latency (`src-cpp/include/AudioEngine.h:37-53`; `src-cpp/src/JsonUtils.cpp:44-63`). There is no capability revision, active mask, endpoint identity, or reconnect state. |
| Metering | `AudioEngineCallback.cpp:213-220,313-345` meters only callback slots 0 and 1. `src/components/IOPanel.tsx` renders those values as master L/R. `src/stores/meterStore.ts` is for VST parameter meters, not device I/O. |
| RT/recovery primitives | `TelemetryFIFO` is a lock-free SPSC pattern (`src-cpp/include/TelemetryFIFO.h`). Session-generation stale-lambda suppression and callback-registration locking already exist in `AudioEngineImpl.h:102-150`. No engine `audioDeviceError` override, resampler, drift compensator, or inter-device ring buffer exists. |
| Build | JUCE 8.0.14 is fetched at `src-cpp/CMakeLists.txt:47-53`. ASIO, WASAPI, and DirectSound are compiled in at `:91-108`; only the device layer prevents the latter two from being selected. |

## 3. Architecture decisions

### 3.1 One logical device, including split Windows endpoint APIs

`DeviceDescriptor` is the selectable unit. ASIO contributes one descriptor per
driver, with the same raw name on both sides. WASAPI and DirectSound contribute
separate capture/render endpoint lists, but PatchTray exposes only a validated
**duplex descriptor**, never two independent pickers.

Friendly-name pairing is prohibited. A native Windows helper enumerates Core
Audio endpoints with `IMMDeviceEnumerator`, opens each property store with
`IMMDevice::OpenPropertyStore(STGM_READ)`, and reads
`PKEY_Device_ContainerId`: fmtid
`{8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c}`, pid `2`, value type `VT_CLSID`.
Capture and render endpoints are offered as one duplex descriptor only when
their container IDs are equal. A mismatch is V4. This is reliable for USB audio,
onboard HDA/Realtek, and Bluetooth, where HFP/A2DP endpoints share a MAC-derived
container ID. Virtual drivers such as VB-Cable and VoiceMeeter VAIO receive their
own per-driver container IDs, so they cannot accidentally pair with physical
hardware.

The helper makes Windows endpoint ID strings the durable runtime correlation
key. JUCE's WASAPI implementation internally has `inputDeviceIds` and
`outputDeviceIds` but publicly exposes only friendly names; display names are
therefore never used to establish identity or pair directions. Duplicate names,
localization, and reinstall prefixes such as `"(2- ...)"` cannot affect pairing.
The helper-owned catalog records endpoint ID → current JUCE directional creation
token under one `capability_revision`; open re-enumerates and rejects if that ID
mapping changed. Direction is a structured field, and the frontend's visible
`(input)` / `(output)` suffix is presentation only.

DirectSound uses the same container gate. The helper also reads
`PKEY_AudioEndpoint_GUID`: fmtid
`{1da5d803-d492-4edd-8c23-e0c0ffee7f0e}`, pid `4`. Its stringified property value
is the DirectSound device GUID, providing deterministic Core Audio endpoint →
JUCE DirectSound device correlation without name heuristics. Unmatched endpoints
remain visible but disabled as `capture only` or `render only`.

The exact JUCE type name is carried alongside a stable PatchTray backend enum:

| PatchTray backend | JUCE 8.0.14 type name | Policy |
| --- | --- | --- |
| `asio` | `ASIO` | One driver instance; input and output names must match. |
| `wasapi_shared` | `Windows Audio` | Same-container endpoint pair; one full-duplex JUCE device; OS mix format/default period. |
| `wasapi_exclusive` | `Windows Audio (Exclusive Mode)` | Same-container endpoint pair; one full-duplex JUCE device; common explicit format only. |
| `wasapi_low_latency` | `Windows Audio (Low Latency Mode)` | Same-container endpoint pair; one full-duplex JUCE device; common format and advertised engine period. |
| `direct_sound` | `DirectSound` | Same-container endpoint pair correlated by endpoint GUID; one full-duplex JUCE device; legacy/high-latency fallback. |

Do not persist a list index. Persist backend, exact JUCE type name, endpoint ID
strings, container ID, and presentation names. Split-backend endpoint IDs—not
names—select the descriptor. Catalog IDs are hashes for comparison, not durable
hardware identifiers.

WASAPI/DirectSound open one full-duplex JUCE `AudioIODevice` whose creation
receives both endpoint tokens (`createDevice(renderToken, captureToken)`). JUCE
owns both endpoint clients on one worker thread with an internal input
reservoir and delivers input and output in one callback; the engine's
`AudioEngineCallback` attaches directly, exactly like the ASIO path. Exclusive
mode requires equal actual input/output buffer sizes, which JUCE validates at
open; a mismatch fails the open with a format error rather than falling back.

(Superseded 2026-07-30: the original implementation opened two separate JUCE
devices and bridged them with a bounded SPSC FIFO — capture produced, render
consumed and ran the graph. WIN-10 hardware testing showed the two
independently threaded exclusive clients cannot sustain the 144-frame minimum
period: the FIFO flooded within 203 ms and dropped ~15% of blocks. The V33
bridge-drift telemetry existed to surface that condition and is retired with
the FIFO. Microsoft still does not contractually guarantee that two endpoints
in one container share a sample clock; if clock-domain separation becomes a
measured requirement, a future bridge/SRC design must be driven by that
measurement rather than restored from this phase.)

### 3.2 Lazy capability probing

Enumeration must not instantiate every ASIO COM driver. It returns identities
and direction availability only. Selecting a descriptor issues `probe_device`;
only that descriptor is instantiated under the existing SEH guard to return:

- input/output channel counts and driver-reported names;
- available/common sample rates and buffer sizes;
- default/current rate and default buffer;
- control-panel availability;
- `capability_revision`, a process-local monotonic token invalidated by rescan;
- recognized VoiceMeeter Insert profile and optional Remote API status, if any.

The probe is advisory. Open repeats identity, bounds, rate, and buffer validation
because the device may change between probe and open.

### 3.3 One session transaction

Add native command `APPLY_AUDIO_SESSION`; its JSON payload contains the complete
device config and graph. All live graph sources—canvas debounce, preset load,
startup restore, and a device change—go through the Rust chokepoint
`state::apply_authorized_session`. A caller cannot independently claim active
masks.

The native transaction is:

1. Parse and structurally validate the candidate graph and device config.
2. Derive sorted, unique input/output mask unions from every I/O binding.
3. If identity/format/masks change, set `session_ready = false`, synchronously
   remove the app callback(s), and retain the old graph/device request for
   rollback.
4. On the JUCE message thread, fully close and open the ASIO device, or the one
   full-duplex device for a same-container endpoint pair, with the candidate
   masks. Do not register the processing callback yet; the duplex session opens
   first, validates its actual format, and only then starts.
5. Return actual rate, block size, active masks, and channel layout to the
   control thread. Compile the candidate snapshot against that exact layout.
6. If rate or maximum block size changed, keep every plugin instance/editor and
   run the graph-wide in-place `prepareToPlay` sequence in section 3.5 on the
   message thread. Publish the graph and immutable absolute-to-dense I/O map
   under `audio_callback_mutex`; register/start the ASIO callback or the duplex
   session callback; then set `session_ready = true`.
7. Emit one terminal session event carrying the request generation. Stale
   frontend events and stale message-thread lambdas are ignored.
8. On device open, layout, or candidate-compile failure, best-effort reopen the
   previous config and republish the previous graph/layout. If rollback also
   fails, remain stopped and report both errors. V34 format-reprepare failures
   are per-slot failures and do not trigger automatic teardown/rollback.

A graph-only edit on an unchanged layout keeps the existing transactional
snapshot publication path and does not reopen endpoints. Mask expansion,
shrink, and device changes always use the full sequence above. A format-only
change may require the backend endpoint(s) to reopen, but it never destroys a
plugin. There is no period in which old dense route indices can address new
hardware channels.

### 3.4 Absolute bindings, dense callback slots

JUCE callbacks present active ASIO channels as a dense array, even when the
activation mask is non-contiguous. `DeviceIoLayout` therefore stores, per
direction:

```text
active_absolute_channels: [2, 3, 6, 7]
absolute_to_callback_slot: [-1, -1, 0, 1, -1, -1, 2, 3, ...]
```

`GraphSnapshot` compiles each input node's local channel `i` to one input callback
slot and each output node's local channel `i` to one output callback slot. For a
split backend, input and output slots address the single duplex callback's
channel data directly, exactly like ASIO. The RT thread performs
only fixed-index pointer checks and copies/adds; it does not scan bitsets,
compare strings, allocate, lock, or look up node IDs.

Intentional summing remains graph-local: several routes may feed one local input
of one output node. Two output nodes may not bind the same physical channel.

### 3.5 Format negotiation

| Backend/profile | Sample-rate policy | Buffer policy |
| --- | --- | --- |
| VoiceMeeter Banana/Potato Insert | When Remote observability is available, require `Option.sr > 0` and preflight `Bus[0].device.sr` against the PatchTray device rate. Otherwise probe the Insert driver and use its live rate. Open at that exact rate and require the actual rate to match. On a VoiceMeeter rate reset, mute, reopen the ASIO endpoint if required, and reprepare plugins in place before resuming. | `null` means the driver's preferred ASIO size. An explicit value is allowed only when advertised by the driver. Explain that VoiceMeeter's **Virtual ASIO I/O Buffer Size** is a separate VM-side buffer; estimated insert RTL is VM engine buffer + PatchTray ASIO buffer + plugin latency. |
| Other ASIO | `null` means current driver rate if supported; otherwise JUCE's supported default. An explicit advertised rate is allowed, with confirmation that the driver/global clock may change. Actual must equal requested. | `null` means preferred driver buffer; explicit advertised values are allowed. |
| WASAPI shared | No user rate override in phase 1. Choose one common nominal capture/render rate, open the duplex device at it, and require the actual rate to match. Windows may perform shared-mode conversion internally. | The combined device uses its shared/default engine period. Display read-only. |
| WASAPI exclusive | Allow only the common capture/render rates from the probe. `null` chooses the common current/default rate. | Allow only advertised sizes; `null` chooses the default. |
| WASAPI low latency | Same common-rate rule as exclusive. | Allow only advertised shared-low-latency periods; `null` chooses the default period. |
| DirectSound | Offer only rates supported by both same-container endpoints; `null` chooses their common JUCE default selection. Require the actual rate to match. | The combined device uses an advertised/default size. Mark the backend `legacy / high latency`. |

Every split pair must run at one equal nominal/actual callback rate; the single
duplex callback presents one block size for both directions. Failure to open
both endpoints at one rate is V20.

`HostedPlugin` records the rate and block size at which it is currently prepared,
but format is not part of plugin identity. Reuse still requires the same node,
path, and channel configuration. If only rate/block changed, quiesce audio and
call `AudioPluginInstance::prepareToPlay(newRate, newBlockSize)` on each existing
instance on the JUCE message thread.

This is the only automatic format-change path. Steinberg makes
`setupProcessing` on an active VST3 component illegal; the legal order is
`setProcessing(false) → setActive(false) → setupProcessing(new ProcessSetup) →
setActive(true) → setProcessing(true)`. JUCE 8's VST3
`AudioPluginInstance::prepareToPlay` implements that sequence in place
(`juce_VST3PluginFormatImpl.h`, approximately `2290-2325`). Existing
`AudioProcessorEditor` / VST3 `IPlugView` objects remain valid, so editor windows
must not close or reopen. Typical cost is under 5 ms per instance, versus roughly
500 ms to 5+ seconds to reinstantiate a heavy plugin. Cubase, Reaper, Ableton,
and FL Studio all use in-place reconfiguration rather than format-change
reinstantiation.

Automatic teardown/state restore on a rate change is prohibited. Plugin state
chunks may embed sample-rate-dependent filter coefficients; saving at rate A and
restoring at rate B can corrupt the state or factory-reset a plugin. If an
out-of-spec plugin cannot reconfigure in place, mark only that slot failed and
offer the explicit `Reload Plugin` action from its node context menu. Reload
mutes the slot, serializes state at the **current** rate, closes that slot's
editor, destroys/reinstantiates at the current rate/block size, restores the
same-rate state, and leaves the slot failed/bypassed if recovery fails. It is
never invoked automatically.

### 3.6 VoiceMeeter profile detection, labels, and optional observability

Insert-driver candidacy still requires backend `asio` plus an exact
case-insensitive driver-name match:

| Driver | Expected channels per direction | Zero-based mapping |
| --- | ---: | --- |
| `Voicemeeter Insert Virtual ASIO` | 22 | HW1 `0-1`; HW2 `2-3`; HW3 `4-5`; VAIO `6-13`; AUX `14-21` |
| `Voicemeeter Potato Insert Virtual ASIO` | 34 | HW1 `0-1`; HW2 `2-3`; HW3 `4-5`; HW4 `6-7`; HW5 `8-9`; VAIO `10-17`; AUX `18-25`; VAIO3 `26-33` |

Add optional Rust module `src-tauri/src/voicemeeter_remote.rs`. It locates the
user's VoiceMeeter install through
`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VB:Voicemeeter
{1777F5E7-020B-0401-0010-000011057000}`, reading `InstallDir` or deriving the
directory from `UninstallString`. VoiceMeeter ships `VoicemeeterRemote64.dll`
and `VoicemeeterRemote.dll` under
`C:\Program Files (x86)\VB\Voicemeeter\`. PatchTray is 64-bit and loads only the
64-bit DLL from that discovered installation. Redistribution is prohibited:
never bundle, download, copy, or search arbitrary PATH locations for either DLL.

Use `LoadLibrary` / `GetProcAddress` against the user's DLL for
`VBVMR_Login`, `VBVMR_Logout`, `VBVMR_RunVoicemeeter`,
`VBVMR_GetVoicemeeterType`, `VBVMR_IsParametersDirty`,
`VBVMR_GetParameterFloat`, and `VBVMR_GetParameterStringA/W`. Observability does
not call `VBVMR_RunVoicemeeter` automatically; it may back an explicit user
`[ start VoiceMeeter ]` action only. After login, a background 10-20 ms timer
calls `VBVMR_IsParametersDirty()` and fetches values only when dirty. Any
negative API return logs out and enters a background `VBVMR_Login` reconnect
loop. There is no RT-thread participation.

There is no `VBVMR_IsAudioEngineRunning`. `Option.sr` from
`VBVMR_GetParameterFloat` is authoritative for observability: `0.0` means the
engine is stopped or restarting. Also read `Bus[0].device.name` with a string
getter and `Bus[0].device.sr` for the A1 device/rate. Read
`Patch.Insert[k]` as `0.0`/`1.0`, with zero-based `k` across the Insert map:
Banana physical channels `0-5`, virtual channels `6-21`; Potato physical
channels `0-9`, virtual channels `10-33`.

`VBVMR_GetVoicemeeterType` drives profile selection when available:
`1 = Basic`, `2 = Banana`, `3 = Potato`. Type 2 selects the 22-channel map; type
3 selects the 34-channel map. Validate the corresponding reported driver count;
on disagreement use generic labels and V21. Internal indices and persisted
bindings stay zero-based; every user-facing channel number is one-based.
Virtual-strip ranges are labeled with strip and lane, for example
`VAIO 1/2 (ch 11+12)`, rather than pretending every eight-channel strip is only
one stereo pair.

The module is optional and gracefully degrading. Missing registry key, missing
DLL, missing export, load failure, or no VoiceMeeter installation sets status
`Unavailable`, emits no startup error, and leaves the generic driver-name/count,
callback-watchdog, V17/V18/V19 fallback behavior active. Bare-ASIO users never
load or poll it. Observations live in a Rust `RwLock` and are forwarded only when
changed through the existing event/telemetry pump.

### 3.7 Reconnect and no-silent-fallback policy

`AudioEngineCallback` adds `audioDeviceError`. A device-list change, device
error, `isPlaying == false`, or no callback progress for two seconds marks the
session `Disconnected`, sets `session_ready = false`, and clears all outputs.
For split sessions, the single duplex device's playback state and callback
progress are watched.
PatchTray must not accept `AudioDeviceManager` silently substituting a Windows
default endpoint; actual ASIO identity or split endpoint/container IDs are
checked against the selected descriptor after every start.

When `auto_reconnect` is true, retry the exact same config at 1, 2, 5, 10, then
30-second intervals. Reset backoff after ten seconds of stable callbacks. A
VoiceMeeter Remote negative code additionally triggers Logout/Login recovery; an
Insert reopen waits for `Option.sr > 0` when observability is available. A
reconnect that changes rate, block size, channel count, or active layout runs the
full session transaction and in-place plugin reprepare before unmuting.

## 4. Layer changes

### 4.1 C++ engine

1. Replace `asio_type()` / `enumerate_asio_devices()` in
   `src-cpp/src/engine/AudioEngineDevice.cpp` with exact-type lookup and a
   catalog builder over `getAvailableDeviceTypes()`. Categorize only the five
   type names in section 3.1; ignore unknown types and never expose KS.
2. Add `src-cpp/include/WindowsEndpointIdentity.h` and
   `src-cpp/src/engine/WindowsEndpointIdentity.cpp`. The COM helper owns
   `IMMDeviceEnumerator` scans, endpoint ID/container-ID properties, and the
   DirectSound endpoint-GUID mapping from section 3.1. It builds the identity
   catalog before names reach JUCE and never runs on either audio callback.
3. Add `src-cpp/src/engine/AudioEngineSplitDuplex.cpp` (and header). Own one
   full-duplex JUCE device for a same-container WASAPI/DirectSound descriptor —
   one `createDevice(render, capture)`, one open with both masks, the engine
   callback attached directly. (Superseded 2026-07-30:
   `src-cpp/include/SplitDuplexAudioFIFO.h`, the two-device capture/render
   callback design, and the V33 bridge telemetry were removed after WIN-10.)
4. Generalize `DeviceOpenParams` in
   `src-cpp/src/engine/AudioEngineImpl.h:93-100` into typed identity, requested
   format, capability revision, and graph request structs. Rename
   `active_driver_name` to `active_device_identity`; add split-endpoint
   duplex-session ownership without creating a second logical session.
5. Keep SEH protection around driver creation/open/close, but make diagnostics
   backend-neutral. ASIO-specific recovery text is selected only for an ASIO
   descriptor.
6. Remove `ProbeResult::max_inputs/max_outputs = jmin(2, ...)` at
   `AudioEngineDevice.cpp:128-146`. Return complete channel arrays. Add a
   separate `kDeviceChannelsPerDirection == 64` safety limit in
   `src-cpp/include/SafetyLimits.h`; do not misuse the existing per-node limit as
   a device limit.
7. Add `src-cpp/src/engine/AudioEngineSession.cpp` for the transaction in
   section 3.3 and register it in `src-cpp/CMakeLists.txt:59-74`. Device COM work
   and graph-wide in-place `prepareToPlay` remain on the JUCE message thread;
   non-format graph candidate construction remains on the control thread.
8. Extend `src-cpp/include/GraphTypes.h` with `DeviceBinding`, compiled input
   slots, compiled output slots, graph affinity, and `device_layout_generation`.
9. In `AudioEngineGraph.cpp`, parse canonical `device_binding`; accept legacy
   `portType` + `selectedChannels` only as a migration fallback. Validate every
   binding against the transaction's probed and actual layout. Build one local
   route per binding channel instead of assuming local channel equals callback
   channel.
10. In `AudioEngineGraph.cpp`, `AudioEnginePlugin.cpp`, and
    `AudioEngineEditor.cpp`, track each instance's prepared format and implement
    graph-wide in-place reprepare plus per-slot manual Reload Plugin. Format
    changes never serialize state, destroy an instance, or close an editor;
    Reload Plugin does all three only on explicit user request and restores state
    at the current rate.
11. In `AudioEngineCallback.h/.cpp`, consume only the immutable compiled slot
    maps. `session_ready == false` always clears outputs; it must not enter the
    current no-graph input-to-output bypass at `AudioEngineCallback.cpp:244-263`.
12. Add fixed-size, zero-allocation per-absolute-channel peak/RMS collection.
   Publish it through a second SPSC FIFO with a small capacity (128), not by
   expanding every one of the 4,096 CPU telemetry records. Input meters are
   pre-input-gain; output meters are post-output-gain.
13. Extend `device_state_json` in `src-cpp/src/JsonUtils.cpp` to structured
    session identity, generation, actual masks, format, state, error code, and
    retry delay. Split sessions also include container/endpoint IDs. (Legacy:
    FIFO fill and bridge xrun counters were emitted by the removed two-device
    design; the fields remain reserved in the schema for one compatibility
    cycle but are never set.) Human copy is produced by Rust/frontend from
    stable codes.
14. Add a device-type/list change listener and callback watchdog. Reject any
    unexpected default-device substitution before `session_ready` can become
    true.

### 4.2 Rust IPC, validation, and settings

1. Add `src-tauri/src/audio_config.rs` containing the serde models in section 5,
   normalization, container/endpoint identity validation, capability-cache
   validation, affinity comparison, and the rule codes from section 6. Register
   it in `src-tauri/src/lib.rs`.
2. Add `device_catalog: RwLock<DeviceCatalogCache>` and current session request
   state to `src-tauri/src/state.rs:41-51`. `event_pump.rs` parses catalog and
   capability events into this cache before forwarding them to the frontend.
3. Change `commands.rs:267-285` to typed `probe_device` and
   `apply_audio_session` commands. Remove frontend use of the stringly
   `open_device(device_name)` contract. `close_device` remains typed/no-arg.
4. Replace `state::apply_authorized_graph` at `state.rs:193-205` with
   `apply_authorized_session`: size-check, license-check, parse the graph once in
   Rust, run all I/O rules against a matching capability revision, then enqueue
   `APPLY_AUDIO_SESSION` with `max_plugin_nodes`. Keep native revalidation.
5. Make `load_preset` at `commands.rs:578-612` use the same session chokepoint.
   It must not apply a preset against whatever dense layout happens to be live.
6. Update `settings.rs`, `commands.rs` settings DTOs, and
   `json_schema/settings.schema.json` for settings schema v2. Continue excluding
   backend-owned `active_preset` from `SettingsUpdate`.
7. Update `presets.rs:114-169`, `graph_policy.rs`, and
   `json_schema/preset.schema.json` for graph schema v2, canonical bindings, and
   device affinity. Rust merge copies all canonical I/O fields; it no longer
   relies on C++ dropping them.
8. Emit stable error codes such as `device_in_use`, `insert_inert`,
   `binding_out_of_range`, and `device_disconnected`; do not make the frontend
   parse JUCE error prose.
9. Add optional `src-tauri/src/voicemeeter_remote.rs` plus shared observation
   state in `state.rs`. Resolve the verified registry install key and function
   exports, poll dirty state on a background 10-20 ms timer, reconnect after
   negative returns, and forward changed snapshots from `event_pump.rs`. Missing
   registry/DLL/export produces `Unavailable`; login/poll failure produces
   `Disconnected`, V17, and background reconnect—not command/startup failure.
10. Add typed `reload_plugin(node_id)` in `commands.rs`; route it through a
    dedicated authorized native command and return stable per-slot recovery
    state. It is never called by format-change code.

### 4.3 Frontend

1. Add the section 5 models to `src/types.ts`; replace `selectedDevice: string`
   state and `SettingsPatch.selected_device` in `src/App.tsx` with
   `AudioDeviceConfig | null`.
2. Add `src/audio/deviceCatalog.ts` for backend labels, VM profile labels,
   endpoint/container identity display, capability/affinity helpers, and
   user-message mapping. Delete the fixed channel counts and names from
   `src/constants.ts` after all callers move.
3. Add `src/hooks/useAudioSession.ts` to own catalog/probe/session generations,
   preflight, reconnect presentation, and debounced `apply_audio_session`. This
   removes device sequencing from the monolithic effects at
   `App.tsx:1329-1352,2154-2170`.
4. Refactor `SettingsDialog.tsx:546-622` into a backend selector, logical-device
   picker, lazy capability summary, and backend-specific rate/buffer controls.
   Disable capture-only/render-only rows with the V3 message. Show the ASIO
   single-client and DirectSound legacy notes contextually.
5. Refactor the first-run audio step in `SetupWizard.tsx:468-574` to the same
   picker. No VoiceMeeter installation is required; an empty catalog can be
   skipped without selecting a fake first entry.
6. Add `add input` and `add output` to the pane context menu at
   `App.tsx:2250-2269`. Generate collision-resistant IDs (`input-<uuid>` /
   `output-<uuid>`), make I/O nodes deletable, and block removal only when it
   would remove the last node of that direction.
7. Replace every first-node `find(...)` in `App.tsx` and `graphUtils.ts` with
   all-node traversal. Reachability begins at all input nodes and ends at all
   output nodes. Clear-canvas keeps all I/O nodes and spaces them vertically.
8. Move `PortConfigDialog` from `App.tsx:2677-2930` to
   `src/components/PortConfigDialog.tsx`. Render capabilities dynamically,
   support one mono channel or one adjacent stereo pair, show driver/VM labels,
   and show output ownership. Disable invalid Save rather than emitting an
   incomplete selection.
9. Change `graphUtils.ts` serialization/signature/fingerprint/load to canonical
   `device_binding`. Preserve all I/O nodes, never globally rebase an absolute
   channel, and migrate legacy fields on load.
10. Update `PatchNode.tsx` to show device display name, binding label, validity,
    and per-channel mini meters. Replace ASIO-specific status-string tests.
11. Add `src/stores/ioMeterStore.ts`, keyed by
    `<generation>:<direction>:<absolute-channel>`. Keep `meterStore.ts` for VST
    parameters. `IOPanel.tsx` becomes an aggregate maximum over all active
    inputs/outputs and labels itself `all active channels`.
12. Generalize ASIO wording in `Header.tsx`, `Sidebar.tsx`, `StatusBar.tsx`,
    `SettingsDialog.tsx`, and `SetupWizard.tsx`. Update tutorial selectors and
    `findInsertPlugin` in `src/tutorial/*` to target the first available
    input→plugin→output route by node kind, not fixed IDs.
13. Add optional VoiceMeeter status to the Insert safety panel: engine/A1
    name/rates, exact PATCH INSERT return coverage, and graceful `status
    unavailable` fallback. Non-Insert devices never show the panel.
14. Add `reload plugin` to each plugin node context menu with confirmation that
    the slot briefly mutes and its editor closes. Show failed/bypassed state if
    same-rate restoration fails.

## 5. Data model and migration

### 5.1 Device catalog and capabilities (runtime only)

```ts
type DeviceBackend =
  | "asio"
  | "wasapi_shared"
  | "wasapi_exclusive"
  | "wasapi_low_latency"
  | "direct_sound";

interface DeviceDescriptor {
  catalog_id: string;                 // hash of backend-native identity
  backend: DeviceBackend;
  juce_type_name: string;
  display_name: string;
  input_endpoint_id: string | null;   // IMMDevice ID; identity, not display
  output_endpoint_id: string | null;
  container_id: string | null;        // PKEY_Device_ContainerId GUID
  input_endpoint_name: string | null; // presentation/current JUCE create token
  output_endpoint_name: string | null;
  input_direct_sound_guid: string | null;
  output_direct_sound_guid: string | null;
  duplex: boolean;
  unavailable_reason: "capture_only" | "render_only" | null;
}

interface DeviceCapabilities {
  catalog_id: string;
  capability_revision: number;
  input_channel_names: string[];
  output_channel_names: string[];
  sample_rates_hz: number[];
  buffer_sizes_samples: number[];
  default_sample_rate_hz: number | null;
  default_buffer_size_samples: number | null;
  has_control_panel: boolean;
  vm_profile: "banana_insert" | "potato_insert" | null;
  vm_observability: "unavailable" | "disconnected" | "connected";
  layout_fingerprint: string;
}

interface VoiceMeeterObservation {
  status: "unavailable" | "disconnected" | "connected";
  voicemeeter_type: 1 | 2 | 3 | null;
  option_sample_rate_hz: number;       // Option.sr; 0 = stopped/restarting
  a1_device_name: string | null;       // Bus[0].device.name
  a1_sample_rate_hz: number | null;    // Bus[0].device.sr
  patch_insert: boolean[];             // Patch.Insert[k], exact VM map width
  observation_generation: number;
}
```

For split backends, catalog IDs hash backend + exact type + input/output endpoint
IDs + container ID. The helper correlates DirectSound GUIDs through
`PKEY_AudioEndpoint_GUID`; names never participate in pairing or identity. ASIO
has no split Core Audio endpoint identity here, so its driver name remains its
backend-native identity. `layout_fingerprint` additionally covers directional
counts and normalized channel names. The fingerprint is affinity metadata, not a
replacement for endpoint/container IDs.

`VoiceMeeterObservation` is runtime-only and never written to settings or
presets. The worker replaces the full immutable snapshot only after a dirty
fetch; the event pump/frontend discard older `observation_generation` values.

### 5.2 Persisted settings v2

```json
{
  "$schema": "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
  "schema_version": 2,
  "audio_device": {
    "backend": "asio",
    "juce_type_name": "ASIO",
    "display_name": "Voicemeeter Potato Insert Virtual ASIO",
    "input_endpoint_id": null,
    "output_endpoint_id": null,
    "container_id": null,
    "input_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
    "output_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
    "sample_rate_hz": null,
    "buffer_size_samples": null,
    "auto_reconnect": true,
    "last_layout_fingerprint": "sha256:..."
  },
  "preferences": {
    "ui_scale": 100,
    "start_with_windows": false,
    "minimize_to_system_tray": true,
    "hardware_acceleration": true
  },
  "plugin_directories": [],
  "setup": { "completed": true, "skipped": false },
  "tutorial": {
    "completed": false,
    "skipped": false,
    "current_step": 0
  },
  "active_preset": "Default"
}
```

`audio_device` may be `null`. `display_name` and endpoint names are convenience
copies only. Endpoint IDs plus container ID select WASAPI/DirectSound; ASIO uses
its exact driver name. Rate/buffer `null` means the policy in section 3.5.

Migration rules in `src-tauri/src/settings.rs`:

1. Missing `schema_version` is v1. Preserve the existing legacy-flat detection
   and setup/tutorial migrations at `settings.rs:329-387`.
2. Non-empty `selected_device` becomes an `asio` config with JUCE type `ASIO`,
   identical input/output endpoint names, null rate/buffer, and reconnect on.
   Empty `selected_device` becomes `audio_device: null`.
3. Migration does not assert the driver still exists. The first catalog scan
   either resolves it or presents V28; it never auto-selects another driver.
4. Before the first successful v2 write, best-effort copy the original to
   `settings.v1.backup.json`. New saves serialize v2 only; they do not continue
   writing deprecated `selected_device`.
5. Invalid v1/v2 JSON is preserved as
   `settings.corrupt-<UTC timestamp>.json`; load defaults with audio stopped and
   surface V32. An unknown future version is not rewritten.

### 5.3 Persisted graph v2

```json
{
  "$schema": "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/preset.schema.json",
  "schema_version": 2,
  "device_affinity": {
    "backend": "asio",
    "juce_type_name": "ASIO",
    "input_endpoint_id": null,
    "output_endpoint_id": null,
    "container_id": null,
    "input_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
    "output_endpoint_name": "Voicemeeter Potato Insert Virtual ASIO",
    "layout_fingerprint": "sha256:..."
  },
  "nodes": [
    {
      "id": "input-a",
      "type": "input",
      "num_inputs": 0,
      "num_outputs": 2,
      "device_binding": { "mode": "stereo", "channels": [2, 3] }
    },
    {
      "id": "output-a",
      "type": "output",
      "num_inputs": 2,
      "num_outputs": 0,
      "device_binding": { "mode": "stereo", "channels": [2, 3] }
    }
  ],
  "connections": []
}
```

Requirements:

1. Only input/output nodes may contain `device_binding`; each must contain it.
2. `channels` are unique, ordered, absolute, zero-based device indices.
3. `mono` has exactly one channel. `stereo` has exactly two adjacent channels
   `[2n, 2n+1]`. Reversed or cross-pair bindings are invalid.
4. `num_outputs` for input and `num_inputs` for output equal binding length.
5. `device_affinity` warns about semantic reuse; it does not override the global
   selected device.
6. An unversioned preset maps `portType` and `selectedChannels` to
   `device_binding` without rebasing. Missing legacy channels default to `[0,1]`,
   matching current behavior. The migrated in-memory graph is saved as v2 on
   the next explicit save; loading does not rewrite the user's file.

## 6. Validation and invalid-config prevention

Frontend preflight improves UX; Rust is the IPC trust boundary; C++ validates
again against the actual open device. A warning is non-blocking but persists in
the session diagnostics until its condition clears. Messages below are exact UI
copy.

| ID | Rule / decision | Severity | Enforcement | Exact user-facing message |
| --- | --- | --- | --- | --- |
| V1 | Start/apply with no configured device. Canvas editing and preset save remain allowed while stopped. | Block start | Frontend preflight; Rust | `Select a full-duplex audio device before starting audio.` |
| V2 | Unknown backend/type, including Kernel Streaming. | Block | Rust; C++ open | `This audio device type is not supported. Choose ASIO, Windows Audio, or DirectSound.` |
| V3 | Descriptor is capture-only or render-only. It remains visible but disabled. | Block | Frontend picker; Rust; C++ open | `PatchTray requires both input and output. This endpoint is capture-only or render-only.` |
| V4 | WASAPI/DirectSound input/output endpoint IDs have different `PKEY_Device_ContainerId` values, or the COM helper cannot correlate the current IDs (DirectSound additionally via `PKEY_AudioEndpoint_GUID`). Names are never accepted as evidence. | Block | Native COM catalog/open; Rust validates helper-issued descriptor/revision; frontend cannot construct arbitrary pairs | `Input and output must use endpoints from the same physical device; cross-device routing is not supported.` |
| V5 | Device reports zero channels in either direction, or more than the native 64-channel ceiling. | Block | Rust capability validation; C++ open | `The selected device does not expose a supported 1–64 channel full-duplex layout.` |
| V6 | I/O binding shape is empty, has too many channels, or stereo is not `[2n, 2n+1]`. | Block | Frontend dialog; Rust; C++ graph compile | `Choose one channel for mono or one adjacent L/R pair for stereo.` |
| V7 | Binding contains a negative, duplicate, non-integer, or directionally out-of-range absolute channel. | Block | Frontend; Rust; C++ graph compile | `“{node}” references {direction} channel {channel}, but this device exposes channels 1–{count}.` |
| V8 | A graph binding is absent from the transaction-derived actual active bitmask. Do not silently substitute a dense callback slot. | Block | Rust consistency check; C++ graph compile | `“{node}” is bound to a channel that the device did not activate. Reopen the device or choose another channel.` |
| V9 | Any physical output channel is bound by more than one output node. Explicit hardware-output summing is out of scope; sum routes before one output node. | Block | Frontend preflight; Rust; C++ graph compile | `Output channel {channel} is already owned by “{owner}”. Sum signals before a single output node.` |
| V10 | Multiple input nodes bind the same input channel(s). This is harmless fan-out. | Allow | Rust and C++ explicitly permit; regression test | `(none; duplicate input bindings are allowed)` |
| V11 | After device switch/count reduction, any binding is outside the new layout. Keep nodes and bindings visible; do not clamp or remap. | Block audio, preserve graph | Frontend switch preflight; Rust; C++ compile | `The new device has fewer channels. Rebind the highlighted I/O nodes before audio can start.` |
| V12 | All indices fit after a device/layout switch, but affinity or layout fingerprint differs. Require one confirmation per switch/load. | Warn + confirm | Frontend; Rust returns warning | `Channel numbers fit, but this preset was saved for a different device layout. Verify every I/O binding before continuing.` |
| V13 | An input node or downstream component has no path to any output node. | Warn | Frontend reachability; Rust graph validation | `“{node}” does not reach an output; its audio will be ignored.` |
| V14 | An output node has no incoming route, or no route originating at an input. Generator plugins may make this intentional. | Warn | Frontend reachability; Rust graph validation | `“{node}” has no input signal and will send silence to {channels}.` |
| V15 | Delete the last input node or last output node. | Block edit | Frontend; Rust/C++ require at least one of each in a runnable graph | `A runnable graph needs at least one input node and one output node.` |
| V16 | ASIO open reports allocated/in-use/init failure. No automatic fallback. | Block operational | C++ open; stable Rust error mapping | `Could not open “{device}”. It may be in use by VoiceMeeter or another app. Release it there, close the other client, then retry.` |
| V17 | With Remote observability available, `Option.sr == 0` or `VBVMR_Login`/poll failure means the VM engine is stopped/restarting; logout and reconnect before Insert reopen. If the module is unavailable, callback liveness remains the generic fallback. | Block operational + reconnect | Rust Remote worker; C++ fallback watchdog | Remote: `VoiceMeeter engine stopped. Start VoiceMeeter and confirm A1 is running, then retry.` Fallback: `VoiceMeeter status is unavailable and Insert is not delivering audio. Start VoiceMeeter, confirm A1 is running, then retry.` |
| V18 | Remote available: (a) any `Patch.Insert[k] == 1` channel/pair has no routed PatchTray output return, or (b) a routed chain targets a channel/pair whose insert is off. Evaluate each channel; do not hide a half-enabled stereo pair. Remote unavailable: keep conditional generic warning. | Warn | Rust observation + graph validation; frontend matrix | (a) `VoiceMeeter PATCH INSERT is ON for {channels}, but PatchTray has no routed return. That strip is silent.` (b) `PatchTray routes “{chain}” to {channels}, but VoiceMeeter PATCH INSERT is OFF. This chain is processing nothing.` Fallback: `PatchTray cannot read VoiceMeeter PATCH INSERT switches. Any enabled strip without a returned output pair will be silent.` |
| V19 | With Remote available, preflight `Option.sr > 0` and require `Bus[0].device.sr` to equal the PatchTray Insert-device rate. Without it, retain probe/open actual-rate agreement. Any live rate change triggers V26. | Block/reprepare | Rust preflight; C++ probe/open/start fallback | Remote: `VoiceMeeter A1 is running at {vm_rate} Hz, but PatchTray Insert is at {device_rate} Hz. Match the rates before opening Insert.` Fallback: `VoiceMeeter and PatchTray did not agree on sample rate. Set the VoiceMeeter A1 engine rate, then reopen the Insert driver.` |
| V20 | Requested generic-device rate/buffer is absent from capabilities, a split pair has no common nominal rate, or its two actual callback rates differ after open. Shared WASAPI has no user override, but equal callback rates are still required. | Block | Frontend controls; Rust; C++ open | `The device did not accept {rate} Hz / {buffer} samples. Choose an advertised format or use Device Default.` |
| V21 | Remote available: `VBVMR_GetVoicemeeterType` selects Banana (`2`) or Potato (`3`), then the Insert count must be 22/22 or 34/34 respectively. Type `1`, disagreement, or unexpected count disables mapped labels. Remote unavailable: exact driver-name/count fallback remains. | Warn on disagreement; otherwise resolved | Rust Remote observation; C++ capability count; frontend labels | `VoiceMeeter reported {edition}, but Insert exposed {inputs} inputs / {outputs} outputs. Strip labels are disabled; verify channels by number.` |
| V22 | Active device disappears, errors, stops, or is replaced by a default endpoint. Outputs are muted and only the exact identity is retried. | Block operational + reconnect | C++ callback/listener/watchdog; Rust/frontend | `Audio device disconnected. PatchTray muted output and will retry “{device}” in {seconds}s.` |
| V23 | A mono source connects to a stereo target, or stereo source to mono target. Route only the common first channel; never duplicate/fold. | Warn | Frontend edge preflight; Rust graph validation | `This mono/stereo connection routes only channel 1; the unmatched channel remains silent.` |
| V24 | Exact duplicate graph connection tuples would double-add the same signal. | Block | Frontend; Rust; C++ graph compile | `This channel connection already exists and would duplicate the signal.` |
| V25 | Graph has a cycle, unknown endpoint, output-as-source, input-as-target, or local channel outside node width. Preserve current native rules. | Block | Frontend where possible; Rust; C++ graph compile | `The routing graph is invalid: {reason}.` |
| V26 | Device format or block size changes while running. Mute; preserve instances/editors; call graph-wide `prepareToPlay(newRate, newBlockSize)` on the message thread; resume only after every slot completes or is marked failed. Never serialize/restore state for this transition. | Temporary mute | C++ session transaction/message thread | `Audio format changed. PatchTray muted audio while plugins reconfigure at {rate} Hz / {buffer} samples.` |
| V27 | Capability revision changed between preflight and apply. | Retry, then block after one refresh | Rust; C++ open | `The device layout changed while configuring it. Review the refreshed channel list and try again.` |
| V28 | Persisted endpoint IDs (or ASIO driver identity) no longer resolve after unplug, reinstall, or driver update. A friendly-name-only change is not identity loss. Do not select a similar/default device. | Block start | Native/Rust catalog match; frontend | `Saved device “{device}” is not available. Reconnect it or choose a replacement; bindings were not changed.` |
| V29 | Device switch away from a running Insert session. The VM return will stop, and enabled inserts may become silent. | Warn + confirm | Frontend before transaction | `Switching devices stops the VoiceMeeter return. Disable affected PATCH INSERT switches first or those strips may be silent.` |
| V30 | Explicit output gain can clip any active channel; clipping is observed at runtime, not a config rejection. | Allow + latch warning | C++ meters; frontend meter store | `Output clipping detected on {channels}. Reduce output gain or upstream level.` |
| V31 | Empty/invalid channel selection is submitted by stale UI or hand-edited preset. | Block | Rust; C++ compile | `Every I/O node must have a valid device channel binding.` |
| V32 | Settings JSON is corrupt or a future unsupported schema. Start with no device and preserve the file. | Block auto-start, allow app | Rust load; frontend startup banner | `Audio settings could not be loaded. PatchTray preserved the file and started with audio stopped.` |
| V33 | **Retired 2026-07-30.** Same-container split endpoints nominally agree on rate but FIFO underflow/overflow grows, indicating uncorrected clock drift. This condition belonged to the removed two-device FIFO bridge; the one-device duplex model has no PatchTray bridge. The code remains reserved and is never emitted. | Warn operational; recommend ASIO | C++ FIFO counters; Rust/frontend telemetry | `Input/output clock drift detected on “{device}”. Audio may crackle; use the device’s ASIO driver for stable full-duplex operation.` |
| V34 | Contextual audio warning. A plugin reprepare failure bypasses only that slot and offers manual reload. A Running WASAPI Exclusive cadence warning is advisory, leaves the graph active, and is limited to once per actual format residency. | Plugin case: block affected slot. Cadence case: warn only. | C++ plugin/session paths and frontend event state | Plugin: `“{plugin}” could not reconfigure at {rate} Hz…` Cadence: `Audio instability detected at {rate} Hz / {buffer} samples…` |

## 7. Edge-case catalog and ordering

1. **Device switch during playback.** Prevalidate the candidate before muting the
   old session. Once teardown starts, show `Switching`, reject/debounce subsequent
   session requests by generation, and keep outputs silent until one terminal
   event. A newer request cancels queued—not executing—work; it never destroys
   objects still owned by the current transaction.
2. **Graph edit during reopen.** Coalesce to the newest complete graph JSON. The
   in-flight transaction may finish, but its generation cannot set
   `session_ready` if a newer candidate is pending; immediately apply the newest
   graph against the actual reopened layout.
3. **Graph compile versus reopen.** Never compile device slots before actual
   masks are known and never register the callback before the compiled layout
   generation matches the device generation.
4. **RT constraints.** No JSON, vectors that resize, strings, logging, locks,
   plugin construction, endpoint scans, or event allocations on the callback.
   Meter records and route maps are fixed-capacity/preallocated. Driver error
   callbacks only flip atomics and enqueue bounded data. (The split
   capture→render FIFO was removed with the two-device design on 2026-07-30.)
5. **Callback-size variation.** Preserve the current silent fallback when a
   callback exceeds `GraphSnapshot::max_block_size`
   (`AudioEngineCallback.cpp:412-419`), request a non-RT rebuild, and do not
   resume until capacity is sufficient.
6. **VoiceMeeter starts after PatchTray.** A recognized inert Insert config stays
   selected and enters reconnect backoff. When Remote observability is available,
   do not attempt Insert open until login succeeds and `Option.sr > 0`; otherwise
   use callback liveness. Starting VM recovers without changing bindings.
7. **VoiceMeeter restarts.** Negative Remote codes cause Logout plus background
   Login retries; `Option.sr == 0` keeps the session muted. The generic fallback
   treats dead callbacks as disconnect, not silence. Reopen the same driver; if
   VM moved from 48 kHz to 44.1 kHz, preserve plugin/editor objects and re-run
   `prepareToPlay` in place before unmute.
8. **44.1/48 kHz project assumptions.** Presets do not own a project sample
   rate. They load at the session's actual rate. Existing plugins reconfigure in
   place and latency is recomputed; no state chunk is saved/restored merely
   because rate changed.
9. **Two VoiceMeeter buffers.** UI reports the PatchTray ASIO callback buffer and
   separately explains VM's Virtual ASIO I/O Buffer. Do not add them as though
   both values were observable when only one is known; show `VM buffer + N`
   unless the user enters a diagnostic VM buffer value that is explicitly
   non-authoritative.
10. **Insert return coverage.** When Remote observability is connected, compare
    every `Patch.Insert[k]` against routed graph returns and show both precise V18
    directions, including half-enabled stereo pairs. When unavailable, keep the
    conditional generic warning and do not claim a switch is definitely enabled.
11. **Driver rename/update.** Split endpoint IDs fail closed; friendly-name-only
    changes do not. A missing/reinstalled endpoint with a unique matching layout
    fingerprint may be offered as a replacement suggestion, never applied
    automatically. Confirmation updates settings, not preset affinity.
12. **Fewer channels than persisted bindings.** Keep the preset/canvas intact,
    mark invalid nodes, and keep audio stopped. Never modulo, clamp, remove, or
    shift bindings.
13. **More channels after update.** Existing absolute bindings remain valid; a
    changed fingerprint still triggers V12 because channel meaning may have
    changed.
14. **Output overlap introduced by preset load.** Reject before device reopen;
    current session keeps running. Highlight all owners of the overlapping
    channel.
15. **Input fan-out.** Two input nodes can read the same callback slot without a
    copy race because each writes its own preallocated node buffer.
16. **Output fan-in.** Multiple graph edges may add into one output node's local
    channel. The physical output receives that local channel once, avoiding the
    ambiguous current multi-node sum.
17. **No graph.** Closing/deleting a preset never enables raw pass-through on an
    Insert device. A configured session with no runnable graph is muted. The
    current pure bypass branch remains only for the legacy standalone-plugin
    path until that path is separately removed.
18. **Plugin failure during a switch.** Candidate graph construction remains
    transactional. A format-only reprepare failure is different: preserve the
    plugin object/editor, mark that slot failed/bypassed under V34, and allow
    unaffected routes to resume. Never auto-reinstantiate it.
19. **Settings save failure after a successful device switch.** Runtime config
    remains active but UI shows `not saved`; the next launch uses the old config.
    Do not roll a live device back merely because disk persistence failed.
20. **Corrupt preset.** Rust and C++ reject it without changing current graph or
    device. Preset files are never rewritten on failed load.
21. **Meter generation race.** Drop I/O meter frames whose session generation is
    not current. Clear subscriptions on node delete/device stop so stale peaks do
    not appear on newly reused channel numbers.
22. **Global gains with N nodes.** Existing input/output gains remain session-wide
    and apply uniformly to every active channel. Per-node gain is not added in
    this phase.
23. **ASIO control-panel changes.** A driver reset, rate change, or buffer change
    is treated as V26 and runs a transaction; it cannot restart the callback
    behind the graph's back.
24. **DirectSound limitations.** It is a compatibility backend with two channels
    per selected endpoint and substantial buffering. Do not advertise it as a
    performance equivalent to ASIO.
25. **Same-container clock drift.** A container ID establishes physical-device
    membership, not a Microsoft clock guarantee. The one-device duplex model
    delegates input/output synchronization to JUCE's combined device; PatchTray
    ships no frame correction. (Superseded 2026-07-30: FIFO fill tracking and
    the V33 drift warning were removed with the two-device bridge.)
26. **Manual plugin reload.** Reload is per-slot and user initiated. Serialize
    only at the current session rate, close only that editor, replace only that
    instance, and keep the rest of the graph/session alive. A failed restore
    leaves the slot failed/bypassed with its original error visible.

## 8. UX flows

### 8.1 First run without VoiceMeeter

1. Setup scans all supported types and groups results by `ASIO`, `Windows Audio`,
   and `DirectSound`; it does not search for or preselect VoiceMeeter.
2. Full-duplex split descriptors are formed only from equal container IDs.
   Capture-only/render-only rows are visible, disabled, and show V3; endpoints
   from different containers cannot be combined and show V4.
3. Selecting a row lazily probes it. Channel count, current/default format, and
   backend note appear before `[ use device ]` is enabled.
4. If no full-duplex descriptor exists, the user may `[ skip for now ]`. The
   default graph remains editable, audio stays stopped, and V1 appears only when
   Start is requested.
5. For a hardware ASIO interface or same-container endpoint pair, create one
   input and one output node bound to `0+1` if available. For any narrower
   layout, create valid mono defaults. Split backends disclose `no adaptive SRC`.

### 8.2 Switch from Insert to a bare Focusrite ASIO device

1. Open audio settings and select `ASIO → Focusrite USB ASIO`; probe without
   altering the running Insert session.
2. Show V29 because the current return is an Insert driver. User confirms after
   disabling relevant VoiceMeeter PATCH INSERT switches.
3. Compare graph affinity/layout. If bindings fit, show V12 and require binding
   review; if not, show V11 and keep the candidate stopped until fixed.
4. Apply the session transaction. If VoiceMeeter owns Focusrite as A1, ASIO open
   fails with V16 and PatchTray best-effort restores the Insert session.
5. The recovery panel says: change VoiceMeeter A1 to a non-ASIO/WDM device or
   shut down VoiceMeeter, then retry. PatchTray never attempts to steal the
   driver and never opens both drivers.
6. On success, persist the Focusrite config. VM-specific labels/warnings vanish;
   channel labels come from Focusrite.

### 8.3 Add a second VoiceMeeter strip chain

1. With Banana/Potato Insert open, right-click the canvas → `add input`; bind the
   first chain to zero-based `[2,3]` (display `HW2 — ch 3+4`). Add an output node
   with the same binding. When Remote observability is connected, edition labels
   come from `VBVMR_GetVoicemeeterType`, not the driver-name heuristic.
2. Add another input and output; bind `[4,5]` (display `HW3 — ch 5+6`). Duplicate
   input bindings would be allowed, but choosing an already-owned output pair
   is disabled and V9 explains why.
3. Build independent input→plugin(s)→output routes. Unconnected nodes show V13
   or V14 without blocking setup.
4. Saving the second valid binding changes the union from one pair to
   `{2,3,4,5}`. The session transaction reopens Insert once, compiles absolute
   mappings, and resumes both chains. It does not reopen once per node.
5. Per-node meters verify strip 2 and strip 3 independently. The aggregate I/O
   panel shows the maximum across all four active channels. The safety panel
   compares both chains with `Patch.Insert[k]`: an enabled unreturned channel is
   V18(a), while a routed chain whose insert is off is V18(b). If the optional
   DLL is unavailable, show only the generic conditional warning.

## 9. Phased implementation plan

### Phase 0 — Pin contracts and migrations

| File | Task | Acceptance check |
| --- | --- | --- |
| `src-tauri/src/audio_config.rs` (new) | Define serde DTOs, backend/type mapping, endpoint/container identity fields, validation codes, and settings/graph v1→v2 migration helpers. | Unit fixtures round-trip all five backends; a selected split config cannot apply without equal nonempty container identity, while directional catalog rows remain representable; legacy `selected_device` becomes ASIO; legacy `[2,3]` remains `[2,3]`. |
| `src/types.ts` | Mirror DTOs and defaults; remove string-only device assumptions from new code. | `npm run build` type-checks fixtures shared with Rust JSON shapes. |
| `json_schema/settings.schema.json` | Add `schema_version: 2` and nullable structured `audio_device`; document migration. | Draft 2020-12 validator accepts v2 example and rejects cross-type/malformed fields. |
| `json_schema/preset.schema.json` | Add graph v2, `device_affinity`, and `device_binding`; retain legacy fields as deprecated read compatibility. | Schema accepts canonical multi-I/O example and rejects stereo `[1,2]`. |
| `src-tauri/src/settings.rs` | Implement backup, corruption preservation, future-version fail-closed behavior, and existing setup/tutorial compatibility. | Rust tests cover missing file, valid v1, legacy flat, corrupt JSON, future version, and atomic v2 save. |

**Dependency:** no runtime behavior changes before these contracts and fixtures
land.

### Phase 1 — General device catalog and single-node opening

| File | Task | Acceptance check |
| --- | --- | --- |
| `src-cpp/include/WindowsEndpointIdentity.h`, `src-cpp/src/engine/WindowsEndpointIdentity.cpp`, `src-cpp/CMakeLists.txt` | Add the native `IMMDeviceEnumerator` helper, `PKEY_Device_ContainerId` gate, endpoint-ID identity, and `PKEY_AudioEndpoint_GUID` DirectSound correlation. | Fixture/property-store tests parse `VT_CLSID` and endpoint GUIDs; manual USB/HDA/Bluetooth endpoints pair only on equal container ID; VB-Cable/VAIO never pair with physical hardware; duplicate friendly names do not affect IDs. |
| `src-cpp/src/engine/AudioEngineDevice.cpp` | Enumerate supported exact JUCE types from helper-issued identities, lazy-probe full caps, remove stereo cap, and generalize errors/SEH guards. | Catalog contains ASIO plus installed same-container Windows Audio/DirectSound pairs; open revalidates endpoint IDs/revision; probe reports all 22/34 Insert channels without opening unrelated ASIO drivers. |
| `src-cpp/src/engine/AudioEngineSplitDuplex.cpp` (and header), `src-cpp/CMakeLists.txt` | One full-duplex JUCE device per same-container pair: one `createDevice(render, capture)`, one open with both masks, engine callback attached directly. (Superseded 2026-07-30: the two-device/FIFO design and `SplitDuplexAudioFIFO.h` were removed after WIN-10.) | Fake-device session tests prove one combined createDevice/open, format forwarding, and lifecycle; hardware confirms clean operation at 48 kHz / 480 samples. Lower driver-advertised exclusive buffers remain user-selectable and may produce an advisory warning. |
| `src-cpp/include/SafetyLimits.h` | Add the separate 64-channel-per-direction device ceiling used by capabilities, slot maps, and meters. | Boundary tests accept channel index 63 and reject a 65-channel directional layout with V5. |
| `src-cpp/src/engine/AudioEngineImpl.h` | Add endpoint/container identity, split-endpoint duplex-session ownership, capability/session structs, and catalog generation. | Native tests construct each backend request without name-based identity; ASIO and split backends each own exactly one callback. |
| `src-cpp/include/AudioEngine.h`, `src-cpp/src/AudioEngine.cpp` | Add probe/catalog/session event/command discriminants while preserving existing values. | Command dispatch test proves old discriminants do not move. |
| `src-cpp/src/JsonUtils.cpp` | Serialize structured catalog, capabilities, and session state. | JSON unit checks include escaped device names and finite numeric values. |
| `src-tauri/src/state.rs`, `src-tauri/src/event_pump.rs` | Cache catalog/capability revisions before forwarding events. | Rust test feeds events and rejects a request with a stale revision. |
| `src-tauri/src/commands.rs` | Expose typed enumerate/probe and temporary single-node apply path. | Tauri ignored hardware test enumerates and opens one device from each available backend, then closes it. |
| `src/components/SettingsDialog.tsx`, `src/components/SetupWizard.tsx` | Implement grouped picker and backend-specific format controls for the existing one-in/one-out graph. | Browser E2E covers no devices, asymmetric disabled row, different-container V4, duplicate friendly names with distinct IDs, ASIO selection, and DirectSound warning. |

**Exit criterion:** one input and one output node can run on generic ASIO or a
same-container WASAPI/DirectSound pair. Container mismatch is impossible through
IPC, and split drift is observable. Do not ship yet: dense multi-node routing is
not done.

### Phase 2 — Session transaction and absolute routing

| File | Task | Acceptance check |
| --- | --- | --- |
| `src-cpp/src/engine/AudioEngineSession.cpp` (new), `src-cpp/CMakeLists.txt` | Implement generation-aware quiesce/open/compile/register/rollback transaction. | A test double changes masks while callbacks run; no block observes an old graph with a new layout, and failed candidate leaves old session intact. |
| `src-cpp/include/GraphTypes.h` | Add absolute binding and compiled slot structures. | Static/native tests cover non-contiguous mask `[2,3,6,7]`. |
| `src-cpp/src/engine/AudioEngineGraph.cpp`, `src-cpp/src/engine/AudioEnginePlugin.cpp` | Parse/migrate bindings, validate rules, derive unions, compile per-node slots, track prepared format, and run graph-wide in-place `prepareToPlay` on format changes. Never serialize state or replace instances for this path. | Two input pairs produce distinct buffers; duplicate output ownership rejects; duplicate input passes; 44.1↔48 kHz retains exact plugin/editor object identities and performs no state capture. |
| `src-cpp/src/AudioEngineCallback.cpp`, `src-cpp/include/AudioEngineCallback.h` | Route through compiled slots, add `session_ready`, device errors, and silence during transition. | Reference-routing test sends unique tones on four dense callback slots and observes them only on their bound outputs. No allocation/lock instrumentation fires on callback. |
| `src-tauri/src/graph_policy.rs`, `src-tauri/src/state.rs` | Replace graph-only authorization with session authorization and all V-rules. | Every live/preset graph path invokes the same policy; a direct generic enqueue of session/graph is rejected. |
| `src-tauri/src/bridge.rs` | Update the `max_plugin_nodes` contract to cover `APPLY_AUDIO_SESSION`, still fail-closed at zero for candidate graphs. | Bridge/command test proves an unauthorized session containing a plugin cannot reach native construction. |
| `src-tauri/src/commands.rs`, `src-tauri/src/presets.rs` | Apply presets and canvas through complete sessions; merge canonical fields. | Loading invalid multi-I/O preset preserves the running session and returns the exact rule message. |
| `src-cpp/src/engine/AudioEnginePlugin.cpp`, `src-cpp/src/engine/AudioEngineEditor.cpp`, `src-tauri/src/commands.rs`, `src/App.tsx` | Add explicit per-slot Reload Plugin: same-rate state capture, editor close, destroy/reinstantiate at current format, restore, and failed/bypassed fallback. | Format changes never invoke reload; manual reload affects one slot only, leaves other audio running, and reports V34 on failure. |

**Dependency:** Phase 2 requires Phase 1 capability revisions and Phase 0 graph
schema.

### Phase 3 — Multiple I/O node UX and persistence

| File | Task | Acceptance check |
| --- | --- | --- |
| `src/utils/graphUtils.ts` | Remove first-I/O assumptions; serialize/load/fingerprint every canonical binding and affinity. | Unit tests round-trip 2× input + 2× output with `[2,3]` and `[4,5]`; graph signature changes when either binding changes. |
| `src/App.tsx` | Add/remove I/O lifecycle, all-node reachability, complete session submission, warning presentation, multi-node clear behavior, and the Pro upsell gate. | Free keeps one node per direction and is sent to License when adding another; Pro can add/delete nodes but blocks the last of either kind; one mask-changing edit causes one session apply. |
| `src-tauri/src/graph_policy.rs` | Enforce the I/O-node entitlement at the complete-session trust boundary. | Free accepts one input plus one output and rejects a second of either kind from canvas, preset, or crafted IPC; Pro accepts multiple nodes. |
| `src/components/PortConfigDialog.tsx` (new) | Dynamic mono/stereo picker, labels, output ownership, and disabled invalid Save. | E2E cannot select stereo `[1,2]` or duplicate output pair; can select duplicate input pair. |
| `src/components/PatchNode.tsx` | General labels/status and invalid-binding visuals. | Loaded out-of-range preset remains visible and highlighted while Start is disabled. |
| `src/constants.ts` | Remove fixed eight-channel arrays/counts after migration. | No production import references `channelNames`, `inputChannels`, or `outputChannels`. |
| `src-tauri/src/settings.rs`, `src-tauri/src/presets.rs` | Persist v2 only after successful explicit save/update. | Existing v1 user data opens unchanged and the backup exists after first v2 write. |

### Phase 4 — VoiceMeeter observability enhancement, metering, and reconnect

| File | Task | Acceptance check |
| --- | --- | --- |
| `src/audio/deviceCatalog.ts` | Implement Banana/Potato maps selected by Remote type when available, with exact driver-name/count fallback. | Table tests pin all 22 and 34 indices; Remote type 2/3 selects Banana/Potato; type/count disagreement emits V21 and disables mapped labels. |
| `src-tauri/src/voicemeeter_remote.rs` (new), `src-tauri/src/state.rs`, `src-tauri/src/event_pump.rs`, `src-tauri/Cargo.toml` | Dynamically load the user's 64-bit Remote DLL from the verified uninstall registry location; resolve exports; poll dirty state at 10-20 ms; read type, `Option.sr`, A1 name/rate, and `Patch.Insert[k]`; reconnect after negative returns. Never redistribute or hard-depend on the DLL. | Tests with a fake function table cover types 1/2/3, `Option.sr == 0`, dirty-only fetch, negative-code logout/login, and every insert index; missing key/DLL/export yields silent `Unavailable` and generic fallback. |
| `src-cpp/src/AudioEngineCallback.cpp`, `src-cpp/src/engine/AudioEngineTelemetry.cpp`, `src-cpp/include/TelemetryFIFO.h` or new `IOMeterFIFO.h` | Add fixed channel meters and separate bounded SPSC publication. | Four active channels report distinct peaks by absolute index; FIFO-full drops rather than blocks. |
| `src/stores/ioMeterStore.ts` (new), `src/components/PatchNode.tsx`, `src/components/IOPanel.tsx` | Per-node meters, generation filtering, aggregate all-channel master view, clip messages. | E2E injected meter frames update only matching generation/nodes without React rerender loops. |
| `src-cpp/src/engine/AudioEngineDevice.cpp`, `AudioEngineSession.cpp` | Add error/list listeners, callback watchdog, exact-identity backoff, and format-change in-place reprepare. | Unplug/replug recovers the same endpoint IDs; VM stop/start recovers Insert; no Windows default endpoint is heard; plugin/editor identities survive format change. |
| `src/components/SettingsDialog.tsx`, `src/components/Sidebar.tsx`, `src/components/PatchNode.tsx` | Show optional VM engine/A1 state, exact bidirectional insert warnings, actual format/latency, reconnect state, and backend-neutral telemetry wording. | Screenshots cover Remote connected/unavailable, both V18 directions, generic ASIO, Banana, Potato, disconnected, and no-device states. |

The Remote API module is deliberately Phase 4 and does not block Phases 1-3:
container-safe device opening, generic callback watchdogs, and conservative VM
label/warning fallbacks form a complete core path without VoiceMeeter installed.
Remote observability improves precision after that path is stable and cannot
regress bare-ASIO Workstream 1 into a DLL dependency.

### Phase 5 — Remove compatibility paths and update guidance

| File | Task | Acceptance check |
| --- | --- | --- |
| `src/App.tsx`, `src-tauri/src/commands.rs`, `src-tauri/src/state.rs`, `src-cpp/src/AudioEngine.cpp` | Remove frontend use of legacy `open_device`/graph-only sequencing after all sources use session apply. Keep preset v1 read migration. | Repository search finds no production caller that can open masks independently of a graph. |
| `src/tutorial/targets.ts`, `src/tutorial/steps.ts`, `src/tutorial/useTutorialBridge.ts` | Replace fixed `asio-input/output` IDs with node-kind queries. | Tutorial completes with generated I/O IDs and a second chain present. |
| `e2e/mocks/tauri-ipc.ts`, `e2e/tests/*` | Update catalog/settings/session mocks and assertions. | `npm run e2e` is green with no legacy selected-device fixture. |
| `docs/voicemeeter-audio-pipeline.html` and in-app help copy | Update end-user guidance only after behavior is verified. | Documentation names both Insert drivers, Remote observability/fallback, fixed maps, single-client A1 conflict, both precise insert-routing warnings, and same-container split-backend no-SRC behavior. |

## 10. Verification plan

### 10.1 Automatable checks

1. **C++ native tests** in `src-cpp/tests/NativeTests.cpp`:
   - endpoint/container-ID identity and DirectSound endpoint-GUID correlation;
   - duplex session ownership with a fake device: one combined
     createDevice/open, format forwarding, lifecycle, and failure paths;
   - all graph binding shape/range/overlap rules;
   - duplicate input fan-out and output-owner rejection;
   - non-contiguous absolute-to-dense maps;
   - session generation, rollback, callback quiescence, and in-place format
     reprepare with stable plugin/editor identities;
   - manual per-slot reload isolation and same-rate state restore;
   - fixed meter FIFO overflow and generation behavior;
   - exact VM profile maps;
   - fuzz/property cases for random valid masks up to 64 channels.
2. **Rust tests** in `audio_config.rs`, `settings.rs`, `graph_policy.rs`,
   `presets.rs`, and `voicemeeter_remote.rs`:
   - v1/v2/corrupt/future settings;
   - old and new preset migration;
   - every V-rule and exact message;
   - stale capability revision, endpoint/container identity mismatch, and no
     friendly-name pairing;
   - optional DLL missing/export missing, dirty-only polling, engine-stop
     detection, type mapping, all insert indices, and negative-code reconnect;
   - all graph sources traverse authorization.
3. **Frontend tests** for `graphUtils`, endpoint/container catalog presentation,
   Remote-driven/fallback VM labels, both V18 directions, output ownership,
   reachability, reload action, and meter generation. Add Vitest only if the
   project adopts a unit runner; otherwise cover pure functions through
   Playwright fixture pages and keep `npm run build` mandatory.
4. **Browser E2E** updates in `e2e/mocks/tauri-ipc.ts` and `e2e/tests` for picker,
   migration, N-node lifecycle, warnings, and invalid Start prevention.

Commands:

```powershell
cmake -S src-cpp -B src-cpp/build -DPATCHTRAY_BUILD_TESTS=ON
cmake --build src-cpp/build --config Debug
ctest --test-dir src-cpp/build -C Debug --output-on-failure
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
npm run build
npm run e2e
```

### 10.2 Manual matrix

| Backend/device | Format cases | Routing cases | Failure/recovery cases |
| --- | --- | --- | --- |
| Generic hardware ASIO (Focusrite or equivalent) | Current/default; explicit 44.1/48 kHz; preferred and one alternate buffer | Mono; stereo 1+2; two distinct pairs where hardware permits | Held by DAW; held by VoiceMeeter A1; control-panel rate/buffer reset with stable plugin/editor identities; manual Reload Plugin; unplug/replug |
| VoiceMeeter Banana Insert (22/22) | VM 44.1 and 48 kHz; VM buffer 128, 512, 2048; PatchTray preferred/alternate advertised ASIO buffer | HW1/HW2 pairs; Remote type 2; VAIO/AUX range labels; duplicate input allowed; duplicate output blocked | Remote present/absent; PatchTray before VM; VM stop/restart; A1 stopped; mismatched Bus[0]/device rate; both precise V18 warnings |
| VoiceMeeter Potato Insert (34/34) | Same as Banana | HW1–HW5, VAIO, AUX, VAIO3 boundaries; Remote type 3; channels 33+34 | Same as Banana; Remote type/count disagreement and name/count fallback |
| WASAPI shared | 44.1/48 kHz endpoint mix formats; read-only default buffer | Same-container USB/HDA/Bluetooth pair; mono/stereo | Different-container V4; duplicate names; capture-only/render-only row; endpoint removal/default change |
| WASAPI exclusive | Every common advertised rate; default/alternate buffer (including the 144-frame minimum) | Same-container stereo pair | Different-container V4; endpoint busy; no common rate; exclusive mode disabled; exclusive buffer-equality rejection; unplug |
| WASAPI low latency | Common rate; all advertised periods | Same-container stereo pair | Different-container V4; unsupported period; service restart; endpoint removal |
| DirectSound | 44.1/48 kHz; default and alternate buffers | Same-container stereo pair correlated through `PKEY_AudioEndpoint_GUID` | Different-container V4; duplicate names; missing directional peer; device busy/lost; legacy latency label |
| No supported device | N/A | Graph edit/save only | First-run skip; Start V1; settings corruption V32 |

Also test device names containing quotes/non-ASCII text, duplicate/localized
names with distinct endpoint IDs, renamed/reinstalled endpoints, virtual-driver
container isolation, a saved 34-channel binding opened against a 2-channel
device, rapid device changes, rapid graph edits during reopen, and
shutdown/update while a device or Remote reconnect is pending.

### 10.3 VoiceMeeter two-strip end-to-end acceptance test

Run once on Banana and once on Potato:

1. Set VoiceMeeter A1 and engine to 48 kHz. Record its Virtual ASIO I/O Buffer
   Size. Enable PATCH INSERT for HW2 and HW3 only.
2. Open the matching Insert driver. With Remote available, confirm type 2/3,
   `Option.sr`, A1 name/rate, profile/count, actual rate, and PatchTray ASIO
   buffer. Repeat once with the module unavailable and confirm generic fallback.
3. Create chain A: input `[2,3]` → gain/EQ VST → output `[2,3]`. Create chain B:
   input `[4,5]` → a different gain/EQ setting → output `[4,5]`.
4. Send distinguishable left/right tones or speech to HW2 and HW3. Confirm each
   input node meter, plugin behavior, and output node meter is isolated; muting
   chain A does not alter chain B.
5. Attempt a second output node on `[2,3]`; expect V9 and no session change.
   Add a second input node on `[2,3]`; expect success and identical input meter.
6. Disconnect chain B's output edge while its `Patch.Insert[k]` values remain on.
   Expect V14 plus V18(a) `strip is silent`; chain A continues. Restore the edge,
   turn HW3 inserts off, and expect V18(b) `processing nothing`; turn them on.
7. Create a deliberate A1/PatchTray rate disagreement and expect V19 before
   open. Then change VM engine rate to 44.1 kHz. Expect V26, muted transition,
   graph-wide in-place reprepare, unchanged plugin/editor object identities,
   actual 44.1 kHz, and correct pitch on both chains. Assert no state capture.
8. Restart VoiceMeeter. Expect `Option.sr == 0`, V17, Remote Logout/Login
   recovery, no fallback device, then automatic exact Insert reconnect with both
   bindings unchanged. Repeat without Remote using callback fallback.
9. Invoke Reload Plugin on one slot. Confirm only that editor closes, other chain
   continues, and the replacement is prepared/restored at the current 44.1 kHz.
10. Save, restart PatchTray, and load the preset. Confirm settings v2, graph v2,
   both channel pairs, affinity, labels, and plugin states round-trip.

Pass requires no cross-strip bleed, no accidental hardware-output sum, no wrong
dense-slot routing, no crash, no RT allocation/lock finding, no automatic plugin
teardown/state restore, and no pitch change after either rate transition.

## 11. Risks and open questions

| ID | Status / risk | Decision or required follow-up |
| --- | --- | --- |
| O1 | **RESOLVED — split endpoint identity/pairing.** | Section 3.1: native endpoint IDs + equal `PKEY_Device_ContainerId`; DirectSound correlation uses `PKEY_AudioEndpoint_GUID`; names never pair devices. Same-container split sessions use one full-duplex JUCE device (the no-SRC FIFO bridge was removed 2026-07-30). |
| O2 | **RESOLVED — VoiceMeeter observability.** | Section 3.6: optional dynamically loaded Remote API reads type, `Option.sr`, A1, and `Patch.Insert[k]`; missing DLL/install degrades to generic checks. |
| O3 | **OPEN — ASIO capability probe instantiates third-party COM code and may claim/crash a single-client driver.** | Probe only on selection, retain SEH guards, close immediately, and allow `use device defaults` when probing fails. Manual vendor coverage is mandatory. |
| O4 | **RESOLVED — format-change latency.** | Section 3.5: mute and call in-place `prepareToPlay` (typically under 5 ms/instance); never reinstantiate automatically or restore a cross-rate state chunk. |
| O5 | **RESOLVED — plugin/editor lifetime across format changes.** | Section 3.5: instances and editors persist; prepared-format metadata updates in place. Full destroy/state restore is only the explicit same-rate per-slot Reload Plugin escape hatch. |
| O6 | **OPEN — JUCE `AudioDeviceManager` may attempt a default after a device-list change.** | Gate output with `session_ready`, verify actual endpoint/driver identity after every start, and close any substitution before registration. Split devices use direct endpoint ownership. If ASIO cannot be made race-free, review direct `AudioIODevice` ownership there too. |
| O7 | **OPEN — fixed channel meter arrays increase callback work/memory.** | Keep CPU telemetry records small, use separate bounded meter/FIFO storage, and benchmark 34×34 plus a split duplex session at 128 samples before ship. (The split capture→render FIFO was removed 2026-07-30 and no longer adds callback work.) |
| O8 | **OPEN — output-overlap rejection changes presets that relied on current multi-output-node summing.** | Reject with V9 and require rewiring into one output node. Decide whether migration tooling is warranted after auditing real presets; never silently preserve ambiguous hardware sums. |
| O9 | **OPEN — endpoint/container identity can change after driver reinstall and graph affinity can outlive it.** | Endpoint/container IDs are runtime selection authority; layout affinity remains warn/confirm metadata. Never replace a missing endpoint automatically. |
| O10 | **OPEN — whether generic ASIO sample-rate selection should be exposed in the first release.** | Implement capability/model support. If vendor testing is weak, ship the UI as `Device Default` only while retaining exact Insert-rate enforcement. |
| O11 | **OPEN — whether global input/output gain remains intuitive with unrelated chains.** | Keep current global semantics for this phase and label it `all active channels`; per-node gain belongs in graph utility nodes, not the device layer. |
| O12 | **OPEN — same-container WASAPI/DirectSound clocks may drift, and shared WASAPI may perform opaque OS conversion.** | V1 has no adaptive SRC; one full-duplex JUCE device owns input/output synchronization. (Superseded 2026-07-30: FIFO bridge xruns and V33 were removed with the two-device bridge; the WIN-10 corruption they revealed was fixed structurally by the one-device model. If drift ever becomes measurable again, adaptive SRC is a separately scoped upgrade requiring a new, measurement-driven bridge design.) |

## 12. Release acceptance criteria

1. All five supported JUCE type variants enumerate without a hardcoded
   VoiceMeeter dependency. WASAPI/DirectSound pair only equal container IDs,
   DirectSound correlation uses endpoint GUID, KS remains absent, and names
   cannot authorize a pair.
2. Same-container Windows sessions use one full-duplex JUCE device and one
   callback, perform no PatchTray SRC, and never silently select a different
   device or buffer. Driver-advertised WASAPI Exclusive formats remain under
   user control; sustained cadence instability produces one advisory warning
   per actual format residency. The old two-callback/FIFO criterion and V33
   drift signal were removed with the bridge on 2026-07-30.
3. Banana 22/22 and Potato 34/34 expose every channel with the verified map.
   Remote type/engine/A1/insert observations produce precise warnings when
   available; missing DLL/install degrades cleanly to generic fallback.
4. Two independent I/O pairs route through different nodes/plugins without
   cross-talk; duplicate inputs pass and duplicate physical outputs fail.
5. Settings v1 and presets v1 migrate without channel changes; corruption and
   future versions fail with files preserved.
6. Device switch, mask change, sample-rate change, unplug, VM restart, and failed
   ASIO open never publish a graph/layout mismatch or silently select a default.
7. Sample-rate/buffer changes retain plugin and editor object identities and use
   message-thread in-place `prepareToPlay`; no automatic format transition
   serializes state or reinstantiates a plugin. Manual Reload Plugin is isolated
   to one slot and current-rate state.
8. Callback code remains allocation-free and lock-free; native, Rust, frontend,
   and the manual matrix pass.
9. The two-strip VoiceMeeter test in section 10.3 passes on both Banana and
   Potato before release.
