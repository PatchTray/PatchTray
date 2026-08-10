import { strict as assert } from "node:assert";
import { test } from "node:test";
import type { PatchNodeData } from "../types.ts";
import {
  accessibleNodeLabel,
  describeNodeStatus,
  GRAPH_ZOOM_TRANSITION_OPTIONS,
  resolveAcceleratedGraphZoomStep,
  resolveGraphZoomStep,
  resolveGraphZoomTier,
} from "./GraphZoomContext.tsx";

test("semantic overview starts strictly below 50 percent zoom", () => {
  assert.equal(resolveGraphZoomTier(0.500001), "edit");
  assert.equal(resolveGraphZoomTier(0.5), "edit");
  assert.equal(resolveGraphZoomTier(0.499999), "overview");
});

test("toolbar zoom uses fixed three-percentage-point steps within graph limits", () => {
  assert.equal(resolveGraphZoomStep(0.72, "in"), 0.75);
  assert.equal(resolveGraphZoomStep(0.72, "out"), 0.69);
  assert.equal(resolveGraphZoomStep(2, "in"), 2);
  assert.equal(resolveGraphZoomStep(0.25, "out"), 0.25);
  assert.equal(GRAPH_ZOOM_TRANSITION_OPTIONS.interpolate, "linear");
  assert.equal(GRAPH_ZOOM_TRANSITION_OPTIONS.ease(0.42), 0.42);
});

test("sustained wheel zoom accelerates from three to nine percentage points", () => {
  assert.equal(resolveAcceleratedGraphZoomStep(0.72, "in", 0), 0.75);
  assert.equal(resolveAcceleratedGraphZoomStep(0.72, "in", 1), 0.77);
  assert.equal(resolveAcceleratedGraphZoomStep(0.72, "in", 2), 0.79);
  assert.equal(resolveAcceleratedGraphZoomStep(0.72, "in", 3), 0.81);
  assert.equal(resolveAcceleratedGraphZoomStep(0.72, "in", 30), 0.81);
  assert.equal(resolveAcceleratedGraphZoomStep(0.72, "out", 2), 0.65);
});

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
