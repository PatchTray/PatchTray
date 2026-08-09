import type { Edge, Node } from "@xyflow/react";
import type { GraphEdgeData, PatchNodeData } from "../../types";

/** Immutable-by-convention graph state snapshot for undo/redo. */
export type GraphSnapshot = {
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
};

export const DEFAULT_GRAPH_HISTORY_LIMIT = 50;

/**
 * Clone graph state into a fresh snapshot.
 *
 * Copies every mutable value a later edit is likely to touch: node objects,
 * positions, node data, `paramPages` and the page grids, plus edge objects and
 * edge styles. Callback function references and parameter descriptor objects
 * are intentionally retained (never JSON stringified).
 */
export function createGraphSnapshot(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
): GraphSnapshot {
  return {
    nodes: nodes.map(cloneNode),
    edges: edges.map(cloneEdge),
  };
}

function cloneNode(node: Node<PatchNodeData>): Node<PatchNodeData> {
  return {
    ...node,
    position: { x: node.position.x, y: node.position.y },
    data: cloneNodeData(node.data),
  };
}

function cloneNodeData(data: PatchNodeData): PatchNodeData {
  // Backend quarantine is authoritative runtime state, not user-editable
  // graph history. Undo/redo must never resurrect a failure after retry.
  const { pluginLoadFailure: _pluginLoadFailure, ...snapshotData } = data;
  return {
    ...snapshotData,
    // Undefined entries keep their identity; grids are copied so later grid
    // edits cannot leak back into an already-stored snapshot.
    paramPages: data.paramPages?.map((page) => (page ? [...page] : page)),
  };
}

function cloneEdge(edge: Edge): Edge {
  const typed = edge.data as GraphEdgeData | undefined;
  const data = typed?.kind === "midi"
    ? { ...typed, filter: typed.filter ? { ...typed.filter, channels: [...(typed.filter.channels ?? [])] } : undefined }
    : typed ? { ...typed } : undefined;
  return { ...edge, data, style: edge.style ? { ...edge.style } : undefined };
}

/**
 * Bounded, pure undo/redo history.
 *
 * Snapshots are deep-cloned again on store, so callers may pass their live
 * arrays or previously built snapshots without the history ever retaining a
 * reference it could mutate. Stored snapshots are never mutated.
 *
 * - `push` records a pre-change state and clears the redo stack.
 * - `undo`/`redo` take the current state, move it to the opposite stack, and
 *   return the target snapshot (or `null` when the stack is empty).
 * - Exceeding the limit drops the oldest undo entries.
 */
export class GraphHistory {
  private readonly limit: number;
  private undoStack: GraphSnapshot[] = [];
  private redoStack: GraphSnapshot[] = [];

  constructor(limit: number = DEFAULT_GRAPH_HISTORY_LIMIT) {
    this.limit = Number.isFinite(limit) && limit >= 1 ? Math.floor(limit) : DEFAULT_GRAPH_HISTORY_LIMIT;
  }

  get canUndo(): boolean {
    return this.undoStack.length > 0;
  }

  get canRedo(): boolean {
    return this.redoStack.length > 0;
  }

  get undoDepth(): number {
    return this.undoStack.length;
  }

  get redoDepth(): number {
    return this.redoStack.length;
  }

  /** Record the pre-change state; any redo branch is discarded. */
  push(current: GraphSnapshot): void {
    this.store(this.undoStack, current);
    this.redoStack = [];
  }

  /** Move the current state onto redo and return the previous undo target. */
  undo(current: GraphSnapshot): GraphSnapshot | null {
    const target = this.undoStack.pop();
    if (!target) return null;
    this.store(this.redoStack, current);
    return target;
  }

  /** Move the current state onto undo and return the next redo target. */
  redo(current: GraphSnapshot): GraphSnapshot | null {
    const target = this.redoStack.pop();
    if (!target) return null;
    this.store(this.undoStack, current);
    return target;
  }

  /** Drop both stacks. */
  clear(): void {
    this.undoStack = [];
    this.redoStack = [];
  }

  /**
   * Read-only look at the next undo target without moving it. Returns a
   * defensive deep clone, so integration code can inspect which node IDs will
   * disappear before it mutates history (e.g. to capture live plugin state).
   */
  peekUndo(): GraphSnapshot | null {
    const target = this.undoStack[this.undoStack.length - 1];
    return target ? createGraphSnapshot(target.nodes, target.edges) : null;
  }

  /**
   * Read-only look at the next redo target without moving it. Returns a
   * defensive deep clone (see `peekUndo`).
   */
  peekRedo(): GraphSnapshot | null {
    const target = this.redoStack[this.redoStack.length - 1];
    return target ? createGraphSnapshot(target.nodes, target.edges) : null;
  }

  private store(stack: GraphSnapshot[], snapshot: GraphSnapshot): void {
    stack.push(createGraphSnapshot(snapshot.nodes, snapshot.edges));
    if (stack.length > this.limit) stack.shift();
  }
}
