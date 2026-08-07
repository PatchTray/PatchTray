import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { Edge, Node } from "@xyflow/react";

import type { PatchNodeData } from "../types";
import { graphToFlow, presetFingerprint, serializeGraph } from "./graphUtils";

const midiNode: Node<PatchNodeData> = {
  id: "midi-1",
  type: "patch",
  position: { x: 80, y: 420 },
  data: {
    label: "Keys",
    type: "midi_input",
    channels: 0,
    midi_binding: { identifier: "device-exact-id", name: "Keys", protocol: "midi1" },
    midiStatus: "connected",
    midiActivity: { recent_message_count: 8, last_event_age_ms: 4, overflow_count: 1 },
  },
};

const pluginNode: Node<PatchNodeData> = {
  id: "plugin-1",
  type: "patch",
  position: { x: 400, y: 200 },
  data: { label: "Effect", type: "plugin", path: "C:\\VST3\\Effect.vst3", channels: 2 },
};

const midiEdge: Edge = {
  id: "midi-edge",
  source: midiNode.id,
  sourceHandle: "out-midi",
  target: pluginNode.id,
  targetHandle: "in-midi",
  data: { kind: "midi", filter: { channels: [16, 1, 1] } },
};

test("schema v3 persists one typed MIDI route with a canonical channel allow-list", () => {
  const serialized = JSON.parse(serializeGraph([midiNode, pluginNode], [midiEdge]));
  assert.equal(serialized.schema_version, 3);
  assert.deepEqual(serialized.nodes[0].midi_binding, midiNode.data.midi_binding);
  assert.deepEqual(serialized.connections, [{
    kind: "midi",
    source: "midi-1",
    target: "plugin-1",
    filter: { channels: [1, 16] },
  }]);
});

test("legacy untyped connections load as typed audio UI edges", () => {
  const restored = graphToFlow(JSON.stringify({
    schema_version: 2,
    nodes: [
      { id: "in", type: "input", num_inputs: 0, num_outputs: 2 },
      { id: "plugin", type: "plugin", num_inputs: 2, num_outputs: 2 },
    ],
    connections: [
      { source: "in", source_channel: 0, target: "plugin", target_channel: 0 },
      { source: "in", source_channel: 1, target: "plugin", target_channel: 1 },
    ],
  }));
  assert.equal(restored.edges.length, 1);
  assert.deepEqual(restored.edges[0].data, { kind: "audio" });
  assert.equal(restored.edges[0].sourceHandle, "out-stereo");
  assert.equal(restored.edges[0].targetHandle, "in-stereo");
});

test("preset fingerprint tracks MIDI binding/filter but ignores source telemetry", () => {
  const baseline = presetFingerprint([midiNode, pluginNode], [midiEdge]);
  const activityOnly = {
    ...midiNode,
    data: {
      ...midiNode.data,
      midiStatus: "missing" as const,
      midiActivity: { recent_message_count: 0, last_event_age_ms: null, overflow_count: 12 },
    },
  };
  assert.equal(presetFingerprint([activityOnly, pluginNode], [midiEdge]), baseline);

  const rebound = {
    ...midiNode,
    data: {
      ...midiNode.data,
      midi_binding: { identifier: "other-id", name: "Other", protocol: "midi1" },
    },
  };
  assert.notEqual(presetFingerprint([rebound, pluginNode], [midiEdge]), baseline);
  assert.notEqual(
    presetFingerprint([midiNode, pluginNode], [{ ...midiEdge, data: { kind: "midi", filter: { channels: [2] } } }]),
    baseline,
  );
});
