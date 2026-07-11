import assert from "node:assert/strict";
import test from "node:test";
import {
  decodeTauriPublicKey,
  decodeTauriSignature,
} from "./tauri-signature-utils.mjs";

const encode = (value) => Buffer.from(value, "utf8").toString("base64");

test("decodes Tauri base64 into minisign file formats", () => {
  const publicKey = "untrusted comment: minisign public key\nRWQabc123+/=\n";
  const signature =
    "untrusted comment: signature from tauri secret key\nRWQabc123+/=\n" +
    "trusted comment: timestamp:1\tfile:PatchTray.msi\nRWQdef456+/=\n";

  assert.equal(decodeTauriPublicKey(encode(publicKey)), publicKey);
  assert.equal(decodeTauriSignature(encode(signature)), signature);
});

test("rejects malformed or non-Tauri signature input", () => {
  assert.throws(() => decodeTauriPublicKey("not base64"), /canonical/);
  assert.throws(
    () => decodeTauriSignature(encode("untrusted comment: incomplete\nAAAA\n")),
    /four-line minisign signature/,
  );
});
