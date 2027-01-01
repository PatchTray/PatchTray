import { strict as assert } from "node:assert";
import { afterEach, mock, test } from "node:test";

import type { ParamDescriptor } from "../types";

mock.module("react", {
  namedExports: {
    useCallback: (fn: unknown) => fn,
    useSyncExternalStore: () => undefined,
  },
});

const catalogs = await import("./pluginParamCatalogStore.ts");
const { parameterStore } = await import("./parameterStore.ts");

const IDENTITY = { pluginGeneration: "100", catalogRevision: 1 } as const;

function descriptor(id: number, value = 0.5): ParamDescriptor {
  return {
    id,
    title: `Param ${id}`,
    shortTitle: `P${id}`,
    units: "",
    defaultValueNormalized: 0,
    currentValueNormalized: value,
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
    isHydrated: false,
  };
}

afterEach(() => catalogs.resetPluginParamCatalog());

test("snapshot installs one ordered catalog and seeds only absent live values", () => {
  parameterStore.update("node:1", 0.8, "user");
  catalogs.setPluginParamCatalogPending("node", IDENTITY);
  assert.equal(catalogs.installPluginParamCatalog(
    "node",
    IDENTITY,
    [descriptor(1, 0.2), descriptor(2, 0.3)],
  ), true);

  const state = catalogs.getPluginParamCatalogState("node");
  assert.equal(state.status, "ready");
  assert.deepEqual(state.orderedIds, [1, 2]);
  assert.equal(parameterStore.getSnapshot("node:1"), 0.8);
  assert.equal(parameterStore.getPlainSnapshot("node:1"), "user");
  assert.equal(parameterStore.getSnapshot("node:2"), 0.3);
});

test("metadata clones only targeted descriptors and cannot revert a user move", () => {
  catalogs.setPluginParamCatalogPending("node", IDENTITY);
  catalogs.installPluginParamCatalog("node", IDENTITY, [descriptor(1), descriptor(2)]);
  const before = catalogs.getPluginParamCatalogState("node");
  const untouched = before.byId.get(2);
  parameterStore.update("node:1", 0.9);

  const result = catalogs.applyPluginParamMetadata("node", IDENTITY, [{
    id: 1,
    widgetType: "Dropdown",
    discreteOptions: ["off", "on"],
    plainMinimum: "0",
    plainMaximum: "500",
    isHydrated: true,
    valueSeed: { normalized: 0.5, plain: "on" },
  }]);

  assert.deepEqual(result, { accepted: true, knownIds: [1] });
  const after = catalogs.getPluginParamCatalogState("node");
  assert.notEqual(after.byId.get(1), before.byId.get(1));
  assert.equal(after.byId.get(1)?.plainMinimum, "0");
  assert.equal(after.byId.get(1)?.plainMaximum, "500");
  assert.equal(after.byId.get(2), untouched);
  assert.equal(parameterStore.getSnapshot("node:1"), 0.9);
  assert.equal(parameterStore.getPlainSnapshot("node:1"), "");
});

test("matching value seeds may fill missing plain text", () => {
  catalogs.setPluginParamCatalogPending("node", IDENTITY);
  catalogs.installPluginParamCatalog("node", IDENTITY, [descriptor(1)]);
  catalogs.applyPluginParamMetadata("node", IDENTITY, [{
    id: 1,
    isHydrated: true,
    valueSeed: { normalized: 0.5, plain: "-3.0 dB" },
  }]);
  assert.equal(parameterStore.getSnapshot("node:1"), 0.5);
  assert.equal(parameterStore.getPlainSnapshot("node:1"), "-3.0 dB");
});

test("old snapshots, deltas, and invalidations are rejected by the full identity", () => {
  const newer = { pluginGeneration: "101", catalogRevision: 2 };
  const staleRevision = { pluginGeneration: "101", catalogRevision: 1 };
  catalogs.setPluginParamCatalogPending("node", newer);
  catalogs.installPluginParamCatalog("node", newer, [descriptor(1)]);

  assert.equal(catalogs.installPluginParamCatalog("node", IDENTITY, [descriptor(2)]), false);
  assert.equal(catalogs.applyPluginParamMetadata("node", IDENTITY, [{
    id: 1,
    isHydrated: true,
  }]).accepted, false);
  assert.equal(catalogs.applyPluginParamMetadata("node", staleRevision, [{
    id: 1,
    isHydrated: true,
  }]).accepted, false);
  assert.equal(catalogs.invalidatePluginParamCatalog("node", IDENTITY), false);
  assert.equal(catalogs.getPluginParamCatalogState("node").identity?.pluginGeneration, "101");

  assert.equal(catalogs.invalidatePluginParamCatalog("node", newer), true);
  assert.equal(catalogs.getPluginParamCatalogState("node").status, "absent");
  // The old snapshot was already queued before invalidation, but this node ID
  // has since been reset/reused. Only a new matching discovering handshake can
  // authorize a catalog.
  assert.equal(catalogs.installPluginParamCatalog("node", newer, [descriptor(2)]), false);
  const replacement = { pluginGeneration: "102", catalogRevision: 1 };
  catalogs.setPluginParamCatalogPending("node", replacement);
  assert.equal(catalogs.installPluginParamCatalog("node", replacement, [descriptor(2)]), true);
});
