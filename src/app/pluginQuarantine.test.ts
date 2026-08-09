import { strict as assert } from "node:assert";
import { test } from "node:test";
import {
  mergeDisabledPluginPaths,
  normalizePluginQuarantineRecords,
  pluginLoadFailureFromError,
  pluginLoadFailureFromRecord,
  pluginPathIsDisabled,
  quarantinePathsWereRemoved,
  quarantineRecordFromError,
} from "./pluginQuarantine.ts";

test("quarantine records normalize paths and keep the newest duplicate", () => {
  const records = normalizePluginQuarantineRecords([
    {
      path: "C:/VST3/Unsafe.vst3/",
      fingerprint: "old",
      probe_status: "crash",
      stage: "discovery",
      reason: "old reason",
      updated_at_ms: 10,
      manual: false,
    },
    {
      path: "c:\\vst3\\unsafe.vst3",
      fingerprint: "new",
      probe_status: "timeout",
      stage: "instantiation",
      reason: "new reason",
      updated_at_ms: 20.8,
      manual: false,
    },
    { path: "", reason: "ignored" },
  ]);

  assert.equal(records.length, 1);
  assert.equal(records[0]?.fingerprint, "new");
  assert.equal(records[0]?.updated_at_ms, 20);
  assert.equal(pluginPathIsDisabled("C:\\VST3\\UNSAFE.vst3\\", records.map((r) => r.path)), true);
});

test("backend canonical paths replace legacy spellings in the disabled union", () => {
  const records = normalizePluginQuarantineRecords([{
    path: "C:\\VST3\\Unsafe.vst3",
    fingerprint: "",
    probe_status: "manual",
    stage: "",
    reason: "disabled",
    updated_at_ms: 1,
    manual: true,
  }]);
  assert.deepEqual(
    mergeDisabledPluginPaths(["c:/vst3/unsafe.vst3/", "D:\\VST3\\Other.vst3"], records),
    ["C:\\VST3\\Unsafe.vst3", "D:\\VST3\\Other.vst3"],
  );
  assert.deepEqual(pluginLoadFailureFromRecord(records[0]!), {
    status: "quarantined",
    code: "plugin_quarantined",
    message: "plugin quarantined for future loads by user",
    probe_status: "manual",
    stage: undefined,
    retryable: true,
  });
});

test("structured probe failures become retryable node error state", () => {
  assert.deepEqual(pluginLoadFailureFromError({
    code: "plugin_probe_timeout",
    message: "probe timed out",
    path: "C:\\VST3\\Unsafe.vst3",
    probe_status: "timeout",
    stage: "prepare",
    retryable: true,
  }), {
    status: "error",
    code: "plugin_probe_timeout",
    message: "probe timed out",
    probe_status: "timeout",
    stage: "prepare",
    retryable: true,
  });
});

test("only persisted quarantine failures enter the disabled library state", () => {
  const transient = {
    code: "plugin_probe_incompatible",
    message: "probe protocol mismatch",
    path: "C:\\VST3\\Unsafe.vst3",
    probe_status: "protocol_error",
    stage: "decode",
    retryable: true,
    quarantined: false,
  };
  assert.equal(quarantineRecordFromError(transient), null);
  assert.equal(quarantineRecordFromError({ ...transient, quarantined: true })?.path, transient.path);
  assert.equal(quarantineRecordFromError({
    ...transient,
    code: "plugin_quarantined",
    quarantined: false,
  })?.path, transient.path);
});

test("backend record removal is detected across path spelling differences", () => {
  const first = normalizePluginQuarantineRecords([{
    path: "C:\\VST3\\Unsafe.vst3",
    fingerprint: "one",
    probe_status: "crash",
    stage: "instantiate",
    reason: "crashed",
    updated_at_ms: 1,
    manual: false,
  }]);
  const same = normalizePluginQuarantineRecords([{
    ...first[0],
    path: "c:/vst3/unsafe.vst3/",
    fingerprint: "two",
  }]);
  assert.equal(quarantinePathsWereRemoved(first, same), false);
  assert.equal(quarantinePathsWereRemoved(first, []), true);
});
