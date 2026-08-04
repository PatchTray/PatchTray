import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { Edge, Node } from "@xyflow/react";

import type { PatchNodeData } from "../../types";
import {
  getInternalEdges,
  getSelectedEdgeIds,
  getSelectedNodeIds,
  getSelectedPluginNodes,
  offsetNodePositions,
  patchPluginNodeData,
  selectOnly,
} from "./operations";

/**
 * Shared fixture: two selected plugins, one unselected plugin, one selected
 * input node, one unselected output node, plus a mix of selected/unselected
 * edges (internal to the plugin cluster and dangling from I/O).
 */
const nodes: Node<PatchNodeData>[] = [
  {
    id: "plugin-a",
    type: "patch",
    position: { x: 10, y: 20 },
    selected: true,
    data: { label: "A", type: "plugin", channels: 2 },
  },
  {
    id: "plugin-b",
    type: "patch",
    position: { x: 30, y: 40 },
    selected: false,
    data: { label: "B", type: "plugin", channels: 2 },
  },
  {
    id: "plugin-c",
    type: "patch",
    position: { x: 50, y: 60 },
    selected: true,
    data: { label: "C", type: "plugin", channels: 2 },
  },
  {
    id: "device-in",
    type: "patch",
    position: { x: 0, y: 0 },
    selected: true,
    data: {
      label: "In",
      type: "input",
      channels: 2,
      device_binding: { mode: "stereo", channels: [0, 1] },
    },
  },
  {
    id: "device-out",
    type: "patch",
    position: { x: 0, y: 0 },
    selected: false,
    data: {
      label: "Out",
      type: "output",
      channels: 2,
      device_binding: { mode: "stereo", channels: [0, 1] },
    },
  },
];

const edges: Edge[] = [
  { id: "e1", source: "plugin-a", target: "plugin-b", selected: true },
  { id: "e2", source: "plugin-b", target: "plugin-c", selected: false },
  { id: "e3", source: "device-in", target: "plugin-a", selected: true },
  { id: "e4", source: "plugin-c", target: "device-out", selected: false },
];

/** Recursively freeze an input so any mutation attempt throws in strict mode. */
function deepFreeze<T>(value: T): T {
  if (value && typeof value === "object") {
    for (const key of Object.keys(value)) {
      deepFreeze((value as Record<string, unknown>)[key]);
    }
    Object.freeze(value);
  }
  return value;
}

// ---------------------------------------------------------------------------
// selectOnly
// ---------------------------------------------------------------------------

test("selectOnly selects exactly the requested nodes and edges", () => {
  const result = selectOnly(nodes, edges, ["plugin-a", "plugin-b"], ["e2", "e4"]);

  assert.deepEqual(
    result.nodes.map((node) => [node.id, node.selected]),
    [
      ["plugin-a", true],
      ["plugin-b", true],
      ["plugin-c", false],
      ["device-in", false],
      ["device-out", false],
    ],
  );
  assert.deepEqual(
    result.edges.map((edge) => [edge.id, edge.selected]),
    [
      ["e1", false],
      ["e2", true],
      ["e3", false],
      ["e4", true],
    ],
  );

  // Order and membership are preserved; only flags differ.
  assert.deepEqual(
    result.nodes.map((node) => node.id),
    nodes.map((node) => node.id),
  );
  assert.deepEqual(
    result.edges.map((edge) => edge.id),
    edges.map((edge) => edge.id),
  );

  // Duplicate IDs in the array are harmless (deduped via the ID set).
  const deduped = selectOnly(nodes, edges, ["plugin-a", "plugin-a"], ["e3", "e3"]);
  assert.equal(deduped.nodes[0].selected, true);
  assert.equal(deduped.nodes[1].selected, false);
  assert.equal(deduped.edges[2].selected, true);
  assert.equal(deduped.edges[3].selected, false);
});

test("selectOnly clears selection when given empty sets", () => {
  const cleared = selectOnly(nodes, edges, new Set(), new Set());
  assert.ok(cleared.nodes.every((node) => !node.selected));
  assert.ok(cleared.edges.every((edge) => !edge.selected));

  // Defaulted parameters clear selection too.
  const defaultCleared = selectOnly(nodes, edges);
  assert.ok(defaultCleared.nodes.every((node) => !node.selected));
  assert.ok(defaultCleared.edges.every((edge) => !edge.selected));
});

test("selectOnly does not mutate its inputs and reuses unchanged objects", () => {
  const frozenNodes = deepFreeze(structuredClone(nodes));
  const frozenEdges = deepFreeze(structuredClone(edges));

  const result = selectOnly(frozenNodes, frozenEdges, ["plugin-b"], ["e3"]);
  const nodeById = new Map(result.nodes.map((node) => [node.id, node]));
  const edgeById = new Map(result.edges.map((edge) => [edge.id, edge]));

  // Flags that stay the same are returned as the exact same references:
  // device-out was unselected and stays unselected; e2/e4 stay unselected,
  // e3 stays selected.
  assert.strictEqual(nodeById.get("device-out"), frozenNodes[4]);
  assert.strictEqual(edgeById.get("e2"), frozenEdges[1]);
  assert.strictEqual(edgeById.get("e3"), frozenEdges[2]);
  assert.strictEqual(edgeById.get("e4"), frozenEdges[3]);

  // Flags that change produce new objects; the frozen originals are untouched.
  assert.notStrictEqual(nodeById.get("plugin-a"), frozenNodes[0]);
  assert.notStrictEqual(edgeById.get("e1"), frozenEdges[0]);
  assert.deepEqual(frozenNodes, nodes);
  assert.deepEqual(frozenEdges, edges);
});

// ---------------------------------------------------------------------------
// offsetNodePositions
// ---------------------------------------------------------------------------

test("offsetNodePositions moves only selected IDs by exact dx/dy", () => {
  const moved = offsetNodePositions(nodes, ["plugin-a", "plugin-c"], 5, -3);
  const byId = new Map(moved.map((node) => [node.id, node]));

  assert.deepEqual(byId.get("plugin-a")!.position, { x: 15, y: 17 });
  assert.deepEqual(byId.get("plugin-c")!.position, { x: 55, y: 57 });

  // Unlisted node keeps its exact position.
  assert.deepEqual(byId.get("plugin-b")!.position, { x: 30, y: 40 });

  // Selection flags survive the move.
  assert.equal(byId.get("plugin-a")!.selected, true);
  assert.equal(byId.get("plugin-b")!.selected, false);
});

test("offsetNodePositions preserves data, selection, and untouched nodes", () => {
  const frozen = deepFreeze(structuredClone(nodes));
  const moved = offsetNodePositions(frozen, ["plugin-a"], 100, 200);
  const byId = new Map(moved.map((node) => [node.id, node]));

  // The moved node keeps its data object and selection; only position changes.
  assert.strictEqual(byId.get("plugin-a")!.data, frozen[0].data);
  assert.equal(byId.get("plugin-a")!.selected, true);
  assert.deepEqual(byId.get("plugin-a")!.position, { x: 110, y: 220 });

  // Every untouched node is the exact same object reference.
  for (const original of frozen) {
    if (original.id !== "plugin-a") {
      assert.strictEqual(byId.get(original.id), original);
    }
  }

  // Inputs are unchanged.
  assert.deepEqual(frozen, nodes);
});

test("offsetNodePositions with empty or unknown IDs leaves every node untouched", () => {
  const frozen = deepFreeze(structuredClone(nodes));
  const idLists: Array<ReadonlySet<string> | readonly string[]> = [
    [],
    new Set(),
    ["missing-1", "missing-2"],
  ];

  for (const ids of idLists) {
    const result = offsetNodePositions(frozen, ids, 7, 9);
    result.forEach((node, index) => assert.strictEqual(node, frozen[index]));
  }
});

// ---------------------------------------------------------------------------
// patchPluginNodeData
// ---------------------------------------------------------------------------

test("patchPluginNodeData patches only listed plugin nodes and never I/O nodes", () => {
  // "device-in" is listed but is an I/O node: it must never be patched.
  const result = patchPluginNodeData(nodes, ["plugin-a", "device-in", "ghost"], {
    bypassed: true,
  });
  const byId = new Map(result.map((node) => [node.id, node]));

  assert.equal(byId.get("plugin-a")!.data.bypassed, true);

  // Listed I/O node untouched.
  assert.equal(byId.get("device-in")!.data.bypassed, undefined);
  // Unlisted plugin untouched.
  assert.equal(byId.get("plugin-b")!.data.bypassed, undefined);
  // Unknown ID ignored.
  assert.equal(byId.get("plugin-c")!.data.bypassed, undefined);
});

test("patchPluginNodeData preserves unrelated data and does not mutate inputs", () => {
  const frozen = deepFreeze(structuredClone(nodes));
  const result = patchPluginNodeData(frozen, ["plugin-a"], {
    bypassed: true,
    configureMode: true,
  });
  const byId = new Map(result.map((node) => [node.id, node]));

  const patched = byId.get("plugin-a")!;
  assert.equal(patched.data.bypassed, true);
  assert.equal(patched.data.configureMode, true);
  // Unrelated fields survive the patch.
  assert.equal(patched.data.label, "A");
  assert.equal(patched.data.channels, 2);
  assert.equal(patched.data.type, "plugin");

  // Untouched nodes (including I/O and other plugins) keep exact references.
  for (const original of frozen) {
    if (original.id !== "plugin-a") {
      assert.strictEqual(byId.get(original.id), original);
    }
  }

  // Inputs are unchanged.
  assert.deepEqual(frozen, nodes);
});

test("patchPluginNodeData with empty or unknown IDs leaves every node untouched", () => {
  const frozen = deepFreeze(structuredClone(nodes));
  const idLists: Array<ReadonlySet<string> | readonly string[]> = [
    [],
    new Set(),
    ["ghost"],
  ];

  for (const ids of idLists) {
    const result = patchPluginNodeData(frozen, ids, { bypassed: true });
    result.forEach((node, index) => assert.strictEqual(node, frozen[index]));
  }
});

// ---------------------------------------------------------------------------
// Selection helpers
// ---------------------------------------------------------------------------

test("selection helpers return the expected selected subsets", () => {
  assert.deepEqual(getSelectedNodeIds(nodes), ["plugin-a", "plugin-c", "device-in"]);
  assert.deepEqual(getSelectedEdgeIds(edges), ["e1", "e3"]);

  // Plugin subset keeps order and excludes selected I/O nodes.
  assert.deepEqual(
    getSelectedPluginNodes(nodes).map((node) => node.id),
    ["plugin-a", "plugin-c"],
  );
  assert.deepEqual(
    getSelectedPluginNodes(nodes).map((node) => node.data.type),
    ["plugin", "plugin"],
  );
});

test("getInternalEdges returns only edges inside the node-ID set", () => {
  // e1 (a->b) and e2 (b->c) are internal to the plugin cluster; e3/e4 dangle.
  assert.deepEqual(
    getInternalEdges(edges, ["plugin-a", "plugin-b", "plugin-c"]).map((edge) => edge.id),
    ["e1", "e2"],
  );
  // Set input is accepted.
  assert.deepEqual(
    getInternalEdges(edges, new Set(["plugin-a", "plugin-b"])).map((edge) => edge.id),
    ["e1"],
  );
  // Result order follows the input edge order, not the ID-set order.
  assert.deepEqual(
    getInternalEdges(edges, ["plugin-c", "plugin-b"]).map((edge) => edge.id),
    ["e2"],
  );
});

test("selection helpers handle empty graphs and empty selections", () => {
  assert.deepEqual(getSelectedNodeIds([]), []);
  assert.deepEqual(getSelectedEdgeIds([]), []);
  assert.deepEqual(getSelectedPluginNodes([]), []);
  assert.deepEqual(getInternalEdges([], ["plugin-a"]), []);
  assert.deepEqual(getInternalEdges(edges, []), []);

  // Nothing selected anywhere.
  const unselected = nodes.map((node) => ({ ...node, selected: false }));
  assert.deepEqual(getSelectedNodeIds(unselected), []);
  assert.deepEqual(getSelectedPluginNodes(unselected), []);
  assert.deepEqual(getSelectedEdgeIds(edges.map((edge) => ({ ...edge, selected: false }))), []);
});
