/**
 * Focused unit tests for the plugin parameter request coordinator.
 *
 * Run with (module mocking is still behind a flag on Node 26):
 *   node --experimental-test-module-mocks --test src/app/pluginParamRequests.test.ts
 */
import { strict as assert } from "node:assert";
import { afterEach, mock, test } from "node:test";

import type { ParamDescriptor } from "../types";

const invokeMock = mock.fn(async () => {});

mock.module("@tauri-apps/api/core", {
  exports: { invoke: invokeMock },
});

// The discovery store imports React for its useSyncExternalStore binding.
// React ships CJS without statically detectable named exports, so provide the
// minimal mocked surface the store needs at import time (the hook itself is
// never invoked from this suite — lifecycle is driven through the exported
// store functions).
mock.module("react", {
  exports: {
    useCallback: (fn: unknown) => fn,
    useSyncExternalStore: () => undefined,
  },
});

const {
  flushStagedPresetParamRequests,
  getPluginParamApplyEpoch,
  markPluginParamApplyComplete,
  markPluginParamsInvalidated,
  markPluginParamsNativeFailed,
  markPluginParamsReceived,
  requestPluginParams,
  resetPluginParamRequestState,
  stagePresetParamRequests,
} = await import("./pluginParamRequests.ts");

const { getPluginParamDiscoveryState } = await import(
  "../stores/pluginParamDiscoveryStore.ts"
);

function descriptor(id: number, isHydrated = false, isCurated = false): ParamDescriptor {
  return {
    id,
    title: "Gain",
    shortTitle: "G",
    units: "dB",
    defaultValueNormalized: 0.5,
    currentValueNormalized: 0.5,
    stepCount: 0,
    unitId: 0,
    unitName: "dB",
    flags: 0,
    widgetType: "Knob",
    taper: "Linear",
    discreteOptions: [],
    currentValuePlain: "0.0",
    isModulated: false,
    modDepth: 0,
    isCurated,
    isHydrated,
  };
}

function lastInvokeArgs(): unknown[] {
  return invokeMock.mock.calls[invokeMock.mock.callCount() - 1].arguments;
}

afterEach(() => {
  resetPluginParamRequestState();
  invokeMock.mock.resetCalls();
});

test("base catalog requests dedupe while pending and retry after receive", async () => {
  await requestPluginParams("n1");
  await requestPluginParams("n1"); // still pending → dropped without a second invoke
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "n1" }]);

  markPluginParamsReceived("n1", []); // clears base pending
  await requestPluginParams("n1");
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "n1" }]);
});

test("hydration requests union pending IDs across concurrent callers", async () => {
  const first = requestPluginParams("n2", [1, 2, 3]);
  const second = requestPluginParams("n2", [3, 4]); // 3 already pending → only 4 sent
  await Promise.all([first, second]);
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "n2", hydrateParamIds: [4] }]);
  assert.deepEqual(invokeMock.mock.calls[0].arguments, [
    "get_plugin_params",
    { nodeId: "n2", hydrateParamIds: [1, 2, 3] },
  ]);
});

test("receive clears pending IDs and records only isHydrated=true as hydrated", async () => {
  await requestPluginParams("n3", [7, 8]);
  markPluginParamsReceived("n3", [descriptor(7, false), descriptor(8, true)]);

  await requestPluginParams("n3", [7, 8]);
  assert.equal(invokeMock.mock.callCount(), 2);
  // 8 is known hydrated → skipped; 7 was served without hydration → re-requested
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "n3", hydrateParamIds: [7] }]);
});

test("a fully deduped hydration request performs no invoke and sets no base pending", async () => {
  await requestPluginParams("n4", [1]);
  markPluginParamsReceived("n4", [descriptor(1, true)]);
  await requestPluginParams("n4", [1]); // hydrated → nothing to send
  assert.equal(invokeMock.mock.callCount(), 1);

  await requestPluginParams("n4"); // base request still fresh → invokes
  assert.equal(invokeMock.mock.callCount(), 2);
});

test("hydration ids are normalized, deduped, sorted, and filtered to uint32", async () => {
  await requestPluginParams("n5", [5, 1, 5, -2, 2.5, 0, 4294967295, 4294967296]);
  assert.deepEqual(lastInvokeArgs(), [
    "get_plugin_params",
    { nodeId: "n5", hydrateParamIds: [0, 1, 5, 4294967295] },
  ]);
});

test("rejected hydration clears pending so a retry re-invokes", async () => {
  invokeMock.mock.mockImplementationOnce(async () => {
    throw new Error("boom");
  });
  await assert.rejects(() => requestPluginParams("n6", [10]));
  assert.equal(invokeMock.mock.callCount(), 1);

  await requestPluginParams("n6", [10]); // no longer pending → retried
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "n6", hydrateParamIds: [10] }]);
});

test("a late rejection from an invalidated identity cannot poison its replacement", async () => {
  let rejectOldRequest: ((reason: Error) => void) | undefined;
  invokeMock.mock.mockImplementationOnce(() => new Promise<void>((_resolve, reject) => {
    rejectOldRequest = reject;
  }));

  const oldRequest = requestPluginParams("reused-node", [41]);
  markPluginParamsInvalidated("reused-node");
  await requestPluginParams("reused-node", [41]);
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.equal(getPluginParamDiscoveryState("reused-node").status, "pending");

  rejectOldRequest?.(new Error("outgoing transport failed"));
  await assert.rejects(oldRequest, /outgoing transport failed/);

  // The outgoing promise must not clear the replacement's pending ID or turn
  // its discovery state into an error. A duplicate request stays deduped.
  assert.equal(getPluginParamDiscoveryState("reused-node").status, "pending");
  await requestPluginParams("reused-node", [41]);
  assert.equal(invokeMock.mock.callCount(), 2);
});

test("rejected base request clears pending so a retry re-invokes", async () => {
  invokeMock.mock.mockImplementationOnce(async () => {
    throw new Error("boom");
  });
  await assert.rejects(() => requestPluginParams("n7"));
  assert.equal(invokeMock.mock.callCount(), 1);

  await requestPluginParams("n7");
  assert.equal(invokeMock.mock.callCount(), 2);
});

test("a first hydration request satisfies a following base request (single invoke)", async () => {
  await requestPluginParams("nA", [1]);
  await requestPluginParams("nA"); // catalog already in flight via hydration
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "nA", hydrateParamIds: [1] }]);
});

test("base request followed by hydration sends both; second carries missing IDs", async () => {
  await requestPluginParams("nB");
  await requestPluginParams("nB", [5]); // base pending does not suppress hydration
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(invokeMock.mock.calls[0].arguments, ["get_plugin_params", { nodeId: "nB" }]);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "nB", hydrateParamIds: [5] }]);
});

test("rejected first hydration permits a later base request", async () => {
  invokeMock.mock.mockImplementationOnce(async () => {
    throw new Error("boom");
  });
  await assert.rejects(() => requestPluginParams("nC", [3]));
  assert.equal(invokeMock.mock.callCount(), 1);

  await requestPluginParams("nC"); // no catalog-bearing request left → fresh base invoke
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "nC" }]);
});

test("rejected hydration never suppresses a legitimate in-flight base request", async () => {
  await requestPluginParams("nD"); // base catalog in flight
  invokeMock.mock.mockImplementationOnce(async () => {
    throw new Error("boom");
  });
  await assert.rejects(() => requestPluginParams("nD", [9]));
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.equal(getPluginParamDiscoveryState("nD").status, "pending");

  await requestPluginParams("nD"); // base still pending → deduped
  assert.equal(invokeMock.mock.callCount(), 2);

  markPluginParamsReceived("nD", [descriptor(9, false)]);
  await requestPluginParams("nD"); // pending released → fresh base invoke
  assert.equal(invokeMock.mock.callCount(), 3);
});

test("reset with node IDs clears only those nodes", async () => {
  await requestPluginParams("n8", [1]);
  await requestPluginParams("n9", [2]);

  resetPluginParamRequestState(["n8"]);
  await requestPluginParams("n8", [1]); // re-invokes
  await requestPluginParams("n9", [2]); // still pending → dropped
  assert.equal(invokeMock.mock.callCount(), 3);
});

test("reset without IDs clears every node", async () => {
  await requestPluginParams("n10", [1]);
  await requestPluginParams("n11");
  resetPluginParamRequestState();

  await requestPluginParams("n10", [1]);
  await requestPluginParams("n11");
  assert.equal(invokeMock.mock.callCount(), 4);
});

test("staged preset requests produce no invokes until flushed", async () => {
  stagePresetParamRequests([{ nodeId: "s1", hydrateParamIds: [4, 2] }]);
  assert.equal(invokeMock.mock.callCount(), 0);
});

test("flush issues one invoke per staged node with normalized distinct hydrate IDs", async () => {
  stagePresetParamRequests([{ nodeId: "s1", hydrateParamIds: [4, 2, 4, -1, 2.5] }]);
  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "s1", hydrateParamIds: [2, 4] }]);
});

test("staged entries with no usable IDs still issue a base request on flush", async () => {
  stagePresetParamRequests([
    { nodeId: "s2" },
    { nodeId: "s3", hydrateParamIds: [] },
    { nodeId: "s4", hydrateParamIds: [-3, 2.5] },
  ]);
  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 3);
  assert.deepEqual(invokeMock.mock.calls[0].arguments, ["get_plugin_params", { nodeId: "s2" }]);
  assert.deepEqual(invokeMock.mock.calls[1].arguments, ["get_plugin_params", { nodeId: "s3" }]);
  assert.deepEqual(invokeMock.mock.calls[2].arguments, ["get_plugin_params", { nodeId: "s4" }]);
});

test("flush is idempotent: a second flush has nothing staged", async () => {
  stagePresetParamRequests([{ nodeId: "s5", hydrateParamIds: [1] }]);
  await flushStagedPresetParamRequests();
  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 1);
});

test("staging replaces the previous staged set wholesale", async () => {
  stagePresetParamRequests([{ nodeId: "s6", hydrateParamIds: [1] }]);
  stagePresetParamRequests([{ nodeId: "s7", hydrateParamIds: [2] }]);
  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "s7", hydrateParamIds: [2] }]);
});

test("a rejected staged flush throws a useful error and does not reinsert entries", async () => {
  invokeMock.mock.mockImplementationOnce(async () => {
    throw new Error("boom");
  });
  stagePresetParamRequests([{ nodeId: "s8", hydrateParamIds: [1] }]);
  await assert.rejects(() => flushStagedPresetParamRequests(), /staged preset parameter request/);

  // Nothing was reinserted: a retry of the flush has nothing staged.
  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 1);
});

test("apply epoch reads and increments monotonically; reset never increments it", async () => {
  const before = getPluginParamApplyEpoch();
  assert.equal(markPluginParamApplyComplete(), before + 1);
  assert.equal(getPluginParamApplyEpoch(), before + 1);
  resetPluginParamRequestState();
  assert.equal(getPluginParamApplyEpoch(), before + 1);
  assert.equal(markPluginParamApplyComplete(), before + 2);
});

test("reset without IDs clears staged entries; reset with IDs clears only those nodes", async () => {
  stagePresetParamRequests([
    { nodeId: "s9", hydrateParamIds: [1] },
    { nodeId: "s10", hydrateParamIds: [2] },
  ]);
  resetPluginParamRequestState(["s9"]);
  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "s10", hydrateParamIds: [2] }]);

  stagePresetParamRequests([{ nodeId: "s9", hydrateParamIds: [1] }]);
  resetPluginParamRequestState();
  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 1); // nothing staged → no new invokes
});

test("staged hydration flush followed by a generic base request emits once", async () => {
  stagePresetParamRequests([{ nodeId: "s11", hydrateParamIds: [3] }]);
  await flushStagedPresetParamRequests();
  await requestPluginParams("s11"); // base dedupes against the hydration invoke
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "s11", hydrateParamIds: [3] }]);
});

test("pending discovery state is set synchronously when a base invoke begins", async () => {
  assert.equal(getPluginParamDiscoveryState("d1").status, "idle");
  await requestPluginParams("d1");
  assert.equal(getPluginParamDiscoveryState("d1").status, "pending");
  markPluginParamsReceived("d1", []);
  assert.equal(getPluginParamDiscoveryState("d1").status, "ready");
});

test("hydration invokes set pending; deduped no-op calls do not transition", async () => {
  await requestPluginParams("d2", [1]);
  assert.equal(getPluginParamDiscoveryState("d2").status, "pending");
  await requestPluginParams("d2", [1]); // still pending → deduped, no transition
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.equal(getPluginParamDiscoveryState("d2").status, "pending");

  markPluginParamsReceived("d2", [descriptor(1, true)]);
  assert.equal(getPluginParamDiscoveryState("d2").status, "ready");
  await requestPluginParams("d2", [1]); // already hydrated → no-op, stays ready
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.equal(getPluginParamDiscoveryState("d2").status, "ready");
});

test("markPluginParamsReceived sets ready even when descriptors are unchanged", async () => {
  await requestPluginParams("d3");
  markPluginParamsReceived("d3", [descriptor(1, false)]);
  assert.equal(getPluginParamDiscoveryState("d3").status, "ready");
  markPluginParamsReceived("d3", [descriptor(1, false)]); // identical re-emit
  assert.equal(getPluginParamDiscoveryState("d3").status, "ready");
  assert.equal(getPluginParamDiscoveryState("d3").error, undefined);
});

test("invoke rejection sets discovery error and a retry re-invokes", async () => {
  invokeMock.mock.mockImplementationOnce(async () => {
    throw new Error("boom");
  });
  await assert.rejects(() => requestPluginParams("d4"));
  assert.equal(getPluginParamDiscoveryState("d4").status, "error");
  assert.equal(getPluginParamDiscoveryState("d4").error, "boom");

  await requestPluginParams("d4"); // pending markers cleared → retried
  assert.equal(getPluginParamDiscoveryState("d4").status, "pending");
  assert.equal(invokeMock.mock.callCount(), 2);
  markPluginParamsReceived("d4", []);
  assert.equal(getPluginParamDiscoveryState("d4").status, "ready");
});

test("hydration rejection sets discovery error and clears only that invocation", async () => {
  invokeMock.mock.mockImplementationOnce(async () => {
    throw new Error("boom");
  });
  await assert.rejects(() => requestPluginParams("d5", [7]));
  assert.equal(getPluginParamDiscoveryState("d5").status, "error");

  await requestPluginParams("d5", [7]); // no longer pending → re-invoked
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), ["get_plugin_params", { nodeId: "d5", hydrateParamIds: [7] }]);
});

test("native async failure clears markers, sets error, and allows retry", async () => {
  await requestPluginParams("d6", [1]); // hydration in flight
  await requestPluginParams("d6"); // base dedupes against the catalog-bearing invoke
  assert.equal(invokeMock.mock.callCount(), 1);

  markPluginParamsNativeFailed("d6", "native exploded");
  assert.equal(getPluginParamDiscoveryState("d6").status, "error");
  assert.equal(getPluginParamDiscoveryState("d6").error, "native exploded");

  await requestPluginParams("d6"); // catalog marker cleared → fresh base invoke
  assert.equal(invokeMock.mock.callCount(), 2);
  await requestPluginParams("d6", [1]); // hydration marker cleared → re-invoked
  assert.equal(invokeMock.mock.callCount(), 3);
  markPluginParamsReceived("d6", [descriptor(1, true)]);
  assert.equal(getPluginParamDiscoveryState("d6").status, "ready");
});

test("native failure never re-requests already-hydrated ids", async () => {
  await requestPluginParams("dA", [1]);
  markPluginParamsReceived("dA", [descriptor(1, true)]);
  markPluginParamsNativeFailed("dA", "native exploded");

  await requestPluginParams("dA", [1]); // 1 known hydrated → no invoke at all
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.equal(getPluginParamDiscoveryState("dA").status, "error");
});

test("a full catalog replaces hydrated knowledge and clears every targeted request", async () => {
  await requestPluginParams("dB", [1, 99]);
  markPluginParamsReceived("dB", [descriptor(1, true)]);

  // The next full catalog is authoritative for this handle: id 1 is partial
  // now, and missing id 99 cannot remain pending merely because it was absent.
  markPluginParamsReceived("dB", [descriptor(1, false)]);
  await requestPluginParams("dB", [1, 99]);
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), [
    "get_plugin_params",
    { nodeId: "dB", hydrateParamIds: [1, 99] },
  ]);
});

test("identity invalidation clears pending and hydrated knowledge for a reused node id", async () => {
  await requestPluginParams("dC", [7]);
  markPluginParamsReceived("dC", [descriptor(7, true)]);
  await requestPluginParams("dC", [7]); // old handle says hydrated: no-op
  assert.equal(invokeMock.mock.callCount(), 1);

  assert.equal(markPluginParamsInvalidated("dC"), false);
  assert.equal(getPluginParamDiscoveryState("dC").status, "idle");
  await requestPluginParams("dC", [7]);
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), [
    "get_plugin_params",
    { nodeId: "dC", hydrateParamIds: [7] },
  ]);
});

test("identity invalidation preserves the incoming preset's staged hydration ids", async () => {
  await requestPluginParams("dD", [7]);
  markPluginParamsReceived("dD", [descriptor(7, true)]);
  stagePresetParamRequests([{ nodeId: "dD", hydrateParamIds: [7, 9] }]);

  assert.equal(markPluginParamsInvalidated("dD"), true);
  assert.equal(getPluginParamDiscoveryState("dD").status, "idle");

  await flushStagedPresetParamRequests();
  assert.equal(invokeMock.mock.callCount(), 2);
  assert.deepEqual(lastInvokeArgs(), [
    "get_plugin_params",
    { nodeId: "dD", hydrateParamIds: [7, 9] },
  ]);
});

test("reset clears discovery lifecycle globally and per node", async () => {
  await requestPluginParams("d8", [1]);
  await requestPluginParams("d9");
  assert.equal(getPluginParamDiscoveryState("d8").status, "pending");
  assert.equal(getPluginParamDiscoveryState("d9").status, "pending");

  resetPluginParamRequestState(["d8"]);
  assert.equal(getPluginParamDiscoveryState("d8").status, "idle");
  assert.equal(getPluginParamDiscoveryState("d9").status, "pending");

  resetPluginParamRequestState();
  assert.equal(getPluginParamDiscoveryState("d9").status, "idle");
});
