import { createContext, useContext, type ReactNode } from "react";

import type { PatchNodeData } from "../types";
import { filterEligibleNodeParams } from "../utils/graphUtils";

export const GRAPH_OVERVIEW_MAX_ZOOM = 0.6;
export const GRAPH_MIN_ZOOM = 0.25;

export type GraphZoomTier = "overview" | "edit";

export function resolveGraphZoomTier(zoom: number): GraphZoomTier {
  if (zoom <= GRAPH_OVERVIEW_MAX_ZOOM) return "overview";
  return "edit";
}

export type NodeStatusTone = "active" | "warning" | "muted" | "idle" | "error";

export type NodeStatusSummary = {
  label: string;
  tone: NodeStatusTone;
};

function hasActiveDevice(data: PatchNodeData): boolean {
  const driver = data.driverName?.trim();
  return Boolean(
    driver &&
    driver !== "No ASIO device open" &&
    driver !== "No audio device open",
  );
}

export function describeNodeStatus(data: PatchNodeData): NodeStatusSummary {
  if (data.bindingError) return { label: "binding error", tone: "error" };

  if (data.type === "midi_input") {
    if (data.midiStatus === "error") return { label: "error", tone: "error" };
    if (data.midiStatus === "connected") return { label: "connected", tone: "active" };
    if (data.midiStatus === "opening" || data.midiStatus === "reconnecting") {
      return { label: "opening", tone: "warning" };
    }
    return { label: "missing", tone: "idle" };
  }

  if (data.type === "plugin") {
    if (data.pluginLoadFailure) {
      return {
        label: data.pluginLoadFailure.status === "quarantined" ? "quarantined" : "load error",
        tone: "error",
      };
    }
    if (data.muted) return { label: "muted", tone: "muted" };
    if (data.bypassed) return { label: "bypassed", tone: "warning" };
    if (data.isRouted) return { label: "active", tone: "active" };
    return { label: "disconnected", tone: "idle" };
  }

  if (data.sessionMuted) return { label: "muted", tone: "muted" };
  if (hasActiveDevice(data)) return { label: "active", tone: "active" };
  return { label: "idle", tone: "idle" };
}

export function nodeTypeLabel(type: PatchNodeData["type"]): string {
  if (type === "input") return "device input";
  if (type === "output") return "device output";
  if (type === "midi_input") return "midi input";
  return "plugin";
}

export function nodeBindingSummary(data: PatchNodeData): string {
  if (data.type === "plugin") {
    const count = filterEligibleNodeParams(data.params).length;
    return count > 0 ? `${count} parameter${count === 1 ? "" : "s"}` : "stereo processor";
  }

  if (data.type === "midi_input") {
    const binding = data.midi_binding;
    return binding ? `${binding.name} · ${binding.protocol}` : "unassigned";
  }

  const channels = data.device_binding?.channels ?? data.selectedChannels ?? [];
  const mode = data.device_binding?.mode
    ?? data.portType
    ?? (channels.length === 1 ? "mono" : "stereo");
  return channels.length > 0
    ? `${mode} · ch ${channels.map((channel) => channel + 1).join("+")}`
    : mode;
}

export function accessibleNodeLabel(data: PatchNodeData): string {
  const status = describeNodeStatus(data);
  // Only report dropped messages — the per-poll message delta is noise in a
  // label that gets re-announced on every change. The live "receiving" state
  // is announced separately by the node's own aria-live region.
  const overflow = data.type === "midi_input" ? data.midiActivity?.overflow_count ?? 0 : 0;
  const activity = overflow > 0
    ? `, ${overflow} dropped midi message${overflow === 1 ? "" : "s"}`
    : "";
  return `${data.label}, ${nodeTypeLabel(data.type)}, ${status.label}, ${nodeBindingSummary(data)}${activity}`;
}

type GraphZoomContextValue = {
  tier: GraphZoomTier;
  inspectedNodeId: string | null;
  selectNode: (id: string) => void;
  zoomToNode: (id: string) => void;
};

const DEFAULT_GRAPH_ZOOM_CONTEXT: GraphZoomContextValue = {
  tier: "edit",
  inspectedNodeId: null,
  selectNode: () => undefined,
  zoomToNode: () => undefined,
};

const GraphZoomContext = createContext<GraphZoomContextValue>(DEFAULT_GRAPH_ZOOM_CONTEXT);

export function GraphZoomProvider({
  value,
  children,
}: {
  value: GraphZoomContextValue;
  children: ReactNode;
}) {
  return <GraphZoomContext.Provider value={value}>{children}</GraphZoomContext.Provider>;
}

export function useGraphZoom(): GraphZoomContextValue {
  return useContext(GraphZoomContext);
}
