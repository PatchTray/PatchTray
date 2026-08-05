import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  isLicenseStateCurrent,
  LICENSE_INPUT_PATHS,
  LICENSE_OUTPUT_PATHS,
  writeLicenseState,
} from "./cache.mjs";

function writeFixture(root, relativePath, content) {
  const filePath = path.join(root, relativePath);
  mkdirSync(path.dirname(filePath), { recursive: true });
  writeFileSync(filePath, content);
}

test("license state invalidates when an input or generated output changes", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-cache-test-"));
  try {
    for (const relativePath of LICENSE_INPUT_PATHS) {
      writeFixture(root, relativePath, `input:${relativePath}\n`);
    }
    for (const relativePath of LICENSE_OUTPUT_PATHS) {
      writeFixture(root, relativePath, `output:${relativePath}\n`);
    }

    assert.equal(isLicenseStateCurrent(root), false, "missing state is a cache miss");
    writeLicenseState(root);
    assert.equal(isLicenseStateCurrent(root), true, "fresh state is a cache hit");

    writeFixture(root, LICENSE_INPUT_PATHS[0], "same\r\ncontent\r\n");
    writeLicenseState(root);
    writeFixture(root, LICENSE_INPUT_PATHS[0], "same\ncontent\n");
    assert.equal(
      isLicenseStateCurrent(root),
      true,
      "line-ending conversion preserves the cache hit",
    );

    writeFixture(root, LICENSE_INPUT_PATHS[0], "changed input\n");
    assert.equal(isLicenseStateCurrent(root), false, "changed inputs invalidate the state");

    writeLicenseState(root);
    assert.equal(isLicenseStateCurrent(root), true, "state can be refreshed after an input change");

    writeFixture(root, LICENSE_OUTPUT_PATHS[0], "changed output\n");
    assert.equal(isLicenseStateCurrent(root), false, "changed outputs invalidate the state");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
