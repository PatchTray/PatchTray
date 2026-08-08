import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { Edge, Node } from "@xyflow/react";

import type { ParamPages, PatchNodeData } from "../../types";
import {
  createGraphClipboardPayload,
  decodeGraphClipboardPayload,
  encodeGraphClipboardPayload,
  materializeGraphClipboardPayload,
  type GraphClipboardPluginNode,
} from "./clipboard";
import { GRAPH_CLIPBOARD_KIND } from "./clipboard";

test("MIDI input copy/paste preserves exact binding and one typed filtered edge", () => {
  const nodes: Node<PatchNodeData>[] = [
    {
      id: "midi",
      type: "patch",
      position: { x: 10, y: 30 },
      data: {
        label: "Keys",
        type: "midi_input",
        channels: 0,
        midi_binding: { identifier: "exact-id", name: "Keys", protocol: "midi1" },
        midiActivity: { recent_message_count: 99, last_event_age_ms: 1, overflow_count: 4 },
      },
    },
    {
      id: "plugin",
      type: "patch",
      position: { x: 210, y: 30 },
      data: { label: "Effect", type: "plugin", path: "Effect.vst3", state: "state", channels: 2 },
    },
  ];
  const edges: Edge[] = [{
    id: "route",
    source: "midi",
    target: "plugin",
    data: { kind: "midi", filter: { channels: [2, 8] } },
  }];

  const decoded = decodeGraphClipboardPayload(encodeGraphClipboardPayload(
    createGraphClipboardPayload(nodes, edges),
  ));
  assert.ok(decoded);
  const pasted = materializeGraphClipboardPayload(decoded, { x: 400, y: 500 }, {
    nodeId: () => "plugin-copy",
    midiNodeId: () => "midi-copy",
    edgeId: () => "edge-copy",
  });

  const midi = pasted.nodes.find((node) => node.id === "midi-copy");
  assert.deepEqual(midi?.data.midi_binding, { identifier: "exact-id", name: "Keys", protocol: "midi1" });
  assert.equal(midi?.data.midiActivity, undefined);
  assert.equal(pasted.edges.length, 1);
  assert.equal(pasted.edges[0].sourceHandle, "out-midi");
  assert.equal(pasted.edges[0].targetHandle, "in-midi");
  assert.deepEqual(pasted.edges[0].data, { kind: "midi", filter: { channels: [2, 8] } });
});

test("legacy clipboard payloads with more than five param pages clamp on decode", () => {
  const payload = {
    kind: GRAPH_CLIPBOARD_KIND,
    nodes: [{
      key: "k1",
      type: "plugin",
      label: "Effect",
      path: "Effect.vst3",
      state: "state",
      bypassed: false,
      muted: false,
      channels: 2,
      x: 0,
      y: 0,
      paramPages: [
        [1, 2, 3, 4, 5, 6],
        null,
        [7, 8, 9, 10, 11, 12],
        [13, 14, 15, 16, 17, 18],
        [19, 20, 21, 22, 23, 24],
        [25, 26, 27, 28, 29, 30],
        [31, 32, 33, 34, 35, 36],
      ],
      pageCount: 22,
      currentPage: 9,
    }],
    edges: [],
  };

  const decoded = decodeGraphClipboardPayload(JSON.stringify(payload));
  assert.ok(decoded);
  const node = decoded.nodes[0] as GraphClipboardPluginNode;
  assert.equal(node.paramPages?.length, 5);
  assert.deepEqual(node.paramPages?.[4], [19, 20, 21, 22, 23, 24]);
  assert.equal(node.pageCount, 5);
  assert.equal(node.currentPage, 4);

  const pasted = materializeGraphClipboardPayload(decoded, { x: 0, y: 0 }, {
    nodeId: () => "n1",
    edgeId: () => "e1",
  });
  assert.equal((pasted.nodes[0].data.paramPages as ParamPages | undefined)?.length, 5);
});

test("exact five-page clipboard payload round-trips unchanged", () => {
  const payload = {
    kind: GRAPH_CLIPBOARD_KIND,
    nodes: [{
      key: "k1",
      type: "plugin",
      label: "Effect",
      path: "Effect.vst3",
      state: "state",
      bypassed: false,
      muted: false,
      channels: 2,
      x: 0,
      y: 0,
      paramPages: [
        [1, 2, 3, 4, 5, 6],
        null,
        [7, 8, 9, 10, 11, 12],
        [13, 14, 15, 16, 17, 18],
        [19, 20, 21, 22, 23, 24],
      ],
      pageCount: 5,
      currentPage: 4,
    }],
    edges: [],
  };

  const decoded = decodeGraphClipboardPayload(JSON.stringify(payload));
  assert.ok(decoded);
  const node = decoded.nodes[0] as GraphClipboardPluginNode;
  assert.deepEqual(node.paramPages, payload.nodes[0].paramPages);
  assert.equal(node.pageCount, 5);
  assert.equal(node.currentPage, 4);

  // Encoded → decoded → encoded is byte-stable for the page fields.
  const reEncoded = JSON.parse(encodeGraphClipboardPayload(decoded));
  assert.deepEqual(reEncoded.nodes[0].paramPages, payload.nodes[0].paramPages);
  assert.equal(reEncoded.nodes[0].pageCount, 5);
  assert.equal(reEncoded.nodes[0].currentPage, 4);
});
