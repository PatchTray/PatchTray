# Plugin Load and Parameter Discovery Responsiveness Plan

**Status:** Implemented candidate; quantitative real-plugin release gate open

**Updated:** 2026-09-07

**Scope:** VST3 graph construction, parameter discovery, metadata hydration,
native-to-frontend delivery, and the plugin-node loading experience

## Implementation checkpoint

The current worktree implements Waves 1–3: optimistic six-cell skeletons, one
globally budgeted controller scheduler, visible-first hydration, a bounded
value-only metadata worker, generation-scoped snapshot/delta delivery, the
frontend catalog/value split, token-correlated pre-identity requests, staged
graph construction, and timeout cancellation through the Rust/C++ boundary.

The JUCE message loop now runs on a dedicated engine-owned thread, separate
from Tauri/WebView2. JUCE/COM initialization, plugin creation, controller calls,
native editors, and final destruction stay on that thread. Plugin editors are
independent JUCE windows with native title bars: no cross-thread parent/owner
HWND relationship, Tauri titlebar webview, or synchronous resize FFI remains.
Open/focus/close requests use the command queue. Shutdown joins the control
thread, stops the JUCE loop, and destroys native owners on their original thread;
updater teardown waits on its background worker rather than Tauri's UI thread.

The prior shared-loop pacing fix still froze the user's graph during preset
changes. Pacing cannot split an indivisible vendor call. Dedicated JUCE dispatch
isolates that blocking work from the graph window; it does not make plugin
editors responsive during a blocked vendor call or isolate plugin crashes.

A live capture of the previous build confirmed its Tauri main thread inside
`Pigments -> VST3ComponentHolder::initialise -> createPluginInstance ->
GraphBuildJob::create_current_plugin`. Repeated preset loading also reproduced a
Neural DSP message-callback crash in both the previous and dedicated-thread
builds. Retaining the exact description on each hosted instance and reusing it
while that module is live avoids the repeated destructive description probe;
metadata is also reused within an unpublished candidate with duplicate modules.
This is not a persistent path/mtime cache. The native regression checks class
identity, fresh replacement instances, and rescanning after active owners vanish.

Desktop acceptance with temporary five-second creation delays completed preset
reloads with editors closed and with the Neural DSP editor open. Graph zoom and
minimap panning remained interactive during those delays. The automation's node
drag only selected nodes, so manual node-drag acceptance remains unconfirmed.
The temporary delay is removed from the source. The dedicated-thread native
regression separately verifies host WM_TIMER dispatch and command/event progress
during two-second creation stalls with and without an independent editor.

Verification for the thread-isolation change on 2026-09-07 passed the production
frontend build, 283 Rust library cases (5 ignored), and all 160 native cases,
including 50 graph/discovery audit cases. The real desktop checks above supplement
those suites; they do not close the full quantitative release gate below. The
final release executable also passed startup, native Neural DSP editor open/close,
and another preset reload; the original instruments preset was left running and
synced at 48 kHz / 128 samples.

Graph construction and parameter discovery now share an engine-owned Windows
`WM_TIMER` work queue. Continuous `callAsync` reposting did not guarantee a turn
for hardware input or paint: posted Windows messages have higher priority.
The shared queue batches cheap continuations for up to 4 ms or 64 callbacks,
then rearms a 10 ms native timer. It is idle when there is no work. Discovery
retains its per-slice 2 ms target and vendor-call checks; the shared budget is
checked between complete slices. One indivisible plugin call can still overrun.

Plugin description lookup, instance creation, each capability query,
configuration, preparation, and activation are separate continuation steps.
Synchronous compatibility callers use the same creation state machine without
yielding. Development `plugin-create timing` records identify each creation
step's duration. Native regression coverage uses a real Windows timer heartbeat
(not a posted JUCE callback), checks supersession at every creation step, and
checks that shutdown releases queued owners without another dispatch.

Automated correctness gates cover atomic snapshot ordering, zero full-catalog
hydration replay, stale generation/value rejection, queue pressure, worker and
scheduler shutdown, graph supersession at every yield stage, rollback, and
exactly-once apply completion. Development diagnostics now expose skeleton
paint, scheduler wait/turn, individual vendor-call maximum, worker queue/run,
serialization payload, plugin-mutex, and native-to-frontend transport timings.

Final automated verification on 2026-08-09 passed the production frontend
build, 16 focused catalog/coordinator unit cases, 44 discovery-related browser
flows, 268 Rust library cases (5 hardware-dependent cases ignored), and the
complete native executable: 44/44 graph/discovery audit cases plus every
endpoint, split-session, device, cadence, apply-result, and arrival suite.

Two release gates remain deliberately open:

- run the stated small/medium/huge and 1/4/16-node matrix on the agreed machine
  and record p95/p99 results; automated tests prove the contracts, not the
  machine-specific latency targets;
- add a process-local description cache only after the robust package
  fingerprint and selected VST3 class UID are transported into the native graph
  request. A top-level path/mtime cache is explicitly rejected as unsafe.

## Executive decision

PatchTray must continue honoring the VST3 requirement that `IEditController`
work runs on the message/UI thread. Responsiveness will therefore come from
keeping JUCE on its own consistent UI thread, with cooperative pacing within
that loop and asynchronous transport to the independent Tauri graph window.

The implementation has four parts:

1. Show a six-slot parameter skeleton optimistically, before native plugin load
   or discovery can block a paint.
2. Route all cooperative controller work through one fair, globally budgeted
   message-thread scheduler. Discover the catalog first and hydrate only visible
   or explicitly requested parameters; heuristic probes run last.
3. Publish one generation-scoped catalog snapshot, then small metadata deltas.
   Pure curation and JSON serialization run on a dedicated bounded worker, not
   on the message thread or the engine control thread.
4. If instrumentation shows plugin construction is still a material source of
   multi-plugin freezes, convert graph compilation into a continuation that
   creates or restores at most one plugin operation per message-loop turn while
   preserving the existing atomic publication boundary.

This design removes host-created long stalls and repeated full-catalog work. It
cannot interrupt one third-party plugin call that itself blocks for seconds.
The dedicated loop protects graph input from that blocked call; recovery from
a permanently hung or crashed plugin still requires out-of-process hosting.

## Baseline at design time

The current worktree already has useful foundations:

- `ParameterDiscoveryJob` performs catalog, curation, and hydration phases and
  checks exact `PluginHandle` identity between message-thread slices.
- Each job currently owns its own 8 ms / 1,024-operation budget and reposts
  itself. Multiple jobs can therefore consume approximately `job count × 8 ms`
  before the UI gets useful time.
- The catalog pass performs several plugin/controller calls per entry before
  checking its budget. Curation is an unsliced call.
- Initial discovery hydrates every curated parameter, up to 30. A continuous
  parameter can perform a resumable 101-point lying-discrete probe.
- Kind 22 capabilities and kind 13 parameters are queued as one authoritative
  pair. Kind 13 is currently the sole success/completion event and hydration
  re-emits the complete catalog.
- The frontend maps the complete descriptor array back into React Flow node
  data, compares the whole list, and seeds `parameterStore` from every catalog.
- The request coordinator assumes every hydration request returns a full
  catalog and that one kind 13 event settles every outstanding request.
- The node UI already has an external per-node discovery lifecycle store and
  per-slot partial-hydration states, but the initial empty area is a status row
  rather than a stable six-control skeleton.
- Graph candidates are compiled synchronously on the message thread and then
  published atomically under the existing session-generation, callback, and
  plugin ownership locks.

The plan evolves those contracts rather than replacing them wholesale.

## Outcome and measurable exit criteria

### User-visible outcome

- A newly inserted or restored plugin node paints its parameter-grid skeleton
  without waiting for graph apply, plugin construction, or parameter discovery.
- The window remains movable and existing controls remain usable between
  third-party plugin calls.
- Basic controls replace skeleton cells as soon as the curated catalog exists.
- Option labels and other expensive metadata fill in without replacing the
  entire catalog or reverting a value the user has already changed.
- Catalog failure and per-parameter enrichment failure remain retryable and do
  not hide metadata that has already succeeded.

### Performance targets

All timing targets are measured in development builds with the matrix defined
under Verification.

| Metric | Required result |
| --- | --- |
| Optimistic insert/request to skeleton paint | p95 at or below 100 ms; must not await a native event |
| Scheduler-controlled message-thread turn | p99 at or below 4 ms and hard host budget at 8 ms, excluding the duration of one indivisible vendor call |
| Multi-plugin graph construction | At least one message-loop turn between plugin create, state-restore, or reset operations |
| Initial catalog traffic | Exactly one kind 13 snapshot per catalog revision |
| Hydration traffic | Zero kind 13 full-catalog emissions; delta cost is proportional to changed IDs |
| Message/control-thread serialization | No catalog JSON serialization on either thread |
| Plugin ownership critical section | p99 below 2 ms in the synthetic huge-catalog case |
| Frontend hydration handling | No whole-catalog parse, `paramListsEqual`, or React Flow node-array remap |

Every observed UI gap must be attributable to either a measured single vendor
call or a defect. The instrumentation reports both separately so a long plugin
call cannot be hidden inside a generic phase timer.

### Correctness invariants

- No `IEditController` call moves off the UI/message thread.
- The audio callback and immutable graph-publication mechanism are untouched.
- The previously active graph remains live until a complete candidate is
  published atomically.
- Every accepted apply transaction still completes exactly once.
- A superseded graph candidate can never publish or mutate the current cache.
- Replacement/deletion invalidation wins over stale snapshots, worker results,
  deltas, and parameter values.
- Queue pressure never produces half of the capabilities/catalog pair.
- A discovery delta never overwrites a current value in `parameterStore`.
- Hosted plugin/controller destruction occurs on the required message thread.

## Explicit non-goals

- Calling any controller method concurrently or from a worker thread.
- Interrupting a single plugin constructor, state restore, or controller call.
- Out-of-process plugin hosting or crash isolation.
- A binary event protocol.
- Persistent parameter catalogs across application launches in the first
  release.
- Raising discovery operation caps as a responsiveness strategy.

## Target architecture

```text
React insert/load
    |
    +-- synchronously mark plugin pending --> six-slot skeleton paints
    |
    +-- apply/request command
            |
            v
      engine control plane
            |
            v
  message-thread work scheduler -------------------------------+
    |             |                    |                        |
    |             |                    |                        |
 graph build   catalog reads     requested hydration      idle probes
 continuation  (round-robin)     (visible/restored)       (101/taper)
    |             |                    |                        |
    +-------------+--------------------+------------------------+
                                  IEditController calls stay here
                                   |
                                   v
                        value-only metadata snapshot
                                   |
                                   v
                       bounded metadata worker
                         curate + serialize
                                   |
                                   v
            kind 23 + kind 22 + kind 13 atomic snapshot batch
                         kind 24 metadata deltas
                                   |
                                   v
                    generation-aware catalog store
                         + separate value store
```

### Message-thread work scheduler

Add one engine-owned scheduler instead of allowing every discovery job to post
and consume an independent time budget.

Required behavior:

- At most one scheduler callback is posted at a time.
- The scheduler has one total 2 ms target budget per normal turn and an 8 ms
  hard host-work ceiling. Both are development-tunable constants.
- Budget is checked after every vendor call. A call may overrun the budget, but
  after an overrun the scheduler yields immediately.
- Jobs are round-robin within a priority class and age upward so a large plugin
  or a stream of new requests cannot starve another node.
- Priority order is:
  1. cancellation, invalidation, and already-serialized delivery retries;
  2. graph-build continuations and visible/restored parameter hydration;
  3. base catalog discovery;
  4. speculative lying-discrete and taper probes.
- Catalog entry construction becomes a resumable cursor. It must not hide four
  controller/plugin calls behind one post-call budget check.
- Curation may not remain one unbounded message-thread function call. It is
  transferred as value-only work to the metadata worker.
- `ParameterDiscoveryJob::start()` always enqueues; it never invokes its first
  slice inline.
- Thread-safe hydration admission appends IDs to an existing job and wakes the
  scheduler without posting one callback per request.
- Exact hosted-instance identity is checked before a quantum and immediately
  after every indivisible third-party call.

The scheduler API should be general enough for the later graph-build
continuation, but Wave 1 only migrates discovery work.

### Hydration policy

Catalog discovery and metadata enrichment are separate products:

- **Catalog:** stable ID, titles, units, flags, step count, default value,
  metadata-derived widget/taper, curation flag, and an initial value seed.
- **Fast enrichment:** known discrete option enumeration and formatting needed
  by controls that are visible or restored.
- **Deep enrichment:** heuristic lying-discrete and unknown-unit taper probes.

Initial discovery does not hydrate all 30 curated parameters. It admits:

- the first visible six curated parameters;
- IDs present in restored `paramPages`;
- IDs explicitly selected in the inspector/configuration UI.

Deep enrichment is lower priority and must never delay publication of the base
catalog. Page changes request the newly visible IDs. Duplicate, already
hydrated, pending, malformed, and unknown IDs retain the current bounded and
deduplicated behavior.

## Identity and event contract

### Identity tuple

Every parameter-discovery payload carries:

```text
(node_id, plugin_generation, catalog_revision)
```

- `plugin_generation` is a monotonic 64-bit ID allocated when a hosted plugin
  instance is created. Reusing the same handle preserves it; replacement gets a
  new value. It crosses JSON as a decimal string so JavaScript never loses
  integer precision.
- `catalog_revision` increments whenever that instance's base parameter catalog
  is invalidated and rebuilt.
- Targeted hydration requests include the generation and revision learned from
  the snapshot. A mismatch is settled as stale and never applies to the new
  plugin.

The frontend accepts a delta only when its complete identity tuple equals the
installed snapshot. An invalidation clears state only when it matches the
currently installed identity, so a late invalidation for an old plugin cannot
erase a newer snapshot.

Before a snapshot exists, identity alone cannot distinguish a queued event for
a deleted node from a new plugin that reused the same node ID. Every base
request therefore also carries a frontend-issued canonical nonzero decimal
`request_token`. Native echoes it on catalog `discovering`, catalog error, and
pre-identity invalidation events. The frontend accepts those events only when
the token matches its current request, then installs the exact generation and
revision from `discovering`. Reset, deletion, replacement, and accepted
invalidation revoke the token before a new request is issued. The token is a
pre-identity correlation guard, not a replacement for the identity tuple used
by snapshots, deltas, settlements, invalidations, and live parameter values.

### Kind 13: catalog snapshot

Kind 13 remains `EVENT_PLUGIN_PARAMS`, but becomes a once-per-revision snapshot:

```json
{
  "schema_version": 2,
  "node_id": "plugin-node",
  "plugin_generation": "42",
  "catalog_revision": 1,
  "params": [
    {
      "id": 7,
      "title": "Gain",
      "shortTitle": "Gain",
      "units": "dB",
      "defaultValueNormalized": 0.5,
      "currentValueNormalized": 0.62,
      "currentValuePlain": "",
      "stepCount": 0,
      "unitId": 0,
      "unitName": "",
      "flags": 1,
      "widgetType": "knob",
      "taper": "log",
      "discreteOptions": [],
      "isModulated": false,
      "modDepth": 0,
      "isCurated": true,
      "isHydrated": false
    }
  ]
}
```

Kind 22 capabilities includes the same identity tuple. Catalog `discovering`
with the matching request token, kind 22, and kind 13 are queued as one atomic
ordered batch. A cached-catalog request may re-deliver the same snapshot only
when the frontend explicitly has no matching revision; a hydrate-only request
never does.

Snapshot values are seeds, not updates. The frontend writes them only when the
corresponding `parameterStore` key is absent.

### Kind 24: metadata delta

Reserve kind 24 as `EVENT_PLUGIN_PARAM_METADATA`. Rust forwards it on
`plugin-param-metadata`.

```json
{
  "schema_version": 1,
  "node_id": "plugin-node",
  "plugin_generation": "42",
  "catalog_revision": 1,
  "patches": [
    {
      "id": 7,
      "widgetType": "knob",
      "taper": "log",
      "discreteOptions": [],
      "isHydrated": true,
      "valueSeed": {
        "normalized": 0.62,
        "plain": "-3.0 dB"
      }
    }
  ]
}
```

Rules:

- Patches contain only enrichment-owned fields plus an optional value seed.
- They never replace identity, ordering, title/default metadata, or curation.
- A delta never calls `parameterStore.update`.
- `valueSeed` initializes a missing key. If a key already exists, its plain text
  may be filled only when the stored normalized value still equals the sampled
  normalized value and its plain text is empty.
- Completed patches are batched per scheduler turn, capped by both a small
  parameter count and the existing event payload limit.
- The base snapshot is queued before any delta for its revision.

### Kind 23: lifecycle and settlement

Kind 23 remains the small lifecycle/error channel. Its successful events do not
carry descriptors.

```json
{
  "node_id": "plugin-node",
  "plugin_generation": "42",
  "catalog_revision": 1,
  "status": "settled",
  "phase": "enrichment",
  "settled_param_ids": [7],
  "unknown_param_ids": [],
  "failed_param_ids": []
}
```

Allowed states are:

- `discovering` with phase `catalog` or `enrichment`;
- `settled` for enrichment IDs, including unknown IDs so the coordinator can
  release them;
- `error` with scope `catalog` or `enrichment`;
- `invalidated` for an exact identity tuple.

Kind 13 settles the base catalog request. Kind 24 plus kind 23 settlement clears
only the corresponding hydration IDs. Enrichment errors leave the base catalog
ready and expose retry only for failed controls.

### Ordering and queue pressure

- Catalog `discovering`, capabilities, and the base snapshot use one
  all-or-nothing queue insertion.
- Serialization happens once. Queue-pressure retries retain the serialized
  payload and do not repeat discovery, curation, or serialization.
- Deltas are queued only after successful base-pair insertion.
- Deltas are authoritative and retry on queue pressure. A delta and its
  settlement are inserted as one ordered batch, or neither is inserted.
- Settlement is queued after all deltas for the corresponding IDs and can never
  release an ID whose patch was rejected.
- Permanent oversize failure uses the existing guaranteed-small terminal error
  path and leaves no coordinator request pending forever.
- Invalidation prevents not-yet-queued worker results from being delivered.
  Already queued stale data is harmless because the frontend identity guard
  rejects it.

## Metadata worker

Add one engine-owned, bounded worker for pure value work:

- deterministic curation over completed descriptor values;
- construction of immutable serialization snapshots;
- direct UTF-8 JSON serialization for snapshots and delta batches.

The worker never receives an `IEditController`, `AudioPluginInstance`,
`PluginHandle`, graph owner, or callback-owned object. Work items carry copied
strings/primitives, the identity tuple, and a cancellation token. Completion is
posted back to the message-thread scheduler, which rechecks identity before
committing or delivering.

The queue is bounded by plugin-node limits. Shutdown stops admission, cancels
queued items, joins the worker, and then destroys engine owners. A stale or
cancelled result is dropped without touching the plugin cache.

During migration, development builds serialize through both the old and new
paths and compare parsed JSON values. Tests require semantic equality, correct
escaping, finite-number handling, field bounds, and payload limits; property
order is not a permanent API guarantee.

## Frontend runtime model and UX

### Catalog store

Add a `pluginParamCatalogStore` beside `pluginParamDiscoveryStore` and
`parameterStore`.

Per-node state contains:

```ts
type PluginParamCatalogState = {
  identity?: {
    pluginGeneration: string;
    catalogRevision: number;
  };
  status: "absent" | "pending" | "ready" | "error";
  orderedIds: number[];
  byId: ReadonlyMap<number, ParamDescriptor>;
  revision: number;
  error?: string;
};
```

- Installing a kind 13 snapshot builds the order/map once and seeds only absent
  parameter values.
- Applying kind 24 clones only changed descriptors and ignores stale identities.
- Delta batches notify only subscribers for that plugin node.
- Runtime descriptors move out of React Flow node data. Persisted `paramPages`
  remain arrays of parameter IDs in node data.
- `PatchNode`, `SemanticNodeInspector`, `GraphZoomContext`, graph-editor page
  actions, preset cleanup, and removal cleanup use the store hook or an
  imperative snapshot getter.
- `useEngineEvents` no longer maps the full node array for catalog or hydration
  events, and `paramListsEqual` leaves this event path.

The legacy optional `node.data.params` field may be read during one migration
release, but it is not written after the store becomes authoritative.

### Discovery/request coordinator

Split the current single pending concept:

- `catalogRequestInFlight` ends when a matching kind 13 snapshot arrives.
- `pendingHydrationIds` ends per ID when a matching delta or settlement arrives.
- `hydratedIds` is scoped to the exact identity tuple.
- Base requests omit identity when no snapshot is known.
- Hydration requests must include the current identity tuple.
- Replacement, deletion, preset teardown, and session teardown clear exact
  identity-scoped knowledge without deleting staged requests for an incoming
  replacement.

### Skeleton and control transitions

- Mark catalog state pending synchronously when a plugin node is inserted or a
  preset request is staged, before invoking native apply/discovery.
- Render six stable cells with the final 2×3 dimensions. Avoid a single status
  row that changes card height when controls arrive.
- Skeletons are presentation-only and do not expose fake parameter IDs or
  interactive ARIA controls.
- Keep one polite `role="status"` announcement for catalog discovery and the
  existing `role="alert"` retry contract for catalog failure.
- When the snapshot lands, replace available cells in place. A descriptor with
  incomplete enrichment renders a safe metadata-derived control and a subtle
  local loading treatment.
- Delta application may change a control from the safe fallback to a discrete
  control, but it preserves focus when possible and never resets its live value.
- Enrichment failure is shown on only the affected slot; already usable controls
  remain usable.
- Empty kind 13 snapshots retain the current `no parameters discovered` state.

## Delivery plan

### Wave 0 — Baseline and design freeze

#### W0a: Native instrumentation

Add development-only metrics through the existing diagnostics infrastructure:

- graph parse/validate, description lookup, instance creation, state restore,
  reset, candidate finalization, and publication durations;
- message-loop heartbeat delay while apply/discovery is active;
- catalog/controller call duration, queue wait, active work time, slice count,
  max scheduler turn, max indivisible vendor call, and queue depth;
- curation/serialization worker queue and execution time;
- plugin mutex acquisition, hold time, and bytes copied while held.

#### W0b: Transport and frontend instrumentation

- Native enqueue to Rust poll to Tauri emit latency and payload bytes by kind.
- Separate frontend JSON parse, catalog-store apply, delta apply, and React paint
  measurements.
- A first-skeleton performance mark set at optimistic pending and completed by a
  rendered-cell layout effect. Marks are cleared after measurement.

#### W0c: Design gate

Freeze and review:

- scheduler API, fairness, cancellation, and shutdown ownership;
- identity tuple and all kind 13/23/24 schemas;
- atomic base-pair and invalidation ordering;
- value-seed rule;
- `GraphBuildJob` state machine, apply cancellation, rollback, and exactly-once
  completion behavior;
- description-cache fingerprint and invalidation rules.

**Gate:** Capture the small/medium/huge and 1/4/16-node baseline. Schema fixtures
and state diagrams are approved before behavioral implementation begins.

### Wave 1 — Immediate responsiveness without a protocol rewrite

#### W1a: Optimistic six-slot skeleton

Update request staging and plugin-node/inspector presentation so pending is set
before native work and the final grid geometry paints immediately. Preserve
existing status/alert semantics and retry behavior.

#### W1b: Global discovery scheduler

Introduce the scheduler, migrate `ParameterDiscoveryJob` away from self-posting,
make catalog reads resumable at vendor-call boundaries, and remove the inline
first slice. Keep the existing terminal full-catalog protocol during this
subwave so scheduling can be verified independently.

#### W1c: Reduced initial hydration

Change the initial union from all 30 curated parameters to visible six plus
restored/explicit IDs. Put lying-discrete and unknown-unit taper probes into the
lowest priority class. Update native call-count tests.

**Gate:** Skeleton target passes; multi-node discovery demonstrates global
fairness; max host-controlled turn meets budget; existing catalog correctness,
coalescing, retry, invalidation, and queue-pressure tests remain green.

### Wave 2 — Progressive snapshot and enrichment deltas

Wave 2 is sequential at the protocol boundary. Engine, Rust, and frontend may
use schema fixtures in parallel only after W0c freezes them.

#### W2a: Identity and metadata worker

- Allocate hosted-instance generations and catalog revisions.
- Add the bounded metadata worker and ownership-safe shutdown.
- Move curation and snapshot serialization to it.
- Add the direct UTF-8 serializer in shadow-comparison mode, then switch after
  semantic-equivalence tests pass.

#### W2b: Engine snapshot/delta lifecycle

- Commit and deliver the base capabilities/catalog pair after curation, before
  hydration.
- Do not admit delta delivery until the base pair has been queued.
- Emit batched kind 24 patches as requested IDs complete.
- Emit small kind 23 settlement/error events.
- Retain already-serialized data across queue-pressure retries.
- Remove full-catalog emission from hydrate-only commits.

#### W2c: Rust transport

- Pin kind 24 and route it to `plugin-param-metadata` without generic duplicate
  delivery.
- Preserve FIFO collection order and add latency/payload metrics.
- Update event classification and backgrounding tests; metadata events are
  authoritative UI state and are never background-dropped.

#### W2d: Frontend store and coordinator

- Install the generation-aware catalog store and migrate descriptor consumers.
- Parse kind 13 once; patch kind 24 by ID.
- Split base-request and hydration-ID settlement.
- Add `parameterStore.initializeIfAbsent` and conditional plain-text seeding.
- Delete the hydration path's whole-list comparison and React Flow node remap.

**Gate:** One kind 13 per revision, zero kind 13 hydration replays, stale delta
and stale value tests pass, and controls fill progressively in e2e coverage.

### Wave 3 — Staggered graph construction, only when baseline justifies it

Convert synchronous candidate compilation into a heap-owned `GraphBuildJob`.
This is not a loop with `callAsync`; it is an explicit continuation retaining
all candidate state across turns.

Required stages include:

1. parsed/validated request and previous-session snapshot;
2. MIDI required-source union;
3. per-node candidate cursor;
4. plugin description/reuse decision;
5. plugin creation;
6. state restoration;
7. reset/capability validation and candidate insertion;
8. candidate buffers/routes/finalization;
9. the unchanged atomic publication boundary;
10. post-publication invalidation/editor close/MIDI reconciliation;
11. failure, supersede, cancellation, and rollback cleanup.

Rules:

- Creation, state restore, and reset are distinct scheduler quanta. Cheap
  quanta may share a bounded batch; no subsequent quantum runs in that batch
  after the budget is exhausted. The next native timer allows input and paint
  to run first.
- Generation is checked before and after each third-party operation.
- The old graph and its MIDI sources remain valid throughout candidate build.
- Unpublished plugin owners and controllers are released on the message thread.
- A newer apply cancels the previous job at its next checkpoint.
- Shutdown and timeout call the same exactly-once completion path.
- The existing final session-generation/callback/plugin-lock publication section
  remains the sole point where the active graph changes.

Add apply progress for diagnostics and UX. Replace the fixed one-shot timeout
behavior with an explicit cancellation handshake: a timeout marks the apply
transaction cancelled; when an indivisible plugin call returns, the job observes
that cancellation before publication. Progress may extend the overall deadline,
but lack of progress still trips the watchdog.

#### Plugin description cache

Cache resolved `PluginDescription` values using:

```text
canonical package path
+ existing package fingerprint
+ selected VST3 class UID
+ plugin-format/discovery schema version
```

Do not use top-level `path + mtime` as the authority because VST3 bundles can
change internally without changing the directory timestamp. Reuse the existing
probe fingerprint, pass it through the plugin-catalog/graph request into the
native cache key, keep the cache process-local initially, and invalidate on
rescan, fingerprint mismatch, or schema change.

**Current decision:** the continuation is implemented; the description cache is
deferred until that fingerprint/class-UID transport exists. Repeated loads still
pay description lookup, but the work is isolated to a measured continuation
quantum and no unsafe cache can return the wrong VST3 class.

**Gate:** Graph supersede is tested at every yield point; active graph and MIDI
state remain unchanged on failure; exactly one apply result is produced; the
measured multi-plugin UI gap improves enough to justify retaining the change.

### Wave 4 — Optional measured optimizations

Only pursue items supported by Wave 0/1/2 measurements:

- Return core parameter metadata from the existing child probe and cache it by
  package fingerprint.
- Wake the Rust event pump on authoritative push if pump latency is material.
- Prefetch metadata after plugin publication when no interactive discovery work
  is pending.
- Remove proven redundant wrapper calls.
- Tune scheduler budgets downward or operation batching upward while preserving
  the heartbeat target.

Out-of-process hosting remains a separate architecture project.

## Ownership and sequencing

Parallelize only genuinely disjoint work:

- Wave 0 native, Rust/frontend instrumentation, and written design can proceed
  in parallel.
- Wave 1 UI skeleton work can proceed beside the native scheduler. Scheduler and
  hydration-policy changes are sequential because both own the discovery state
  machine.
- Wave 2 schema is frozen first. Native protocol, Rust routing, and mocked
  frontend store tests may then proceed in parallel, followed by integration.
- Wave 3 has exclusive ownership of graph/apply lifecycle files. Do not combine
  it in parallel with another `AudioEngineImpl` lifecycle refactor.

Shared-header changes are landed in small contract commits before implementation
commits. Each wave gets a correctness review and measured gate; final review is
not the first time lifecycle assumptions are checked.

## Verification matrix

### Workloads

| Dimension | Cases |
| --- | --- |
| Parameter count | 32, 512, maximum accepted count |
| Concurrent plugin nodes | 1, 4, 16 |
| Controller behavior | fast; fixed sub-millisecond call delay; one slow call; failed/empty strings; hostile step counts |
| Graph behavior | reuse; new instance; state restore; replacement; deletion; supersede at every continuation stage |
| Event pressure | normal; queue pressure and retry; permanent oversize |
| Frontend lifecycle | insert; preset restore; page change; knob move during enrichment; delete/reuse node ID; retry; teardown |

The synthetic matrix is mandatory and deterministic. Representative real
small/medium/huge plugins are recorded as an additional manual benchmark, not
as the only regression signal.

### Native tests

- Global scheduler budget, one-post invariant, round-robin fairness, priority
  aging, and immediate yield after a slow call.
- Catalog cursor resumes at every controller-call step without duplicates or
  omissions.
- Only visible/restored IDs are initially hydrated; late and duplicate IDs still
  coalesce exactly once.
- Base snapshot precedes every delta and settlement event.
- Hydration never emits kind 13.
- Stale worker completion, delta, retry, and invalidation are suppressed by the
  exact identity tuple.
- Queue pressure retains the atomic pair and serialized retry payload.
- Worker shutdown/cancellation releases no plugin object off the message thread.
- Graph-build continuation preserves apply atomicity, rollback, MIDI source
  reconciliation, supersede, and exactly-once completion.

### Rust tests

- Kind 24 typed routing has no duplicate generic event.
- Background mode never drops catalog, delta, lifecycle, or invalidation state.
- Enqueue/poll/emit timing instrumentation does not alter production payloads.
- Apply timeout cancellation cannot allow a late graph publication.

### Frontend unit tests

- Snapshot install and exact-generation delta merge.
- Old generation/revision snapshot, delta, settlement, and invalidation ignored.
- Base request settles at snapshot; individual hydration IDs settle separately.
- Unknown/failed IDs are released and retryable.
- A knob move before a delta cannot be reverted by either snapshot or value
  seed.
- Delta application changes only targeted descriptors and does not remap the
  React Flow node array.
- Store teardown is bounded across delete/undo/preset churn.

### End-to-end tests

- Skeleton paints before apply completion and preserves the 2×3 geometry.
- Node movement, bypass, and unrelated controls work while discovery is pending.
- Skeleton to core control to enriched control transition.
- Restored off-page assignments request only their IDs.
- Catalog failure retains alert/retry semantics; enrichment failure is local.
- Empty catalog, replacement, deletion, and same-ID reuse.
- User movement between snapshot and delta preserves the user value.

## Rollout and rollback boundaries

- Keep instrumentation development-only.
- Land Wave 1 independently; it provides UX benefit without changing the wire
  protocol and is the first rollback boundary.
- Land Wave 2 as one bundled native/Rust/frontend schema version. The desktop app
  ships these layers together, but parsers still reject unsupported versions
  safely.
- Keep the old serializer available only during shadow validation, then remove
  it after equivalence and performance gates pass.
- The candidate worktree uses staged graph construction as its single apply
  path because the complete supersede/rollback suite passes. Do not ship that
  path until the real-plugin matrix also passes; if a temporary benchmarking
  flag is introduced, remove it before release rather than keeping two apply
  architectures.

## Final release gate

Release only when:

- every quantitative target above passes on the agreed benchmark machine;
- the audio callback diff is empty except for test/diagnostic declarations that
  cannot execute on it;
- apply atomicity, exactly-once completion, and invalidation ordering pass under
  forced races;
- one catalog snapshot plus deltas is proven by event-count assertions;
- the stale-value regression is covered at native/frontend/e2e boundaries;
- no worker or scheduler callback can outlive engine shutdown;
- representative problematic plugins show the expected UX improvement, with any
  remaining long gap identified as one measured indivisible vendor call.
