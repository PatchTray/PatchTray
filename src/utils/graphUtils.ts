import type { Edge, Node } from "@xyflow/react";

import { inputChannels, outputChannels } from "../constants";
import type { ParamDescriptor, ParamPageGrid, ParamPages, PatchNodeData } from "../types";
import { PARAM_GRID_SLOTS } from "../types";

type SerializedGraph = {
  nodes: Array<{
    id: string;
    type: "input" | "output" | "plugin";
    path?: string;
    bypassed?: boolean;
    num_inputs?: number;
    num_outputs?: number;
    x?: number;
    y?: number;
    state?: string;
    portType?: "mono" | "stereo";
    selectedChannels?: number[];
    /**
     * Plugin display name (UI-only). Set from the plugin library name on create.
     * Absent on older presets → fall back to path stem or "VST3 Plugin".
     */
    pluginLabel?: string;
    /** Page-aware grids (preferred). */
    paramPages?: ParamPages;
    /** @deprecated Legacy flat page-0 grid; still accepted on load. */
    paramGrid?: number[];
    /** User-defined minimum page count (Phase C). */
    pageCount?: number;
    currentPage?: number;
    collapsed?: boolean;
    configureMode?: boolean;
  }>;
  connections: Array<{
    source: string;
    source_channel: number;
    target: string;
    target_channel: number;
  }>;
};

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
    return node.data.selectedChannels?.length ?? 2;
  }
  if (node.data.type === "output") {
    return node.data.selectedChannels?.length ?? 2;
  }
  return node.data.channels ?? 2;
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
 */
export function normalizeParamPages(
  paramPages?: ParamPages | null,
  legacyParamGrid?: number[] | null,
): ParamPages | undefined {
  if (paramPages && paramPages.length > 0) {
    const pages: ParamPages = paramPages.map((page) => normalizeParamPageGrid(page ?? undefined));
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
 */
export function setParamPageGrid(
  paramPages: ParamPages | undefined,
  page: number,
  grid: ParamPageGrid | null,
): ParamPages | undefined {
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
 * Derived page count from eligible param length (at least 1).
 * Used when the node has no user `pageCount`.
 */
export function derivedParamPageCount(paramCount: number): number {
  return Math.max(1, Math.ceil(Math.max(0, paramCount) / PARAM_GRID_SLOTS));
}

/**
 * Total pages for a node: max(derived-from-params, user pageCount).
 * Without `pageCount`, pure derived pagination (legacy behavior).
 */
export function resolveTotalParamPages(
  paramCount: number,
  pageCount?: number | null,
): number {
  const derived = derivedParamPageCount(paramCount);
  if (pageCount == null || pageCount < 1) return derived;
  return Math.max(derived, Math.floor(pageCount));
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
 */
export function appendEmptyParamPage(
  paramPages: ParamPages | undefined,
  paramCount: number,
  pageCount?: number | null,
): { paramPages: ParamPages; pageCount: number; newPageIndex: number } {
  const total = resolveTotalParamPages(paramCount, pageCount);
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

/** Clamp / sanitize persisted pageCount (undefined when unset or invalid). */
export function normalizePageCount(pageCount?: number | null): number | undefined {
  if (pageCount == null || !Number.isFinite(pageCount)) return undefined;
  const n = Math.floor(pageCount);
  if (n < 1) return undefined;
  return n;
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

export function serializeGraph(nodes: Node<PatchNodeData>[], edges: Edge[]): string {
  const inputNode = nodes.find((n) => n.data.type === "input");
  const outputNode = nodes.find((n) => n.data.type === "output");
  const inputSelected = inputNode?.data.selectedChannels ?? [0, 1];
  const outputSelected = outputNode?.data.selectedChannels ?? [0, 1];

  const toRelativeInput = (absCh: number) => {
    const idx = inputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };
  const toRelativeOutput = (absCh: number) => {
    const idx = outputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };

  // Expand each UI edge into per-channel backend connections.
  const connections: Array<{ source: string; source_channel: number; target: string; target_channel: number }> = [];
  for (const edge of edges) {
    const sourceNode = nodes.find((n) => n.id === edge.source);
    const targetNode = nodes.find((n) => n.id === edge.target);
    if (!sourceNode || !targetNode) continue;

    const sourceChCount = channelCount(sourceNode);
    const targetChCount = channelCount(targetNode);
    const linkChCount = Math.min(sourceChCount, targetChCount);

    for (let ch = 0; ch < linkChCount; ch++) {
      let sourceChannel = ch;
      if (sourceNode.data.type === "input" && sourceNode.data.selectedChannels) {
        const absCh = sourceNode.data.selectedChannels[ch] ?? ch;
        sourceChannel = toRelativeInput(absCh);
      }

      let targetChannel = ch;
      if (targetNode.data.type === "output" && targetNode.data.selectedChannels) {
        const absCh = targetNode.data.selectedChannels[ch] ?? ch;
        targetChannel = toRelativeOutput(absCh);
      }

      connections.push({
        source: edge.source,
        source_channel: sourceChannel,
        target: edge.target,
        target_channel: targetChannel,
      });
    }
  }

  return JSON.stringify({
    nodes: nodes.map((node) => {
      const paramPages = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      const pageCount = normalizePageCount(node.data.pageCount);
      // Persist display name for plugins only (I/O labels are fixed in graphToFlow).
      const pluginLabel =
        node.data.type === "plugin"
          ? normalizePluginLabel(node.data.pluginLabel ?? node.data.label)
          : undefined;
      return {
        id: node.id,
        type: node.data.type,
        path: node.data.path ?? "",
        state: node.data.state ?? "",
        x: node.position.x,
        y: node.position.y,
        bypassed: !!node.data.bypassed,
        num_inputs: node.data.type === "input" ? 0 : (node.data.type === "output" ? outputSelected.length : node.data.channels ?? 2),
        num_outputs: node.data.type === "output" ? 0 : (node.data.type === "input" ? inputSelected.length : node.data.channels ?? 2),
        portType: node.data.portType,
        selectedChannels: node.data.selectedChannels,
        ...(pluginLabel ? { pluginLabel } : {}),
        // Write page-aware form only; omit legacy flat paramGrid on new saves.
        ...(paramPages ? { paramPages } : {}),
        ...(pageCount != null ? { pageCount } : {}),
        currentPage: node.data.currentPage,
        collapsed: node.data.collapsed,
        configureMode: node.data.configureMode,
      };
    }),
    connections,
  });
}

export function graphSignature(nodes: Node<PatchNodeData>[], edges: Edge[]): string {
  const inputNode = nodes.find((n) => n.data.type === "input");
  const outputNode = nodes.find((n) => n.data.type === "output");
  const inputSelected = inputNode?.data.selectedChannels ?? [0, 1];
  const outputSelected = outputNode?.data.selectedChannels ?? [0, 1];

  const toRelativeInput = (absCh: number) => {
    const idx = inputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };
  const toRelativeOutput = (absCh: number) => {
    const idx = outputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };

  const serializedNodes = nodes.map((node) => ({
    id: node.id,
    type: node.data.type,
    path: node.data.path ?? "",
    state: node.data.state ?? "",
    bypassed: !!node.data.bypassed,
    num_inputs: node.data.type === "input" ? 0 : (node.data.type === "output" ? outputSelected.length : node.data.channels ?? 2),
    num_outputs: node.data.type === "output" ? 0 : (node.data.type === "input" ? inputSelected.length : node.data.channels ?? 2),
    portType: node.data.portType,
    selectedChannels: node.data.selectedChannels,
  }));
  serializedNodes.sort((a, b) => a.id.localeCompare(b.id));

  // Expand edges to per-channel connections for signature stability.
  const serializedConnections: Array<{ source: string; source_channel: number; target: string; target_channel: number }> = [];
  for (const edge of edges) {
    const sourceNode = nodes.find((n) => n.id === edge.source);
    const targetNode = nodes.find((n) => n.id === edge.target);
    if (!sourceNode || !targetNode) continue;

    const sourceChCount = channelCount(sourceNode);
    const targetChCount = channelCount(targetNode);
    const linkChCount = Math.min(sourceChCount, targetChCount);

    for (let ch = 0; ch < linkChCount; ch++) {
      let sourceChannel = ch;
      if (sourceNode.data.type === "input" && sourceNode.data.selectedChannels) {
        const absCh = sourceNode.data.selectedChannels[ch] ?? ch;
        sourceChannel = toRelativeInput(absCh);
      }

      let targetChannel = ch;
      if (targetNode.data.type === "output" && targetNode.data.selectedChannels) {
        const absCh = targetNode.data.selectedChannels[ch] ?? ch;
        targetChannel = toRelativeOutput(absCh);
      }

      serializedConnections.push({
        source: edge.source,
        source_channel: sourceChannel,
        target: edge.target,
        target_channel: targetChannel,
      });
    }
  }
  serializedConnections.sort((a, b) => {
    const cmpSource = a.source.localeCompare(b.source);
    if (cmpSource !== 0) return cmpSource;
    const cmpTarget = a.target.localeCompare(b.target);
    if (cmpTarget !== 0) return cmpTarget;
    if (a.source_channel !== b.source_channel) return a.source_channel - b.source_channel;
    return a.target_channel - b.target_channel;
  });

  return JSON.stringify({
    nodes: serializedNodes,
    connections: serializedConnections,
  });
}

/**
 * Dirty-check fingerprint over everything `serializeGraph` persists, plus node
 * positions. Same per-channel connection expansion + deterministic ordering as
 * `graphSignature`, but the per-node shape covers the full persisted field set
 * (param pages, page count, current page, collapsed, configureMode, pluginLabel,
 * x/y) so any preset-relevant edit marks the preset dirty.
 * Volatile/non-persisted fields (params, latency, driverName, label, editorOpen,
 * callbacks) are excluded.
 */
export function presetFingerprint(nodes: Node<PatchNodeData>[], edges: Edge[]): string {
  const inputNode = nodes.find((n) => n.data.type === "input");
  const outputNode = nodes.find((n) => n.data.type === "output");
  const inputSelected = inputNode?.data.selectedChannels ?? [0, 1];
  const outputSelected = outputNode?.data.selectedChannels ?? [0, 1];

  const toRelativeInput = (absCh: number) => {
    const idx = inputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };
  const toRelativeOutput = (absCh: number) => {
    const idx = outputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };

  const serializedNodes = nodes.map((node) => ({
    id: node.id,
    type: node.data.type,
    path: node.data.path ?? "",
    state: node.data.state ?? "",
    bypassed: !!node.data.bypassed,
    num_inputs: node.data.type === "input" ? 0 : (node.data.type === "output" ? outputSelected.length : node.data.channels ?? 2),
    num_outputs: node.data.type === "output" ? 0 : (node.data.type === "input" ? inputSelected.length : node.data.channels ?? 2),
    portType: node.data.portType,
    selectedChannels: node.data.selectedChannels,
    x: node.position.x,
    y: node.position.y,
    // Persist display name for plugins only (same rule as serializeGraph).
    pluginLabel:
      node.data.type === "plugin"
        ? normalizePluginLabel(node.data.pluginLabel ?? node.data.label)
        : undefined,
    paramPages: normalizeParamPages(node.data.paramPages, node.data.paramGrid),
    pageCount: normalizePageCount(node.data.pageCount),
    currentPage: node.data.currentPage,
    collapsed: node.data.collapsed,
    configureMode: node.data.configureMode,
  }));
  serializedNodes.sort((a, b) => a.id.localeCompare(b.id));

  // Expand edges to per-channel connections for fingerprint stability.
  const serializedConnections: Array<{ source: string; source_channel: number; target: string; target_channel: number }> = [];
  for (const edge of edges) {
    const sourceNode = nodes.find((n) => n.id === edge.source);
    const targetNode = nodes.find((n) => n.id === edge.target);
    if (!sourceNode || !targetNode) continue;

    const sourceChCount = channelCount(sourceNode);
    const targetChCount = channelCount(targetNode);
    const linkChCount = Math.min(sourceChCount, targetChCount);

    for (let ch = 0; ch < linkChCount; ch++) {
      let sourceChannel = ch;
      if (sourceNode.data.type === "input" && sourceNode.data.selectedChannels) {
        const absCh = sourceNode.data.selectedChannels[ch] ?? ch;
        sourceChannel = toRelativeInput(absCh);
      }

      let targetChannel = ch;
      if (targetNode.data.type === "output" && targetNode.data.selectedChannels) {
        const absCh = targetNode.data.selectedChannels[ch] ?? ch;
        targetChannel = toRelativeOutput(absCh);
      }

      serializedConnections.push({
        source: edge.source,
        source_channel: sourceChannel,
        target: edge.target,
        target_channel: targetChannel,
      });
    }
  }
  serializedConnections.sort((a, b) => {
    const cmpSource = a.source.localeCompare(b.source);
    if (cmpSource !== 0) return cmpSource;
    const cmpTarget = a.target.localeCompare(b.target);
    if (cmpTarget !== 0) return cmpTarget;
    if (a.source_channel !== b.source_channel) return a.source_channel - b.source_channel;
    return a.target_channel - b.target_channel;
  });

  return JSON.stringify({
    nodes: serializedNodes,
    connections: serializedConnections,
  });
}

export function graphToFlow(
  graphJson: string,
): { nodes: Node<PatchNodeData>[]; edges: Edge[] } {
  const graph = parseJson<SerializedGraph>(graphJson);

  if (!graph) return { nodes: [], edges: [] };

  // Collapse per-channel backend connections into single UI edges keyed by (source, target).
  // All channels between the same pair collapse to one stereo edge.
  const edgeMap = new Map<string, Edge>();
  graph.connections.forEach((conn, i) => {
    const key = `${conn.source}->${conn.target}`;
    if (!edgeMap.has(key)) {
      const sourceNode = graph.nodes.find((n) => n.id === conn.source);
      const isSourceInput = sourceNode?.type === "input";
      const stroke = isSourceInput ? "#ff6600" : "#00ff66";
      edgeMap.set(key, {
        id: `preset-edge-${i}`,
        source: conn.source,
        sourceHandle: "out-stereo",
        target: conn.target,
        targetHandle: "in-stereo",
        animated: true,
        style: { stroke, strokeWidth: 3, strokeDasharray: "6, 4" },
      });
    }
  });

  return {
    nodes: graph.nodes.map((node) => {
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
          ? "ASIO Input"
          : "ASIO Output";
      return {
        id: node.id,
        type: "patch",
        position: { x: node.x ?? (node.type === "output" ? 820 : node.type === "input" ? 50 : 380), y: node.y ?? 180 },
        draggable: true,
        deletable: node.type === "plugin",
        data: {
          label,
          type: node.type,
          path: node.path,
          // Keep the canonical persisted name when present (re-save stable).
          ...(pluginLabel ? { pluginLabel } : {}),
          bypassed: node.bypassed,
          state: node.state,
          channels: Math.max(1, node.type === "output" ? node.num_inputs ?? outputChannels : node.num_outputs ?? inputChannels),
          portType: node.portType ?? "stereo",
          selectedChannels: node.selectedChannels ?? [0, 1],
          ...(paramPages ? { paramPages } : {}),
          ...(pageCount != null ? { pageCount } : {}),
          currentPage: node.currentPage,
          collapsed: node.collapsed,
          configureMode: node.configureMode,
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
