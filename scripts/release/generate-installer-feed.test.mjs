import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { generateInstallerFeed } from "./generate-installer-feed.mjs";

const envelope = [
  "untrusted comment: signature from tauri secret key",
  "RWQabc123+/=",
  "trusted comment: timestamp:1786816575\tfile:PatchTraySetup.exe",
  "RWQdef456+/=",
  "",
].join("\n");
const encodedSignature = Buffer.from(envelope).toString("base64");

async function fixture() {
  const directory = await mkdtemp(path.join(os.tmpdir(), "patchtray-feed-"));
  const bundlePath = path.join(directory, "PatchTraySetup.exe");
  const signaturePath = `${bundlePath}.sig`;
  const outputPath = path.join(directory, "installer-manifest-v1.json");
  await writeFile(bundlePath, "signed bundle bytes");
  await writeFile(signaturePath, `${encodedSignature}\n`);
  return {
    directory,
    options: {
      bundlePath,
      signaturePath,
      version: "0.5.6",
      verifiedProductVersion: "0.5.6.0",
      publishedAt: "2026-08-15T00:00:00Z",
      expiresAt: "2026-11-13T00:00:00Z",
      outputPath,
    },
  };
}

test("generates deterministic canonical feed bytes and feed ID", async () => {
  const first = await fixture();
  const second = await fixture();
  try {
    const one = await generateInstallerFeed(first.options);
    const two = await generateInstallerFeed(second.options);
    const payloadHash = createHash("sha256")
      .update("signed bundle bytes")
      .digest("hex");
    const expected = `{
  "schema_version": 1,
  "channel": "stable",
  "published_at": "2026-08-15T00:00:00Z",
  "expires_at": "2026-11-13T00:00:00Z",
  "minimum_launcher_version": "1.0.0",
  "payload": {
    "architecture": "x86_64",
    "version": "0.5.6",
    "url": "https://download.patchtray.io/releases/0.5.6/${payloadHash}/PatchTraySetup.exe",
    "size": 19,
    "sha256": "${payloadHash}",
    "updater_signature": "${encodedSignature}"
  }
}
`;

    assert.equal(one.bytes.toString("utf8"), expected);
    assert.deepEqual(one.bytes, two.bytes);
    assert.equal(await readFile(first.options.outputPath, "utf8"), expected);
    assert.equal(
      one.feedId,
      createHash("sha256").update(Buffer.from(expected)).digest("hex"),
    );
  } finally {
    await Promise.all([
      rm(first.directory, { recursive: true, force: true }),
      rm(second.directory, { recursive: true, force: true }),
    ]);
  }
});

test("rejects malformed or inconsistent release inputs", async () => {
  const { directory, options } = await fixture();
  try {
    await assert.rejects(
      generateInstallerFeed({ ...options, version: "0.5.6-beta.1" }),
      /stable x\.y\.z/,
    );
    await assert.rejects(
      generateInstallerFeed({ ...options, verifiedProductVersion: "0.5.7.0" }),
      /does not match/,
    );
    await assert.rejects(
      generateInstallerFeed({ ...options, expiresAt: "2026-11-14T00:00:01Z" }),
      /at most 90 days/,
    );
    await writeFile(options.signaturePath, "not-base64");
    await assert.rejects(generateInstallerFeed(options), /canonical standard base64/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
