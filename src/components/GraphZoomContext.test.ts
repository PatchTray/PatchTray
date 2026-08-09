import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { PatchNodeData } from "../types.ts";
import { accessibleNodeLabel, describeNodeStatus } from "./GraphZoomContext.tsx";

test("overview and accessibility expose plugin quarantine failures", () => {
  const data: PatchNodeData = {
    label: "Unsafe",
    type: "plugin",
    channels: 2,
    isRouted: true,
    pluginLoadFailure: {
      status: "quarantined",
      message: "disabled",
      retryable: true,
    },
  };
  assert.deepEqual(describeNodeStatus(data), { label: "quarantined", tone: "error" });
  assert.match(accessibleNodeLabel(data), /Unsafe, plugin, quarantined,/);

  data.pluginLoadFailure = { status: "error", message: "probe crashed" };
  assert.deepEqual(describeNodeStatus(data), { label: "load error", tone: "error" });
});
