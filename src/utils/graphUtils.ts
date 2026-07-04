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
  }>;
  connections: Array<{
    source: string;
    source_channel: number;
    target: string;
    target_channel: number;
  }>;
};

export function serializeGraph(nodes: Node<PatchNodeData>[], edges: Edge[]): string {
  // The input/output nodes carry selectedChannels — the absolute ASIO channel
  // indices the user selected (e.g. [2, 3] for Voicemeeter IN #2 L/R). The C++
  // engine activates exactly these channels, so JUCE's callback receives them
  // as a 0-based array: inputChannelData[0] = ASIO ch 2, [1] = ASIO ch 3.
  // Therefore graph connections must use RELATIVE indices (0, 1) within the
  // activated set, not the absolute ASIO channel numbers. We map absolute →
  // relative here so the C++ process_graph never sees out-of-bounds channels.
  const inputNode = nodes.find((n) => n.data.type === "input");
  const outputNode = nodes.find((n) => n.data.type === "output");
  const inputSelected = inputNode?.data.selectedChannels ?? [0, 1];
  const outputSelected = outputNode?.data.selectedChannels ?? [0, 1];

  // Map an absolute ASIO channel index to its 0-based position in the activated set.
  // If the channel isn't in the selected set, fall back to the handle index.
  const toRelativeInput = (absCh: number) => {
    const idx = inputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };
  const toRelativeOutput = (absCh: number) => {
    const idx = outputSelected.indexOf(absCh);
    return idx >= 0 ? idx : absCh;
  };

  return JSON.stringify({
    nodes: nodes.map((node) => ({
      id: node.id,
      type: node.data.type,
      path: node.data.path ?? "",
      state: node.data.state ?? "",
      x: node.position.x,
      y: node.position.y,
      bypassed: !!node.data.bypassed,
      // Input node: num_outputs = number of activated channels (e.g. 2 for stereo).
      // Output node: num_inputs = number of activated channels (e.g. 2 for stereo).
      // Previously output nodes sent num_outputs=0 (clamped to 1 in C++), which
      // dropped the second channel. Now both use the actual channel count.
      num_inputs: node.data.type === "input" ? 0 : (node.data.type === "output" ? outputSelected.length : node.data.channels ?? 2),
      num_outputs: node.data.type === "output" ? 0 : (node.data.type === "input" ? inputSelected.length : node.data.channels ?? 2),
      portType: node.data.portType,
      selectedChannels: node.data.selectedChannels,
    })),
    connections: edges.map((edge) => {
      const sourceNode = nodes.find((n) => n.id === edge.source);
      const targetNode = nodes.find((n) => n.id === edge.target);

      let sourceChannel = handleChannel(edge.sourceHandle);
      if (sourceNode?.data.type === "input" && sourceNode.data.selectedChannels) {
        const handleIndex = handleChannel(edge.sourceHandle);
        const absCh = sourceNode.data.selectedChannels[handleIndex] ?? handleIndex;
        // Map absolute ASIO channel → relative index in the activated set
        sourceChannel = toRelativeInput(absCh);
      }

      let targetChannel = handleChannel(edge.targetHandle);
      if (targetNode?.data.type === "output" && targetNode.data.selectedChannels) {
        const handleIndex = handleChannel(edge.targetHandle);
        const absCh = targetNode.data.selectedChannels[handleIndex] ?? handleIndex;
        // Map absolute ASIO channel → relative index in the activated set
        targetChannel = toRelativeOutput(absCh);
      }

      return {
        source: edge.source,
        source_channel: sourceChannel,
        target: edge.target,
        target_channel: targetChannel,
      };
    }),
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

  const serializedConnections = edges.map((edge) => {
    const sourceNode = nodes.find((n) => n.id === edge.source);
    const targetNode = nodes.find((n) => n.id === edge.target);

    let sourceChannel = handleChannel(edge.sourceHandle);
    if (sourceNode?.data.type === "input" && sourceNode.data.selectedChannels) {
      const handleIndex = handleChannel(edge.sourceHandle);
      const absCh = sourceNode.data.selectedChannels[handleIndex] ?? handleIndex;
      sourceChannel = toRelativeInput(absCh);
    }

    let targetChannel = handleChannel(edge.targetHandle);
    if (targetNode?.data.type === "output" && targetNode.data.selectedChannels) {
      const handleIndex = handleChannel(edge.targetHandle);
      const absCh = targetNode.data.selectedChannels[handleIndex] ?? handleIndex;
      targetChannel = toRelativeOutput(absCh);
    }

    return {
      source: edge.source,
      source_channel: sourceChannel,
      target: edge.target,
      target_channel: targetChannel,
    };
  });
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
      },
    })),
    edges: graph.connections.map((conn, i) => {
      const sourceNode = graph.nodes.find((n) => n.id === conn.source);
      const targetNode = graph.nodes.find((n) => n.id === conn.target);

      let sourceHandleIdx = conn.source_channel;
      if (sourceNode?.type === "input" && sourceNode.selectedChannels) {
        sourceHandleIdx = sourceNode.selectedChannels.indexOf(conn.source_channel);
        if (sourceHandleIdx === -1) sourceHandleIdx = 0;
      }

      let targetHandleIdx = conn.target_channel;
      if (targetNode?.type === "output" && targetNode.selectedChannels) {
        targetHandleIdx = targetNode.selectedChannels.indexOf(conn.target_channel);
        if (targetHandleIdx === -1) targetHandleIdx = 0;
      }

      return {
        id: `preset-edge-${i}`,
        source: conn.source,
        sourceHandle: `out-${sourceHandleIdx}`,
        target: conn.target,
        targetHandle: `in-${targetHandleIdx}`,
        animated: true,
        style: { stroke: "#3b82f6", strokeWidth: 2 },
      };
    }),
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
