import type { Edge, Node } from "@xyflow/react";
import type { ParamPageGrid, PatchNodeData } from "../../types";
import { createEdgeId, createPluginNodeId } from "./operations";

/**
 * Strict, versioned text payload codec and materializer for copying plugin
 * sub-graphs. The payload holds plugin nodes only, plus edges internal to
 * those nodes. Payload node identity is an opaque source key used solely to
 * reconnect internal edges; it is never trusted as the pasted node ID.
 *
 * No React hooks, listeners, Tauri invokes, stores, or licensing logic.
 */

/** Top-level marker and version of the clipboard payload format. */
export const GRAPH_CLIPBOARD_KIND = "patchtray/nodes@1";

/** Conservative bounds for decode validation (documented limits). */
export const GRAPH_CLIPBOARD_MAX_NODES = 256;
export const GRAPH_CLIPBOARD_MAX_EDGES = 4096;
/** Oversized-text rejection budget: 32 MiB of UTF-8 text. */
export const GRAPH_CLIPBOARD_MAX_TEXT_BYTES = 32 * 1024 * 1024;
export const GRAPH_CLIPBOARD_MAX_PARAM_PAGES = 256;
export const GRAPH_CLIPBOARD_MAX_PARAM_PAGE_SLOTS = 64;

export interface GraphClipboardNode {
  /**
   * Opaque source key: only used to reconnect internal edges. The materializer
   * always remaps it to a fresh node ID.
   */
  key: string;
  path: string;
  state: string;
  label: string;
  pluginLabel?: string;
  bypassed: boolean;
  muted: boolean;
  /** Positive integer channel count. */
  channels: number;
  /** Position relative to the selection's min-x/min-y origin. */
  x: number;
  y: number;
  /** Page-aware grid customization; `null` entries mean auto-populate. */
  paramPages?: Array<ParamPageGrid | null>;
  pageCount?: number;
  currentPage?: number;
  collapsed?: boolean;
  configureMode?: boolean;
}

export interface GraphClipboardEdge {
  /** Source key of a payload node. */
  source: string;
  /** Target key of a payload node. */
  target: string;
}

export interface GraphClipboardPayload {
  kind: typeof GRAPH_CLIPBOARD_KIND;
  nodes: GraphClipboardNode[];
  edges: GraphClipboardEdge[];
}

/**
 * Build a payload from the current graph. Callers pass the intended selection
 * (typically the selected plugin nodes); I/O nodes, callbacks, `params`,
 * meters, `editorOpen`, `driverName`, latency/routing fields, selection flags
 * and all device/I/O binding data are excluded.
 *
 * `stateOverrides` maps payload node keys (original node IDs) to fresh plugin
 * state from the native live-state command; it wins over stale `node.data.state`.
 */
export function createGraphClipboardPayload(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  stateOverrides?: Record<string, string>,
): GraphClipboardPayload {
  const pluginNodes = nodes.filter((node) => node.data.type === "plugin");
  const bounds = getMinCorner(pluginNodes);
  const nodeIds = new Set(pluginNodes.map((node) => node.id));
  const internalEdges = edges.filter(
    (edge) => nodeIds.has(edge.source) && nodeIds.has(edge.target),
  );

  return {
    kind: GRAPH_CLIPBOARD_KIND,
    nodes: pluginNodes.map((node) => ({
      key: node.id,
      path: node.data.path ?? "",
      state: stateOverrides?.[node.id] ?? node.data.state ?? "",
      label: node.data.label,
      pluginLabel: node.data.pluginLabel,
      bypassed: node.data.bypassed ?? false,
      muted: node.data.muted ?? false,
      channels:
        typeof node.data.channels === "number" &&
        Number.isInteger(node.data.channels) &&
        node.data.channels > 0
          ? node.data.channels
          : 2,
      x: bounds ? node.position.x - bounds.minX : node.position.x,
      y: bounds ? node.position.y - bounds.minY : node.position.y,
      paramPages: node.data.paramPages?.map((page) => (page ? [...page] : null)),
      pageCount: node.data.pageCount,
      currentPage: node.data.currentPage,
      collapsed: node.data.collapsed,
      configureMode: node.data.configureMode,
    })),
    edges: internalEdges.map((edge) => ({ source: edge.source, target: edge.target })),
  };
}

/** Serialize a payload to its text form. */
export function encodeGraphClipboardPayload(payload: GraphClipboardPayload): string {
  return JSON.stringify(payload);
}

/**
 * Parse and strictly validate clipboard text.
 *
 * Returns `null` for: invalid JSON, wrong marker/version, malformed or unknown
 * node/edge entries, duplicate source keys, non-finite positions, invalid
 * channel counts, dangling edge references, excessive node/edge/param-page
 * counts, and oversized text. Extra unknown properties on a node/edge are
 * ignored (forward compatibility) rather than treated as the entry itself.
 */
export function decodeGraphClipboardPayload(text: string): GraphClipboardPayload | null {
  if (text.length === 0) return null;
  if (utf8ByteLength(text) > GRAPH_CLIPBOARD_MAX_TEXT_BYTES) return null;

  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }

  if (!isRecord(parsed) || parsed.kind !== GRAPH_CLIPBOARD_KIND) return null;
  if (!Array.isArray(parsed.nodes) || !Array.isArray(parsed.edges)) return null;
  if (parsed.nodes.length > GRAPH_CLIPBOARD_MAX_NODES) return null;
  if (parsed.edges.length > GRAPH_CLIPBOARD_MAX_EDGES) return null;

  const seenKeys = new Set<string>();
  const nodes: GraphClipboardNode[] = [];
  for (const rawNode of parsed.nodes) {
    const node = decodeNode(rawNode, seenKeys);
    if (!node) return null;
    nodes.push(node);
  }

  const keys = new Set(nodes.map((node) => node.key));
  const edges: GraphClipboardEdge[] = [];
  for (const rawEdge of parsed.edges) {
    const edge = decodeEdge(rawEdge, keys);
    if (!edge) return null;
    edges.push(edge);
  }

  return { kind: GRAPH_CLIPBOARD_KIND, nodes, edges };
}

/**
 * Materialize a validated payload into fresh React Flow nodes and edges.
 *
 * `anchor` is the placement of the cluster's top-left (min-x/min-y) corner;
 * relative positions inside the payload are preserved. Every node and edge ID
 * is remapped via `idFactory` (collision-safe by default), and decoded values
 * are never spread into React Flow objects. Nodes get `type: "patch"`,
 * `draggable`, `deletable`, plugin `data`, and `selected: true`. Edges use
 * stereo handles and the app-consistent animated styling (derived styling may
 * correct colors later).
 */
export function materializeGraphClipboardPayload(
  payload: GraphClipboardPayload,
  anchor: { x: number; y: number },
  idFactory: GraphClipboardIdFactory = DEFAULT_ID_FACTORY,
): { nodes: Node<PatchNodeData>[]; edges: Edge[] } {
  const keyToId = new Map<string, string>();

  const nodes: Node<PatchNodeData>[] = payload.nodes.map((node) => {
    const id = idFactory.nodeId(node.key);
    keyToId.set(node.key, id);
    const data: PatchNodeData = {
      label: node.label,
      type: "plugin",
      path: node.path,
      pluginLabel: node.pluginLabel,
      bypassed: node.bypassed,
      muted: node.muted,
      state: node.state,
      channels: node.channels,
      paramPages: node.paramPages?.map((page) => (page ? [...page] : page)),
      pageCount: node.pageCount,
      currentPage: node.currentPage,
      collapsed: node.collapsed,
      configureMode: node.configureMode,
    };
    return {
      id,
      type: "patch",
      position: { x: anchor.x + node.x, y: anchor.y + node.y },
      draggable: true,
      deletable: true,
      selected: true,
      data,
    };
  });

  const edges: Edge[] = [];
  for (const entry of payload.edges) {
    const source = keyToId.get(entry.source);
    const target = keyToId.get(entry.target);
    if (!source || !target) continue;
    edges.push({
      id: idFactory.edgeId(),
      source,
      target,
      sourceHandle: "out-stereo",
      targetHandle: "in-stereo",
      animated: true,
      style: { stroke: "#00ff66", strokeWidth: 2, strokeDasharray: "6, 4" },
    });
  }

  return { nodes, edges };
}

// ---------------------------------------------------------------------------
// Types and helpers
// ---------------------------------------------------------------------------

/** Injectable ID generation so tests can remap deterministically. */
export interface GraphClipboardIdFactory {
  /** Fresh, collision-safe ID for the node materialized from `sourceKey`. */
  nodeId(sourceKey: string): string;
  /** Fresh, collision-safe ID for each materialized edge. */
  edgeId(): string;
}

const DEFAULT_ID_FACTORY: GraphClipboardIdFactory = {
  nodeId: () => createPluginNodeId(),
  edgeId: () => createEdgeId(),
};

function getMinCorner(nodes: Node<PatchNodeData>[]): { minX: number; minY: number } | null {
  if (nodes.length === 0) return null;
  let minX = Infinity;
  let minY = Infinity;
  for (const node of nodes) {
    minX = Math.min(minX, node.position.x);
    minY = Math.min(minY, node.position.y);
  }
  return { minX, minY };
}

function utf8ByteLength(text: string): number {
  return typeof TextEncoder === "undefined"
    ? text.length
    : new TextEncoder().encode(text).length;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function isPositiveInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value > 0;
}

function isNonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

function decodeNode(raw: unknown, seenKeys: Set<string>): GraphClipboardNode | null {
  if (!isRecord(raw)) return null;
  const { key, path, state, label, pluginLabel, bypassed, muted: rawMuted, channels, x, y } = raw;
  if (!isNonEmptyString(key) || seenKeys.has(key)) return null;
  if (typeof path !== "string" || typeof state !== "string") return null;
  if (!isNonEmptyString(label)) return null;
  if (typeof bypassed !== "boolean") return null;
  // `muted` is optional for backward compatibility with older clipboards.
  const muted = typeof rawMuted === "boolean" ? rawMuted : false;
  if (!isPositiveInteger(channels)) return null;
  if (!isFiniteNumber(x) || !isFiniteNumber(y)) return null;
  if (pluginLabel !== undefined && typeof pluginLabel !== "string") return null;

  const { pageCount, currentPage, collapsed, configureMode } = raw;
  if (pageCount !== undefined && !isPositiveInteger(pageCount)) return null;
  if (currentPage !== undefined && !isNonNegativeInteger(currentPage)) return null;
  if (collapsed !== undefined && typeof collapsed !== "boolean") return null;
  if (configureMode !== undefined && typeof configureMode !== "boolean") return null;

  let paramPages: Array<ParamPageGrid | null> | undefined;
  if (raw.paramPages !== undefined) {
    if (!Array.isArray(raw.paramPages)) return null;
    if (raw.paramPages.length > GRAPH_CLIPBOARD_MAX_PARAM_PAGES) return null;
    paramPages = [];
    for (const page of raw.paramPages) {
      if (page === null) {
        paramPages.push(null);
        continue;
      }
      if (!Array.isArray(page) || page.length > GRAPH_CLIPBOARD_MAX_PARAM_PAGE_SLOTS) {
        return null;
      }
      const grid: number[] = [];
      for (const slot of page) {
        if (typeof slot !== "number" || !Number.isInteger(slot)) return null;
        grid.push(slot);
      }
      paramPages.push(grid);
    }
  }

  seenKeys.add(key);
  return {
    key,
    path,
    state,
    label,
    pluginLabel,
    bypassed,
    muted,
    channels,
    x,
    y,
    paramPages,
    pageCount,
    currentPage,
    collapsed,
    configureMode,
  };
}

function decodeEdge(raw: unknown, keys: ReadonlySet<string>): GraphClipboardEdge | null {
  if (!isRecord(raw)) return null;
  const { source, target } = raw;
  if (!isNonEmptyString(source) || !isNonEmptyString(target)) return null;
  if (source === target) return null;
  if (!keys.has(source) || !keys.has(target)) return null;
  return { source, target };
}
