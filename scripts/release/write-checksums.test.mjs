import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { writeChecksums } from "./write-checksums.mjs";

test("writes deterministic checksums for every file of the GitHub release", async () => {
  const directory = await mkdtemp(path.join(os.tmpdir(), "patchtray-sums-"));
  try {
    await writeFile(path.join(directory, "b.sig"), "signature");
    await writeFile(path.join(directory, "a.exe"), "bundle");
    for (const name of ["SHA256SUMS.txt", "release-record.json", "r2-publication-plan.json"]) {
      await writeFile(path.join(directory, name), "not in the release");
    }
    await writeChecksums(directory);
    const line = (name, bytes) => `${createHash("sha256").update(bytes).digest("hex")}  ${name}`;
    assert.equal(
      await readFile(path.join(directory, "SHA256SUMS.txt"), "utf8"),
      `${line("a.exe", "bundle")}\n${line("b.sig", "signature")}\n`,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
