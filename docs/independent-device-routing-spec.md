# Independent Audio Routing and Headphone Monitoring Specification

> [The Rune preview](rune.md#device-support) implements a subset of this design. It supports independent Windows shared endpoints and a secondary shared playback device behind Windows shared audio or ASIO. The proposed Mixer schema and arbitrary backend combinations below remain design work.

**Status:** reviewed design; implementation and qualification pending. **Revised:** 2026-09-07.
**Baseline:** settings v2, preset v4, JUCE 8.0.14.

This is the standalone implementation contract for independently selecting any
input, primary output and monitor device exposed by PatchTray's supported audio
backends, with cross-backend routing and independent nominal sample rates.
Microphone -> VST3 -> cable + headphones is one example, including native ASIO
input feeding a Windows Audio output.

[General Device I/O](general-device-io-plan.md) remains authoritative for the
existing Direct path, its same-container validation, channel bindings, licensing,
transaction safety and reconnect behavior. This specification permits independent
endpoints only in the explicitly selected Mixer route defined below.
[Direct/Mixer architecture](direct-mixer-mode-spec.md) describes the broader future
product. Its custom driver, arbitrary endpoint-slot registry and full mixer feature
set are not prerequisites for this delivery. Where its proposed schemas or release
scope differ, this document governs this milestone; the original design stays intact.

## 1. Outcome and scope

The user installs a virtual cable separately and selects a microphone, the
cable playback endpoint, and optionally a headphone playback endpoint:

```text
MIC_A -> input conversion -> PatchTray VST3 graph -> processed output
                                                    |-> output conversion -> CABLE Input
                                                    |                         -> CABLE Output -> apps
                                                    |-> monitor gain/mute + conversion -> headphones
```

PatchTray captures MIC_A and renders to CABLE Input and the selected headphones.
The receiving app captures CABLE Output. Selecting MIC_A in that app still
selects the original microphone. No VoiceMeeter, insert driver, APO, or
PatchTray-owned driver is required.

| Area | Shipping contract |
| --- | --- |
| Mode | Existing Direct path plus `mixer`; no automatic mode selection. Mixer has the one topology defined here, so no additional routing discriminator is needed. |
| Endpoints | One capture, one primary render, and zero or one monitor render destination with a distinct resource or disjoint ASIO channels. Primary is usually the cable; physical outputs use the same implementation. |
| Backend | Each role independently selects ASIO, WASAPI shared, WASAPI exclusive, WASAPI low latency, or DirectSound. All source/destination backend combinations are in scope, subject to actual driver capabilities and resource ownership. |
| Channels | Up to two distinct active channels per role; shared ASIO sessions open the union of role masks. Existing mono/stereo nodes and absolute indices remain; native direction counts retain the 64-channel bound. |
| Rates | Each session uses a driver-supported rate within 8-384 kHz, independently of other sessions. 44.1/48/96 kHz is the baseline matrix, not an endpoint allowlist. Graph rate defaults to 48 kHz with 44.1/48/96 choices and fixed 128-frame quantum. |
| Monitoring | Simultaneous processed-output mirror to headphones, with independent gain, mute, channel mapping, status, buffering, SRC, and reconnect. |
| Graph | Existing processing, MIDI, controls, gains, metering, and entitlements. No new mix buses, plugin isolation, independent monitor effects chain, or graph-wide latency compensation in this milestone. |
| Distribution | Reference device is user-installed VB-CABLE. No bundling, automated installation, Windows default-device changes, or per-app settings automation. |

USB microphone/interface input -> cable + wired headphones is the qualification
path. Bluetooth/network devices require separate testing before advertisement.
No new paid gate is introduced. Monitoring mirrors existing output channels; it
requires neither a second graph output node nor an I/O-node entitlement change.
It cannot create an independently processed graph destination.

### 1.1 Backend freedom and its meaning

Choosing ASIO input must not hide Windows outputs or force output through that
ASIO driver. The same freedom applies to the monitor. Required examples:

- ASIO interface input -> plugins -> WASAPI shared VB-CABLE output, plus
  headphones through WASAPI or that interface's ASIO outputs.
- WASAPI microphone -> plugins -> ASIO output.
- ASIO driver A input -> plugins -> ASIO driver B output; monitor may use A,
  B on disjoint output channels, or a third supported driver/device.
- Any supported Windows backend as input -> any other supported backend/device
  as primary or monitor output, including different containers.

Here, "WDM output" means a Windows device accessed through WASAPI or DirectSound;
WDM is not a sixth JUCE backend. Raw Kernel Streaming, MME, vendor-only APIs not
exposed by these backends and nonexistent directions are not silently emulated.
Show the actual selected API in the picker.

This is freedom of supported device/backend choice, not a promise that an
exclusive or single-client driver can be opened while another application owns
it. Do not hardcode same-backend/same-container requirements or a one-ASIO-driver
limit in Mixer. Validate actual channel/rate/resource constraints and report the
specific failure; never substitute device/backend/rate silently. Topology stays
one input bus, primary output and optional monitor; arbitrary numbers of
independently processed buses are outside this request.

## 2. Current seams and required change

Current Windows catalog/validation in `WindowsEndpointIdentity.*`,
`AudioEngineDevice.cpp`, `audio_config.rs`, and `commands.rs` require one
same-container logical device. ASIO instead selects one driver/session.
`AudioEngineSplitDuplex.*` opens one duplex JUCE object; `AudioEngineCallback`
executes the graph. The earlier two-callback FIFO was removed after hardware
exposed timing defects.

Keep Direct intact. Mixer gets separately owned directional clients, one
processing worker, and bounded adaptive adapters. Do not remove Direct V4,
fabricate a container, pass unrelated endpoints to the duplex opener, or restore
a FIFO without drift correction. Equal nominal rates do not prove shared clocks.

No Mixer device callback runs plugins or waits for another callback. The full
endpoint-slot registry and arbitrary many-device product remain deferred.

## 3. Setup, mapping, and monitor controls

Settings and setup share:

1. **Audio routing:** Direct or `Independent input and outputs`.
2. **Input device** and **Primary output device:** independently grouped by
   backend, exposing ASIO channels and Windows endpoints with actual rates.
   Select CABLE Input for app delivery; hardware outputs are equally valid.
3. **Headphone monitoring:** enable switch, independently grouped output picker, mono/stereo
   mapping, gain -60 to 0 dB (default -12 dB), and independent mute. Initially
   disabled; enabling is the user's explicit monitoring action.
4. **Processing sample rate:** 48 kHz default, with 44.1/96 kHz choices. Show
   conversion, e.g. `Mic 44.1 -> processing 48 -> cable 48 / headphones 96 kHz`.
   Different supported rates must not require users to change Windows settings.
5. **Buffering:** Balanced/Safe separately for main route and monitor, with
   resulting estimated milliseconds. Monitor buffering never changes cable buffering.
6. **Apply:** validate the complete candidate/current graph, present required
   remaps, and use the existing session transaction.

Pickers distinguish duplicate names without using names as identity. Saved
missing endpoints stay visible. Enumeration and draft selection use cached/live
capabilities and do not instantiate ASIO drivers. If fresh capabilities are needed,
an explicit **Check device** action or Apply/Start may probe the selected session;
explain that driver initialization can briefly affect that hardware. A stopped
apply can save a complete configuration, but Start validates it again. Preserve
the other mode's saved selection. Explain: "For VB-CABLE, select CABLE Input here,
then select CABLE Output as the microphone in your app." An output meter does
not prove an application is listening.

Graph I/O retains absolute bindings. Output nodes address only the primary bus.
Derive role masks from graph bindings and the monitor map, enforcing the two-channel
limit per role before open. Translate JUCE's packed callback pointers through its
actual active masks; pointer position is not an absolute channel ID. Retain the
committed primary-bus layout during primary loss so the monitor still has its source.
An empty/disconnected graph renders silence. For an unrouted role, retain its valid
open mask or use the backend's minimum required silent mask; those auxiliary
channels do not create graph routes. Never inherit the legacy no-graph passthrough.
Monitoring taps its final selected channels after plugins, graph bypass/mute,
and global output gain, but before primary SRC. Graph/plugins execute once.
Monitor gain/mute affect only the copy; global mute affects both, while cable
loss must not mute the monitor. No raw parallel feed, normalization, or limiter.

Monitor configuration stores equally sized ordered `source_channels` (absolute
primary-bus IDs) and `device_channels` (absolute headphone IDs), length 1 or 2.
Destination IDs must be unique and obey existing mono/stereo pairing rules.
Sources must be active primary-bus channels; repeats explicitly duplicate mono:
`source_channels: [0, 0], device_channels: [0, 1]`. No implicit stereo-to-mono
folding; select one source or mix upstream. A primary layout change invalidating
the enabled monitor map requires remap or explicit monitor disable before commit.

Primary and monitor cannot own overlapping channels of the same native render
resource, even through aliases. Disjoint ASIO outputs may share one session;
separate opens of the same Windows render endpoint are rejected in this milestone.
Mic/headphones on one physical interface are allowed. A shared container alone
is not feedback evidence. Retain accessible labels, focus and text status; show
monitor gain/mute/meter and device faults independently.

## 4. Ownership, clocks, formats, and bounds

```mermaid
flowchart LR
    MIC[Mic capture callback] --> IQ[Capture ring]
    IQ --> ISRC[Input adaptive SRC]
    ISRC --> G[Single worker: graph and MIDI]
    G --> PSRC[Primary SRC: adaptive when follower]
    PSRC --> PQ[Primary render ring]
    PQ --> PC[Cable render callback]
    PC --> APP[Virtual cable to apps]
    G --> MG[Monitor mapping / gain / mute]
    MG --> MSRC[Monitor adaptive SRC]
    MSRC --> MQ[Monitor render ring]
    MQ --> MC[Headphone render callback]
```

Use JUCE sessions keyed by native ownership, with adapters for input/primary/
monitor. Independent Windows endpoints use directional clients; roles on one
ASIO driver share a client/callback under section 4.1. Reuse backend identity and
message/COM lifecycle. Ambiguous token mapping fails instead of choosing a
same-name device. Phase A proves all backend opens, identity, rate, callback
bounds and shutdown on the pinned JUCE build.

Capture alone produces the input ring. The worker consumes it, owns all SRC
state/controllers, processes the graph, and produces each output ring. Each
render callback consumes only its own ring. Callbacks move bounded frames,
write silence on shortage, and publish timing/demand/counters; they never run
plugins, share consumer indices, or wait for another device. Monitor stalls
cannot backpressure the primary route.

Extract reusable block processing/lifecycle from `AudioEngineCallback`; keep
Direct's ownership/device format with no mandatory rings or SRC. Transfer graph
quiescence and completed-generation acknowledgements to the active processor
(Direct callback or Mixer worker), including graph retirement and plugin lifecycle
callers. Device callbacks cannot acknowledge a graph the worker is still using.
Mixer prepares at configured `Rg`, `Q = 128`, and advances sample/playhead position
once per quantum. Map MIDI timestamps to each block through the canonical frame/time
anchor, not the worker's wake time; several blocks in one wake have distinct times.
Endpoint-rate changes do not reprepare plugins; an explicit graph-rate change does.

Primary render is authority while healthy. Its render-demand position advances
by the full requested frame count on every callback, including gated, muted and
underrun silence. Keep this separate from frames actually read from the ring:
using only successful reads would stop demand when an empty ring needs refilling.
Convert frame deltas to graph frames with a fractional accumulator and bounded
target look-ahead. Never sum output demand or count callbacks as elapsed time.
The authority's SRC uses its nominal ratio. Every non-authority role uses the
same per-ring adaptive adapter, except roles sharing the authority's ASIO clock
(section 4.1). Primary therefore becomes adaptive while following monitor authority.

On primary loss with healthy monitoring, elect monitor authority through an epoch
transition: preserve graph position, rebase demand there, reset/freeze controllers
whose role changes, and re-prime affected queues. A brief bounded transition is
allowed; plugin restart or replay is not. Rejoin primary as an adaptive follower
and restore its authority only after stable callback progress and successful priming.
If neither output runs, suspend capture/graph and discard queued speech/MIDI.
Reuse MIDI discard/panic on resume so a discarded note-off cannot leave a stuck
note. No fallback clock without a destination is needed. Stop cancels reconnect.

Use one MMCSS worker and a callback-safe event plus atomic demand counters;
coalesced notifications must not lose demand. Wait only while idle; no busy spin
or audio-pacing timer. Process no more than bounded demand and 100 ms of graph
frames per wake, rounded up to Q; phase A measures the actual deadline budget.
Rebase demand when releasing a prime gate or recovering an excessive deficit;
do not process historical gated silence or replay a backlog. Allocate rings,
filters and scratch off RT.

Open independent sessions at selected supported/default formats and verify actual
results. Shared WASAPI prefers its current mix/client format; exclusive/low-latency
WASAPI and ASIO expose supported rate/period controls; DirectSound retains its
legacy backend behavior. A single ASIO session has one rate and block size across
its roles. Supported nominal differences between sessions are legal. Unsupported
formats, bounds or failed opens produce actionable errors. Do not modify persistent
Windows device formats; an explicit ASIO/exclusive request may set the running
session's advertised format, with shared-session impact shown. Record actual
rates, not cable-name assumptions. Windows conversion cannot replace clock adapters.

For each endpoint e, `Re` is the actual JUCE client/callback rate (which may differ
from a shared-mode hardware mix format), `Pe` its negotiated callback bound, and
`He` any additional ring-resident SRC allowance, in endpoint frames. Converter-
internal history is a separate allocation, not a second copy in the ring. Each
ring stores endpoint-rate frames. Set
`T_e = ceil(Re * max(profile_seconds, 2*Pe/Re, 4*Q/Rg)) + He` with 20 ms Balanced /
40 ms Safe. Main profile sizes input/primary rings; monitor profile sizes only
its ring. Capacity is next power of two >= `4*T_e + 2*Pe`. Require `T_e/Re <= 100 ms`,
`Pe <= 8192` and capacity <= 131072 frames (1 MiB stereo float); reject excess as
`MIXER_BUFFER_LIMIT`, never clamp below the calculated minimum. These are joint
bounds: e.g. 8192 frames at 8 kHz cannot satisfy the 100 ms target. There are at most
three active rings and three staged replacement rings; count both sets in the
allocation budget. The ring cap is not a cap on all converter/graph memory.

Size SRC scratch from worst nominal ratio, ppm limits, Q and filter history,
never Q alone. Bound converter-internal pending canonical input; a blocked output
cannot grow a private backlog. Pin state/scratch limits in phase A. Oversized
callbacks silence and fault. These work/latency constants require measurement;
report actual targets rather than presenting profile minima as achieved latency.

### 4.1 ASIO ownership, shared clocks, and backend conflicts

Use a bounded collection of at most three committed sessions, coalescing roles
on one ASIO driver; no general session-registry framework is needed. A transaction
may stage at most three replacements; probes use those slots and rollback reuses
the retained configuration, not a third cohort. Different ASIO drivers are separate
sessions/clocks; never pass different names to one JUCE ASIO createDevice call.
JUCE provides 16 ASIO callback slots; enforce that process-wide bound too, including
Direct during mode changes. Never instantiate an owned driver again to probe or
stage it. Reuse existing SEH/lifecycle guards without promising containment of
third-party worker faults.

Open the union of attached ASIO input/output masks once. One driver callback
copies input to the capture ring and drains primary/monitor rings into disjoint
absolute output channels. Zero all opened but unrouted outputs, never echo raw
input. Try true input-only/output-only masks when appropriate. If a driver needs
duplex buffers, auxiliary channels are an explicit probed driver accommodation,
bounded and silenced; they do not become implicit graph routes.

Rate, period and control panel belong to the session. Contradictory role requests
fail before open; UI presents one shared setting and affected roles. JUCE 8.0.14
already coalesces ASIO reset/resync/rate/buffer notifications through its reset
timer, reopening that same device. Observe per-client lifecycle/format generations
and gate/rebuild the attached adapters once; do not add a competing reset/reopen
loop or assume raw ASIO notifications reach PatchTray. The restart callback must
gate even when JUCE did not first deliver `audioDeviceStopped`. Message-thread
revalidation publishes the actual masks/rate before releasing the gate; plugins
remain at Rg. Phase A verifies this lifecycle and watchdog fallback against
[JUCE's reset implementation](https://github.com/juce-framework/JUCE/blob/8.0.14/modules/juce_audio_devices/native/juce_ASIO_windows.cpp#L718-L741).

ASIO construction is also an active probe:
[JUCE initializes the driver, creates dummy buffers and starts/stops it](https://github.com/juce-framework/JUCE/blob/8.0.14/modules/juce_audio_devices/native/juce_ASIO_windows.cpp#L1205-L1284).
Its `openDevice()` treats a current rate above 192001 Hz as invalid and requests
44.1 kHz. Offering higher ASIO rates under this
contract requires a small reproducible JUCE source patch in phase A, with explicit,
default and reset-path tests; enumeration alone cannot qualify 384 kHz. Do not edit
fetched/generated build output. Reuse live capabilities and probe only selected
unowned sessions; discovery and all driver lifecycle stay off processing threads.

Use one device frame counter per ASIO callback. Roles sharing the authority's
ASIO session use fixed nominal conversion. Otherwise reuse independent occupancy
controllers for the capture and monitor rings, even when they share a driver.
Each adjusts only its own SRC; neither controls the hardware clock, changes graph
demand or waits on the other ring. A separate shared-frequency estimator is
unnecessary. Prime each queue to its own target and test unequal profiles and
role-local starvation. Same-container Windows clients and distinct ASIO drivers
are not assumed synchronous; use their independent adapters.

ASIO -> WASAPI is a normal production path: Windows output demand paces the graph
and the ASIO source reconciles its clock. Reverse routing uses ASIO output demand
and a Windows source adapter. No ASIO wrapper around WASAPI, new virtual driver,
or forced Windows-input fallback is required.

Normalize Windows aliases across WASAPI modes/DirectSound to one underlying
endpoint ID using endpoint-GUID correlation. Reject duplicate or conflicting
opens, including shared versus exclusive claims of the same direction. ASIO/WDM
views of the same physical interface may have vendor-wide restrictions not
inferable from a container. Use available identity evidence and actual guarded
open results; report a conflict instead of guessing another route. Busy errors
identify role/backend and suggest releasing the owner or selecting another device.

Exclusive selection can [preempt existing shared streams if Windows permits it](https://learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams);
display that property before Apply. Do not promise a non-preempting exclusive open
or change Windows exclusivity policy.
Shared cable render is the recommendation for app delivery, but supported
exclusive selection is allowed. Test the receiving app's
capture as well; a successful PatchTray open alone proves neither downstream
availability nor vendor multi-client behavior. Reset/removal affects every role
sharing a session, never unrelated sessions. Existing VoiceMeeter rate/single-client
rules apply only when a selected driver is actually a recognized VoiceMeeter device.

## 5. Nominal SRC, drift, and quality

Support every 44.1/48/96 kHz endpoint/graph pair in both directions, including
44.1 kHz mic -> 48 kHz graph -> 48 kHz cable and 96 kHz headphones simultaneously.
One streaming converter per boundary combines nominal conversion with drift;
retain fractional position/filter history between arbitrary blocks. Channels
share ratio/phase and consumed/produced frame accounting.

Accept other driver-advertised rates in the 8-384 kHz safety range with the same
SRC quality, ratio, buffer and memory checks. Include 8/16/32/88.2/192/384 kHz
boundary/representative tests; 44.1/48/96 is not a device-rate allowlist. Formats
outside the qualified safety range remain visibly unavailable, regardless of
backend. The topology's graph-rate choices do not constrain endpoint nominal rates.

Define r as **input frames consumed per output frame**. Base ratios are
`Rcapture/Rg`, `Rg/Rprimary`, and `Rg/Rmonitor`.
`r = r_base * (1 + correction_ppm / 1e6)`. High input-ring occupancy increases
input r to consume faster; high output-ring occupancy increases that output r to
produce fewer frames. Authority output correction is zero because scheduler
demand follows its clock; roles on that same ASIO session also use zero correction.
APIs with output/input convention receive `1/r`.
Test both controller signs; ratio inversion can silently destabilize a bridge.

Use low-pass occupancy and bounded PI with anti-windup for both ratio clamping
and slew limiting, updated by elapsed graph time. Starting envelope: 1-second
low-pass, +/-2000 ppm around nominal, slew 100 ppm/second. This is relative to
authority: physical clocks at +500 and -500
ppm differ by about 1000.5 ppm, so a +/-1000 ppm clamp has insufficient headroom.
Pin gains/settling thresholds with fixtures. Freeze/reset during priming, loss,
starvation and authority changes. Require stability with every clock independently
within +/-500 ppm. No routine frame drops/repeats; absorb callback jitter without
chasing individual late callbacks. Fixtures must sample occupancy at a consistent
phase or account for the known callback/worker batch, rather than servoing on its
sawtooth alone.

**Converter decision:** the earlier WindowedSincInterpolator alone is not the
nominal downsampling solution; it provides no ratio-scaled anti-aliasing contract.
Checked JUCE `ResamplingAudioSource` also takes processing locks and may resize
buffers. Use a proven streaming variable-ratio band-limited SRC instead of
inventing filter design. Reference candidate: libsamplerate full streaming API
with a sinc converter. Phase A must select/pin a release and quality setting
passing the gates below before production CMake/notices changes.

Initialize/destroy off RT; reset only with exclusive ownership at a safe boundary.
Preallocate interleaving/scratch, honor actual input-frames-used/output-frames-
generated counts, and keep live end-of-input false. Never use one-shot conversion
per block. Audit selected source for processing allocation/locks, ratio smoothing,
delay, and bounded pending input. Account for library smoothing as well as the PI
slew limit. No quality preset is assumed sufficient. If the candidate fails,
qualify a different SRC; nominal conversion remains required release scope.

Anti-alias filtering must precede decimation and interpolation must suppress
images over the entire ratio range plus drift margin. At every pair: passband
20 Hz to `min(18000 Hz, 0.4 * min(Rin, Rout))` within 0.1 dB; unwanted in-band
aliases/images from full-scale out-of-band tests <= -80 dBFS outside the documented
transition band. Measure smooth-ratio transitions, pitch/duration, impulse delay,
and stereo isolation. Do not claim bit-perfect processing or bypass 1:1 live
in a way that changes delay/history when drift starts.

| Event | Required behavior |
| --- | --- |
| Startup | Start clients gated; prime fresh input, converters and output queues to their targets; then rebase demand and ramp over 10 ms. Silent captured frames count as data. |
| Input starvation | Worker supplies silence without waiting; tails feed both outputs. Re-prime input from fresh frames and ramp back. |
| Capture overflow | Producer drops incoming block and signals discontinuity, never changes reader index. Worker discards stale input/re-primes. |
| Render underrun | Only that callback emits silence and requests local re-prime; other output continues. Separate SRC starvation from graph deadline errors. |
| Render full/stalled | Worker never waits or accumulates stale pending input. Drop that destination's pending audio, coordinate discontinuity/consumer-owned discard, reset its SRC at a safe boundary, and rejoin fresh graph frames. |
| Repeated instability | Per adapter, <=1 automatic re-prime/second; five in 10 seconds gates it until Retry/profile change. Input faults affect both; monitor faults never gate primary. Failed primary elects healthy monitor authority. |
| Gain/mute | Smooth monitor changes without resetting SRC/control; primary signal is unchanged. Global mute also mutes monitor. |

Full reset/free requires producer and consumer quiescence. Live discard advances
only consumer indices; coordinate bounded epochs instead of racing ring resets.
No audio from a previous endpoint epoch may replay. Fade when frames exist;
removal may require immediate silence. Independent output adapters do not imply
survival of arbitrary in-process VST crashes.

## 6. Catalog, persistence, IPC, and validation

Catalog records are directional, but their ownership identity is backend-specific.
Reuse scans and the existing backend/JUCE type-name mapping; do not enumerate a
Cartesian product of routes. Cache capabilities by session identity with per-role
channel/layout data and revisions. ASIO resets invalidate all roles on that
session; Windows format/removal invalidates the corresponding native resource.
A friendly-name change cannot redirect identity. Direct catalog semantics remain.

### 6.1 Tagged device references and format requests

Every input/output/monitor reference carries `backend` and its tagged native
identity. Derive the JUCE type using the existing native backend mapping below;
do not persist or accept a second type-name selector in new Mixer DTOs. Direct
retains its existing `juce_type_name` field and validation. Direction follows role:

| Backend | Exact JUCE type name | Authoritative device identity |
| --- | --- | --- |
| `asio` | `ASIO` | `driver_id: {registry_key, clsid}` matching a native-enumerated installed driver record; display name is presentation only. |
| `wasapi_shared` | `Windows Audio` | Exact Windows `endpoint_id`. |
| `wasapi_exclusive` | `Windows Audio (Exclusive Mode)` | Exact Windows `endpoint_id`. |
| `wasapi_low_latency` | `Windows Audio (Low Latency Mode)` | Exact Windows `endpoint_id`. |
| `direct_sound` | `DirectSound` | Windows `endpoint_id`, with live endpoint-GUID correlation for the DirectSound open token. |

ASIO references forbid fabricated Windows IDs; Windows references forbid ASIO
identity fields. Resolve/check registry key + CLSID natively; never load a caller-
supplied DLL path or activate an arbitrary COM class. Aliases for one registered
ASIO class must resolve to one ownership record, not multiple driver instances.
Retain the existing exact-driver-name Direct contract; its compatibility adapter
resolves that name to an unambiguous catalog record rather than changing old files.

Persist nullable `sample_rate_hz` and `buffer_size_samples` per reference: null
means the selected session's supported default policy. Shared Windows formats are
normally read-only/default; ASIO/exclusive/low-latency controls reflect advertised
options. Merge references to one ASIO session before validation: explicit equal
values are one request, null can inherit that value, and conflicting explicit
values fail. Never pretend one driver can run its input at 44.1 and output at 96.
Different sessions can use different rates/periods. Store actual live formats only
in telemetry; requests and observed formats are distinct. Include identities,
backend and requests in session signatures, remap affinity and cache keys.

Backend labels expose technical choice where it affects latency, sharing or
channel access. The UI can recommend shared mode but cannot hide cross-backend
choices because input currently uses ASIO. Missing directions, unknown IDs,
unsupported periods and resource conflicts fail with specific explanations.

**Settings v3** preserves `audio_device` as saved Direct configuration:

```json
{
  "schema_version": 3,
  "engine_mode": "mixer",
  "audio_device": null,
  "mixer": {
    "engine_sample_rate_hz": 48000,
    "input": {
      "backend": "asio",
      "driver_id": {
        "registry_key": "Example USB ASIO",
        "clsid": "{11111111-1111-4111-8111-111111111111}"
      },
      "display_name": "Example USB ASIO",
      "sample_rate_hz": 44100,
      "buffer_size_samples": 256
    },
    "output": {
      "backend": "wasapi_shared",
      "endpoint_id": "cable-render-id",
      "display_name": "CABLE Input",
      "sample_rate_hz": null,
      "buffer_size_samples": null
    },
    "latency_profile": "balanced",
    "auto_reconnect": true,
    "monitor": {
      "enabled": true,
      "backend": "asio",
      "driver_id": {
        "registry_key": "Example USB ASIO",
        "clsid": "{11111111-1111-4111-8111-111111111111}"
      },
      "display_name": "Example USB ASIO headphones",
      "sample_rate_hz": 44100,
      "buffer_size_samples": 256,
      "source_channels": [0, 0],
      "device_channels": [0, 1],
      "gain_db": -12,
      "muted": false,
      "latency_profile": "balanced"
    }
  }
}
```

IDs are illustrative. `mixer: null` is unconfigured; `monitor: null` is never
configured. A retained monitor object with `enabled: false` keeps settings but
claims no monitor channels. Validate finite gain, map shape, processing rate and
resource/string bounds for saved objects. Require current device availability,
source membership and layout validity only when enabling/applying that role;
a stale disabled monitor must not block primary changes. `auto_reconnect` applies
to exact enabled native sessions. Never persist live revisions, clocks, actual
latency, queues or authority election.

Missing update keys preserve saved values; explicit null clears configuration;
object replacement is atomic. Incomplete routes are audio-stopped drafts only.
v1->v2 existing normalization then v3 migration selects Direct/`mixer: null`,
preserves other preferences, backs up before first write, and retains corrupt/
future-file policy. Failed running Apply does not save its candidate. Persistence
failure after native success must distinguish active and saved state honestly.

**Preset v5** retains v4 nodes/connections/plugins/MIDI controls and adds
`engine_mode`. Direct keeps `device_affinity`; Mixer instead uses
`routing_affinity`: tagged input/output identities/backend, display names, layout
fingerprints and processing-rate affinity. Optional monitor affinity records its
endpoint/map as advisory metadata. Enable/gain/mute are global settings, never
silently changed by loading a preset. Nodes retain primary-only `device_binding`.

v1-v4 load in memory as v5 Direct, preserving channel meaning and MIDI/plugin
state; only explicit save rewrites. Use existing mode-confirmation/remap UX;
affinity cannot silently select headphones, enable monitoring, or change graph
rate. Invalid enabled-monitor maps require remap/explicit disable. Revise unshipped
v3/v5 drafts in place; future arbitrary routing requires a subsequent schema.
Preset v4 is already used by MIDI host controls. Recheck version availability at
implementation.

Keep existing apply command/ID and exactly-once result queue. Normalize legacy
`{device, capability_revision, graph}` to Direct. Define the Mixer v2 request once
around the same configuration object used by settings:

| Field | Contract |
| --- | --- |
| `payload_version` | `2` |
| `mode` | `mixer` |
| `configuration` | Complete non-null `mixer` object defined above; no live fields added to its device references. |
| `capability_revisions` | `{"input": 11, "output": 12, "monitor": 11}` for the example; current native revision per enabled role, equal for roles sharing one ASIO session. Disabled/unconfigured monitor uses null. |
| `graph` | Complete preset-v5 graph, including existing nodes/connections/plugins/MIDI fields. |

Direct v2 uses `mode: direct`, `configuration: {device, capability_revision}` and
the complete graph, without `capability_revisions`. Reject mixed/unknown variants,
conflicting native resource/channel claims, malformed mapping and stale enabled-
session revisions. Coalesce same-driver roles before capability/open validation.
Disabled monitor needs no live revision. New Mixer DTOs reject redundant
`juce_type_name` and unexpected backend-specific identity fields. V20 means
unsupported/refused format, not supported nominal differences; V27 covers stale
revisions. V3/V4 keep Direct meanings; never revive V33. Named Mixer codes:
`MIXER_ROUTE_UNSUPPORTED`, `MIXER_BUFFER_LIMIT`, `MIXER_SRC_FAILED`, `MIXER_BRIDGE_UNSTABLE`,
`MIXER_PRIME_TIMEOUT`, `MIXER_DEVICE_BUSY`, `MIXER_SESSION_FORMAT_CONFLICT`,
`MIXER_RESOURCE_CONFLICT` and `MIXER_DRIVER_RESET`, with role/session attribution.
Retain established ASIO V16 handling where it fits; use native error details for
other backend failures. Do not reject a request merely because its backends differ.

Startup, settings, graph sync, presets, remaps, monitor controls and reconnect
all traverse trusted Rust/native policy. Reject frontend-supplied license limits;
native gets trusted `max_plugin_nodes` and revalidates actual opens/layouts,
registered ASIO identities and coalesced ownership. Do not accept a claimed shared
clock, arbitrary CLSID, DirectSound GUID or entitlement from the frontend as proof.
Preserve MIDI-control validation/publication ordering; no second coordinator or
unauthenticated monitor command family.

## 7. Apply, loss, rate changes, and recovery

One transaction covers endpoints, graph/rate, mappings, rings/SRC and controls.
Preflight while old audio runs; reuse unchanged clients/converters. Only disjoint,
nonconflicting candidate resources can open alongside old clients. A changed
ASIO mask/format or Windows mode on the same resource requires a disclosed
close/open transition, with exact reopen on rollback; uninterrupted old audio
cannot be promised for that case. Allocate off RT and quiesce before ownership
changes. A candidate transport can be checked with silence; priming a changed
graph uses the one processor after handover, never a second processing graph.
Prime asynchronously without blocking the JUCE message thread on callbacks.
Start or a full routing Apply requires input, primary and enabled monitor to
open/prime; a missing enabled monitor fails. Allow two seconds after client startup
for fresh input/output target fill; silence counts and gated output stays fresh.
Readiness requires all target fills together, including capture data remaining
after output prefill; filling capture once and then draining it into output is
not a primed route. Suspended/gated intervals cannot accumulate MIDI for later replay.

Commit coherently, ramp attached routes and complete once. Superseded candidates
cannot publish; failure restores prior exact configuration where possible before
reporting failure. Failed rollback leaves affected audio unavailable with saved
identities preserved, never default substitution. Post-commit loss degrades a
route and is not another apply completion.

Monitor-only changes to an independently owned session stage/attach only its
adapter; do not reopen input/primary, reset their SRC or stop cable audio.
When the monitor shares an ASIO session, gain/mute and mappings within the
already-open mask still require no restart. Adding channels or changing that
session's format may force a driver restart affecting its input/primary roles;
show the affected roles before Apply and perform one bounded transaction, not a
false promise of seamless independent control. Retain a shared client while any
other role uses it. Failure restores the previous session union/masks and reports
rollback failure honestly. Profile changes confined to the monitor adapter do not
change the ASIO driver period. Gain/mute remain smoothed controls.

Graph-only edits and live monitor controls retain clocks/SRC and may update a
degraded committed route. Rust/native must recognize unchanged routing from the
committed configuration, validate against retained bus layouts and trusted
capability snapshots for unavailable roles, and preserve those roles' recovery
state. A lost monitor must not turn every graph-sync/control update into a failed
full open. Changed routing still takes full validation. Keep graph/apply generations
separate from endpoint epochs; retire replaced adapters only after their worker
and callback readers acknowledge detachment. Never prime a second graph copy.

The role-local recovery rows below assume the other roles' native resources are
still running. A shared ASIO driver disappearing or resetting affects all of its
roles together. For example, loss of the ASIO session used by input + headphones
leaves an independent cable client alive with silent graph input, not working
headphone playback. Report the shared-session cause rather than three unrelated
device errors or a false promise of isolation.

| Transition | Contract |
| --- | --- |
| Input lost | Both outputs continue with silent input and tails; retry exact input. |
| Independently owned monitor lost/muted/disabled | Primary continues without gap/rate change. Loss retries exact native identity; mute does not close a healthy shared client. |
| Primary lost | Preserve graph/plugins and monitoring; elect monitor authority with bounded transition. Rejoin returned primary with fresh audio. |
| Neither output available | Suspend capture/graph, flush speech/pending MIDI; discard stale MIDI and deliver panic before new MIDI on resume. Resume when an enabled exact output returns; no restart after Stop. |
| Non-authority session rate change | Observe a JUCE-managed restart or reopen once if needed, then rebuild attached adapters for the verified actual format. Unrelated sessions continue; plugins stay at Rg. An affected input temporarily supplies silence. |
| Authority rate change | Rebase consumption mapping, use healthy alternate authority if available, re-prime affected adapters. No backwards playhead or automatic VST reprepare. |
| Explicit graph-rate change | Full quiescent transaction, in-place VST reprepare at new Rg, converter/MIDI-clock rebuild. No automatic state serialization/reinstantiation. |
| Endpoint/driver returns or is reinstalled | Recheck tagged identity/directions/layout/rate/bounds. Same name/new Windows ID or changed ASIO registry/CLSID requires remap; changed headphone channels cannot resume without valid mapping. |
| ASIO reset/resync or buffer-size notification | Follow JUCE's existing reset lifecycle (section 4.1), coalescing one adapter rebuild for all attached roles. Unrelated outputs continue, with silent input if needed. Keep VSTs at Rg; never create a competing driver instance/reset loop. |
| ASIO/exclusive busy or access disabled | Fail candidate with role/backend/native reason and retain/restore old routing where possible. Never stop another app or silently switch devices; explicit exclusive selection has the Windows preemption behavior described in section 4.1. |
| App closes/default changes | No substitution; keep cable render if healthy. Do not infer app capture from meters. |
| Sleep/audio-service restart | Invalidate capabilities, discard stale frames, recover exact enabled endpoints. |
| Exit/update | Cancel prime/reconnect, gate, detach worker/callbacks, quiesce off RT, then destroy rings/converters/clients. |

Reuse bounded reconnect/watchdog/Stop policy with per-endpoint state. Hiding UI
retains background audio. Qualify actual cable behavior after host exit/crash;
PatchTray cannot control a third-party driver's behavior after process death.
An external control-panel/default-format change may alter the observed format;
report it and any requested/actual mismatch without rewriting the saved request.
Automatic reopen still honors explicit saved requests; null follows the current
supported default. Unsupported actual formats stay gated with an actionable error.

Authority handover uses a new monotonic frame/time anchor, not the removed
device's final callback count. Maximum handover silence target is 100 ms on
qualified hardware, excluding watchdog detection; report detection and transition
separately. A reconnect that fails to prime must leave the healthy authority
running rather than repeatedly switching clocks.

## 8. Diagnostics, latency, and acceptance

Report Rg/Q, authority/epoch, and per-endpoint ID/state/actual rate, base SRC ratio,
backend/JUCE type, owning session/clock-group, requested versus actual formats,
ppm correction, periods, queue occupancy/target/high-water, SRC delay, xrun and
re-prime counts. Worker owns graph telemetry; callbacks use separate bounded
queues or counters, never multi-producer writes to existing SPSC storage.
Format/IPC off RT. Monitor controls/meter/status remain independent of cable.
Mixer's overall running/available state follows the committed processor and at
least one healthy enabled output; missing roles are reported as degraded. Primary
loss alone must not mark the whole engine stopped or prevent graph/control updates.

Provide separate app-route and headphone latency estimates: capture device +
input queue/SRC + graph look-ahead/reported plugin delay + destination SRC/queue/
device. Convert frame domains correctly, avoid double counting history/look-ahead.
Cable transport/app buffering adds unmeasured delay. Measure mic-to-headphone
and mic-to-app latency separately with a stated loopback/reference method.
No phase coherence or simultaneous analog arrival is promised. Do not delay
cable audio to match headphones. Monitoring includes VST look-ahead latency and
is not hardware direct monitoring.

At small device periods, Balanced budgets about 40 ms in the two application
queues on either route; Safe budgets about 80 ms, before device/SRC/plugin delay.
Make that cost visible and measure whether monitoring is usable on the reference
route in phase A. Lower targets need the same stability evidence; these defaults
do not establish low-latency monitoring or a measured end-to-end guarantee.

| Check | Pass condition |
| --- | --- |
| Rate matrix | Independent sessions: all 27 mic/primary/monitor combinations at each of three graph rates (81 combinations), plus the 27 input/primary/graph combinations with monitoring off. Shared-ASIO roles use their required common rate. Include 96->44.1 and 44.1->96; no V20 solely for differing rates. |
| Synthetic clocks | >=60 simulated minutes per matrix case with all clocks independently within +/-500 ppm, including opposed authority/follower extremes; <=30 s warmup then no steady xruns/recenters/growing delay. Include steps, variable phase/size, shared-ASIO capture/monitor with unequal profiles and role-local faults; verify servo signs and both authority directions. |
| DSP quality | Section 5 passband/alias/image limits, duration/pitch, stereo isolation, partial consumed/produced accounting, impulse delay and ratio transitions. Record SRC version/quality/CPU/memory. |
| Faults/bounds | +/-5 ms jitter, burst delivery, 100 ms stalls, oversized callbacks, wrapped/full/empty rings and partial SRC progress; no blocking, unbounded queues, stale replay or index races. Slow monitor cannot disrupt primary. |
| Graph ownership | Instrumented VST processes once per canonical quantum without concurrency; worker acknowledges graph retirement/quiescence. Empty/disconnected graphs are silent. Correct MIDI/playhead across batched wakes, two outputs, clock changes and suspend/resume, including held-note panic. |
| Monitor isolation | Independent monitor changes do not disturb cable audio. Same-ASIO-session gain/mute/map within existing masks is also seamless; mask/format changes follow the disclosed shared-session transition with no duplicated opens. Mono duplication and stereo selection work. |
| Transactions | Fail each independent session open/SRC allocation, ASIO union-mask change, prime, supersede/Stop, format change and rollback; exactly-once result, active plus staged resource bounds, and instance retention. Empty/gated render callbacks still advance demand; graph/control updates work on a degraded committed route. |
| Persistence/trust | v1-v4 preserve Direct/MIDI; tagged identities, requests and the shared configuration shape round-trip. Reject arbitrary CLSIDs, forged endpoint GUIDs, unexpected Mixer type/identity fields, conflicting shared requests/masks, invalid maps/gain, stale revisions, future-file rewrite and entitlement bypass. Retain legacy backend/type checks; stale disabled-monitor availability does not block primary changes. |
| UI/E2E | Each role independently offers five backends. Selecting ASIO never filters Windows outputs; shared-ASIO settings/conflict impact, independent rates/profiles/status, monitor controls, native errors and persistence use accurate IPC mocks. |
| RT audit | PatchTray callback/worker processing and selected SRC: no allocation/locks, IPC/filesystem/COM discovery or plugin lifecycle during steady state, ratio changes, wrap and fault handling. Include worst supported ratios and active plus staged memory. Audit JUCE/vendor behavior separately as below. |
| Physical route | VoiceMeeter stopped: mic->nontrivial VST->VB-CABLE->recorder/communications app while listening on headphones. Both processed, correct channels, no raw feed/doubled processing. |
| Soak | >=2 h USB mic and >=2 h interface WDM input, cable plus distinct wired headphones, mismatched 44.1/48/96 endpoint rates. No recurring glitches/growing latency/steady xruns during normal UI/editor use. |
| Recovery | Mic/headphone unplug, cable disable, each rate change, authority loss/return, service restart, sleep, host stop/kill/restart; surviving route continues except bounded authority transition. |
| Direct regression | ASIO/Insert/same-container retain one callback and no mandatory rings/SRC/worker; deadline behavior stays within measured baseline variance. |

The RT rule governs PatchTray-owned processing and the selected SRC. The worker
may wait only while idle and callbacks may signal its precreated event. JUCE ASIO
and DirectSound already use callback locks; third-party VSTs/drivers are not proven
lock/allocation-free by this spec. Audit those paths, avoid contending lifecycle
work during processing, and measure deadlines under UI/editor load. Any backend
patch needed to meet measured gates must be explicit; a wrapper cannot make an
unbounded vendor call safe.

Browser mocks cannot qualify audio. Synthetic tests simulate time; physical soaks
measure real time. Record drivers/rates/periods/profiles/plugins, latency methods,
queue/drift statistics and CPU headroom. All shipping features remain release gates.

Long virtual-clock soaks may use a verified SRC frame-accounting model to avoid
hours of DSP computation. Run actual SRC across every rate pair in bounded DSP/
ratio-transition tests and in physical soaks. The model is not anti-alias-quality
or real-time-behavior evidence.

### 8.1 Cross-backend qualification matrix

The primary input/output matrix has 25 supported backend combinations; monitor
choice is independent and must cover all five backends too. Deterministic adapter,
identity and transaction tests exercise all cells and monitor coalescing. Hardware
qualification records a passing reference for every backend pairing, supported
format/resource constraints, driver versions and whether ASIO drivers can coexist.
A real resource conflict is a tested diagnostic, not evidence that successful
routing was tested. Label unqualified device/driver combinations honestly rather
than claiming support solely from enumeration; backend mixing itself is never
a rejection reason.

Required integration cases:

| Route / ownership case | Required evidence |
| --- | --- |
| ASIO input -> WASAPI shared VB-CABLE; ASIO headphones on the input driver | One ASIO instance with union masks, one Windows primary client, processed audio in app and headphones, coupled rate/reset handling, no raw echo. |
| ASIO input -> Windows primary + independently owned Windows monitor | Preserve unrelated output through ASIO reset with silent source; monitor-only changes keep primary continuous. |
| Windows input -> ASIO primary | Correct output clock authority and source drift conversion, including nominal mismatch. |
| ASIO A input -> ASIO B primary | Two independent driver objects/callbacks, no combined createDevice call; independent clock soak and busy-driver rollback. |
| One ASIO driver supplies input/primary/monitor | One open, one callback/frame counter, common rate/period, disjoint primary/monitor masks and fixed nominal SRC; overlap/conflicting formats rejected. |
| ASIO A/B plus third monitor driver | No hardcoded one-driver ceiling, callback-slot accounting, isolated failures and controlled shutdown. Use synthetic capacity fixtures and hardware where the third driver exists. |
| WASAPI shared/exclusive/low-latency and DirectSound, all role combinations | Correct exact endpoint resolution, native format/period rules and independent container selection; no accidental Windows alias double-open. |
| Driver already used by a DAW/VoiceMeeter; ASIO and WDM aliases in contention | Specific busy/resource error and exact rollback where possible; no owner-process termination or silent fallback. Test Windows exclusive preemption enabled and disabled, with the disclosed behavior. |
| ASIO control-panel rate/block change, reset/resync, device removal/reinstall | JUCE-managed reset produces one adapter transition, including restart without a preceding stopped callback; all attached roles update together. Exact reconnect with no duplicate probe/instance. |

Extend the two-hour hardware soaks to native ASIO -> VB-CABLE with headphones,
Windows -> ASIO, and two independent reference ASIO drivers. Test mixed nominal
rates and reset/busy cases; same-driver roles use their required common format.
Maintain the Windows-only monitoring/conversion tests as regressions. Wider-rate
8/16/32/88.2/192/384 kHz fixtures verify SRC/bounds/quality and actual hardware
where advertised. Driver limitations are documented per combination; they must
not be converted into a blanket prohibition on mixed backends.

## 9. Delivery and release gate

| Phase | Minimum change | Exit evidence |
| --- | --- | --- |
| A — Qualify transport/SRC | Existing native target: all five backend adapters, coalesced/multiple ASIO sessions, JUCE reset/probe/high-rate behavior, identity/ownership fixtures, rings/scheduler/controllers, streaming SRC audit/quality tests; pin bounds. | ASIO->Windows and reverse, ASIO A->B, dual-output mixed-rate paths, anti-alias, synthetic clocks, RT and ownership tests pass; required backend patches are reproducible. |
| B — Runtime/contracts | Reusable graph processor, worker, role adapters and bounded session collection, reset/probe/apply/reconnect handling and tagged trusted DTOs. | One VST pass, correct ASIO union masks/shared clocks, isolated versus coupled recovery, mixed-backend rollback and Direct regressions. |
| C — UI/persistence | Settings v3/preset v5, independent backend/device selectors, shared-session format UI, monitor controls, rate/profile/status and graph-sync/startup/presets/mocks. | Cross-backend UX, tagged migration/authorization and actionable resource errors. |
| D — Qualification | Cross-backend + dual-output mixed-rate soaks, driver ownership/reset/busy matrix, latency measurement, guidance and schema/notices publication. | Sections 8 and 8.1 evidence recorded, including two independent ASIO drivers; no custom driver needed. |

Seams remain `WindowsEndpointIdentity.*`, `AudioEngineDevice.cpp`,
`AudioEngineCallback.*`, `AudioEngineImpl.h`, `AudioEngineSession.cpp`, telemetry
headers/`AudioEngineTelemetry.cpp`; Rust `audio_config.rs`, `graph_policy.rs`,
`state.rs`, `commands.rs`, `presets.rs`, `settings.rs`, `bridge.rs`, `event_pump.rs`;
frontend `src/types.ts`, `src/audio/*`, device/settings/setup and I/O controls,
`useAudioSessionSync.ts`, and `graphUtils.ts`. Session signatures include rate,
monitor endpoint/map/profile and mode; live gain/mute changes must not reopen
clients. Extend the current singleton ASIO ownership/probe/capability/reconnect
seams for the bounded session collection; keep Direct's single-session fast path.
Preserve build support for all existing backend type factories. Update
`e2e/mocks/tauri-ipc.ts`; reuse existing test runners.

Implement shipping v3/v5 JSON schemas and mirror byte-for-byte to public
PatchTray/PatchTray. If adding qualified SRC, pin in CMake, check license and
regenerate notices with existing scripts. No dependency/runtime change in this
documentation task. Follow AGENTS.md's Node 22/build/unit/E2E/Cargo/CTest commands
during implementation. Keep Rust/C++ IDs aligned, trusted zero plugin limit
fail-closed, completion on `engine_poll_apply_result`, and `bridge.cpp` out of CMake.

Release requires A-D, including cross-backend routing, simultaneous monitoring
and nominal conversion. ASIO-to-Windows, Windows-to-ASIO and different-ASIO-driver
routing are required, not follow-ups. Additional input buses, arbitrary independently
processed outputs, unimplemented backend APIs, rates beyond the qualified 8-384 kHz
range and a PatchTray-owned driver remain future work.

## 10. References and evidence boundary

- [VB-CABLE](https://vb-audio.com/Cable/): playback input forwards to recording
  output, separately installed by the user.
- [Microsoft capture](https://learn.microsoft.com/en-us/windows/win32/coreaudio/capturing-a-stream)
  and [render](https://learn.microsoft.com/en-us/windows/win32/coreaudio/rendering-a-stream):
  directional buffer ownership; do not copy default-device selection/polling.
- [libsamplerate streaming API](https://libsndfile.github.io/libsamplerate/api_full.html):
  persistent state, consumed/generated counts, output/input ratio convention and
  smooth ratio transitions. Documentation is not proof of RT suitability for a
  chosen build; phase A audits/measures it.
- [Microsoft exclusive streams](https://learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams):
  endpoint ownership, sharing restrictions and format constraints.
- Checked pinned JUCE 8.0.14 sources and current `AudioEngineDevice.cpp`,
  `AudioEngineCallback.cpp`, graph/session lifecycle, Rust validation/persistence
  and frontend session sync. ASIO probe/reset/high-rate constraints are explicit
  in section 4.1; graph completion ownership moves with processing in section 4.
- Checked JUCE WASAPI/DirectSound directional opens, callback locking, interpolation
  and ResamplingAudioSource code. A near-unity interpolator alone is not a nominal
  downsampling solution; ResamplingAudioSource processing can lock and resize.

Clock policy, targets, gain/quality-selection process and bounds are PatchTray
design choices awaiting phase-A evidence. No dual-output transport, conversion,
or latency result is claimed implemented/measured by this document.
