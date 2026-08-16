import type { Edge, Node } from "@xyflow/react";

import type {
  DeviceAffinity,
  GraphEdgeData,
  MidiBinding,
  MidiChannelFilter,
  MidiControlBindingRecord,
  MidiControlIssue,
  ParamDescriptor,
  ParamPageGrid,
  ParamPages,
  PatchNodeData,
} from "../types";
import { MAX_PARAM_PAGES, PARAM_GRID_SLOTS } from "../types";

type SerializedGraph = {
  schema_version?: 1 | 2 | 3 | 4;
  device_affinity?: DeviceAffinity;
  midi_control_bindings?: unknown;
  nodes: Array<{
    id: string;
    type: "input" | "output" | "plugin" | "midi_input";
    path?: string;
    bypassed?: boolean;
    muted?: boolean;
    num_inputs?: number;
    num_outputs?: number;
    x?: number;
    y?: number;
    state?: string;
    portType?: "mono" | "stereo";
    selectedChannels?: number[];
    device_binding?: { mode: "mono" | "stereo"; channels: number[] };
    /**
     * Plugin display name (UI-only). Set from the plugin library name on create.
     * Absent on older presets → fall back to path stem or "VST3 Plugin".
     */
    pluginLabel?: string;
    /** User-defined input/output display name. Absent → the node-type default. */
    label?: string;
    /** Page-aware grids (preferred). */
    paramPages?: ParamPages;
    /** @deprecated Legacy flat page-0 grid; still accepted on load. */
    paramGrid?: number[];
    /** User-defined minimum page count (Phase C). */
    pageCount?: number;
    currentPage?: number;
    collapsed?: boolean;
    configureMode?: boolean;
    midi_binding?: MidiBinding;
  }>;
  connections: Array<
    | {
        kind?: "audio";
        source: string;
        source_channel: number;
        target: string;
        target_channel: number;
      }
    | {
        kind: "midi";
        source: string;
        target: string;
        filter?: MidiChannelFilter;
      }
  >;
};

/** Untyped legacy React Flow edges are audio for in-memory v1/v2 compatibility. */
export function edgeSignalKind(edge: Edge): "audio" | "midi" {
  return (edge.data as GraphEdgeData | undefined)?.kind === "midi" ? "midi" : "audio";
}

export function midiEdgeFilter(edge: Edge): MidiChannelFilter | undefined {
  const data = edge.data as GraphEdgeData | undefined;
  return data?.kind === "midi" ? normalizeMidiFilter(data.filter) : undefined;
}

/** Canonical 1..16 channel allow-list; undefined means all channels. */
export function normalizeMidiFilter(filter?: MidiChannelFilter): MidiChannelFilter | undefined {
  const channels = Array.from(new Set(filter?.channels ?? []))
    .filter((channel) => Number.isInteger(channel) && channel >= 1 && channel <= 16)
    .sort((left, right) => left - right);
  return channels.length > 0 && channels.length < 16 ? { channels } : undefined;
}

export function midiEdgePresentation(filter?: MidiChannelFilter) {
  const normalized = normalizeMidiFilter(filter);
  return {
    label: normalized?.channels?.length
      ? `MIDI · ch ${normalized.channels.join(",")}`
      : "MIDI · all ch",
    ariaLabel: normalized?.channels?.length
      ? `MIDI route, channels ${normalized.channels.join(", ")}`
      : "MIDI route, all channels",
    animated: false,
    style: { stroke: "#ff9f43", strokeWidth: 2.5, strokeDasharray: "2, 5" },
    labelStyle: { fill: "#f5f5f5", fontFamily: "var(--font-mono)", fontSize: "var(--text-tiny)" },
    labelBgStyle: { fill: "#0a090d", fillOpacity: 0.94 },
    labelBgPadding: [5, 3] as [number, number],
    labelBgBorderRadius: 0,
  };
}

/**
 * UI handle convention (single port per side):
 *   - Input node:  source handle id "out-stereo"
 *   - Output node: target handle id "in-stereo"
 *   - Plugin node:  target handle id "in-stereo", source handle id "out-stereo"
 *
 * Backend convention (per-channel):
 *   - Each stereo link is serialized as 2 connections with source_channel/target_channel = 0 and 1.
 *   - Mono links use a single connection with channel 0.
 *
 * The serializer expands a single UI edge into per-channel backend connections.
 * The loader collapses per-channel backend connections back into a single UI edge.
 */

function channelCount(node: Node<PatchNodeData>): number {
  if (node.data.type === "input") {
    return canonicalBinding(node)?.channels.length ?? 2;
  }
  if (node.data.type === "output") {
    return canonicalBinding(node)?.channels.length ?? 2;
  }
  return node.data.channels ?? 2;
}

function canonicalBinding(node: Node<PatchNodeData>) {
  if (node.data.type !== "input" && node.data.type !== "output") return undefined;
  const channels = node.data.device_binding?.channels ?? node.data.selectedChannels ?? [0, 1];
  return {
    mode: (node.data.device_binding?.mode ?? node.data.portType ?? (channels.length === 1 ? "mono" : "stereo")) as "mono" | "stereo",
    channels: [...channels],
  };
}

/**
 * Whether a param may appear on the node grid / contribute to page count.
 * Excludes Hidden/Bypass/Preset widgets, bypass-by-name, and MIDI/CC titles.
 * Shared by PatchNode and App so eligible counts cannot drift.
 */
export function isEligibleNodeParam(p: Pick<ParamDescriptor, "title" | "widgetType">): boolean {
  const isExcludedWidget =
    p.widgetType === "Hidden" || p.widgetType === "Bypass" || p.widgetType === "Preset";
  const titleLower = p.title.toLowerCase();
  const isBypassByName = titleLower === "bypass" || titleLower === "master bypass";
  const isMidi =
    titleLower.startsWith("midi ") ||
    titleLower.includes("midi cc") ||
    titleLower === "midi" ||
    /^cc\s*\d+$/.test(titleLower);
  return !isExcludedWidget && !isBypassByName && !isMidi;
}

/** Filter params to those eligible for the node grid (stable order, no re-sort). */
export function filterEligibleNodeParams(
  params: ParamDescriptor[] | undefined | null,
): ParamDescriptor[] {
  return (params || []).filter(isEligibleNodeParam);
}

const COMMON_NODE_PARAM_NAMES = [
  "gain",
  "output",
  "mix",
  "drive",
  "cutoff",
  "frequency",
  "resonance",
  "threshold",
  "ratio",
  "attack",
  "release",
  "volume",
  "pan",
];

/**
 * Promote curated params first, then commonly adjusted parameters, preserving
 * original order within each tie group. Curated wins over common-title matches:
 * `isCurated === true` params always precede them when auto-populating pages.
 */
export function prioritizeCommonNodeParams(params: ParamDescriptor[]): ParamDescriptor[] {
  return [...params].sort((left, right) => {
    if (left.isCurated !== right.isCurated) return left.isCurated ? -1 : 1;
    const leftCommon = COMMON_NODE_PARAM_NAMES.some((name) =>
      left.title.toLowerCase().includes(name),
    );
    const rightCommon = COMMON_NODE_PARAM_NAMES.some((name) =>
      right.title.toLowerCase().includes(name),
    );
    if (leftCommon === rightCommon) return 0;
    return leftCommon ? -1 : 1;
  });
}

/** Six empty slots (`-1`) — explicit user page baseline. */
export function emptyParamPageGrid(): ParamPageGrid {
  return Array(PARAM_GRID_SLOTS).fill(-1);
}

/** Normalize a single page grid to exactly PARAM_GRID_SLOTS slots (`-1` = empty). */
export function normalizeParamPageGrid(grid: number[] | null | undefined): ParamPageGrid | null {
  return normalizeParamGrid(grid, false);
}

/**
 * Normalize a grid, optionally preserving the old flat-grid convention where
 * parameter ID 0 represented an empty slot.
 */
function normalizeParamGrid(
  grid: number[] | null | undefined,
  zeroIsEmpty: boolean,
): ParamPageGrid | null {
  if (!grid || grid.length === 0) return null;
  const next: number[] = Array(PARAM_GRID_SLOTS).fill(-1);
  for (let i = 0; i < PARAM_GRID_SLOTS; i++) {
    const v = grid[i];
    if (v === undefined || v === null || v === -1 || (zeroIsEmpty && v === 0)) {
      next[i] = -1;
    } else {
      next[i] = v;
    }
  }
  return next;
}

/**
 * Build canonical page-aware `paramPages` from either the new field or a legacy
 * flat `paramGrid` (mapped to page 0). Returns `undefined` when nothing is configured.
 * Hard five-page model: truncates to the first `MAX_PARAM_PAGES` pages before
 * dropping trailing nulls, so there is never page-6 state.
 */
export function normalizeParamPages(
  paramPages?: ParamPages | null,
  legacyParamGrid?: number[] | null,
): ParamPages | undefined {
  if (paramPages && paramPages.length > 0) {
    const pages: ParamPages = paramPages
      .slice(0, MAX_PARAM_PAGES)
      .map((page) => normalizeParamPageGrid(page ?? undefined));
    // Drop trailing nulls so sparse maps stay compact.
    while (pages.length > 0 && (pages[pages.length - 1] == null)) {
      pages.pop();
    }
    return pages.length > 0 ? pages : undefined;
  }
  const page0 = normalizeParamGrid(legacyParamGrid ?? undefined, true);
  if (!page0) return undefined;
  return [page0];
}

/**
 * Read the configured grid for one page, or null when that page is auto.
 * `null` / missing = auto-populate from ordered eligible params;
 * an explicit all-`-1` grid is a user-cleared page (empty slots), not auto.
 */
export function getParamPageGrid(
  paramPages: ParamPages | undefined,
  page: number,
): ParamPageGrid | null {
  if (!paramPages || page < 0 || page >= paramPages.length) return null;
  return normalizeParamPageGrid(paramPages[page] ?? undefined);
}

/**
 * Immutable update of one page's grid inside a sparse `paramPages` map.
 * Pass `null` for `grid` to clear that page back to auto (distinct from writing
 * an all-`-1` grid, which keeps the page explicitly empty).
 * Hard five-page model: invalid page indexes (negative or >= `MAX_PARAM_PAGES`)
 * are ignored — the map is never expanded past five pages.
 */
export function setParamPageGrid(
  paramPages: ParamPages | undefined,
  page: number,
  grid: ParamPageGrid | null,
): ParamPages | undefined {
  if (!Number.isInteger(page) || page < 0 || page >= MAX_PARAM_PAGES) {
    return normalizeParamPages(paramPages);
  }
  const next: ParamPages = paramPages ? [...paramPages] : [];
  while (next.length <= page) {
    next.push(null);
  }
  next[page] = grid ? normalizeParamPageGrid(grid) : null;
  while (next.length > 0 && (next[next.length - 1] == null)) {
    next.pop();
  }
  return next.length > 0 ? next : undefined;
}

/**
 * Derived page count from eligible param length (at least 1), capped at the
 * hard `MAX_PARAM_PAGES` bound. Used when the node has no user `pageCount`.
 */
export function derivedParamPageCount(paramCount: number): number {
  return Math.min(
    MAX_PARAM_PAGES,
    Math.max(1, Math.ceil(Math.max(0, paramCount) / PARAM_GRID_SLOTS)),
  );
}

/**
 * Total pages for a node: max(derived-from-params, user pageCount), capped at
 * `MAX_PARAM_PAGES`. Without `pageCount`, pure derived pagination (legacy
 * behavior, also capped).
 */
export function resolveTotalParamPages(
  paramCount: number,
  pageCount?: number | null,
): number {
  const derived = derivedParamPageCount(paramCount);
  if (pageCount == null || pageCount < 1) return derived;
  return Math.min(MAX_PARAM_PAGES, Math.max(derived, Math.floor(pageCount)));
}

/** Clamp a 0-based page index into [0, totalPages - 1] (totalPages is at least 1). */
export function clampParamPage(page: number | undefined | null, totalPages: number): number {
  const max = Math.max(0, Math.floor(totalPages) - 1);
  if (page == null || !Number.isFinite(page)) return 0;
  const n = Math.floor(page);
  if (n < 0) return 0;
  if (n > max) return max;
  return n;
}

/**
 * Append one user page: empty 6-slot grid at the next index, bump `pageCount`.
 * Preserves existing page grids. Returns next paramPages + pageCount + new page index.
 * Hard five-page model: saturates at `MAX_PARAM_PAGES` — when already capped,
 * state is preserved and the returned index is the last page (4).
 */
export function appendEmptyParamPage(
  paramPages: ParamPages | undefined,
  paramCount: number,
  pageCount?: number | null,
): { paramPages: ParamPages; pageCount: number; newPageIndex: number } {
  const total = resolveTotalParamPages(paramCount, pageCount);
  if (total >= MAX_PARAM_PAGES) {
    return {
      paramPages: normalizeParamPages(paramPages) ?? [],
      pageCount: MAX_PARAM_PAGES,
      newPageIndex: MAX_PARAM_PAGES - 1,
    };
  }
  const newPageIndex = total;
  const nextPageCount = total + 1;
  // Materialize an explicit empty grid; do not drop prior pages.
  const nextPages = setParamPageGrid(paramPages, newPageIndex, emptyParamPageGrid()) ?? [
    emptyParamPageGrid(),
  ];
  return {
    paramPages: nextPages,
    pageCount: nextPageCount,
    newPageIndex,
  };
}

/**
 * Clamp / sanitize persisted pageCount (undefined when unset or invalid).
 * Hard five-page model: values above `MAX_PARAM_PAGES` clamp to the cap.
 */
export function normalizePageCount(pageCount?: number | null): number | undefined {
  if (pageCount == null || !Number.isFinite(pageCount)) return undefined;
  const n = Math.floor(pageCount);
  if (n < 1) return undefined;
  return Math.min(n, MAX_PARAM_PAGES);
}

/**
 * Content that the hard five-page model would drop from a source document.
 * Produced by {@link inspectParamPageOverflow} BEFORE normalization so callers
 * can warn about migration losses before `graphToFlow` truncates the data.
 */
export interface ParamPageOverflowReport {
  /**
   * Total page span declared by the source (per-node max of paramPages length
   * and a numeric pageCount), before any clamping.
   */
  declaredPages: number;
  /** Explicit page grids at page indexes >= MAX_PARAM_PAGES (dropped by normalization). */
  overflowPages: number;
  /** Distinct nonnegative param IDs assigned on the dropped pages. */
  overflowParamIds: number[];
}

/**
 * Inspect a serialized preset string (or already-parsed preset / single node
 * data) for page content beyond the hard five-page model, without normalizing.
 * Fails closed on malformed input: never throws, and returns a zero report
 * (no overflow) for anything that is not a recognizable document.
 */
export function inspectParamPageOverflow(source: string | unknown): ParamPageOverflowReport {
  const root: unknown = typeof source === "string" ? parseJson(source) : source;
  const closed: ParamPageOverflowReport = {
    declaredPages: 0,
    overflowPages: 0,
    overflowParamIds: [],
  };
  if (!isPlainObject(root)) return closed;

  const rootNodes = Array.isArray(root.nodes) ? root.nodes : undefined;
  const candidates: unknown[] =
    rootNodes ??
    (Array.isArray(root.paramPages) || typeof root.id === "string" ? [root] : []);

  let declaredPages = 0;
  let overflowPages = 0;
  const overflowParamIds = new Set<number>();
  for (const candidate of candidates) {
    if (!isPlainObject(candidate)) continue;
    const node = candidate as Record<string, unknown>;
    const rawPages = node.paramPages;
    let nodeSpan = 0;
    if (Array.isArray(rawPages)) {
      nodeSpan = Math.max(nodeSpan, rawPages.length);
      for (let page = MAX_PARAM_PAGES; page < rawPages.length; page++) {
        const grid = rawPages[page];
        if (!Array.isArray(grid)) continue;
        const hasAssignment = grid.some(
          (slot) => typeof slot === "number" && Number.isInteger(slot) && slot >= 0,
        );
        if (!hasAssignment) continue;
        overflowPages += 1;
        for (const slot of grid) {
          if (typeof slot === "number" && Number.isInteger(slot) && slot >= 0) {
            overflowParamIds.add(slot);
          }
        }
      }
    }
    const rawCount = node.pageCount;
    if (typeof rawCount === "number" && Number.isFinite(rawCount) && rawCount >= 1) {
      nodeSpan = Math.max(nodeSpan, Math.floor(rawCount));
    }
    declaredPages = Math.max(declaredPages, nodeSpan);
  }

  return {
    declaredPages,
    overflowPages,
    overflowParamIds: Array.from(overflowParamIds).sort((left, right) => left - right),
  };
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Normalize a persisted plugin display name.
 * Empty / whitespace-only → undefined (caller applies fallbacks).
 */
export function normalizePluginLabel(label?: string | null): string | undefined {
  if (label == null) return undefined;
  const trimmed = String(label).trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

/**
 * Best-effort display name from a VST3 filesystem path (file/bundle stem).
 * e.g. `C:\\…\\MyPlugin.vst3` → `MyPlugin`.
 */
export function pluginLabelFromPath(path?: string | null): string | undefined {
  if (!path) return undefined;
  const normalized = path.replace(/\\/g, "/");
  const segments = normalized.split("/").filter(Boolean);
  if (segments.length === 0) return undefined;
  let base = segments[segments.length - 1] ?? "";
  // Bundle root often ends with `.vst3`; strip that and any other single extension.
  if (/\.vst3$/i.test(base)) {
    base = base.replace(/\.vst3$/i, "");
  } else {
    const dot = base.lastIndexOf(".");
    if (dot > 0) base = base.slice(0, dot);
  }
  const trimmed = base.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

/**
 * Resolve the React Flow `data.label` for a plugin node:
 * 1. persisted `pluginLabel`
 * 2. path stem (legacy presets without pluginLabel)
 * 3. `"VST3 Plugin"`
 */
export function resolvePluginLabel(
  pluginLabel?: string | null,
  path?: string | null,
): string {
  return (
    normalizePluginLabel(pluginLabel) ??
    pluginLabelFromPath(path) ??
    "VST3 Plugin"
  );
}

/** Structured v4 graph for Tauri commands whose Rust parameter is JSON Value. */
export function serializeGraphValue(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  deviceAffinity?: DeviceAffinity,
  midiControlBindings: readonly MidiControlBindingRecord[] = [],
): SerializedGraph {
  const connections: SerializedGraph["connections"] = [];
  for (const edge of edges) {
    const sourceNode = nodes.find((n) => n.id === edge.source);
    const targetNode = nodes.find((n) => n.id === edge.target);
    if (!sourceNode || !targetNode) continue;

    if (edgeSignalKind(edge) === "midi") {
      const filter = midiEdgeFilter(edge);
      connections.push({
        kind: "midi",
        source: edge.source,
        target: edge.target,
        ...(filter ? { filter } : {}),
      });
      continue;
    }

    const sourceChCount = channelCount(sourceNode);
    const targetChCount = channelCount(targetNode);
    const linkChCount = Math.min(sourceChCount, targetChCount);

    for (let ch = 0; ch < linkChCount; ch++) {
      connections.push({
        kind: "audio",
        source: edge.source,
        source_channel: ch,
        target: edge.target,
        target_channel: ch,
      });
    }
  }

  return {
    schema_version: 4,
    ...(deviceAffinity ? { device_affinity: deviceAffinity } : {}),
    midi_control_bindings: midiControlBindings,
    nodes: nodes.map((node) => {
      if (node.data.type === "midi_input") {
        return {
          id: node.id,
          type: "midi_input" as const,
          x: node.position.x,
          y: node.position.y,
          ...(normalizePluginLabel(node.data.label) !== "MIDI Input"
            ? { label: normalizePluginLabel(node.data.label) }
            : {}),
          midi_binding: node.data.midi_binding ?? { identifier: "", name: "Unassigned", protocol: "midi1" },
        };
      }
      const paramPages = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      const pageCount = normalizePageCount(node.data.pageCount);
      // Plugin labels retain their legacy field; I/O labels use `label`.
      const pluginLabel =
        node.data.type === "plugin"
          ? normalizePluginLabel(node.data.pluginLabel ?? node.data.label)
          : undefined;
      const defaultIoLabel = node.data.type === "input" ? "Device Input" : "Device Output";
      const label =
        node.data.type === "input" || node.data.type === "output"
          ? normalizePluginLabel(node.data.label)
          : undefined;
      return {
        id: node.id,
        type: node.data.type,
        path: node.data.path ?? "",
        state: node.data.state ?? "",
        x: node.position.x,
        y: node.position.y,
        bypassed: !!node.data.bypassed,
        muted: !!node.data.muted,
        num_inputs: node.data.type === "input" ? 0 : channelCount(node),
        num_outputs: node.data.type === "output" ? 0 : channelCount(node),
        device_binding: canonicalBinding(node),
        ...(pluginLabel ? { pluginLabel } : {}),
        ...(label && label !== defaultIoLabel ? { label } : {}),
        // Write page-aware form only; omit legacy flat paramGrid on new saves.
        ...(paramPages ? { paramPages } : {}),
        ...(pageCount != null ? { pageCount } : {}),
        // Hard five-page model: never persist currentPage >= MAX_PARAM_PAGES.
        currentPage:
          node.data.currentPage == null
            ? undefined
            : clampParamPage(node.data.currentPage, MAX_PARAM_PAGES),
        collapsed: node.data.collapsed,
        configureMode: node.data.configureMode,
      };
    }),
    connections,
  };
}

/** JSON text for persistence and audio-session commands that accept strings. */
export function serializeGraph(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  deviceAffinity?: DeviceAffinity,
  midiControlBindings: readonly MidiControlBindingRecord[] = [],
): string {
  return JSON.stringify(serializeGraphValue(nodes, edges, deviceAffinity, midiControlBindings));
}

export function graphSignature(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  deviceAffinity?: DeviceAffinity,
): string {
  const serializedNodes = nodes.map((node) => node.data.type === "midi_input"
    ? { id: node.id, type: "midi_input" as const, midi_binding: node.data.midi_binding }
    : {
        id: node.id,
        type: node.data.type,
        path: node.data.path ?? "",
        state: node.data.state ?? "",
        num_inputs: node.data.type === "input" ? 0 : channelCount(node),
        num_outputs: node.data.type === "output" ? 0 : channelCount(node),
        device_binding: canonicalBinding(node),
      });
  serializedNodes.sort((a, b) => a.id.localeCompare(b.id));

  // Expand edges to per-channel connections for signature stability.
  const serializedConnections: SerializedGraph["connections"] = [];
  for (const edge of edges) {
    const sourceNode = nodes.find((n) => n.id === edge.source);
    const targetNode = nodes.find((n) => n.id === edge.target);
    if (!sourceNode || !targetNode) continue;

    if (edgeSignalKind(edge) === "midi") {
      const filter = midiEdgeFilter(edge);
      serializedConnections.push({
        kind: "midi",
        source: edge.source,
        target: edge.target,
        ...(filter ? { filter } : {}),
      });
      continue;
    }

    const sourceChCount = channelCount(sourceNode);
    const targetChCount = channelCount(targetNode);
    const linkChCount = Math.min(sourceChCount, targetChCount);

    for (let ch = 0; ch < linkChCount; ch++) {
      serializedConnections.push({
        kind: "audio",
        source: edge.source,
        source_channel: ch,
        target: edge.target,
        target_channel: ch,
      });
    }
  }
  serializedConnections.sort((a, b) => {
    const cmpSource = a.source.localeCompare(b.source);
    if (cmpSource !== 0) return cmpSource;
    const cmpTarget = a.target.localeCompare(b.target);
    if (cmpTarget !== 0) return cmpTarget;
    if (a.kind === "midi" || b.kind === "midi") return a.kind === b.kind ? 0 : a.kind === "midi" ? 1 : -1;
    if (a.source_channel !== b.source_channel) return a.source_channel - b.source_channel;
    return a.target_channel - b.target_channel;
  });

  return JSON.stringify({
    schema_version: 4,
    ...(deviceAffinity ? { device_affinity: deviceAffinity } : {}),
    nodes: serializedNodes,
    connections: serializedConnections,
  });
}

/**
 * Dirty-check fingerprint over everything `serializeGraph` persists, plus node
 * positions. Same per-channel connection expansion + deterministic ordering as
 * `graphSignature`, but the per-node shape covers the full persisted field set
 * (param pages, page count, current page, collapsed, configureMode, pluginLabel, label,
 * x/y) so any preset-relevant edit marks the preset dirty.
 * Volatile/non-persisted fields (params, latency, driverName, editorOpen,
 * callbacks) are excluded.
 */
export function presetFingerprint(
  nodes: Node<PatchNodeData>[],
  edges: Edge[],
  deviceAffinity?: DeviceAffinity,
  midiControlBindings: readonly MidiControlBindingRecord[] = [],
): string {
  const serializedNodes = nodes.map((node) => node.data.type === "midi_input" ? {
    id: node.id,
    type: "midi_input" as const,
    midi_binding: node.data.midi_binding,
    x: node.position.x,
    y: node.position.y,
    label: normalizePluginLabel(node.data.label) !== "MIDI Input"
      ? normalizePluginLabel(node.data.label)
      : undefined,
  } : ({
    id: node.id,
    type: node.data.type,
    path: node.data.path ?? "",
    state: node.data.state ?? "",
    bypassed: !!node.data.bypassed,
    muted: !!node.data.muted,
    num_inputs: node.data.type === "input" ? 0 : channelCount(node),
    num_outputs: node.data.type === "output" ? 0 : channelCount(node),
    device_binding: canonicalBinding(node),
    x: node.position.x,
    y: node.position.y,
    // Plugin labels retain their legacy field; I/O labels use `label`.
    pluginLabel:
      node.data.type === "plugin"
        ? normalizePluginLabel(node.data.pluginLabel ?? node.data.label)
        : undefined,
    label: (() => {
      if (node.data.type === "plugin") return undefined;
      const defaultLabel = node.data.type === "input"
        ? "Device Input"
        : node.data.type === "output"
          ? "Device Output"
          : "MIDI Input";
      const label = normalizePluginLabel(node.data.label);
      return label !== defaultLabel ? label : undefined;
    })(),
    paramPages: normalizeParamPages(node.data.paramPages, node.data.paramGrid),
    pageCount: normalizePageCount(node.data.pageCount),
    // Must mirror serializeGraph so the fingerprint tracks exactly what saves.
    currentPage:
      node.data.currentPage == null
        ? undefined
        : clampParamPage(node.data.currentPage, MAX_PARAM_PAGES),
    collapsed: node.data.collapsed,
    configureMode: node.data.configureMode,
  }));
  serializedNodes.sort((a, b) => a.id.localeCompare(b.id));

  // Expand edges to per-channel connections for fingerprint stability.
  const serializedConnections: SerializedGraph["connections"] = [];
  for (const edge of edges) {
    const sourceNode = nodes.find((n) => n.id === edge.source);
    const targetNode = nodes.find((n) => n.id === edge.target);
    if (!sourceNode || !targetNode) continue;

    if (edgeSignalKind(edge) === "midi") {
      const filter = midiEdgeFilter(edge);
      serializedConnections.push({
        kind: "midi",
        source: edge.source,
        target: edge.target,
        ...(filter ? { filter } : {}),
      });
      continue;
    }

    const sourceChCount = channelCount(sourceNode);
    const targetChCount = channelCount(targetNode);
    const linkChCount = Math.min(sourceChCount, targetChCount);

    for (let ch = 0; ch < linkChCount; ch++) {
      serializedConnections.push({
        kind: "audio",
        source: edge.source,
        source_channel: ch,
        target: edge.target,
        target_channel: ch,
      });
    }
  }
  serializedConnections.sort((a, b) => {
    const cmpSource = a.source.localeCompare(b.source);
    if (cmpSource !== 0) return cmpSource;
    const cmpTarget = a.target.localeCompare(b.target);
    if (cmpTarget !== 0) return cmpTarget;
    if (a.kind === "midi" || b.kind === "midi") return a.kind === b.kind ? 0 : a.kind === "midi" ? 1 : -1;
    if (a.source_channel !== b.source_channel) return a.source_channel - b.source_channel;
    return a.target_channel - b.target_channel;
  });

  return JSON.stringify({
    schema_version: 4,
    ...(deviceAffinity ? { device_affinity: deviceAffinity } : {}),
    midi_control_bindings: midiControlBindings,
    nodes: serializedNodes,
    connections: serializedConnections,
  });
}

export function graphToFlow(
  graphJson: string,
): {
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
  deviceAffinity?: DeviceAffinity;
  midiControlBindings: MidiControlBindingRecord[];
  midiControlRootIssue?: MidiControlIssue;
} {
  const graph = parseJson<SerializedGraph>(graphJson);

  if (!graph) return { nodes: [], edges: [], midiControlBindings: [] };

  const bindingsRoot = graph.midi_control_bindings;
  const midiControlBindings = Array.isArray(bindingsRoot)
    ? bindingsRoot as MidiControlBindingRecord[]
    : [];
  const midiControlRootIssue = !Array.isArray(bindingsRoot) &&
    (graph.schema_version === 4 || bindingsRoot !== undefined)
    ? {
        code: "BIND_INVALID_ROOT",
        message: "midi_control_bindings must be an array in schema v4",
      }
    : undefined;

  // `authorize_session_graph` rejects a preset whose `nodes`/`connections` are not
  // arrays before load_preset can return, so these guards are defensive only. They
  // keep the parse total for hand-edited files and for callers that bypass the
  // backend, degrading to an empty graph rather than throwing a raw TypeError.
  const graphNodes = Array.isArray(graph.nodes) ? graph.nodes : [];
  const graphConnections = Array.isArray(graph.connections) ? graph.connections : [];

  // Collapse per-channel backend connections into single UI edges keyed by (source, target).
  // All channels between the same pair collapse to one stereo edge.
  const edgeMap = new Map<string, Edge>();
  graphConnections.forEach((conn, i) => {
    const kind = conn.kind === "midi" ? "midi" : "audio";
    const key = `${kind}:${conn.source}->${conn.target}`;
    if (!edgeMap.has(key)) {
      if (kind === "midi") {
        const filter = normalizeMidiFilter(conn.kind === "midi" ? conn.filter : undefined);
        edgeMap.set(key, {
          id: `preset-midi-edge-${i}`,
          source: conn.source,
          sourceHandle: "out-midi",
          target: conn.target,
          targetHandle: "in-midi",
          data: { kind: "midi", ...(filter ? { filter } : {}) },
          ...midiEdgePresentation(filter),
        });
        return;
      }
      const sourceNode = graphNodes.find((n) => n.id === conn.source);
      const isSourceMuted = sourceNode?.muted === true;
      const isSourceInput = sourceNode?.type === "input";
      const stroke = isSourceMuted ? "#9ca3af" : isSourceInput ? "#ff6600" : "#00ff66";
      edgeMap.set(key, {
        id: `preset-edge-${i}`,
        source: conn.source,
        sourceHandle: "out-stereo",
        target: conn.target,
        targetHandle: "in-stereo",
        data: { kind: "audio" },
        animated: !isSourceMuted,
        style: { stroke, strokeWidth: 3, strokeDasharray: "6, 4" },
      });
    }
  });

  return {
    ...(graph.device_affinity ? { deviceAffinity: graph.device_affinity } : {}),
    midiControlBindings,
    ...(midiControlRootIssue ? { midiControlRootIssue } : {}),
    nodes: graphNodes.map((node) => {
      if (node.type === "midi_input") {
        const binding = node.midi_binding ?? { identifier: "", name: "Unassigned", protocol: "midi1" };
        return {
          id: node.id,
          type: "patch",
          position: { x: node.x ?? 80, y: node.y ?? 420 },
          draggable: true,
          deletable: true,
          data: {
            label: normalizePluginLabel(node.label) ?? "MIDI Input",
            type: "midi_input",
            channels: 0,
            midi_binding: binding,
            midiStatus: "missing",
          },
        };
      }
      // Prefer paramPages; fall back to legacy flat paramGrid → page 0.
      const paramPages = normalizeParamPages(node.paramPages, node.paramGrid);
      const pageCount = normalizePageCount(node.pageCount);
      const isPlugin = node.type === "plugin";
      const pluginLabel = isPlugin
        ? normalizePluginLabel(node.pluginLabel)
        : undefined;
      const label = isPlugin
        ? resolvePluginLabel(node.pluginLabel, node.path)
        : node.type === "input"
          ? normalizePluginLabel(node.label) ?? "Device Input"
          : normalizePluginLabel(node.label) ?? "Device Output";
      return {
        id: node.id,
        type: "patch",
        position: { x: node.x ?? (node.type === "output" ? 820 : node.type === "input" ? 50 : 380), y: node.y ?? 180 },
        draggable: true,
        // All restored I/O nodes must remain individually deletable. The
        // centralized graph policy blocks only an attempt to remove the last
        // input or output; marking every restored I/O node non-deletable made
        // extra nodes from a preset impossible to remove.
        deletable: true,
        data: {
          label,
          type: node.type,
          path: node.path,
          // Keep the canonical persisted name when present (re-save stable).
          ...(pluginLabel ? { pluginLabel } : {}),
          bypassed: node.bypassed,
          muted: node.muted,
          state: node.state,
          channels: Math.max(1, node.device_binding?.channels.length ?? node.selectedChannels?.length ?? (node.type === "output" ? node.num_inputs : node.num_outputs) ?? 2),
          portType: node.device_binding?.mode ?? node.portType ?? "stereo",
          selectedChannels: node.device_binding?.channels ?? node.selectedChannels ?? [0, 1],
          device_binding: node.device_binding ?? {
            mode: node.portType ?? ((node.selectedChannels?.length ?? 2) === 1 ? "mono" : "stereo"),
            channels: node.selectedChannels ?? [0, 1],
          },
          ...(paramPages ? { paramPages } : {}),
          ...(pageCount != null ? { pageCount } : {}),
          // Hard five-page model: clamp legacy currentPage into 0..4.
          currentPage:
            node.currentPage == null
              ? undefined
              : clampParamPage(node.currentPage, MAX_PARAM_PAGES),
          collapsed: node.collapsed,
          configureMode: node.configureMode,
          ...(isPlugin ? { midiCapabilities: { status: "pending" as const } } : {}),
        },
      };
    }),
    edges: Array.from(edgeMap.values()),
  };
}

export function parseJson<T>(value: string): T | null {
  try {
    return JSON.parse(value) as T;
  } catch {
    return null;
  }
}
