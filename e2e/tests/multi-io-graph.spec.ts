import { expect, test } from "@playwright/test";
import type { Edge, Node } from "@xyflow/react";

import type { DeviceAffinity, PatchNodeData } from "../../src/types";
import { graphSignature, graphToFlow, serializeGraph } from "../../src/utils/graphUtils";
import { getStep } from "../../src/tutorial/steps";
import { findInsertPlugin } from "../../src/tutorial/useTutorialBridge";

function ioNode(
  id: string,
  type: "input" | "output",
  channels: number[],
  x: number,
): Node<PatchNodeData> {
  const mode = channels.length === 1 ? "mono" : "stereo";
  return {
    id,
    type: "patch",
    position: { x, y: 100 },
    data: {
      label: `${type} ${id}`,
      type,
      channels: channels.length,
      portType: mode,
      selectedChannels: [...channels],
      device_binding: { mode, channels: [...channels] },
    },
  };
}

test("multi-I/O bindings round-trip independently and participate in signatures", () => {
  const affinity: DeviceAffinity = {
    backend: "asio",
    juce_type_name: "ASIO",
    input_endpoint_id: null,
    output_endpoint_id: null,
    container_id: null,
    input_endpoint_name: "Multi I/O Test Device",
    output_endpoint_name: "Multi I/O Test Device",
    layout_fingerprint: "layout-a",
  };
  const nodes = [
    ioNode("input-a", "input", [2, 3], 0),
    ioNode("input-b", "input", [4, 5], 0),
    ioNode("output-a", "output", [2, 3], 800),
    ioNode("output-b", "output", [4, 5], 800),
  ];
  const edges: Edge[] = [
    { id: "a", source: "input-a", target: "output-a" },
    { id: "b", source: "input-b", target: "output-b" },
  ];

  const serialized = JSON.parse(serializeGraph(nodes, edges, affinity));
  expect(serialized.device_affinity).toEqual(affinity);
  expect(serialized.nodes.map((node: any) => [node.id, node.device_binding])).toEqual([
    ["input-a", { mode: "stereo", channels: [2, 3] }],
    ["input-b", { mode: "stereo", channels: [4, 5] }],
    ["output-a", { mode: "stereo", channels: [2, 3] }],
    ["output-b", { mode: "stereo", channels: [4, 5] }],
  ]);
  expect(serialized.nodes.every((node: any) => node.portType === undefined && node.selectedChannels === undefined)).toBe(true);
  expect(serialized.connections).toEqual([
    { kind: "audio", source: "input-a", source_channel: 0, target: "output-a", target_channel: 0 },
    { kind: "audio", source: "input-a", source_channel: 1, target: "output-a", target_channel: 1 },
    { kind: "audio", source: "input-b", source_channel: 0, target: "output-b", target_channel: 0 },
    { kind: "audio", source: "input-b", source_channel: 1, target: "output-b", target_channel: 1 },
  ]);

  const restored = graphToFlow(JSON.stringify(serialized));
  expect(restored.deviceAffinity).toEqual(affinity);
  expect(restored.nodes.filter((node) => node.data.type !== "plugin").every((node) => node.deletable)).toBe(true);
  const roundTrip = JSON.parse(serializeGraph(restored.nodes, restored.edges, restored.deviceAffinity));
  expect(roundTrip.nodes.map((node: any) => [node.id, node.device_binding])).toEqual(
    serialized.nodes.map((node: any) => [node.id, node.device_binding]),
  );

  const before = graphSignature(nodes, edges, affinity);
  const changed = nodes.map((node) => node.id === "input-b"
    ? ioNode("input-b", "input", [6, 7], 0)
    : node);
  expect(graphSignature(changed, edges, affinity)).not.toBe(before);
  expect(graphSignature(nodes, edges, { ...affinity, layout_fingerprint: "layout-b" })).not.toBe(before);
});

test("tutorial discovers generated I/O IDs when a second chain is present", () => {
  const nodes = [
    ioNode("generated-input-a", "input", [0, 1], 0),
    ioNode("generated-input-b", "input", [2, 3], 0),
    {
      id: "plugin-a",
      type: "patch",
      position: { x: 350, y: 100 },
      data: { label: "plugin a", type: "plugin" as const, channels: 2 },
    },
    {
      id: "plugin-b",
      type: "patch",
      position: { x: 350, y: 300 },
      data: { label: "plugin b", type: "plugin" as const, channels: 2 },
    },
    ioNode("generated-output-a", "output", [0, 1], 800),
    ioNode("generated-output-b", "output", [2, 3], 800),
  ];
  const edges: Edge[] = [
    { id: "partial-a", source: "generated-input-a", target: "plugin-a" },
    { id: "chain-b-in", source: "generated-input-b", target: "plugin-b" },
    { id: "chain-b-out", source: "plugin-b", target: "generated-output-b" },
  ];

  expect(getStep(1)?.selector).toBe('[data-node-kind="input"]');
  expect(getStep(2)?.selector).toBe('[data-node-kind="output"]');
  expect(findInsertPlugin(nodes, edges)).toBe("plugin-b");
});
