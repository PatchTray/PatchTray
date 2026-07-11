import assert from "node:assert/strict";
import test from "node:test";
import {
  assertReleaseTag,
  normalizeVersion,
  releaseTag,
} from "./release-utils.mjs";

test("beta versions require a valid SemVer prerelease", () => {
  assert.equal(
    normalizeVersion("0.2.0-beta.1", { prereleaseOnly: true }),
    "0.2.0-beta.1",
  );
  assert.equal(
    normalizeVersion("2.0.0-rc.1+build.7", { prereleaseOnly: true }),
    "2.0.0-rc.1+build.7",
  );
  assert.throws(
    () => normalizeVersion("0.2.0", { prereleaseOnly: true }),
    /prerelease identifier/,
  );
  assert.throws(
    () => normalizeVersion("0.2.0-beta.01", { prereleaseOnly: true }),
    /not a valid Semantic Version/,
  );
});

test("beta tags cannot occupy the production tag namespace", () => {
  const tag = releaseTag("beta", "0.2.0-beta.1");
  assert.equal(tag, "beta-v0.2.0-beta.1");
  assert.doesNotMatch(tag, /^v\d+\.\d+\.\d+$/);
  assert.equal(
    assertReleaseTag("beta", "0.2.0-beta.1", tag),
    "beta-v0.2.0-beta.1",
  );
  assert.throws(
    () => assertReleaseTag("beta", "0.2.0-beta.1", "v0.2.0"),
    /expected 'beta-v0\.2\.0-beta\.1'/,
  );
});

test("production remains restricted to stable vX.Y.Z tags", () => {
  assert.equal(releaseTag("production", "1.2.3"), "v1.2.3");
  assert.throws(
    () => releaseTag("production", "1.2.3-rc.1"),
    /stable x\.y\.z/,
  );
});
