import { strict as assert } from "node:assert";
import { afterEach, mock, test } from "node:test";

import type { ParamDescriptor } from "../types";

const invokeMock = mock.fn(async () => {});

mock.module("@tauri-apps/api/core", { namedExports: { invoke: invokeMock } });
mock.module("react", {
  namedExports: {
    useCallback: (fn: unknown) => fn,
    useSyncExternalStore: () => undefined,
  },
});

const requests = await import("./pluginParamRequests.ts");
const catalogs = await import("../stores/pluginParamCatalogStore.ts");
const discovery = await import("../stores/pluginParamDiscoveryStore.ts");

const IDENTITY = { pluginGeneration: "42", catalogRevision: 1 } as const;

function descriptor(id: number, isHydrated = false): ParamDescriptor {
  return {
    id,
    title: `Param ${id}`,
    shortTitle: `P${id}`,
    units: "",
    defaultValueNormalized: 0.5,
    currentValueNormalized: 0.5,
    currentValuePlain: "",
    stepCount: 0,
    unitId: 0,
    unitName: "",
    flags: 0,
    widgetType: "Knob",
    taper: "Linear",
    discreteOptions: [],
    isModulated: false,
    modDepth: 0,
    isCurated: true,
    isHydrated,
  };
}

function acceptSnapshot(nodeId: string, params: ParamDescriptor[], identity = IDENTITY): void {
  catalogs.setPluginParamCatalogPending(nodeId, identity);
  assert.equal(catalogs.installPluginParamCatalog(nodeId, identity, params), true);
  requests.markPluginParamSnapshotReceived(nodeId, identity, params);
}

function requestTokenAt(callIndex: number): string {
  const call = invokeMock.mock.calls[callIndex].arguments as unknown as [
    string,
    { requestToken?: unknown },
  ];
  const args = call[1];
  assert.equal(typeof args.requestToken, "string");
  assert.match(args.requestToken as string, /^[1-9]\d*$/);
  return args.requestToken as string;
}

afterEach(() => {
  requests.resetPluginParamRequestState();
  invokeMock.mock.resetCalls();
});

test("base requests dedupe until a generation-scoped snapshot settles them", async () => {
  await requests.requestPluginParams("base");
  await requests.requestPluginParams("base");
  assert.equal(invokeMock.mock.callCount(), 1);
  const requestToken = requestTokenAt(0);
  assert.deepEqual(invokeMock.mock.calls[0].arguments, [
    "get_plugin_params",
    { nodeId: "base", requestToken },
  ]);
  assert.equal(requests.pluginParamRequestTokenMatches("base", requestToken), true);
  assert.equal(catalogs.getPluginParamCatalogState("base").status, "pending");

  acceptSnapshot("base", []);
  await requests.requestPluginParams("base");
  assert.equal(invokeMock.mock.callCount(), 1, "a matching ready catalog needs no replay");
});

test("IDs requested before the snapshot wait for its exact identity", async () => {
  await requests.requestPluginParams("deferred", [9, 7, 9]);
  const requestToken = requestTokenAt(0);
  assert.deepEqual(invokeMock.mock.calls[0].arguments, [
    "get_plugin_params",
    { nodeId: "deferred", requestToken },
  ]);

  acceptSnapshot("deferred", [descriptor(7), descriptor(9)]);
  assert.deepEqual(invokeMock.mock.calls[1].arguments, [
    "get_plugin_params",
    {
      nodeId: "deferred",
      hydrateParamIds: [7, 9],
      pluginGeneration: "42",
      catalogRevision: 1,
      requestToken,
    },
  ]);
});

test("metadata resolves only targeted IDs and prevents duplicate hydration", async () => {
  await requests.requestPluginParams("delta");
  acceptSnapshot("delta", [descriptor(1), descriptor(2)]);
  invokeMock.mock.resetCalls();
  await requests.requestPluginParams("delta", [1, 2]);
  await requests.requestPluginParams("delta", [2]);
  assert.equal(invokeMock.mock.callCount(), 1);

  assert.equal(requests.markPluginParamMetadataReceived("delta", IDENTITY, [1]), true);
  await requests.requestPluginParams("delta", [1, 2]);
  assert.equal(invokeMock.mock.callCount(), 1, "1 is hydrated and 2 remains pending");
});

test("failed settlement releases only failed IDs for retry", async () => {
  await requests.requestPluginParams("failed");
  const requestToken = requestTokenAt(0);
  acceptSnapshot("failed", [descriptor(3), descriptor(4)]);
  invokeMock.mock.resetCalls();
  await requests.requestPluginParams("failed", [3, 4]);
  requests.markPluginParamHydrationSettled(
    "failed", IDENTITY, [3], [], [4], "no text", requestToken,
  );
  assert.equal(discovery.getPluginParamDiscoveryState("failed").failedParamIds.has(4), true);

  await requests.requestPluginParams("failed", [3, 4]);
  assert.deepEqual(invokeMock.mock.calls[1].arguments, [
    "get_plugin_params",
    {
      nodeId: "failed",
      hydrateParamIds: [4],
      pluginGeneration: "42",
      catalogRevision: 1,
      requestToken,
    },
  ]);
});

test("pressure fallback enrichment error releases all coalesced pending IDs", async () => {
  await requests.requestPluginParams("failed-fallback");
  const requestToken = requestTokenAt(0);
  acceptSnapshot("failed-fallback", [descriptor(7), descriptor(8)]);
  invokeMock.mock.resetCalls();
  await requests.requestPluginParams("failed-fallback", [7, 8]);

  requests.markPluginParamsNativeFailed(
    "failed-fallback", "deferred enrichment failed", IDENTITY, "enrichment", [],
  );
  assert.deepEqual(
    [...discovery.getPluginParamDiscoveryState("failed-fallback").failedParamIds],
    [7, 8],
  );
  await requests.requestPluginParams("failed-fallback", [7, 8]);
  assert.deepEqual(invokeMock.mock.calls[1].arguments, [
    "get_plugin_params",
    {
      nodeId: "failed-fallback",
      hydrateParamIds: [7, 8],
      pluginGeneration: "42",
      catalogRevision: 1,
      requestToken,
    },
  ]);
});

test("only stale-request settlements are token-scoped", async () => {
  await requests.requestPluginParams("settlement-token");
  const requestToken = requestTokenAt(0);
  acceptSnapshot("settlement-token", [descriptor(6)]);
  invokeMock.mock.resetCalls();

  await requests.requestPluginParams("settlement-token", [6]);
  assert.equal(invokeMock.mock.callCount(), 1);
  assert.equal(
    requests.markPluginParamHydrationSettled(
      "settlement-token", IDENTITY, [], [6], [], "normal", "18446744073709551615",
    ),
    true,
  );
  await requests.requestPluginParams("settlement-token", [6]);
  assert.equal(invokeMock.mock.callCount(), 2,
    "exact-identity normal settlement survives frontend token rotation");

  assert.equal(
    requests.markPluginParamHydrationSettled(
      "settlement-token", IDENTITY, [], [6], [], "stale",
      "18446744073709551615", true,
    ),
    false,
  );
  await requests.requestPluginParams("settlement-token", [6]);
  assert.equal(invokeMock.mock.callCount(), 2,
    "a stale-request token cannot release current pending IDs");

  assert.equal(
    requests.markPluginParamHydrationSettled(
      "settlement-token", IDENTITY, [], [6], [], "unavailable", requestToken, true,
    ),
    true,
  );
  await requests.requestPluginParams("settlement-token", [6]);
  assert.equal(invokeMock.mock.callCount(), 3,
    "the originating stale settlement releases the token's IDs for retry");
});

test("stale generation settlement and invalidation cannot touch the installed catalog", () => {
  acceptSnapshot("stale", [descriptor(5)]);
  const stale = { pluginGeneration: "41", catalogRevision: 9 };
  assert.equal(
    requests.markPluginParamHydrationSettled("stale", stale, [5], [], [], undefined),
    false,
  );
  assert.deepEqual(requests.markPluginParamsInvalidated("stale", stale), {
    invalidated: false,
    replacementRequestIsStaged: false,
  });
  assert.equal(catalogs.getPluginParamCatalogState("stale").status, "ready");
});

test("preset requests remain staged until apply, then defer IDs until the snapshot", async () => {
  requests.stagePresetParamRequests([{ nodeId: "preset", hydrateParamIds: [8] }]);
  assert.equal(invokeMock.mock.callCount(), 0);
  assert.equal(catalogs.getPluginParamCatalogState("preset").status, "pending");

  await requests.flushStagedPresetParamRequests();
  const requestToken = requestTokenAt(0);
  assert.deepEqual(invokeMock.mock.calls[0].arguments, [
    "get_plugin_params",
    { nodeId: "preset", requestToken },
  ]);
  acceptSnapshot("preset", [descriptor(8)]);
  assert.equal(invokeMock.mock.callCount(), 2);
});

test("reset rotates the catalog token and stale lifecycle tokens no longer match", async () => {
  await requests.requestPluginParams("reused");
  const staleToken = requestTokenAt(0);
  assert.equal(requests.pluginParamRequestTokenMatches("reused", staleToken), true);
  assert.equal(requests.pluginParamRequestTokenMatches("reused", `0${staleToken}`), false);

  requests.resetPluginParamRequestState(["reused"]);
  assert.equal(requests.pluginParamRequestTokenMatches("reused", staleToken), false);
  await requests.requestPluginParams("reused");
  const replacementToken = requestTokenAt(1);
  assert.notEqual(replacementToken, staleToken);
  assert.equal(requests.pluginParamRequestTokenMatches("reused", replacementToken), true);
});

test("exact invalidation clears catalog, coordinator state, and request token", async () => {
  await requests.requestPluginParams("replace");
  const requestToken = requestTokenAt(0);
  acceptSnapshot("replace", [descriptor(6, true)]);
  assert.deepEqual(requests.markPluginParamsInvalidated("replace", IDENTITY), {
    invalidated: true,
    replacementRequestIsStaged: false,
  });
  assert.equal(catalogs.getPluginParamCatalogState("replace").status, "absent");
  assert.equal(discovery.getPluginParamDiscoveryState("replace").status, "idle");
  assert.equal(requests.pluginParamRequestTokenMatches("replace", requestToken), false);
});

test("matching token terminates reload invalidation before catalog identity arrives", async () => {
  await requests.requestPluginParams("reload-pending");
  const oldToken = requestTokenAt(0);

  assert.deepEqual(
    requests.markPluginParamsInvalidated("reload-pending", IDENTITY, oldToken),
    { invalidated: true, replacementRequestIsStaged: false },
  );
  assert.equal(catalogs.getPluginParamCatalogState("reload-pending").status, "absent");
  assert.equal(requests.pluginParamRequestTokenMatches("reload-pending", oldToken), false);

  await requests.requestPluginParams("reload-pending");
  const replacementToken = requestTokenAt(1);
  assert.notEqual(replacementToken, oldToken);
});

test("wrong token cannot terminate a pre-identity catalog request", async () => {
  await requests.requestPluginParams("reload-stale");
  const currentToken = requestTokenAt(0);

  assert.deepEqual(
    requests.markPluginParamsInvalidated("reload-stale", IDENTITY, "18446744073709551615"),
    { invalidated: false, replacementRequestIsStaged: false },
  );
  assert.equal(catalogs.getPluginParamCatalogState("reload-stale").status, "pending");
  assert.equal(requests.pluginParamRequestTokenMatches("reload-stale", currentToken), true);
  await requests.requestPluginParams("reload-stale");
  assert.equal(invokeMock.mock.callCount(), 1, "the live request remains deduplicated");
});
