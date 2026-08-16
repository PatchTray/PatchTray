import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fetchCanonicalLauncher } from "./fetch-canonical-launcher.mjs";

test("stages only canonical launcher bytes matching the reviewed record", async () => {
  const directory = await mkdtemp(path.join(os.tmpdir(), "patchtray-launcher-"));
  const output = path.join(directory, "PatchTrayInstaller.exe");
  const bytes = Buffer.from("reviewed launcher bytes");
  const record = {
    schema_version: 1,
    launcher_generation: 2,
    launcher_version: "1.0.0",
    file_name: "PatchTrayInstaller.exe",
    size: bytes.length,
    sha256: createHash("sha256").update(bytes).digest("hex"),
    authenticode_durable_identity: "1.3.6.1.4.1.311.97.1.0.23.42",
    authenticode_subject: "CN=PatchTray",
    signed_at: "2026-08-15T12:00:00Z",
    canonical_url: "https://download.patchtray.io/PatchTrayInstaller.exe",
  };
  record.archive_url = `https://download.patchtray.io/launcher/v2/${record.sha256}/PatchTrayInstaller.exe`;
  try {
    await fetchCanonicalLauncher(record, output, async () => new Response(bytes));
    assert.deepEqual(await readFile(output), bytes);
    const wrongSha = "0".repeat(64);
    await assert.rejects(
      fetchCanonicalLauncher(
        {
          ...record,
          sha256: wrongSha,
          archive_url: `https://download.patchtray.io/launcher/v2/${wrongSha}/PatchTrayInstaller.exe`,
        },
        `${output}.bad`,
        async () => new Response(bytes),
      ),
      /do not match/,
    );
    await assert.rejects(
      fetchCanonicalLauncher({ ...record, canonical_url: "https://example.com/x" }, `${output}.url`),
      /invalid or unpublished/,
    );
    await assert.rejects(
      fetchCanonicalLauncher({ ...record, launcher_generation: 1 }, `${output}.generation`),
      /invalid or unpublished/,
    );
    await assert.rejects(
      fetchCanonicalLauncher({ ...record, archive_url: "https://download.patchtray.io/PatchTrayInstaller.exe" }, `${output}.archive`),
      /invalid or unpublished/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
