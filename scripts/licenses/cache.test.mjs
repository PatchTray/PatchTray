import assert from "node:assert/strict";
import fs, { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  collectLauncherWorkspaceFiles,
  getAllLicenseInputPaths,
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

test("launcher workspace inputs and transitional checkouts invalidate cache properly", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-cache-launcher-test-"));
  try {
    // Only src-tauri and npm inputs exist initially (transitional checkout)
    const initialInputs = [
      "package.json",
      "package-lock.json",
      "src-tauri/Cargo.toml",
      "src-tauri/Cargo.lock",
      "src-tauri/about.toml",
      "src-tauri/about.hbs",
      "src/data/licenses.curated.json",
      "scripts/licenses/cache.mjs",
      "scripts/licenses/generate-licenses.mjs",
    ];

    for (const relativePath of initialInputs) {
      writeFixture(root, relativePath, `input:${relativePath}\n`);
    }
    for (const relativePath of LICENSE_OUTPUT_PATHS) {
      writeFixture(root, relativePath, `output:${relativePath}\n`);
    }

    assert.equal(isLicenseStateCurrent(root), false, "transitional initial state is a miss");
    writeLicenseState(root);
    assert.equal(isLicenseStateCurrent(root), true, "transitional state is current");

    // Adding launcher Cargo.lock invalidates state
    writeFixture(root, "installer/launcher/Cargo.lock", "# launcher lockfile\n");
    assert.equal(isLicenseStateCurrent(root), false, "adding launcher Cargo.lock invalidates state");
    writeLicenseState(root);
    assert.equal(isLicenseStateCurrent(root), true, "refreshed after adding launcher Cargo.lock");

    // Changing launcher rust-toolchain.toml invalidates state
    writeFixture(root, "installer/launcher/rust-toolchain.toml", '[toolchain]\nchannel = "1.95.0"\n');
    assert.equal(isLicenseStateCurrent(root), false, "adding launcher rust-toolchain invalidates state");
    writeLicenseState(root);

    // Adding nested workspace member Cargo.toml invalidates state
    writeFixture(root, "installer/launcher/crates/core/Cargo.toml", '[package]\nname = "patchtray-launcher-core"\n');
    assert.equal(isLicenseStateCurrent(root), false, "adding member crate Cargo.toml invalidates state");
    writeLicenseState(root);

    // Adding member build.rs invalidates state
    writeFixture(root, "installer/launcher/crates/core/build.rs", 'fn main() {}\n');
    assert.equal(isLicenseStateCurrent(root), false, "adding member build.rs invalidates state");
    writeLicenseState(root);
    assert.equal(isLicenseStateCurrent(root), true, "state current after member build.rs recorded");

    // Modifying member build.rs invalidates state
    writeFixture(root, "installer/launcher/crates/core/build.rs", 'fn main() { println!("cargo:rerun-if-changed=build.rs"); }\n');
    assert.equal(isLicenseStateCurrent(root), false, "modifying member build.rs invalidates state");

    // Adding launcher resources THIRD_PARTY_NOTICES.txt invalidates state
    writeLicenseState(root);
    writeFixture(root, "installer/launcher/resources/THIRD_PARTY_NOTICES.txt", "Launcher notices\n");
    assert.equal(isLicenseStateCurrent(root), false, "modifying launcher THIRD_PARTY_NOTICES.txt invalidates state");

    // Excluded target/ directory is ignored
    writeLicenseState(root);
    writeFixture(root, "installer/launcher/target/debug/build.rs", "ignored\n");
    assert.equal(isLicenseStateCurrent(root), true, "files under target/ directory are ignored");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("collectLauncherWorkspaceFiles surfaces filesystem enumeration errors on existing directories", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-enum-error-"));
  try {
    const launcherDir = path.join(root, "installer", "launcher");
    mkdirSync(path.join(launcherDir, "crates", "broken"), { recursive: true });

    // Calling on non-existent directory returns empty array (transitional)
    assert.deepEqual(collectLauncherWorkspaceFiles(path.join(root, "nonexistent"), root), []);

    // Calling on an unreadable or erroring directory must throw rather than silently swallowing
    const brokenPath = path.join(launcherDir, "crates", "broken");
    const originalReaddirSync = fs.readdirSync;
    try {
      fs.readdirSync = (targetPath, opts) => {
        if (typeof targetPath === "string" && targetPath.includes("broken")) {
          const err = new Error("EACCES: permission denied");
          err.code = "EACCES";
          throw err;
        }
        return originalReaddirSync(targetPath, opts);
      };

      assert.throws(
        () => collectLauncherWorkspaceFiles(launcherDir, root),
        /EACCES: permission denied/,
        "enumeration error is propagated",
      );
    } finally {
      fs.readdirSync = originalReaddirSync;
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
