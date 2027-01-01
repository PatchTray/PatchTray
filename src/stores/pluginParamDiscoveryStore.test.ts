/**
 * Focused unit tests for the plugin parameter discovery lifecycle store.
 *
 * The React binding is exercised through a minimal useSyncExternalStore
 * emulation (module-mocked), which records per-hook subscriptions and
 * notification counts — enough to assert the per-node re-render isolation,
 * stable snapshots, and equal-state guards that keep discovery status changes
 * from remapping the React Flow node array.
 *
 * Run with:
 *   node --experimental-test-module-mocks --test src/stores/pluginParamDiscoveryStore.test.ts
 */
import { strict as assert } from "node:assert";
import { afterEach, mock, test } from "node:test";

import type { PluginParamDiscoveryState } from "./pluginParamDiscoveryStore.ts";

type Registration = {
  listener: () => void;
  notified: number;
  getSnapshot: () => PluginParamDiscoveryState;
  unsubscribe: () => void;
};

const registrations: Registration[] = [];

mock.module("react", {
  namedExports: {
    useCallback: (fn: unknown) => fn,
    useSyncExternalStore: (
      subscribe: (listener: () => void) => () => void,
      getSnapshot: () => PluginParamDiscoveryState,
    ) => {
      const registration: Registration = {
        listener: () => {},
        notified: 0,
        getSnapshot,
        unsubscribe: () => {},
      };
      registration.listener = () => {
        registration.notified += 1;
      };
      registration.unsubscribe = subscribe(registration.listener);
      registrations.push(registration);
      return getSnapshot();
    },
  },
});

const {
  getPluginParamDiscoveryState,
  resetPluginParamDiscoveryState,
  setPluginParamDiscoveryError,
  setPluginParamDiscoveryPending,
  setPluginParamDiscoveryReady,
  usePluginParamDiscoveryState,
} = await import("./pluginParamDiscoveryStore.ts");

afterEach(() => {
  resetPluginParamDiscoveryState();
  for (const registration of registrations) registration.unsubscribe();
  registrations.length = 0;
});

test("unknown nodes report the shared stable idle snapshot", () => {
  const first = getPluginParamDiscoveryState("missing");
  const second = getPluginParamDiscoveryState("missing");
  assert.equal(first.status, "idle");
  assert.equal(first, second, "snapshot must be referentially stable while unchanged");
});

test("transitions notify only the affected node's subscriber", () => {
  usePluginParamDiscoveryState("a");
  usePluginParamDiscoveryState("b");
  assert.equal(registrations.length, 2);
  assert.equal(registrations[0].getSnapshot().status, "idle");

  setPluginParamDiscoveryPending("a");
  assert.equal(registrations[0].notified, 1);
  assert.equal(registrations[1].notified, 0, "node b must not re-render for node a");

  setPluginParamDiscoveryReady("b");
  assert.equal(registrations[1].notified, 1);
  assert.equal(registrations[0].notified, 1, "node a must not re-render for node b");
});

test("equal-state guards make duplicate transitions no-ops", () => {
  usePluginParamDiscoveryState("a");

  setPluginParamDiscoveryPending("a");
  setPluginParamDiscoveryPending("a"); // duplicate discovering event
  assert.equal(registrations[0].notified, 1);

  setPluginParamDiscoveryReady("a");
  setPluginParamDiscoveryReady("a"); // re-emitted catalog
  assert.equal(registrations[0].notified, 2);

  setPluginParamDiscoveryError("a", "same");
  setPluginParamDiscoveryError("a", "same"); // duplicate error event
  assert.equal(registrations[0].notified, 3);
  assert.equal(registrations[0].getSnapshot().error, "same");

  setPluginParamDiscoveryError("a", "different");
  assert.equal(registrations[0].notified, 4);
  assert.equal(registrations[0].getSnapshot().error, "different");
});

test("snapshots stay referentially stable across no-op writes", () => {
  usePluginParamDiscoveryState("a");
  setPluginParamDiscoveryPending("a"); // idle → pending: real transition
  const pendingSnapshot = registrations[0].getSnapshot();
  setPluginParamDiscoveryPending("a"); // duplicate discovering event
  assert.equal(
    registrations[0].getSnapshot(),
    pendingSnapshot,
    "duplicate transitions must not replace the snapshot object",
  );

  setPluginParamDiscoveryReady("a"); // pending → ready: real transition
  const readySnapshot = registrations[0].getSnapshot();
  assert.notEqual(readySnapshot, pendingSnapshot, "real transitions replace the snapshot");
  setPluginParamDiscoveryReady("a"); // re-emitted catalog
  assert.equal(
    registrations[0].getSnapshot(),
    readySnapshot,
    "duplicate transitions must not replace the snapshot object",
  );
});

test("unsubscribe stops notifications but keeps the snapshot", () => {
  usePluginParamDiscoveryState("a");
  setPluginParamDiscoveryPending("a");
  registrations[0].unsubscribe();

  setPluginParamDiscoveryReady("a");
  assert.equal(
    registrations[0].notified,
    1,
    "unsubscribed listener must not fire for post-unsubscribe transitions",
  );
  // The entry is NOT discarded on unsubscribe: the transitioned state is the
  // source of truth until an explicit reset.
  assert.equal(getPluginParamDiscoveryState("a").status, "ready");
});

test("pending survives unmount and a remount resubscribes to live state", () => {
  usePluginParamDiscoveryState("a");
  setPluginParamDiscoveryPending("a");
  registrations[0].unsubscribe(); // React Flow unmounts the node while in flight

  assert.equal(
    getPluginParamDiscoveryState("a").status,
    "pending",
    "in-flight state must not fall back to idle",
  );

  usePluginParamDiscoveryState("a"); // node remounts
  assert.equal(registrations[1].getSnapshot().status, "pending", "remount sees the in-flight state");
  assert.equal(registrations[1].notified, 0);

  setPluginParamDiscoveryReady("a"); // discovery completes after the remount
  assert.equal(registrations[1].notified, 1, "remounted subscriber observes the completion");
  assert.equal(
    registrations[0].notified,
    1,
    "unmounted subscriber saw only the original transition",
  );
});

test("error survives unmount and remount so a retry error is never lost", () => {
  usePluginParamDiscoveryState("a");
  setPluginParamDiscoveryError("a", "boom");
  registrations[0].unsubscribe(); // node unmounts while showing the error

  assert.equal(getPluginParamDiscoveryState("a").status, "error");
  assert.equal(getPluginParamDiscoveryState("a").error, "boom");

  usePluginParamDiscoveryState("a"); // remount
  assert.equal(registrations[1].getSnapshot().status, "error");
  assert.equal(registrations[1].getSnapshot().error, "boom");

  setPluginParamDiscoveryError("a", "boom again"); // retry failed differently
  assert.equal(registrations[1].notified, 1, "remounted subscriber sees the new failure");
  assert.equal(registrations[1].getSnapshot().error, "boom again");
  assert.equal(
    registrations[0].notified,
    1,
    "unmounted subscriber saw only the original failure",
  );
});

test("explicit reset clears kept state even after unsubscribe", () => {
  usePluginParamDiscoveryState("a");
  setPluginParamDiscoveryPending("a");
  registrations[0].unsubscribe();

  resetPluginParamDiscoveryState(["a"]);
  assert.equal(getPluginParamDiscoveryState("a").status, "idle", "per-node reset clears kept state");

  setPluginParamDiscoveryPending("a");
  resetPluginParamDiscoveryState();
  assert.equal(getPluginParamDiscoveryState("a").status, "idle", "global reset clears kept state");
});

test("reset clears every node globally or only the listed nodes", () => {
  usePluginParamDiscoveryState("a");
  usePluginParamDiscoveryState("b");
  setPluginParamDiscoveryPending("a");
  setPluginParamDiscoveryReady("b");

  resetPluginParamDiscoveryState(["a"]);
  assert.equal(registrations[0].notified, 2, "pending + per-node reset");
  assert.equal(registrations[1].notified, 1, "per-node reset must not touch node b");
  assert.equal(getPluginParamDiscoveryState("a").status, "idle");
  assert.equal(getPluginParamDiscoveryState("b").status, "ready");

  resetPluginParamDiscoveryState();
  assert.equal(registrations[1].notified, 2, "global reset");
  assert.equal(getPluginParamDiscoveryState("b").status, "idle");
  assert.equal(getPluginParamDiscoveryState("a").status, "idle");
});

test("resetting an already idle node does not notify", () => {
  usePluginParamDiscoveryState("a");
  resetPluginParamDiscoveryState(["a"]);
  assert.equal(registrations[0].notified, 0);
  resetPluginParamDiscoveryState();
  assert.equal(registrations[0].notified, 0);
});

test("empty and missing node ids are safe no-ops", () => {
  usePluginParamDiscoveryState("");
  setPluginParamDiscoveryPending("");
  setPluginParamDiscoveryError("", "nope");
  setPluginParamDiscoveryReady("");
  resetPluginParamDiscoveryState([""]);
  assert.equal(registrations[0].notified, 0);
  assert.equal(getPluginParamDiscoveryState("").status, "idle");

  resetPluginParamDiscoveryState();
  resetPluginParamDiscoveryState(["never-subscribed"]);
  assert.equal(getPluginParamDiscoveryState("any-other").status, "idle");
});
