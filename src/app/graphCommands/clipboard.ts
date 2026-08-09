import type { Edge, Node } from "@xyflow/react";
import type { MidiBinding, MidiChannelFilter, ParamPageGrid, PatchNodeData } from "../../types";
import { MAX_PARAM_PAGES } from "../../types";
import { edgeSignalKind, midiEdgeFilter, midiEdgePresentation, normalizeMidiFilter } from "../../utils/graphUtils";
import { createEdgeId, createMidiNodeId, createPluginNodeId } from "./operations";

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
/**
 * Effective param-page cap for decoded payloads: the hard five-page model
 * (shared `MAX_PARAM_PAGES`; no duplicate magic 5). Legacy payloads carrying
 * more pages are clamped to the first five instead of being rejected.
 */
export const GRAPH_CLIPBOARD_MAX_PARAM_PAGES = MAX_PARAM_PAGES;
export const GRAPH_CLIPBOARD_MAX_PARAM_PAGE_SLOTS = 64;
/** Backend graph-policy limits, measured over the original UTF-8 strings. */
export const GRAPH_CLIPBOARD_MAX_MIDI_IDENTIFIER_BYTES = 1024;
export const GRAPH_CLIPBOARD_MAX_MIDI_NAME_BYTES = 256;

interface GraphClipboardNodeBase {
  /**
   * Opaque source key: only used to reconnect internal edges. The materializer
   * always remaps it to a fresh node ID.
   */
  key: string;
  label: string;
  /** Position relative to the selection's min-x/min-y origin. */
  x: number;
  y: number;
}

export interface GraphClipboardPluginNode extends GraphClipboardNodeBase {
  type: "plugin";
  path: string;
  state: string;
  pluginLabel?: string;
  bypassed: boolean;
  muted: boolean;
  channels: number;
  paramPages?: Array<ParamPageGrid | null>;
  pageCount?: number;
  currentPage?: number;
  collapsed?: boolean;
  configureMode?: boolean;
}

export interface GraphClipboardMidiNode extends GraphClipboardNodeBase {
  type: "midi_input";
  midi_binding: MidiBinding;
}

export type GraphClipboardNode = GraphClipboardPluginNode | GraphClipboardMidiNode;

export interface GraphClipboardEdge {
  /** Source key of a payload node. */
  source: string;
  /** Target key of a payload node. */
  target: string;
  kind: "audio" | "midi";
  filter?: MidiChannelFilter;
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
  const copyableNodes = nodes.filter((node) =>
    node.data.type === "plugin" ||
    (node.data.type === "midi_input" && decodeMidiBinding(node.data.midi_binding) !== null),
  );
  const bounds = getMinCorner(copyableNodes);
  const nodeIds = new Set(copyableNodes.map((node) => node.id));
  const internalEdges = edges.filter(
    (edge) => nodeIds.has(edge.source) && nodeIds.has(edge.target),
  );

  return {
    kind: GRAPH_CLIPBOARD_KIND,
    nodes: copyableNodes.map((node): GraphClipboardNode => {
      const position = {
        x: bounds ? node.position.x - bounds.minX : node.position.x,
        y: bounds ? node.position.y - bounds.minY : node.position.y,
      };
      if (node.data.type === "midi_input") {
        // The filter above guarantees this binding is valid. Rebuild the
        // object field-by-field so stray runtime properties never enter the
        // clipboard format.
        const midiBinding = decodeMidiBinding(node.data.midi_binding)!;
        return {
          key: node.id,
          type: "midi_input",
          label: node.data.label,
          midi_binding: midiBinding,
          ...position,
        };
      }
      return {
        key: node.id,
        type: "plugin",
        path: node.data.path ?? "",
        state: stateOverrides?.[node.id] ?? node.data.state ?? "",
        label: node.data.label,
        pluginLabel: node.data.pluginLabel,
        bypassed: node.data.bypassed ?? false,
        muted: node.data.muted ?? false,
        channels: Number.isInteger(node.data.channels) && node.data.channels > 0 ? node.data.channels : 2,
        ...position,
        paramPages: node.data.paramPages?.map((page) => (page ? [...page] : null)),
        pageCount: node.data.pageCount,
        currentPage: node.data.currentPage,
        collapsed: node.data.collapsed,
        configureMode: node.data.configureMode,
      };
    }),
    edges: internalEdges.map((edge) => {
      const kind = edgeSignalKind(edge);
      const filter = kind === "midi" ? midiEdgeFilter(edge) : undefined;
      return { source: edge.source, target: edge.target, kind, ...(filter ? { filter } : {}) };
    }),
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
 * channel counts, dangling edge references, excessive node/edge counts, and
 * oversized text. Legacy payloads with more than five param pages are clamped
 * to the first five (pageCount to 1..5, currentPage to 0..4) rather than
 * rejected. Extra unknown properties on a node/edge are ignored (forward
 * compatibility) rather than treated as the entry itself.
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
  if (parsed.nodes.length === 0) return null;
  if (parsed.nodes.length > GRAPH_CLIPBOARD_MAX_NODES) return null;
  if (parsed.edges.length > GRAPH_CLIPBOARD_MAX_EDGES) return null;

  const seenKeys = new Set<string>();
  const nodes: GraphClipboardNode[] = [];
  for (const rawNode of parsed.nodes) {
    const node = decodeNode(rawNode, seenKeys);
    if (!node) return null;
    nodes.push(node);
  }

  const nodeTypes = new Map(nodes.map((node) => [node.key, node.type] as const));
  const seenRoutes = new Set<string>();
  const edges: GraphClipboardEdge[] = [];
  for (const rawEdge of parsed.edges) {
    const edge = decodeEdge(rawEdge, nodeTypes, seenRoutes);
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

  const nodes: Node<PatchNodeData>[] = [];
  for (const node of payload.nodes) {
    // Defense in depth for callers that construct the exported payload type
    // directly instead of going through decodeGraphClipboardPayload.
    const midiBinding = node.type === "midi_input"
      ? decodeMidiBinding(node.midi_binding)
      : null;
    if (node.type === "midi_input" && !midiBinding) continue;

    const id = node.type === "midi_input"
      ? (idFactory.midiNodeId?.(node.key) ?? createMidiNodeId())
      : idFactory.nodeId(node.key);
    keyToId.set(node.key, id);
    if (node.type === "midi_input") {
      nodes.push({
        id,
        type: "patch",
        position: { x: anchor.x + node.x, y: anchor.y + node.y },
        draggable: true,
        deletable: true,
        selected: true,
        data: {
          label: node.label,
          type: "midi_input",
          channels: 0,
          midi_binding: midiBinding!,
          midiStatus: "missing",
        },
      });
      continue;
    }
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
    nodes.push({
      id,
      type: "patch",
      position: { x: anchor.x + node.x, y: anchor.y + node.y },
      draggable: true,
      deletable: true,
      selected: true,
      data,
    });
  }

  const edges: Edge[] = [];
  const nodeTypes = new Map(payload.nodes.map((node) => [node.key, node.type] as const));
  const seenRoutes = new Set<string>();
  for (const entry of payload.edges) {
    if (!clipboardEdgeTopologyValid(entry, nodeTypes, seenRoutes)) continue;
    const source = keyToId.get(entry.source);
    const target = keyToId.get(entry.target);
    if (!source || !target) continue;
    edges.push({
      id: idFactory.edgeId(),
      source,
      target,
      sourceHandle: entry.kind === "midi" ? "out-midi" : "out-stereo",
      targetHandle: entry.kind === "midi" ? "in-midi" : "in-stereo",
      data: entry.kind === "midi"
        ? { kind: "midi", ...(normalizeMidiFilter(entry.filter) ? { filter: normalizeMidiFilter(entry.filter) } : {}) }
        : { kind: "audio" },
      ...(entry.kind === "midi"
        ? midiEdgePresentation(entry.filter)
        : { animated: true, style: { stroke: "#00ff66", strokeWidth: 2, strokeDasharray: "6, 4" } }),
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
  midiNodeId?(sourceKey: string): string;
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

/**
 * Validate and canonicalize a MIDI binding against the native graph policy.
 * Whitespace around a valid identifier/name is significant and is preserved;
 * only the emptiness check is performed on the trimmed value.
 */
function decodeMidiBinding(value: unknown): MidiBinding | null {
  if (!isRecord(value)) return null;
  const { identifier, name, protocol } = value;
  if (typeof identifier !== "string" || identifier.trim().length === 0) return null;
  if (typeof name !== "string" || name.trim().length === 0) return null;
  if (utf8ByteLength(identifier) > GRAPH_CLIPBOARD_MAX_MIDI_IDENTIFIER_BYTES) return null;
  if (utf8ByteLength(name) > GRAPH_CLIPBOARD_MAX_MIDI_NAME_BYTES) return null;
  if (protocol !== "midi1") return null;
  return { identifier, name, protocol: "midi1" };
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
  const { key, label, x, y } = raw;
  if (!isNonEmptyString(key) || seenKeys.has(key)) return null;
  if (!isNonEmptyString(label)) return null;
  if (!isFiniteNumber(x) || !isFiniteNumber(y)) return null;
  const type = raw.type === undefined ? "plugin" : raw.type;
  if (type === "midi_input") {
    const midiBinding = decodeMidiBinding(raw.midi_binding);
    if (!midiBinding) return null;
    seenKeys.add(key);
    return {
      key,
      type: "midi_input",
      label,
      x,
      y,
      midi_binding: midiBinding,
    };
  }
  if (type !== "plugin") return null;

  const { path, state, pluginLabel, bypassed, muted: rawMuted, channels } = raw;
  if (typeof path !== "string" || typeof state !== "string") return null;
  if (typeof bypassed !== "boolean") return null;
  const muted = typeof rawMuted === "boolean" ? rawMuted : false;
  if (!isPositiveInteger(channels)) return null;
  if (pluginLabel !== undefined && typeof pluginLabel !== "string") return null;

  const { pageCount: rawPageCount, currentPage: rawCurrentPage, collapsed, configureMode } = raw;
  if (rawPageCount !== undefined && !isPositiveInteger(rawPageCount)) return null;
  if (rawCurrentPage !== undefined && !isNonNegativeInteger(rawCurrentPage)) return null;
  if (collapsed !== undefined && typeof collapsed !== "boolean") return null;
  if (configureMode !== undefined && typeof configureMode !== "boolean") return null;
  // Hard five-page model: clamp legacy persisted page count / current page.
  const pageCount = rawPageCount === undefined ? undefined : Math.min(rawPageCount, MAX_PARAM_PAGES);
  const currentPage =
    rawCurrentPage === undefined ? undefined : Math.min(rawCurrentPage, MAX_PARAM_PAGES - 1);

  let paramPages: Array<ParamPageGrid | null> | undefined;
  if (raw.paramPages !== undefined) {
    if (!Array.isArray(raw.paramPages)) return null;
    paramPages = [];
    // Legacy payloads may exceed the hard five-page cap. Entries are still
    // validated, but only the first five pages are kept — a large page count
    // alone is never a rejection reason.
    for (const page of raw.paramPages) {
      if (paramPages.length >= MAX_PARAM_PAGES) break;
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
    type: "plugin",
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

function clipboardEdgeTopologyValid(
  edge: Pick<GraphClipboardEdge, "source" | "target" | "kind">,
  nodeTypes: ReadonlyMap<string, GraphClipboardNode["type"]>,
  seenRoutes: Set<string>,
): boolean {
  const sourceType = nodeTypes.get(edge.source);
  const targetType = nodeTypes.get(edge.target);
  if (!sourceType || !targetType || edge.source === edge.target) return false;
  if (edge.kind === "midi") {
    if (sourceType !== "midi_input" || targetType !== "plugin") return false;
  } else if (sourceType !== "plugin" || targetType !== "plugin") {
    return false;
  }
  const routeKey = JSON.stringify([edge.kind, edge.source, edge.target]);
  if (seenRoutes.has(routeKey)) return false;
  seenRoutes.add(routeKey);
  return true;
}

function decodeEdge(
  raw: unknown,
  nodeTypes: ReadonlyMap<string, GraphClipboardNode["type"]>,
  seenRoutes: Set<string>,
): GraphClipboardEdge | null {
  if (!isRecord(raw)) return null;
  const { source, target } = raw;
  if (!isNonEmptyString(source) || !isNonEmptyString(target)) return null;
  const kind = raw.kind === undefined ? "audio" : raw.kind;
  if (kind !== "audio" && kind !== "midi") return null;
  let filter: MidiChannelFilter | undefined;
  if (kind === "midi" && raw.filter !== undefined) {
    if (!isRecord(raw.filter) || (raw.filter.channels !== undefined && !Array.isArray(raw.filter.channels))) return null;
    const channels = raw.filter.channels ?? [];
    if (!channels.every((channel) => Number.isInteger(channel) && channel >= 1 && channel <= 16)) return null;
    filter = normalizeMidiFilter({ channels });
  }
  const edge: GraphClipboardEdge = {
    source,
    target,
    kind,
    ...(filter ? { filter } : {}),
  };
  return clipboardEdgeTopologyValid(edge, nodeTypes, seenRoutes) ? edge : null;
}
