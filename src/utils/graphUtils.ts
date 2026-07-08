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
    portType?: "mono" | "stereo";
    selectedChannels?: number[];
    paramGrid?: number[];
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
    nodes: nodes.map((node) => ({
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
      paramGrid: node.data.paramGrid,
      currentPage: node.data.currentPage,
      collapsed: node.data.collapsed,
      configureMode: node.data.configureMode,
    })),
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
        portType: node.portType ?? "stereo",
        selectedChannels: node.selectedChannels ?? [0, 1],
        paramGrid: node.paramGrid,
        currentPage: node.currentPage,
        collapsed: node.collapsed,
        configureMode: node.configureMode,
      },
    })),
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