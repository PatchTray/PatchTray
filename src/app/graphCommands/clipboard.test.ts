import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { Edge, Node } from "@xyflow/react";

import type { PatchNodeData } from "../../types";
import {
  createGraphClipboardPayload,
  decodeGraphClipboardPayload,
  encodeGraphClipboardPayload,
  materializeGraphClipboardPayload,
} from "./clipboard";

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
