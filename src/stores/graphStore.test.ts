import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { Edge, Node } from "@xyflow/react";

import type { PatchNodeData } from "../types.ts";
import {
  createGraphStore,
  getGraphEdges,
  getGraphNodes,
  getGraphSnapshot,
  graphStore,
  setGraphEdges,
  setGraphNodes,
  setGraphState,
} from "./graphStore.ts";

function node(
  id: string,
  data: Partial<PatchNodeData> = {},
  position: { x: number; y: number } = { x: 0, y: 0 },
): Node<PatchNodeData> {
  return {
    id,
    type: "patch",
    position,
    data: {
      label: id,
      type: "plugin",
      channels: 2,
      ...data,
    },
  };
}

function edge(
  id: string,
  source = "a",
  target = "b",
  data: Edge["data"] = { kind: "audio" },
): Edge {
  return { id, source, target, data };
}

function freshStore() {
  return createGraphStore({ nodes: [node("a")], edges: [] });
}

test("the production singleton is initialized once and exposes stable getters", () => {
  const snapshot = getGraphSnapshot();
  assert.equal(snapshot.graphRevision, 0);
  assert.equal(snapshot.structureRevision, 0);
  assert.strictEqual(getGraphNodes(), snapshot.nodes);
  assert.strictEqual(getGraphEdges(), snapshot.edges);
  assert.strictEqual(graphStore.getGraphSnapshot(), snapshot);
});

test("same-reference writes are complete no-ops", () => {
  const store = freshStore();
  const before = store.getGraphSnapshot();
  let notifications = 0;
  store.subscribe(() => { notifications += 1; });

  store.setGraphState({ nodes: before.nodes, edges: before.edges });
  store.setGraphNodes(before.nodes);
  store.setGraphEdges(before.edges);

  assert.strictEqual(store.getGraphSnapshot(), before);
  assert.equal(store.getGraphSnapshot().graphRevision, 0);
  assert.equal(store.getGraphSnapshot().structureRevision, 0);
  assert.equal(notifications, 0);
});

test("invalid updates fail before snapshot, revision, or notification side effects", () => {
  const store = freshStore();
  const before = store.getGraphSnapshot();
  let notifications = 0;
  store.subscribe(() => { notifications += 1; });

  let evaluations = 0;
  assert.throws(
    () => store.setGraphState(() => {
      evaluations += 1;
      return { nodes: [node("a"), node("a")], edges: [] };
    }),
    /graph node id is not unique/,
  );
  assert.equal(evaluations, 1);
  assert.strictEqual(store.getGraphSnapshot(), before);
  assert.equal(notifications, 0);

  assert.throws(
    () => store.setGraphState(() => {
      throw new Error("updater failed");
    }),
    /updater failed/,
  );
  assert.strictEqual(store.getGraphSnapshot(), before);
  assert.equal(notifications, 0);

  assert.throws(
    () => store.setGraphNodes(() => undefined as unknown as Node<PatchNodeData>[]),
    /graph store updates must contain nodes and edges arrays/,
  );
  assert.strictEqual(store.getGraphSnapshot(), before);
  assert.equal(notifications, 0);
});

test("duplicate node IDs are rejected at construction and on replacement", () => {
  assert.throws(
    () => createGraphStore({ nodes: [node("a"), node("a")], edges: [] }),
    /graph node id is not unique/,
  );

  const store = freshStore();
  const before = store.getGraphSnapshot();
  assert.throws(
    () => store.setGraphNodes([node("a"), node("a")]),
    /graph node id is not unique/,
  );
  assert.strictEqual(store.getGraphSnapshot(), before);
});

test("functional updaters are evaluated once, synchronously, and getters are current before return", () => {
  const store = freshStore();
  const previousNodes = store.getGraphNodes();
  const nextNode = { ...previousNodes[0], position: { x: 40, y: 20 } };
  let evaluations = 0;
  let notifiedSnapshot: ReturnType<typeof store.getGraphSnapshot> | undefined;
  store.subscribe(() => {
    notifiedSnapshot = store.getGraphSnapshot();
  });

  store.setGraphNodes((current) => {
    evaluations += 1;
    assert.strictEqual(current, previousNodes);
    return [nextNode];
  });

  assert.equal(evaluations, 1);
  assert.strictEqual(store.getGraphNodes(), notifiedSnapshot?.nodes);
  assert.strictEqual(store.getGraphSnapshot(), notifiedSnapshot);
  assert.strictEqual(store.getGraphNodes()[0], nextNode);
  assert.equal(store.getGraphSnapshot().graphRevision, 1);
  // Position-only changes do not invalidate semantic consumers.
  assert.equal(store.getGraphSnapshot().structureRevision, 0);
});

test("edge functional updaters are evaluated once", () => {
  const store = freshStore();
  let evaluations = 0;
  const nextEdges = [edge("e1")];

  store.setGraphEdges((current) => {
    evaluations += 1;
    assert.strictEqual(current, store.getGraphEdges());
    return nextEdges;
  });

  assert.equal(evaluations, 1);
  assert.strictEqual(store.getGraphEdges(), nextEdges);
  assert.deepEqual(
    [store.getGraphSnapshot().graphRevision, store.getGraphSnapshot().structureRevision],
    [1, 1],
  );
});

test("position and presentation-only node changes increment graphRevision only", () => {
  const original = node("a");
  const store = createGraphStore({ nodes: [original], edges: [] });
  const changed = {
    ...original,
    position: { x: 100, y: 80 },
    positionAbsolute: { x: 100, y: 80 },
    dragging: true,
    measured: { width: 120, height: 60 },
  };

  store.setGraphNodes([changed]);
  assert.equal(store.getGraphSnapshot().graphRevision, 1);
  assert.equal(store.getGraphSnapshot().structureRevision, 0);
});

test("node add/remove, data-reference changes, and selection changes are structural", () => {
  const cases: Array<{
    label: string;
    next: (before: Node<PatchNodeData>[]) => Node<PatchNodeData>[];
  }> = [
    {
      label: "node add",
      next: (before) => [...before, node("b")],
    },
    {
      label: "node remove",
      next: () => [],
    },
    {
      label: "data reference replacement",
      next: (before) => [{ ...before[0], data: { ...before[0].data } }],
    },
    {
      label: "selection change",
      next: (before) => [{ ...before[0], selected: true }],
    },
  ];

  for (const scenario of cases) {
    const store = freshStore();
    store.setGraphNodes(scenario.next(store.getGraphNodes()));
    assert.equal(store.getGraphSnapshot().graphRevision, 1, scenario.label);
    assert.equal(store.getGraphSnapshot().structureRevision, 1, scenario.label);
  }
});

test("node semantic comparison is keyed by id rather than array position", () => {
  const first = node("a");
  const second = node("b");
  const store = createGraphStore({ nodes: [first, second], edges: [] });

  // React Flow may reorder nodes.  Reordering alone is not a semantic change.
  store.setGraphNodes([second, first]);
  assert.equal(store.getGraphSnapshot().graphRevision, 1);
  assert.equal(store.getGraphSnapshot().structureRevision, 0);

  // A data-reference change still invalidates semantics after reordering.
  store.setGraphNodes([{ ...second, data: { ...second.data } }, first]);
  assert.equal(store.getGraphSnapshot().graphRevision, 2);
  assert.equal(store.getGraphSnapshot().structureRevision, 1);
});

test("every accepted edge-array replacement is structural, including same-id edits", () => {
  const store = createGraphStore({ nodes: [node("a"), node("b")], edges: [edge("e1")] });

  store.setGraphEdges([edge("e1")]);
  assert.deepEqual(
    [store.getGraphSnapshot().graphRevision, store.getGraphSnapshot().structureRevision],
    [1, 1],
  );

  store.setGraphEdges([edge("e1", "b", "a", { kind: "midi", filter: { channels: [1, 8] } })]);
  assert.deepEqual(
    [store.getGraphSnapshot().graphRevision, store.getGraphSnapshot().structureRevision],
    [2, 2],
  );
});

test("a node-plus-edge replacement is atomic and notifies exactly once", () => {
  const store = createGraphStore({ nodes: [node("a"), node("b")], edges: [] });
  const nextNodes = store.getGraphNodes().map((current) => ({
    ...current,
    position: { x: current.position.x + 10, y: current.position.y },
  }));
  const nextEdges = [edge("e1")];
  const observations: Array<ReturnType<typeof store.getGraphSnapshot>> = [];
  store.subscribe(() => observations.push(store.getGraphSnapshot()));

  store.setGraphState({ nodes: nextNodes, edges: nextEdges });

  assert.equal(observations.length, 1);
  assert.strictEqual(observations[0].nodes, nextNodes);
  assert.strictEqual(observations[0].edges, nextEdges);
  assert.deepEqual(
    [observations[0].graphRevision, observations[0].structureRevision],
    [1, 1],
  );
});

test("listeners are notified from a stable copy", () => {
  const store = freshStore();
  const calls: string[] = [];
  let unsubscribeSecond = () => {};
  store.subscribe(() => {
    calls.push("first");
    unsubscribeSecond();
    store.subscribe(() => { calls.push("added-during-notify"); });
  });
  unsubscribeSecond = store.subscribe(() => { calls.push("second"); });

  store.setGraphNodes([{ ...store.getGraphNodes()[0], position: { x: 1, y: 1 } }]);
  assert.deepEqual(calls, ["first", "second"]);

  store.setGraphNodes([{ ...store.getGraphNodes()[0], position: { x: 2, y: 2 } }]);
  assert.deepEqual(calls, ["first", "second", "first", "added-during-notify"]);
});

test("narrow subscriptions notify only changed collections and revisions", () => {
  const store = createGraphStore({ nodes: [node("a"), node("b")], edges: [] });
  const notifications = { all: 0, nodes: 0, edges: 0, graph: 0, structure: 0 };
  store.subscribe(() => { notifications.all += 1; });
  store.subscribeNodes(() => { notifications.nodes += 1; });
  store.subscribeEdges(() => { notifications.edges += 1; });
  store.subscribeGraphRevision(() => { notifications.graph += 1; });
  store.subscribeStructureRevision(() => { notifications.structure += 1; });

  store.setGraphNodes(store.getGraphNodes().map((current) => ({
    ...current,
    position: { x: current.position.x + 1, y: current.position.y },
  })));
  assert.deepEqual(notifications, { all: 1, nodes: 1, edges: 0, graph: 1, structure: 0 });

  store.setGraphEdges([edge("e1")]);
  assert.deepEqual(notifications, { all: 2, nodes: 1, edges: 1, graph: 2, structure: 1 });

  store.setGraphNodes(store.getGraphNodes().map((current, index) =>
    index === 0 ? { ...current, selected: true } : current,
  ));
  assert.deepEqual(notifications, { all: 3, nodes: 2, edges: 1, graph: 3, structure: 2 });
});

test("separate factory instances do not share state", () => {
  const left = freshStore();
  const right = freshStore();
  left.setGraphNodes([{ ...left.getGraphNodes()[0], position: { x: 9, y: 9 } }]);

  assert.equal(left.getGraphSnapshot().graphRevision, 1);
  assert.equal(right.getGraphSnapshot().graphRevision, 0);
  assert.notStrictEqual(left.getGraphSnapshot(), right.getGraphSnapshot());
});

test("revision counters refuse to exceed Number.MAX_SAFE_INTEGER", () => {
  const graphAtLimit = createGraphStore(
    { nodes: [node("a")], edges: [] },
    { graphRevision: Number.MAX_SAFE_INTEGER },
  );
  const graphBefore = graphAtLimit.getGraphSnapshot();
  let graphNotifications = 0;
  graphAtLimit.subscribe(() => { graphNotifications += 1; });
  assert.throws(
    () => graphAtLimit.setGraphNodes([{ ...graphAtLimit.getGraphNodes()[0], position: { x: 1, y: 1 } }]),
    /graphRevision.*Number\.MAX_SAFE_INTEGER/,
  );
  assert.strictEqual(graphAtLimit.getGraphSnapshot(), graphBefore);
  assert.equal(graphNotifications, 0);

  const structureAtLimit = createGraphStore(
    { nodes: [node("a")], edges: [] },
    { structureRevision: Number.MAX_SAFE_INTEGER },
  );
  // A position-only update still has room in graphRevision and does not touch
  // the structural counter.
  structureAtLimit.setGraphNodes([{ ...structureAtLimit.getGraphNodes()[0], position: { x: 1, y: 1 } }]);
  assert.equal(structureAtLimit.getGraphSnapshot().graphRevision, 1);
  assert.equal(structureAtLimit.getGraphSnapshot().structureRevision, Number.MAX_SAFE_INTEGER);
  const structureBefore = structureAtLimit.getGraphSnapshot();
  let structureNotifications = 0;
  structureAtLimit.subscribe(() => { structureNotifications += 1; });
  assert.throws(
    () => structureAtLimit.setGraphEdges([edge("e1")]),
    /structureRevision.*Number\.MAX_SAFE_INTEGER/,
  );
  assert.strictEqual(structureAtLimit.getGraphSnapshot(), structureBefore);
  assert.equal(structureNotifications, 0);
});

test("revision seeds must be non-negative safe integers", () => {
  assert.throws(
    () => createGraphStore({ nodes: [], edges: [] }, { graphRevision: -1 }),
    /graphRevision must be a non-negative safe integer/,
  );
  assert.throws(
    () => createGraphStore({ nodes: [], edges: [] }, { structureRevision: 1.5 }),
    /structureRevision must be a non-negative safe integer/,
  );
});

test("module-level setter functions use the production singleton API", () => {
  // Do not mutate the singleton in this test: this verifies that the exported
  // convenience functions are wired while keeping later unit tests isolated.
  assert.strictEqual(getGraphSnapshot(), graphStore.getGraphSnapshot());
  assert.strictEqual(getGraphNodes(), graphStore.getGraphNodes());
  assert.strictEqual(getGraphEdges(), graphStore.getGraphEdges());
  assert.equal(typeof setGraphState, "function");
  assert.equal(typeof setGraphNodes, "function");
  assert.equal(typeof setGraphEdges, "function");
});
