import type { Edge, Node } from "@xyflow/react";

import { inputChannels, outputChannels } from "../constants";
import type { PatchNodeData } from "../types";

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
  }>;
  connections: Array<{
    source: string;
    source_channel: number;
    target: string;
    target_channel: number;
  }>;
};

export function serializeGraph(nodes: Node<PatchNodeData>[], edges: Edge[]): string {
  return JSON.stringify({
    nodes: nodes.map((node) => ({
      id: node.id,
      type: node.data.type,
      path: node.data.path ?? "",
      state: node.data.state ?? "",
      x: node.position.x,
      y: node.position.y,
      bypassed: !!node.data.bypassed,
      num_inputs: node.data.type === "input" ? 0 : node.data.channels,
      num_outputs: node.data.type === "output" ? 0 : node.data.channels,
    })),
    connections: edges.map((edge) => ({
      source: edge.source,
      source_channel: handleChannel(edge.sourceHandle),
      target: edge.target,
      target_channel: handleChannel(edge.targetHandle),
    })),
  });
}

export function graphToFlow(
  graphJson: string,
  activeChannels: number[],
): { nodes: Node<PatchNodeData>[]; edges: Edge[] } {
  const graph = parseJson<SerializedGraph>(graphJson);

  if (!graph) return { nodes: [], edges: [] };

  return {
    nodes: graph.nodes.map((node) => ({
      id: node.id,
      type: "patch",
      position: { x: node.x ?? (node.type === "output" ? 820 : node.type === "input" ? 50 : 380), y: node.y ?? 180 },
      draggable: true,
      deletable: node.type === "plugin",
      data: {
        label: node.type === "plugin" ? "VST3 Plugin" : node.type === "input" ? "ASIO Input" : "ASIO Output",
        type: node.type,
        path: node.path,
        bypassed: node.bypassed,
        state: node.state,
        channels: Math.max(1, node.type === "output" ? node.num_inputs ?? outputChannels : node.num_outputs ?? inputChannels),
        activeChannels: (node.type === "input" || node.type === "output") ? activeChannels : undefined,
      },
    })),
    edges: graph.connections.map((conn, i) => ({
      id: `preset-edge-${i}`,
      source: conn.source,
      sourceHandle: `out-${conn.source_channel}`,
      target: conn.target,
      targetHandle: `in-${conn.target_channel}`,
      animated: true,
      style: { stroke: "#3b82f6", strokeWidth: 2 },
    })),
  };
}

export function handleChannel(handle?: string | null): number {
  const value = handle?.split("-").at(-1);
  return value ? Number.parseInt(value, 10) || 0 : 0;
}

export function parseJson<T>(value: string): T | null {
  try {
    return JSON.parse(value) as T;
  } catch {
    return null;
  }
}
