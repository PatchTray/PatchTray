import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { Edge, Node } from "@xyflow/react";

import type { ParamDescriptor, PatchNodeData } from "../types";
import { MAX_PARAM_PAGES } from "../types";
import {
  appendEmptyParamPage,
  clampParamPage,
  derivedParamPageCount,
  graphToFlow,
  graphSignature,
  inspectParamPageOverflow,
  normalizePageCount,
  normalizeParamPages,
  presetFingerprint,
  prioritizeCommonNodeParams,
  resolveTotalParamPages,
  serializeGraph,
  serializeGraphValue,
  setParamPageGrid,
} from "./graphUtils";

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

test("schema v4 persists MIDI routes and the required host-control root", () => {
  const serialized = JSON.parse(serializeGraph([midiNode, pluginNode], [midiEdge]));
  assert.equal(serialized.schema_version, 4);
  assert.deepEqual(serialized.midi_control_bindings, []);
  assert.deepEqual(serialized.nodes[0].midi_binding, midiNode.data.midi_binding);
  assert.deepEqual(serialized.connections, [{
    kind: "midi",
    source: "midi-1",
    target: "plugin-1",
    filter: { channels: [1, 16] },
  }]);
});

test("structured graph validation payload retains active target node ids", () => {
  const graph = serializeGraphValue([pluginNode], []);
  assert.equal(typeof graph, "object");
  assert.equal(graph.nodes[0]?.id, "plugin-1");
  assert.equal(graph.nodes[0]?.type, "plugin");
});

test("host-control records round-trip, affect dirty state, but not routing signature", () => {
  const binding = {
    id: "mb-1",
    enabled: true,
    source: { device_identifier: "exact-id", protocol: "midi1", device_name: "Controller" },
    match: { channel: null, message: { kind: "cc", number: 74 } },
    transform: { mode: "absolute", pickup: true, invert: false, min: 0, max: 1, sensitivity: 1 },
    target: { type: "node_param", node_id: "plugin-1", param_id: 3 },
  };
  const serialized = serializeGraph([pluginNode], [], undefined, [binding]);
  const restored = graphToFlow(serialized);
  assert.deepEqual(restored.midiControlBindings, [binding]);
  assert.notEqual(
    presetFingerprint([pluginNode], [], undefined, []),
    presetFingerprint([pluginNode], [], undefined, [binding]),
  );

  const runtimeChanged = [{
    ...pluginNode,
    data: { ...pluginNode.data, bypassed: true, muted: true },
  }];
  assert.equal(graphSignature([pluginNode], []), graphSignature(runtimeChanged, []));
  assert.notEqual(presetFingerprint([pluginNode], []), presetFingerprint(runtimeChanged, []));
});

test("v4 malformed binding roots report BIND_INVALID_ROOT and invalid records stay raw", () => {
  const malformed = graphToFlow(JSON.stringify({ schema_version: 4, nodes: [], connections: [] }));
  assert.equal(malformed.midiControlRootIssue?.code, "BIND_INVALID_ROOT");

  const raw = [null, { id: "broken", unexpected: [1, 2, 3] }];
  const restored = graphToFlow(JSON.stringify({
    schema_version: 4,
    nodes: [],
    connections: [],
    midi_control_bindings: raw,
  }));
  assert.deepEqual(restored.midiControlBindings, raw);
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

test("routing signature tracks same-id MIDI filter edits and reconnects", () => {
  const secondPlugin: Node<PatchNodeData> = {
    ...pluginNode,
    id: "plugin-2",
    data: { ...pluginNode.data, label: "Second effect" },
  };
  const nodes = [midiNode, pluginNode, secondPlugin];
  const baseline = graphSignature(nodes, [midiEdge]);

  assert.notEqual(
    graphSignature(nodes, [{
      ...midiEdge,
      data: { kind: "midi", filter: { channels: [2] } },
    }]),
    baseline,
  );
  assert.notEqual(
    graphSignature(nodes, [{ ...midiEdge, target: secondPlugin.id }]),
    baseline,
  );
});

/* -------------------------------------------------------------------------- */
/* Hard five-page model                                                       */
/* -------------------------------------------------------------------------- */

const page = (start: number): number[] => [
  start,
  start + 1,
  start + 2,
  start + 3,
  start + 4,
  start + 5,
];

const descriptor = (overrides: Partial<ParamDescriptor>): ParamDescriptor => ({
  id: 0,
  title: "",
  shortTitle: "",
  units: "",
  defaultValueNormalized: 0,
  currentValueNormalized: 0,
  stepCount: 0,
  unitId: 0,
  unitName: "",
  flags: 0,
  widgetType: "Knob",
  taper: "Linear",
  discreteOptions: [],
  currentValuePlain: "",
  isModulated: false,
  modDepth: 0,
  isCurated: false,
  isHydrated: false,
  ...overrides,
});

test("300 params derive to exactly 5 pages and pageCount 22 clamps to 5", () => {
  assert.equal(derivedParamPageCount(300), MAX_PARAM_PAGES);
  assert.equal(resolveTotalParamPages(300), MAX_PARAM_PAGES);
  assert.equal(resolveTotalParamPages(300, 22), MAX_PARAM_PAGES);
  assert.equal(resolveTotalParamPages(6, 22), MAX_PARAM_PAGES);
  assert.equal(normalizePageCount(22), MAX_PARAM_PAGES);
  assert.equal(normalizePageCount(5), 5);
  assert.equal(normalizePageCount(1), 1);
  assert.equal(normalizePageCount(0), undefined);
  assert.equal(normalizePageCount(-3), undefined);
});

test("normalizeParamPages truncates to five before dropping trailing nulls", () => {
  const pages = [
    page(1),
    null,
    page(7),
    page(13),
    page(19),
    page(25),
    page(31),
  ];
  const normalized = normalizeParamPages(pages);
  assert.equal(normalized?.length, MAX_PARAM_PAGES);
  assert.deepEqual(normalized?.[0], page(1));
  assert.equal(normalized?.[1], null);
  assert.deepEqual(normalized?.[4], page(19));

  // Trailing nulls are still dropped after the five-page truncation.
  const trailing = normalizeParamPages([page(1), null, null, null, null, null, null]);
  assert.deepEqual(trailing, [page(1)]);
});

test("setParamPageGrid ignores page indexes beyond the cap instead of expanding", () => {
  const existing = normalizeParamPages([page(1)]);
  const attempted = setParamPageGrid(existing, 7, page(7));
  assert.deepEqual(attempted, existing);
  const negative = setParamPageGrid(existing, -1, page(7));
  assert.deepEqual(negative, existing);
  const within = setParamPageGrid(existing, 1, page(7));
  assert.deepEqual(within, [page(1), page(7)]);
});

test("appendEmptyParamPage saturates safely at five preserving state", () => {
  const first = appendEmptyParamPage(undefined, 24);
  assert.equal(first.newPageIndex, 4);
  assert.equal(first.pageCount, 5);
  assert.deepEqual(first.paramPages[4], [-1, -1, -1, -1, -1, -1]);

  const saturated = appendEmptyParamPage(first.paramPages, 24, first.pageCount);
  assert.equal(saturated.newPageIndex, 4);
  assert.equal(saturated.pageCount, 5);
  assert.deepEqual(saturated.paramPages, first.paramPages);

  const cappedByParams = appendEmptyParamPage(undefined, 300, 1);
  assert.equal(cappedByParams.newPageIndex, 4);
  assert.equal(cappedByParams.pageCount, 5);
});

test("current page clamps into the five-page model and round-trips", () => {
  assert.equal(clampParamPage(9, MAX_PARAM_PAGES), 4);
  assert.equal(clampParamPage(4, MAX_PARAM_PAGES), 4);
  assert.equal(clampParamPage(-1, MAX_PARAM_PAGES), 0);

  const restored = graphToFlow(JSON.stringify({
    schema_version: 3,
    nodes: [{
      id: "plugin-1",
      type: "plugin",
      paramPages: [page(1), null, page(7), page(13), page(19), page(25), page(31)],
      pageCount: 22,
      currentPage: 9,
    }],
    connections: [],
  }));
  const node = restored.nodes[0];
  assert.equal(node?.data.paramPages?.length, MAX_PARAM_PAGES);
  assert.equal(node?.data.pageCount, 5);
  assert.equal(node?.data.currentPage, 4);

  // Serialization round-trips at most five pages / currentPage <= 4.
  const reserialized = JSON.parse(serializeGraph(restored.nodes, [], undefined));
  const serializedNode = reserialized.nodes[0];
  assert.equal(serializedNode.paramPages.length, MAX_PARAM_PAGES);
  assert.equal(serializedNode.pageCount, 5);
  assert.equal(serializedNode.currentPage, 4);
});

test("curated params sort before common-title matches with stable ties", () => {
  const input = [
    descriptor({ id: 1, title: "cutoff frequency" }),
    descriptor({ id: 2, title: "cutoff frequency", isCurated: true }),
    descriptor({ id: 3, title: "phase" }),
    descriptor({ id: 4, title: "cutoff frequency", isCurated: true }),
    descriptor({ id: 5, title: "resonance" }),
    descriptor({ id: 6, title: "phase" }),
    descriptor({ id: 7, title: "cutoff frequency" }),
  ];
  const ordered = prioritizeCommonNodeParams(input);
  assert.deepEqual(ordered.map((param) => param.id), [2, 4, 1, 5, 7, 3, 6]);
});

test("inspectParamPageOverflow reports pages beyond five before normalization", () => {
  const preset = JSON.stringify({
    schema_version: 3,
    nodes: [{
      id: "plugin-1",
      type: "plugin",
      paramPages: [page(1), null, page(7), page(13), page(19), page(25), null, page(31)],
      pageCount: 8,
    }],
    connections: [],
  });

  const report = inspectParamPageOverflow(preset);
  assert.equal(report.declaredPages, 8);
  assert.equal(report.overflowPages, 2);
  assert.deepEqual(report.overflowParamIds, [25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36]);

  // The same inspection works on already-parsed document / single node data.
  assert.deepEqual(
    inspectParamPageOverflow(JSON.parse(preset)),
    report,
  );
  assert.deepEqual(
    inspectParamPageOverflow({ id: "plugin-1", paramPages: [page(1), page(7), page(13), page(19), page(25), page(31)] }),
    { declaredPages: 6, overflowPages: 1, overflowParamIds: [31, 32, 33, 34, 35, 36] },
  );
});

test("inspectParamPageOverflow fails closed on malformed input", () => {
  const closed = { declaredPages: 0, overflowPages: 0, overflowParamIds: [] };
  assert.deepEqual(inspectParamPageOverflow("{not json"), closed);
  assert.deepEqual(inspectParamPageOverflow("42"), closed);
  assert.deepEqual(inspectParamPageOverflow(null), closed);
  assert.deepEqual(inspectParamPageOverflow(undefined), closed);
  assert.deepEqual(inspectParamPageOverflow({ nodes: "garbage" }), closed);
  // A structurally valid paramPages array reports its page span, but entries
  // that are not integer grids contribute no overflow content (fail closed).
  assert.deepEqual(
    inspectParamPageOverflow({ nodes: [{ id: "x", paramPages: [{}, "bad"] }] }),
    { declaredPages: 2, overflowPages: 0, overflowParamIds: [] },
  );
  assert.deepEqual(inspectParamPageOverflow("[]"), closed);
});

test("five-page presets report no overflow", () => {
  const preset = JSON.stringify({
    schema_version: 3,
    nodes: [{
      id: "plugin-1",
      type: "plugin",
      paramPages: [page(1), null, page(7), page(13), page(19)],
      pageCount: 5,
      currentPage: 4,
    }],
    connections: [],
  });
  assert.deepEqual(inspectParamPageOverflow(preset), {
    declaredPages: 5,
    overflowPages: 0,
    overflowParamIds: [],
  });
});
