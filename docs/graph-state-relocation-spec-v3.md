# PatchTray Graph State Relocation Specification

**Status:** Implemented (2026-08-12)
**Date:** 2026-08-11
**Version:** 3.0
**Applies to:** PatchTray desktop — Tauri 2 + React 19 frontend (`src/App.tsx`, `src/app/hooks/useGraphEditor.ts`, `src/components/GraphCanvas.tsx`)
**Scope:** Frontend graph-state ownership only. No Rust, C++, preset schema, or IPC contract changes.

**Cross-references:**

- [`live-performance-gap-roadmap.md`](live-performance-gap-roadmap.md) — responsiveness under load is a live-performance requirement; this document addresses the graph-editing half of it.
- [`plugin-parameter-discovery-ux-plan.md`](plugin-parameter-discovery-ux-plan.md) — establishes the external-store pattern (`useSyncExternalStore` + revision counter) reused here.

**Normative language:** MUST, MUST NOT, SHOULD, SHOULD NOT, and MAY are used per RFC 2119. Where a requirement names an existing file, that file is the implementation anchor; where it names a new module, the name is a suggestion implementers MAY rename.

---

## 1. Problem statement

Dragging a node in the graph canvas is visibly choppy on power-constrained CPUs. Panning the same canvas, with the same nodes, edges, and paint cost on screen, is smooth.

The asymmetry is structural:

| Gesture | Path per pointer move | App renders per move |
| --- | --- | --- |
| Pan | d3-zoom writes one `transform` to `.react-flow__viewport`; React is never involved | **0** |
| Node drag | `onNodesChange` → `setNodes` in `useGraphEditor` → App rerenders → React Flow reconciles | **2** |

`useGraphEditor` is called by `App`, so the `nodes` state it owns lives in App's fiber. Every pointer move of a drag therefore re-executes App's entire render body — roughly a hundred hook calls, dependency comparisons, and construction of the full element tree — sixty times a second, plus React reconciliation.

### 1.1 Measurements

All figures: Chromium via CDP at `Emulation.setCPUThrottlingRate = 6` (emulating a ThrottleStop Power-saver profile), 50 synthetic pointer moves, Playwright tracing disabled, a 250-entry plugin library, measured with `Performance.getMetrics`.

> Playwright's trace snapshotter walks the whole DOM on every action and inflates wall time roughly 3x. Drag benchmarks MUST pass `--trace=off`.

| Configuration | Drag `ScriptDuration` | App renders |
| --- | --- | --- |
| Before the 2026-08-11 optimisation pass | ~866 ms | 98 |
| After that pass (current `main` working tree) | **~450 ms** | 98 |
| Pan, for reference | **~150 ms** | 0 |
| After graph-state relocation (2026-08-12, three repeat runs) | **199–215 ms** | **0** |

The post-relocation pan reference on the same machine was 104–110 ms. The drag
therefore meets the controlled absolute target of ≤225 ms; the ratio remains
about 1.9–2.0× because moving a node also updates controlled node state and
connected edge geometry, while pan changes one viewport transform.

Drag cost is flat from 5 to 24 plugins (~450–460 ms), so the remaining cost is not per-node work; it is the fixed cost of rendering App twice per pointer move.

Already eliminated in the preceding pass, and therefore not part of this proposal: per-move `PatchNode` rerenders (verified 0), `Sidebar` subtree rerenders (verified 0 prop changes), Tauri MIDI-learn listener re-subscription (verified 0 runs), routing/reachability effect execution (verified 0 runs), and marching-ants edge animation during gestures.

### 1.2 Goal

Make a node drag cost what a pan costs: **zero App renders per pointer move**, with graph-position reactivity contained inside the canvas subtree.

### 1.3 Non-goals

- Changing what a preset stores or any persisted schema.
- Changing React Flow's controlled-mode contract.
- Virtualising the plugin library list.
- Reducing paint or compositing cost.
- Separately diagnosing the second current App render per move (§7.3); removing App from the drag path makes it irrelevant.

---

## 2. Why cheaper fixes do not solve the problem

Two alternatives were considered and rejected on evidence.

**Memoising App's children further.** `GraphCanvas`, `PatchNode`, `Sidebar`, `Header`, and `StatusBar` are memoised and verified to bail out during a drag. The residual ~450 ms is App's own body executing, which child memoisation cannot prevent.

**Throttling position updates to App state.** React Flow in controlled mode renders node positions from the `nodes` prop. Dropping or coalescing position changes makes the dragged node visibly lag the cursor.

The remaining lever is to stop App from owning the state that changes on every pointer move.

---

## 3. Call-site inventory

The refactor's feasibility rests on this inventory, taken from the current working tree by reading every `nodes`/`edges` reference in `src/App.tsx`, every consuming hook, and `useGraphEditor`'s internal effects.

Categories are roles, not partitions. For example, `useIoNodes` reads reactively and writes a ref, while `usePresets` fingerprints on demand and writes refs during load and rollback. Phase 4 (§5) MUST use this section as its migration checklist, and the completion greps in §8 MUST catch future call sites added after this inventory was written.

### 3.1 Category R — imperative ref readers

These consume `nodesRef` / `edgesRef` and do not require a full-graph React subscription. They continue through getter-backed compatibility objects during migration and use store getters after cleanup.

| Consumer | Consumes |
| --- | --- |
| `useEngineEvents` | `nodesRef`, `setNodes` |
| `useGraphCommands` | `nodesRef`, `edgesRef`, `setNodes`, `setEdges`; also writes refs (§3.5) |
| `useAudioSessionSync` | `nodesRef`, `edgesRef` |

### 3.2 Category S — reactive to graph semantics, not position

These re-derive when graph membership/connectivity, node `data`, or selection changes. None needs node positions. A drag leaves node `data` references unchanged, which is the invariant already used by `useShallowStableArray` and `PatchNode`'s memo comparator.

| Consumer | Derivation or trigger |
| --- | --- |
| `useIoNodes` | `validateIoBindings(nodes, deviceCapabilities)` |
| `useTutorialBridge` | `findInsertPlugin(nodes, edges)`, edge signature, plugin/input/output id sets |
| `useContextMenuItems` | `nodes.find`, `edges.find` / `edges.some`, and free-tier counts by `data.type` |
| `useGraphViewport` | Tutorial-framing effect uses node ids and `data.type`; its sibling effects already use `reactFlowInstance.getNodes()` |
| `useGraphEditor` — routing effect | Uses node ids/data and edge connectivity; currently keyed by `routingNodeData` and `edges` |
| `useGraphEditor` — plugin-callback attachment effect | Uses node `data`; currently keyed on the full `nodes` array and bails by identity |
| `App` — plugin-quarantine reconciliation effect | Reads `nodesRef.current`, but intentionally includes `nodes` in its dependency list so newly inserted/restored nodes are reconciled; MUST re-key to `structureRevision` |
| `App` — `graphSig` | `graphSignature(...)`, which excludes positions |
| `App` — `needsMidiRuntimeAttachment` | Compares node-`data` callback identities |
| `App` — `midiControlTargetOptions` | Uses a node-`data` signature |
| `App` — `midiLearnRoutedSources` | Uses MIDI binding identifiers from node `data` |
| `App` — `contextNodeIsSelected` | Reads `node.selected` |

The quarantine effect is intentionally listed separately from its Category W assignment. Its write is protected by the compatibility shim; its reactive trigger must also be migrated or App would still require a full `nodes` subscription.

### 3.3 Category P — position-dependent

| Consumer | Required treatment |
| --- | --- |
| `GraphCanvas` → `ReactFlow` | The only always-mounted render-path consumer that MUST see every position change; subscribes with `useGraphNodes()` / `useGraphEdges()` |
| `usePresets` — `presetFingerprint` and save flow | Includes `x`/`y`; callbacks MUST take an atomic store snapshot at invocation rather than close over reactive arrays |
| `sessionGraphJson` — `SetupWizard` and `SettingsDialog` | Includes positions; MUST be computed inside the mounted dialog through `useGraphRevision()` + `getGraphSnapshot()`, or obtained on demand at the device-apply boundary (§4.7) |

### 3.4 Category D — dialog- or handler-scoped

These need graph values only while a dialog is mounted or a handler executes:

- `configNode`, `configChannelNames`, `occupiedOutputChannels`, and `handleSavePortConfig`.
- `configuredMidiEdge` and MIDI-edge save.
- `clearGraph`'s extra-I/O count.
- `SettingsDialog`'s `graphNodes` / `graphEdges` values for MIDI-control configuration.

Dialog render reads that only need semantic graph changes MUST use `useGraphStructureRevision()` + `getGraphSnapshot()`. Position-bearing serialization MUST use `useGraphRevision()`. Event handlers and async command boundaries MUST call `getGraphSnapshot()` at invocation time rather than capture a render-time array.

### 3.5 Category W — eager ref writers

The codebase deliberately writes refs synchronously before calling the React setter so rapid successive commands observe fresh state before React commits. `useIoNodes` documents the idiom as “write refs + state synchronously so rapid commands stay current.”

Direct `nodesRef.current = …` / `edgesRef.current = …` assignments in the current tree:

| File | Assignments | Purposes |
| --- | ---: | --- |
| `src/App.tsx` | 6 | quarantine reconciliation, plug-in apply failure, MIDI binding change, plug-in/MIDI insertion, MIDI-edge filter save |
| `src/app/hooks/useGraphCommands.ts` | 7 | multi-array replacement, paste/duplicate, selection commands, nudge |
| `src/app/hooks/useGraphEditor.ts` | 4, plus 2 mirror effects | deletion and undo/redo snapshot restore |
| `src/app/hooks/useIoNodes.ts` | 1 | I/O node insertion |
| `src/app/hooks/usePresets.ts` | 6 | preset load, clear-to-blank, failed-apply rollback |

Consequences:

1. Compatibility objects MUST implement both `get current()` and `set current(next)`. ES modules are strict mode; assignment to a getter-only object throws `TypeError`.
2. Store writes are synchronous, so eager ref assignment is redundant after the store becomes authoritative.
3. Operations replacing both node and edge arrays MUST migrate to the atomic `setGraphState` API (§4.2) before `GraphCanvas` subscribes to the store.
4. Phase 5 deletes every eager assignment and both mirror effects.

### 3.6 Conclusion

Exactly one always-mounted render-path consumer requires per-move position reactivity: `GraphCanvas`. Everything else is semantic, imperative, on-demand, or dialog-scoped.

---

## 4. Proposed design

### 4.1 Store and snapshot shape

Add a module-level external store, matching the established `useSyncExternalStore` pattern:

```ts
// src/stores/graphStore.ts

export type GraphValue = {
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
};

export type GraphStoreSnapshot = GraphValue & {
  graphRevision: number;
  structureRevision: number;
};
```

The production singleton MUST start with `createInitialNodes()` and `[]`, at revisions `0`/`0`. Initialization MUST happen once in the store module, not as a render-time side effect. Store tests SHOULD exercise a `createGraphStore(initialValue)` factory so tests do not share singleton state.

`getGraphSnapshot()` MUST return the same snapshot object until an accepted mutation occurs. This is required by `useSyncExternalStore`. Arrays and node/edge objects are treated as immutable values: callers MUST NOT mutate them in place. Development builds SHOULD freeze snapshots or assert common in-place mutations.

### 4.2 Public surface

```ts
// Atomic snapshot read. Use this whenever nodes and edges must agree.
export function getGraphSnapshot(): GraphStoreSnapshot;

// Compatibility/convenience reads.
export function getGraphNodes(): Node<PatchNodeData>[];
export function getGraphEdges(): Edge[];

// Atomic mutation for commands that can replace both collections.
export function setGraphState(
  update:
    | GraphValue
    | ((current: GraphValue) => GraphValue),
): void;

// Single-collection convenience mutations; implemented through setGraphState.
export function setGraphNodes(
  update:
    | Node<PatchNodeData>[]
    | ((current: Node<PatchNodeData>[]) => Node<PatchNodeData>[]),
): void;
export function setGraphEdges(
  update:
    | Edge[]
    | ((current: Edge[]) => Edge[]),
): void;

// Full-value subscriptions. GraphCanvas only.
export function useGraphNodes(): Node<PatchNodeData>[];
export function useGraphEdges(): Edge[];

// Revision subscriptions for non-canvas consumers.
export function useGraphRevision(): number;
export function useGraphStructureRevision(): number;
```

`setGraphState` is the only primitive write. `setGraphNodes` and `setGraphEdges` MUST delegate to it rather than implement separate notification paths.

### 4.3 Mutation, equality, and revision contract

All of the following are normative:

1. The updater is evaluated synchronously against the current store value. Getters reflect the accepted result before the setter returns.
2. A functional updater is evaluated exactly once by the store. It MUST nevertheless be pure and MUST NOT mutate its argument.
3. If both returned array references are `Object.is`-equal to the current arrays, the call is a complete no-op: no snapshot replacement, revision increment, or listener notification.
4. An accepted mutation replaces the snapshot once and notifies a stable copy of the listener set once. A multi-collection `setGraphState` call is observed atomically; subscribers cannot see only half of it.
5. `graphRevision` increments once for every accepted mutation, including position-only node updates.
6. `structureRevision` increments at most once per accepted mutation when either collection has a semantic change under the rules below.
7. Revisions are monotonic safe integers for the process lifetime. They MUST NOT wrap. A setter MUST throw rather than exceed `Number.MAX_SAFE_INTEGER`, and development builds MUST assert this boundary; at 60 accepted mutations per second, the limit is more than four million years away.

For nodes, `structureRevision` changes if and only if the semantic projection changes:

- The set of node ids changes.
- For any surviving id, the `data` reference changes.
- For any surviving id, `selected === true` changes.

Node ordering, `position`, `positionAbsolute`, `dragging`, measurement, and dimension fields do not belong to that projection. The id set MUST be compared by id rather than array index because React Flow may reorder nodes. Node ids MUST remain unique. In-place `data` mutation is prohibited because reference comparison cannot detect it.

For edges, every accepted edge-array replacement is structural. Edges have no position-only update path, and same-id edits such as reconnects, MIDI filter changes, source/target/handle changes, selection, or presentation changes must invalidate semantic consumers. Therefore:

```ts
const edgesChanged = next.edges !== previous.edges;
const structureChanged =
  edgesChanged || !sameNodeSemanticProjection(previous.nodes, next.nodes);
```

This rule intentionally prefers correctness over classifying individual edge fields. Redundant same-reference edge writes are already removed by rule 3.

### 4.4 Subscription and render-read rules

1. `GraphCanvas` MUST be the only component importing `useGraphNodes()` or `useGraphEdges()`.
2. `App` and `useGraphEditor` MUST NOT call either full-value hook after Phase 4.
3. A render-path getter read MUST be anchored by a revision hook in the same component:

   ```ts
   const structureRevision = useGraphStructureRevision();
   const value = useMemo(() => {
     const { nodes, edges } = getGraphSnapshot();
     return derive(nodes, edges);
   }, [structureRevision, otherDependency]);
   ```

4. Position-dependent render reads use `useGraphRevision()` instead. The revision hook MUST be assigned to a local variable before it is used in another hook's dependency array.
5. Event handlers, command callbacks, and async operation boundaries MAY read `getGraphSnapshot()` without subscribing, because they read at invocation rather than during render.
6. Code MUST NOT read `getGraphNodes()`, `getGraphEdges()`, or `getGraphSnapshot()` during render without a covering subscription. Doing so can tear under concurrent rendering.
7. When both collections are needed, consumers MUST use one `getGraphSnapshot()` call rather than separate node and edge getters.

The revision hook and getter form is tear-safe: `useSyncExternalStore` rechecks the revision before commit, and the snapshot object is stable between mutations.

### 4.5 `useGraphEditor` and React Flow

`useGraphEditor` keeps its command surface: history, clipboard, plug-in lifecycle, connect/reconnect, and mutation callbacks. Its ownership changes as follows:

- Remove `useNodesState`, `useEdgesState`, and both ref-mirror effects.
- Implement React Flow callbacks directly:

  ```ts
  const onNodesChange = useCallback(
    (changes: NodeChange<Node<PatchNodeData>>[]) =>
      setGraphNodes((current) => applyNodeChanges(changes, current)),
    [],
  );

  const onEdgesChange = useCallback(
    (changes: EdgeChange<Edge>[]) =>
      setGraphEdges((current) => applyEdgeChanges(changes, current)),
    [],
  );
  ```

- Re-key the routing and callback-attachment effects to `useGraphStructureRevision()` and read an atomic snapshot inside each effect.
- Preserve functional writes in effects so a positionally stale closure cannot overwrite an in-flight drag.
- Use `setGraphState` for deletion, undo/redo restore, preset restore/rollback, paste/duplicate, and any other command that replaces both collections.

`GraphCanvas` removes `nodes` and `edges` from its public props and subscribes internally. React Flow remains fully controlled: store callbacks write the arrays and `GraphCanvas` supplies the resulting arrays to `<ReactFlow>`.

### 4.6 Ref compatibility shims

Until Phase 5, `useGraphEditor` exposes stable compatibility objects:

```ts
const nodesRef = useMemo(() => ({
  get current() { return getGraphNodes(); },
  set current(next) { setGraphNodes(next); },
}), []);

const edgesRef = useMemo(() => ({
  get current() { return getGraphEdges(); },
  set current(next) { setGraphEdges(next); },
}), []);
```

The setter carries no history or classification semantics; it only funnels into the store. Because same-reference writes are complete no-ops (§4.3.3), the transitional sequence

```ts
nodesRef.current = next;
setNodes(next);
```

produces one accepted mutation, one `graphRevision` increment, and one notification. This is actual idempotence, unlike v2's double-increment wording.

Paired `nodesRef`/`edgesRef` assignments MUST NOT survive into the phase where `GraphCanvas` subscribes. They must first become one `setGraphState` call so subscribers never observe a mixed snapshot.

### 4.7 Dialog-local and on-demand reads

Position-bearing dialog serialization uses the full revision:

```ts
const graphRevision = useGraphRevision();
const sessionGraphJson = useMemo(() => {
  const { nodes, edges } = getGraphSnapshot();
  return serializeGraph(nodes, edges, deviceAffinity, midiControlBindings);
}, [graphRevision, deviceAffinity, midiControlBindings]);
```

This hook belongs inside `SettingsDialog`, `SetupWizard`, or a wrapper mounted with that dialog. App MUST NOT subscribe to `graphRevision` merely to manufacture a prop.

If the value is needed only when the user applies a device, a callback that calls `getGraphSnapshot()` at that boundary is preferable and needs no render subscription. The implementation MAY choose either approach, but it MUST not use a stale App-render snapshot.

Settings MIDI-control derivations that do not use positions subscribe to `structureRevision`, not `graphRevision`.

Preset dirty checks, saves, graph history, and other on-demand operations MUST read a single atomic snapshot at invocation. If an operation awaits before persisting or comparing the graph, it MUST explicitly choose and document one of these semantics:

- **Snapshot semantics:** capture once before the first `await` and use that exact snapshot throughout.
- **Latest semantics:** call `getGraphSnapshot()` again immediately before the final action.

It MUST NOT accidentally rely on a stale React closure.

The known critical paths use these fixed semantics:

- `isPresetDirty` uses the latest snapshot at the moment the guard runs.
- Preset save completes prompts and `flushPendingParams()`, then captures one `saveSnapshot`. Serialization, unavailable-node collection, the native save payload, and the post-success baseline fingerprint all use that exact snapshot. If the graph changes while the save is in flight, comparing the latest graph with that saved baseline correctly leaves it dirty.
- `commitGraphHistory` reads one atomic store snapshot immediately before the user mutation and passes its arrays through the existing `createGraphSnapshot` clone routine before pushing history.
- Undo/redo, preset install/rollback, clear, delete, paste, and duplicate publish their result through one atomic `setGraphState`.
- A device-apply action reads the latest graph immediately before constructing or sending its apply request.

---

## 5. Migration plan

Every phase MUST leave the app shippable and keep the e2e suite at its pre-refactor baseline.

### Phase 0 — Guardrails and store contract tests

Land two kinds of guardrail before moving ownership:

1. A deterministic render-count probe that performs a real drag and records App renders per pointer move. This is the CI gate for the architectural result.
2. The existing CDP/CPU-throttled benchmark with `--trace=off`. `ScriptDuration` is recorded against §1.1; it SHOULD use a bounded regression threshold only in an environment whose variance has been established.

Add unit tests for the store contract:

- Same-reference updates are complete no-ops.
- A position-only node update increments only `graphRevision`.
- Node add/remove, `data` reference change, and selection change increment both revisions.
- Any accepted edge-array replacement increments both revisions.
- One atomic node+edge replacement increments each applicable revision once and notifies once.
- Getters expose the new snapshot before a setter returns.
- A functional updater is evaluated once.

### Phase 1 — Introduce the store and dual-write

Add `graphStore.ts` and keep `useNodesState` / `useEdgesState` as the UI source of truth. Seed both React hooks from the arrays in the store's initial snapshot so React state and store begin reference-equal. Nothing subscribes to the store yet.

Wrap every setter and React Flow change callback. A transitional wrapper MUST:

1. Resolve a value-or-updater exactly once against the synchronized store snapshot.
2. Write the resulting concrete array to the store.
3. Pass that same concrete array reference to the underlying React setter.

The caller's functional updater MUST NOT be passed independently to both systems; doing that evaluates it twice and can produce divergence. For operations replacing both collections, introduce a transitional `setGraphStateCompat` adapter with the final `setGraphState` signature. It resolves once, calls the real atomic store setter, and then queues both concrete React arrays. React state remains the rendered source in this phase; the store write remains atomic for imperative readers.

Development builds SHOULD compare React state with the store after commit. Category W eager assignments still hit real refs in this phase, so divergence is assessed at settle time, not between synchronous statements.

The phase is complete only when node drag, connect/reconnect, edge deletion, presets, history, plug-in insertion/removal, I/O insertion/removal, and engine-event updates all leave state and store reference-equal after commit.

### Phase 2 — Introduce writable shims and atomic multi-array writes

Replace the real refs with §4.6 compatibility objects. Exercise every writer family:

- Undo and redo restore.
- Preset load, clear, and failed-apply rollback.
- Paste and duplicate.
- Selection-only replacement and nudge.
- Plug-in, MIDI-input, and I/O insertion.
- MIDI-edge filter save and reconnect.
- Quarantine reconciliation and plug-in apply failure.

In the same phase, migrate every operation that replaces both arrays to the transitional `setGraphStateCompat` adapter. A source search for adjacent node/edge ref assignment pairs MUST be empty before Phase 3. Once Phase 3 makes the store authoritative, the adapter collapses to or is replaced by the real `setGraphState`; no dual-state adapter survives Phase 3.

### Phase 3 — Flip the source of truth

Make the store authoritative:

- Remove `useNodesState`, `useEdgesState`, and the mirror effects.
- Use `applyNodeChanges` / `applyEdgeChanges` as specified in §4.5.
- Replace `setGraphStateCompat` with the store's `setGraphState`.
- Subscribe inside `GraphCanvas`.
- Temporarily retain App's full subscription only as necessary to keep existing consumers compiling.

This phase changes ownership but not the intended UI behavior. Atomic multi-array writes are a precondition, so the canvas cannot observe half-restored presets or history snapshots.

### Phase 4 — Remove App's full subscription

Use §3 as the worklist and migrate all remaining consumers:

- Category S, including the plugin-quarantine effect, `useGraphViewport`, and both `useGraphEditor` effects, uses `useGraphStructureRevision()` plus snapshot getters.
- Category P uses `useGraphRevision()` in the owning dialog or invocation-time snapshots.
- Category D moves inside the mounted dialog or reads at handler invocation.
- `GraphCanvas` removes its `nodes` / `edges` props and becomes the only full-value subscriber.
- `usePresets` stops accepting reactive node/edge arrays and defines snapshot-versus-latest semantics for each async path.

Remove App's final full graph subscription. This phase delivers the performance result.

### Phase 5 — Cleanup and measurement

Delete:

- `nodesRef` / `edgesRef` compatibility objects.
- All direct `.current =` graph assignments.
- Dual-write scaffolding.
- Transitional App graph-array props and subscriptions.

Re-run the render-count test, benchmark, store tests, unit tests, and full e2e suite. Record the final measurement alongside §1.1.

Phases 1–3 MAY land separately only if their phase exit criteria pass. Phase 4 SHOULD be reviewed as one unit because stale semantic subscriptions can cause audio-session or persistence failures.

---

## 6. Risk register

Ordered by severity, not likelihood. PatchTray is a live-audio host, so the worst failures are audible or lose user work.

| # | Risk | Severity | Mitigation |
| --- | --- | --- | --- |
| R1 | A drag changes `graphSignature` and re-applies the native audio session, causing an audible dropout | **Critical** | `graphSignature` excludes positions; Phase 4 adds a byte-identity test across a drag |
| R2 | Preset dirty state or save uses stale positions, allowing work to be lost | High | Invocation-time atomic snapshots; drag-then-close and drag-then-save tests |
| R3 | Undo/redo captures or restores stale/mixed node and edge arrays | High | One `getGraphSnapshot()` read plus `createGraphSnapshot()` for capture, and atomic `setGraphState()` for restore; add pointer-drag undo coverage |
| R4 | A stale semantic effect overwrites a newer position | High | Functional store updates; effects derive from a fresh snapshot and never write their captured array |
| R5 | Getter-only compatibility refs throw on existing assignments | High | Writable §4.6 shims and Phase 2 writer-family tests |
| R6 | Same-id edge changes fail to invalidate graph semantics | High | Every accepted edge-array replacement increments `structureRevision`; unit tests include reconnect and MIDI filter edits |
| R7 | Subscribers observe nodes from one command and edges from another | High | Multi-collection commands use atomic `setGraphState`; paired writes are removed before subscription |
| R8 | A render reads an imperative snapshot without a covering subscription and tears | Medium | §4.4 rules plus focused hook tests |
| R9 | A missed `nodes` dependency keeps App on the drag path | Medium | Quarantine effect added to §3.2; render-count CI gate and import/source greps in §8 |
| R10 | Module singleton leaks between unit tests | Medium | Testable store factory; tests do not mutate the production singleton |
| R11 | In-place mutation bypasses reference-based revision classification | Medium | Immutable-write rule, development assertions/freezing, unit tests |
| R12 | Merge conflict with in-flight MIDI host-control work | Medium | Sequence after that work lands or manually rebase Phase 4 |

---

## 7. Resolved design decisions

### 7.1 Selection belongs in `structureRevision`

Selection changes `node.selected` and must update context-menu and selection-derived UI. It costs one App render per selection action, not per drag frame. A third revision counter is not justified.

### 7.2 Every accepted edge replacement is structural

Edges do not have a position-only update path. Treating every new edge-array reference as structural covers add/delete, reconnect, MIDI filter, selection, handle, source/target, and presentation changes without a fragile field allowlist.

### 7.3 The second current render per move is not investigated here

Phase 4 removes App from the drag path. If App still renders during a drag afterward, the render-count guardrail fails and the second render becomes the next investigation.

### 7.4 Full graph revision is a public subscription

`useGraphRevision()` is required for position-bearing dialog render values. It does not relax the rule that only `GraphCanvas` subscribes to full arrays.

### 7.5 Same-reference writes are no-ops

A setter receiving the current array references does not describe a mutation. It produces no revision or notification, making compatibility double-writes genuinely idempotent.

### 7.6 Multi-collection writes are atomic

Preset restore, rollback, history restore, deletion, and other commands that can change nodes and edges use one `setGraphState` call. React batching is not used as a correctness mechanism for external-store consistency.

---

## 8. Acceptance criteria

The work is complete only when all of the following hold:

1. App renders **0** times per pointer move during a node drag.
2. `GraphCanvas` is the only component importing `useGraphNodes` or `useGraphEdges`.
3. Drag `ScriptDuration` is within **1.5x** of the pan reference under §1.1's controlled methodology (~150 ms → target ≤225 ms, from ~450 ms).
4. `graphSignature` is byte-identical before and after a position-only drag.
5. Dragging a node and then invoking preset dirty/close protection reports the graph as dirty.
6. Pointer drag followed by undo restores the pre-drag position; redo restores the dragged position.
7. Same-id edge reconnect and MIDI-filter edits update all semantic consumers and `graphSignature` as appropriate.
8. Dialog-local `sessionGraphJson` reflects the latest graph snapshot when the dialog/device action consumes it.
9. Store contract tests from Phase 0 pass, including one notification for an atomic node+edge update and zero notifications for same-reference writes.
10. No direct graph-ref assignment survives Phase 5: `nodesRef\.current\s*=` and `edgesRef\.current\s*=` return zero matches under `src/`.
11. No paired node/edge write path remains outside `setGraphState`.
12. `App.tsx` does not receive or subscribe to full graph arrays; its semantic consumers are revision-anchored or invocation-time.
13. The full e2e suite is at its pre-refactor baseline with no new failures.
14. The deterministic render-count guardrail runs in CI with tracing disabled and enforces criterion 1.

---

## 9. Effort and recommendation

| Phase | Relative size | Risk |
| --- | --- | --- |
| 0 — Guardrails and store tests | Small–Medium | Low |
| 1 — Store + dual-write | Medium | Low |
| 2 — Writable shims + atomic writes | Medium | Medium |
| 3 — Flip source of truth | Medium | Medium |
| 4 — Cut App's subscription | Medium–Large | **High** (R1–R4, R9) |
| 5 — Cleanup and measurement | Small | Low |

The source inventory makes this a favourable refactor: only the canvas needs continuous position updates, while most existing commands already use imperative refs. v3 makes the formerly implicit contracts explicit: synchronous immutable writes, atomic snapshots, exact revision semantics, writable transition shims, and subscription-anchored render reads.

**Recommendation:** proceed, with Phase 0 merged first and Phase 4 reviewed as a unit against R1–R4. The render-count criterion is the architectural gate; the duration target verifies that the ownership change produced the expected user-visible benefit.

**Expected outcome:** drag script cost falls from ~450 ms toward the ~150 ms pan reference for 50 moves at 6x throttle, recovering roughly 6 ms of main-thread work per pointer move on a power-constrained CPU.

---

## 10. Changes from v2.0

1. **Added a usable full-revision API (§4.2, §4.4, §4.7).** `useGraphRevision()` and atomic `getGraphSnapshot()` now support position-bearing dialog values without making App or dialogs full-array subscribers.
2. **Made edge revision semantics normative (§4.3, §7.2).** Every accepted edge-array replacement increments `structureRevision`, covering same-id reconnects and MIDI-filter edits and removing the conflict between v2 §4.1 and §7.2.
3. **Added the missed plugin-quarantine consumer (§3.2, Phase 4, R9).** Its effect is currently keyed on `nodes` and must move to the semantic revision even though it reads through `nodesRef`.
4. **Made duplicate writes genuinely idempotent (§4.3.3, §4.6, §7.5).** Same-reference writes now produce no revision or notification; v2's statement that `graphRevision` bumped twice has been removed.
5. **Added atomic multi-collection mutation (§4.2, §4.3, §7.6).** `setGraphState` prevents subscribers from observing half-restored presets, history snapshots, deletes, or paste operations.
6. **Specified store initialization, snapshot identity, immutability, listener notification, functional-updater, and test-isolation contracts (§4.1–§4.3).**
7. **Specified the React Flow adapter (§4.5).** `applyNodeChanges` / `applyEdgeChanges` replace the behavior previously hidden inside `useNodesState` / `useEdgesState`.
8. **Corrected the App Category W purpose inventory (§3.5).**
9. **Separated dialog render subscriptions from invocation-time reads (§4.7)** and required async operations to choose explicit snapshot or latest semantics.
10. **Expanded phase exit gates, risks, and acceptance criteria** so omissions are caught by tests and source checks rather than by reviewer memory.
