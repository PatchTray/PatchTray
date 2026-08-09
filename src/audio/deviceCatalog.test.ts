import { strict as assert } from "node:assert";
import { test } from "node:test";
import { parseIpcError } from "./deviceCatalog.ts";

test("parseIpcError retains structured plugin preflight context", () => {
  const info = parseIpcError(JSON.stringify({
    code: "plugin_probe_timeout",
    message: "Plugin probe timed out.",
    node_id: "plugin-7",
    path: "C:\\VST3\\Unsafe.vst3",
    fingerprint: "sha256:abc",
    probe_status: "timeout",
    stage: "instantiation",
    retryable: true,
    quarantined: true,
    ignored: "not part of the contract",
  }));

  assert.deepEqual(info, {
    code: "plugin_probe_timeout",
    message: "Plugin probe timed out.",
    node_id: "plugin-7",
    path: "C:\\VST3\\Unsafe.vst3",
    fingerprint: "sha256:abc",
    probe_status: "timeout",
    stage: "instantiation",
    retryable: true,
    quarantined: true,
  });
});

test("parseIpcError ignores malformed context fields and preserves raw failures", () => {
  assert.deepEqual(parseIpcError(JSON.stringify({
    code: 12,
    message: "failed",
    node_id: false,
    retryable: "yes",
  })), { code: null, message: "failed" });
  assert.deepEqual(parseIpcError("plain failure"), { code: null, message: "plain failure" });
});
