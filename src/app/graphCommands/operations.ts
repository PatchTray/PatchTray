import type { Edge, Node } from "@xyflow/react";
import type { PatchNodeData } from "../../types";

/**
 * Pure graph transformations for command handlers: selection queries, removal,
 * selection replacement, placement math, and collision-safe ID generation.
 * No stores, no I/O-node policy, no side effects.
 */

// ---------------------------------------------------------------------------
// Selection queries
// ---------------------------------------------------------------------------

export function getSelectedNodeIds(nodes: Node<PatchNodeData>[]): string[] {
  return nodes.filter((node) => node.selected).map((node) => node.id);
}

export function getSelectedEdgeIds(edges: Edge[]): string[] {
  return edges.filter((edge) => edge.selected).map((edge) => edge.id);
}

export function getSelectedPluginNodes(nodes: Node<PatchNodeData>[]): Node<PatchNodeData>[] {
  return nodes.filter((node) => node.data.type === "plugin" && node.selected);
}

/** Nodes supported by graph clipboard/duplicate operations. Device audio I/O stays session-owned. */
export function getSelectedCopyableNodes(nodes: Node<PatchNodeData>[]): Node<PatchNodeData>[] {
  return nodes.filter(
    (node) => (node.data.type === "plugin" || node.data.type === "midi_input") && node.selected,
  );
}

/**
 * Edges whose source AND target both belong to the supplied node-ID set.
 * Used to pick the edges that survive alongside a copied/duplicated selection.
 */
export function getInternalEdges(
  edges: Edge[],
  nodeIds: ReadonlySet<string> | readonly string[],
): Edge[] {
  const ids = toIdSet(nodeIds);
  return edges.filter((edge) => ids.has(edge.source) && ids.has(edge.target));
}

// ---------------------------------------------------------------------------
// Removal
// ---------------------------------------------------------------------------

export interface GraphRemovalResult {
  /** Nodes that survive removal. */
  nodes: Node<PatchNodeData>[];
  /** Edges that survive removal (all incident edges are always removed). */
  edges: Edge[];
  removedNodeIds: string[];
  removedEdgeIds: string[];
  /** Removed objects, for side-effect cleanup (params, meters, live state). */
  removedNodes: Node<PatchNodeData>[];
  removedEdges: Edge[];
}

/**
 * Remove the supplied node and edge IDs. Edges incident to any removed node
 * are removed unconditionally, even when not explicitly listed.
 */
export function removeGraphItems(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  nodeIds: ReadonlySet<string> | readonly string[],
  edgeIds: ReadonlySet<string> | readonly string[],
): GraphRemovalResult {
  const nodeSet = toIdSet(nodeIds);
  const edgeSet = toIdSet(edgeIds);

  const removedNodes: Node<PatchNodeData>[] = [];
  const removedEdges: Edge[] = [];

  const nextNodes = nodes.filter((node) => {
    if (nodeSet.has(node.id)) {
      removedNodes.push(node);
      return false;
    }
    return true;
  });

  const nextEdges = edges.filter((edge) => {
    if (edgeSet.has(edge.id) || nodeSet.has(edge.source) || nodeSet.has(edge.target)) {
      removedEdges.push(edge);
      return false;
    }
    return true;
  });

  return {
    nodes: nextNodes,
    edges: nextEdges,
    removedNodeIds: removedNodes.map((node) => node.id),
    removedEdgeIds: removedEdges.map((edge) => edge.id),
    removedNodes,
    removedEdges,
  };
}

// ---------------------------------------------------------------------------
// Selection replacement
// ---------------------------------------------------------------------------

/**
 * Select exactly the supplied node/edge sets; every other node and edge is
 * deselected. Passing an empty set clears selection.
 */
export function selectOnly(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  nodeIds: ReadonlySet<string> | readonly string[] = [],
  edgeIds: ReadonlySet<string> | readonly string[] = [],
): { nodes: Node<PatchNodeData>[]; edges: Edge[] } {
  const nodeSet = toIdSet(nodeIds);
  const edgeSet = toIdSet(edgeIds);
  return {
    nodes: nodes.map((node) =>
      node.selected === nodeSet.has(node.id) ? node : { ...node, selected: nodeSet.has(node.id) },
    ),
    edges: edges.map((edge) =>
      edge.selected === edgeSet.has(edge.id) ? edge : { ...edge, selected: edgeSet.has(edge.id) },
    ),
  };
}

// ---------------------------------------------------------------------------
// Placement math
// ---------------------------------------------------------------------------

export interface GraphBounds {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

/** Bounding box of node positions; `null` when there are no nodes. */
export function getNodeBounds(nodes: Node<PatchNodeData>[]): GraphBounds | null {
  if (nodes.length === 0) return null;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const node of nodes) {
    minX = Math.min(minX, node.position.x);
    minY = Math.min(minY, node.position.y);
    maxX = Math.max(maxX, node.position.x);
    maxY = Math.max(maxY, node.position.y);
  }
  return { minX, minY, maxX, maxY };
}

export interface RelativeNodePosition {
  nodeId: string;
  /** Offset from the selection's minimum-x/minimum-y origin. */
  x: number;
  y: number;
}

/**
 * Positions of the supplied nodes relative to the selection's top-left
 * (min-x/min-y) corner. Empty input yields an empty list.
 */
export function getRelativeNodePositions(
  nodes: Node<PatchNodeData>[],
): RelativeNodePosition[] {
  const bounds = getNodeBounds(nodes);
  if (!bounds) return [];
  return nodes.map((node) => ({
    nodeId: node.id,
    x: node.position.x - bounds.minX,
    y: node.position.y - bounds.minY,
  }));
}

// ---------------------------------------------------------------------------
// Command transforms
// ---------------------------------------------------------------------------

/**
 * Offset the positions of the supplied nodes by `dx`/`dy` flow pixels; every
 * other node is returned untouched. Used by the nudge commands (history
 * ownership and ref/state writes stay with the caller).
 */
export function offsetNodePositions(
  nodes: Node<PatchNodeData>[],
  nodeIds: ReadonlySet<string> | readonly string[],
  dx: number,
  dy: number,
): Node<PatchNodeData>[] {
  const ids = toIdSet(nodeIds);
  return nodes.map((node) =>
    ids.has(node.id)
      ? { ...node, position: { x: node.position.x + dx, y: node.position.y + dy } }
      : node,
  );
}

/** Node-data fields the selection-based toggle commands write. */
export type PluginTogglePatch = Pick<PatchNodeData, "bypassed" | "muted" | "configureMode">;

/**
 * Patch the supplied plugin-node IDs with the given data fields; every other
 * node is returned untouched, and non-plugin nodes are never touched even when
 * listed. Used by toggle-bypass / toggle-param-config (history ownership and
 * ref/state writes stay with the caller).
 */
export function patchPluginNodeData(
  nodes: Node<PatchNodeData>[],
  nodeIds: ReadonlySet<string> | readonly string[],
  patch: Partial<PluginTogglePatch>,
): Node<PatchNodeData>[] {
  const ids = toIdSet(nodeIds);
  return nodes.map((node) =>
    ids.has(node.id) && node.data.type === "plugin"
      ? { ...node, data: { ...node.data, ...patch } }
      : node,
  );
}

// ---------------------------------------------------------------------------
// Collision-safe IDs
// ---------------------------------------------------------------------------

let fallbackIdCounter = 0;

function freshUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  // Module-level monotonic fallback: unique across rapid batch creation even
  // when the timestamp and random fragment collide.
  fallbackIdCounter += 1;
  const randomPart = Math.random().toString(36).slice(2, 10);
  return `${Date.now().toString(36)}-${randomPart}-${fallbackIdCounter.toString(36)}`;
}

/** Fresh, collision-safe plugin node ID (<= 128 chars, batch-safe). */
export function createPluginNodeId(): string {
  return `plugin-${freshUuid()}`;
}

export function createMidiNodeId(): string {
  return `midi-input-${freshUuid()}`;
}

/** Fresh, collision-safe edge ID (<= 128 chars, batch-safe). */
export function createEdgeId(): string {
  return `edge-${freshUuid()}`;
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

function toIdSet(ids: ReadonlySet<string> | readonly string[]): ReadonlySet<string> {
  return ids instanceof Set ? ids : new Set(ids);
}
