import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { Node } from "@xyflow/react";
import type { PatchNodeData } from "../../types.ts";
import { createGraphSnapshot, GraphHistory } from "./history.ts";

function failedPluginNode(): Node<PatchNodeData> {
  return {
    id: "plugin-1",
    type: "patch",
    position: { x: 10, y: 20 },
    data: {
      label: "Unsafe",
      type: "plugin",
      path: "C:\\VST3\\Unsafe.vst3",
      channels: 2,
      pluginLoadFailure: {
        status: "error",
        code: "plugin_probe_crash",
        message: "probe crashed",
        retryable: true,
      },
    },
  };
}

test("graph snapshots never retain runtime plugin quarantine failures", () => {
  const node = failedPluginNode();
  const snapshot = createGraphSnapshot([node], []);
  assert.equal(node.data.pluginLoadFailure?.code, "plugin_probe_crash");
  assert.equal(snapshot.nodes[0]?.data.pluginLoadFailure, undefined);

  const history = new GraphHistory();
  history.push({ nodes: [node], edges: [] });
  assert.equal(history.peekUndo()?.nodes[0]?.data.pluginLoadFailure, undefined);
});
