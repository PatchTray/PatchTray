import { useSyncExternalStore } from "react";
import type { Edge, Node } from "@xyflow/react";

import type { PatchNodeData } from "../types";
import { createInitialNodes } from "../app/graphModel";

/** The two graph collections are replaced together by the store. */
export type GraphValue = {
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
};

/**
 * Stable external-store snapshot.  The object is replaced only after an
 * accepted mutation, so it is safe to hand directly to useSyncExternalStore.
 *
 * Published graph values are immutable. Development builds shallow-freeze the
 * collections, records, and data records so accidental in-place writes fail at
 * their source. React Flow 12 adopts controlled user nodes into separate
 * internal records, so the frozen public values remain a safe boundary.
 */
export type GraphStoreSnapshot = GraphValue & {
  graphRevision: number;
  structureRevision: number;
};

export type GraphStateUpdate = GraphValue | ((current: GraphValue) => GraphValue);
export type GraphNodesUpdate =
  | Node<PatchNodeData>[]
  | ((current: Node<PatchNodeData>[]) => Node<PatchNodeData>[]);
export type GraphEdgesUpdate = Edge[] | ((current: Edge[]) => Edge[]);

export type GraphStoreRevisions = {
  graphRevision?: number;
  structureRevision?: number;
};

export type GraphStore = {
  getGraphSnapshot: () => GraphStoreSnapshot;
  getGraphNodes: () => Node<PatchNodeData>[];
  getGraphEdges: () => Edge[];
  setGraphState: (update: GraphStateUpdate) => void;
  setGraphNodes: (update: GraphNodesUpdate) => void;
  setGraphEdges: (update: GraphEdgesUpdate) => void;
  subscribe: (listener: () => void) => () => void;
  /** Narrow subscription channels keep unchanged revision/collection hooks
   * out of the position-update hot path. */
  subscribeNodes: (listener: () => void) => () => void;
  subscribeEdges: (listener: () => void) => () => void;
  subscribeGraphRevision: (listener: () => void) => () => void;
  subscribeStructureRevision: (listener: () => void) => () => void;
};

const MAX_SAFE_REVISION = Number.MAX_SAFE_INTEGER;
const FREEZE_SNAPSHOT_IN_DEV = import.meta.env?.DEV === true;

function assertRevision(value: number, name: string): number {
  if (!Number.isSafeInteger(value) || value < 0) {
    throw new RangeError(`${name} must be a non-negative safe integer`);
  }
  return value;
}

function assertGraphShape(value: unknown): asserts value is GraphValue {
  if (
    value === null ||
    typeof value !== "object" ||
    !Array.isArray((value as { nodes?: unknown }).nodes) ||
    !Array.isArray((value as { edges?: unknown }).edges)
  ) {
    throw new TypeError("graph store updates must contain nodes and edges arrays");
  }
}

/**
 * Validate node IDs without allocating a Set on the hot, same-order path.
 * The previous array is already known to contain unique IDs; when every ID is
 * still at the same index, uniqueness is preserved and the semantic comparator
 * can reuse that fact.  Reorders/adds/removes take the Set-backed path.
 */
function assertUniqueNodeIds(
  nodes: Node<PatchNodeData>[],
  previousNodes?: Node<PatchNodeData>[],
): void {
  if (previousNodes && previousNodes.length === nodes.length) {
    let sameOrder = true;
    for (let index = 0; index < nodes.length; index += 1) {
      const node = nodes[index];
      if (node === null || typeof node !== "object" || typeof node.id !== "string") {
        throw new TypeError("graph nodes must have string ids");
      }
      if (node.id !== previousNodes[index].id) sameOrder = false;
    }
    if (sameOrder) return;
  }

  // IDs are the semantic key used by revision classification.  Rejecting a
  // duplicate here keeps that projection well-defined and preserves the graph
  // invariant React Flow relies on.
  const ids = new Set<string>();
  for (const node of nodes) {
    if (node === null || typeof node !== "object" || typeof node.id !== "string") {
      throw new TypeError("graph nodes must have string ids");
    }
    if (ids.has(node.id)) {
      throw new Error(`graph node id is not unique: ${node.id}`);
    }
    ids.add(node.id);
  }
}

function createSnapshot(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  graphRevision: number,
  structureRevision: number,
): GraphStoreSnapshot {
  if (FREEZE_SNAPSHOT_IN_DEV) {
    for (const node of nodes) {
      if (node.data && typeof node.data === "object" && !Object.isFrozen(node.data)) {
        Object.freeze(node.data);
      }
      if (!Object.isFrozen(node)) Object.freeze(node);
    }
    for (const edge of edges) {
      if (edge.data && typeof edge.data === "object" && !Object.isFrozen(edge.data)) {
        Object.freeze(edge.data);
      }
      if (!Object.isFrozen(edge)) Object.freeze(edge);
    }
    if (!Object.isFrozen(nodes)) Object.freeze(nodes);
    if (!Object.isFrozen(edges)) Object.freeze(edges);
  }
  const snapshot: GraphStoreSnapshot = {
    nodes,
    edges,
    graphRevision,
    structureRevision,
  };
  return FREEZE_SNAPSHOT_IN_DEV ? Object.freeze(snapshot) : snapshot;
}

/**
 * Compare the semantic node projection from §4.3.
 *
 * The common path keeps the existing React Flow ordering and avoids allocating
 * a map.  React Flow may reorder nodes, so an id-keyed fallback handles that
 * case without treating order, position, or measurement fields as semantic.
 */
function validateNodeReplacement(
  previous: Node<PatchNodeData>[],
  next: Node<PatchNodeData>[],
): boolean {
  if (previous === next) return true;
  if (previous.length !== next.length) {
    assertUniqueNodeIds(next);
    return false;
  }

  let sameOrder = true;
  let sameProjection = true;
  for (let index = 0; index < previous.length; index += 1) {
    const before = previous[index];
    const after = next[index];
    if (after === null || typeof after !== "object" || typeof after.id !== "string") {
      throw new TypeError("graph nodes must have string ids");
    }
    if (before.id !== after.id) {
      sameOrder = false;
    } else if (
      !Object.is(before.data, after.data) ||
      (before.selected === true) !== (after.selected === true)
    ) {
      sameProjection = false;
    }
  }

  if (sameOrder) return sameProjection;

  assertUniqueNodeIds(next);
  const previousById = new Map(previous.map((node) => [node.id, node] as const));
  for (const node of next) {
    const before = previousById.get(node.id);
    if (!before) return false;
    if (
      !Object.is(before.data, node.data) ||
      (before.selected === true) !== (node.selected === true)
    ) {
      return false;
    }
  }
  return true;
}

/** Stable-copy listener channel whose array is rebuilt only when membership changes. */
class ListenerChannel {
  private readonly listeners = new Set<() => void>();
  private stableListeners: readonly (() => void)[] = [];
  private membershipChanged = false;

  readonly subscribe = (listener: () => void): (() => void) => {
    const sizeBefore = this.listeners.size;
    this.listeners.add(listener);
    if (this.listeners.size !== sizeBefore) this.membershipChanged = true;
    return () => {
      if (this.listeners.delete(listener)) this.membershipChanged = true;
    };
  };

  notify(): void {
    if (this.membershipChanged) {
      this.stableListeners = Array.from(this.listeners);
      this.membershipChanged = false;
    }
    for (const listener of this.stableListeners) listener();
  }
}

class GraphStoreImpl implements GraphStore {
  private snapshot: GraphStoreSnapshot;
  private readonly listeners = new ListenerChannel();
  private readonly nodeListeners = new ListenerChannel();
  private readonly edgeListeners = new ListenerChannel();
  private readonly graphRevisionListeners = new ListenerChannel();
  private readonly structureRevisionListeners = new ListenerChannel();

  constructor(initialValue: GraphValue, revisions: GraphStoreRevisions = {}) {
    assertGraphShape(initialValue);
    assertUniqueNodeIds(initialValue.nodes);
    this.snapshot = createSnapshot(
      initialValue.nodes,
      initialValue.edges,
      assertRevision(revisions.graphRevision ?? 0, "graphRevision"),
      assertRevision(revisions.structureRevision ?? 0, "structureRevision"),
    );
  }

  readonly getGraphSnapshot = (): GraphStoreSnapshot => this.snapshot;

  readonly getGraphNodes = (): Node<PatchNodeData>[] => this.snapshot.nodes;

  readonly getGraphEdges = (): Edge[] => this.snapshot.edges;

  readonly subscribe = this.listeners.subscribe;

  readonly subscribeNodes = this.nodeListeners.subscribe;

  readonly subscribeEdges = this.edgeListeners.subscribe;

  readonly subscribeGraphRevision = this.graphRevisionListeners.subscribe;

  readonly subscribeStructureRevision = this.structureRevisionListeners.subscribe;

  readonly setGraphState = (update: GraphStateUpdate): void => {
    const previous = this.snapshot;
    // Resolve a functional updater exactly once, synchronously, against one
    // coherent value.  A plain value follows the same validation path below.
    const nextValue = typeof update === "function"
      ? update({ nodes: previous.nodes, edges: previous.edges })
      : update;
    assertGraphShape(nextValue);

    const nodesChanged = !Object.is(nextValue.nodes, previous.nodes);
    const edgesChanged = !Object.is(nextValue.edges, previous.edges);
    if (!nodesChanged && !edgesChanged) return;

    // One hot-path pass validates same-order IDs and classifies the semantic
    // projection. Reorders take the allocation-backed id-keyed fallback.
    const sameNodeProjection = nodesChanged
      ? validateNodeReplacement(previous.nodes, nextValue.nodes)
      : true;

    const structureChanged =
      edgesChanged || !sameNodeProjection;

    if (previous.graphRevision >= MAX_SAFE_REVISION) {
      throw new RangeError("graphRevision would exceed Number.MAX_SAFE_INTEGER");
    }
    if (structureChanged && previous.structureRevision >= MAX_SAFE_REVISION) {
      throw new RangeError("structureRevision would exceed Number.MAX_SAFE_INTEGER");
    }

    // Replace the complete snapshot before publishing.  Subscribers therefore
    // observe both collections from this mutation, never a half-applied pair.
    this.snapshot = createSnapshot(
      nextValue.nodes,
      nextValue.edges,
      previous.graphRevision + 1,
      previous.structureRevision + (structureChanged ? 1 : 0),
    );

    // Copies make subscribe/unsubscribe during notification deterministic and
    // prevent a listener added by one callback from running in this round.
    // Narrow channels avoid waking every semantic subscriber for each pointer
    // move while the all-events channel preserves the factory/store contract.
    this.listeners.notify();
    if (nodesChanged) this.nodeListeners.notify();
    if (edgesChanged) this.edgeListeners.notify();
    this.graphRevisionListeners.notify();
    if (structureChanged) this.structureRevisionListeners.notify();
  };

  readonly setGraphNodes = (update: GraphNodesUpdate): void => {
    this.setGraphState((current) => ({
      nodes: typeof update === "function" ? update(current.nodes) : update,
      edges: current.edges,
    }));
  };

  readonly setGraphEdges = (update: GraphEdgesUpdate): void => {
    this.setGraphState((current) => ({
      nodes: current.nodes,
      edges: typeof update === "function" ? update(current.edges) : update,
    }));
  };
}

/**
 * Create an isolated store for unit tests.  The optional revision seed exists
 * solely to exercise the process-lifetime safe-integer boundary deterministically.
 */
export function createGraphStore(
  initialValue: GraphValue,
  revisions?: GraphStoreRevisions,
): GraphStore {
  return new GraphStoreImpl(initialValue, revisions);
}

// Initialise the production singleton once, at module load, rather than from a
// component render.  Tests should use createGraphStore so state never leaks.
export const graphStore = createGraphStore({
  nodes: createInitialNodes(),
  edges: [],
});

export function getGraphSnapshot(): GraphStoreSnapshot {
  return graphStore.getGraphSnapshot();
}

export function getGraphNodes(): Node<PatchNodeData>[] {
  return graphStore.getGraphNodes();
}

export function getGraphEdges(): Edge[] {
  return graphStore.getGraphEdges();
}

export function setGraphState(update: GraphStateUpdate): void {
  graphStore.setGraphState(update);
}

export function setGraphNodes(update: GraphNodesUpdate): void {
  graphStore.setGraphNodes(update);
}

export function setGraphEdges(update: GraphEdgesUpdate): void {
  graphStore.setGraphEdges(update);
}

/** Full graph-value subscriptions are intentionally for GraphCanvas only. */
export function useGraphNodes(): Node<PatchNodeData>[] {
  return useSyncExternalStore(graphStore.subscribeNodes, graphStore.getGraphNodes);
}

/** Full graph-value subscriptions are intentionally for GraphCanvas only. */
export function useGraphEdges(): Edge[] {
  return useSyncExternalStore(graphStore.subscribeEdges, graphStore.getGraphEdges);
}

// Keep the uSES getSnapshot functions module-stable as well as their returned
// primitive values.  React caches the result between notifications and uses
// that identity to detect a tear during concurrent rendering.
function getGraphRevisionSnapshot(): number {
  return graphStore.getGraphSnapshot().graphRevision;
}

function getGraphStructureRevisionSnapshot(): number {
  return graphStore.getGraphSnapshot().structureRevision;
}

export function useGraphRevision(): number {
  return useSyncExternalStore(graphStore.subscribeGraphRevision, getGraphRevisionSnapshot);
}

export function useGraphStructureRevision(): number {
  return useSyncExternalStore(graphStore.subscribeStructureRevision, getGraphStructureRevisionSnapshot);
}
