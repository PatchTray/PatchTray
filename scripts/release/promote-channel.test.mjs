import assert from "node:assert/strict";
import test from "node:test";
import {
  assertPromotionAllowed,
  provenanceFromEnvironment,
  validateManifest,
  validatePointer,
} from "./promote-channel.mjs";

const HASH = "a".repeat(64);
const SIGNATURE = Buffer.from(
  [
    "untrusted comment: signature from tauri secret key",
    "RWQabc123+/=",
    "trusted comment: timestamp:1786816575\tfile:PatchTraySetup.exe",
    "RWQdef456+/=",
    "",
  ].join("\n"),
).toString("base64");

function manifest(version = "1.2.3") {
  return {
    schema_version: 1,
    channel: "stable",
    published_at: "2026-08-15T12:00:00Z",
    expires_at: "2026-09-15T12:00:00Z",
    minimum_launcher_version: "1.0.0",
    payload: {
      architecture: "x86_64",
      version,
      url: `https://download.patchtray.io/releases/${version}/${HASH}/PatchTraySetup.exe`,
      size: 1234,
      sha256: HASH,
      updater_signature: SIGNATURE,
    },
  };
}

function pointer(version = "1.2.3") {
  return {
    schema_version: 1,
    channel: "stable",
    feed_id: "b".repeat(64),
    version,
    promoted_at: "2026-08-15T12:00:00Z",
    source_repository: "PatchTray/PatchTray-Source",
    source_commit: "c".repeat(40),
    github_run_id: "1234567890",
    github_run_attempt: 1,
  };
}

test("normal releases increase and refreshes preserve the exact payload tuple", () => {
  assert.throws(
    () =>
      assertPromotionAllowed({
        mode: "release",
        currentPointer: null,
        candidateManifest: manifest("1.2.4"),
      }),
    /separately approved bootstrap/,
  );
  assert.equal(
    assertPromotionAllowed({
      mode: "release",
      currentPointer: null,
      candidateManifest: manifest("1.2.4"),
      initialBootstrap: true,
    }),
    "initial-bootstrap",
  );
  assert.throws(
    () =>
      assertPromotionAllowed({
        mode: "release",
        currentPointer: pointer("1.2.3"),
        candidateManifest: manifest("1.2.4"),
        initialBootstrap: true,
      }),
    /only when the stable pointer is absent/,
  );
  assert.equal(
    assertPromotionAllowed({
      mode: "release",
      currentPointer: pointer("1.2.3"),
      candidateManifest: manifest("1.2.4"),
    }),
    "strict-version-increase",
  );
  assert.throws(
    () =>
      assertPromotionAllowed({
        mode: "release",
        currentPointer: pointer("1.2.3"),
        candidateManifest: manifest("1.2.3"),
      }),
    /strictly newer/,
  );

  const refreshed = manifest();
  refreshed.published_at = "2026-08-20T12:00:00Z";
  refreshed.expires_at = "2026-09-20T12:00:00Z";
  assert.equal(
    assertPromotionAllowed({
      mode: "refresh",
      currentPointer: pointer(),
      currentManifest: manifest(),
      candidateManifest: refreshed,
    }),
    "identical-payload-refresh",
  );
  refreshed.payload.sha256 = "d".repeat(64);
  refreshed.payload.url = `https://download.patchtray.io/releases/1.2.3/${refreshed.payload.sha256}/PatchTraySetup.exe`;
  assert.throws(
    () =>
      assertPromotionAllowed({
        mode: "refresh",
        currentPointer: pointer(),
        currentManifest: manifest(),
        candidateManifest: refreshed,
      }),
    /exact version and payload tuple/,
  );
});

test("pointer and manifest validators reject schema and provenance drift", () => {
  assert.equal(validatePointer(pointer()).channel, "stable");
  assert.equal(validateManifest(manifest()).payload.version, "1.2.3");
  assert.throws(() => validatePointer({ ...pointer(), extra: true }), /unexpected schema/);
  assert.throws(
    () => validatePointer({ ...pointer(), source_commit: "C".repeat(40) }),
    /lowercase source commit/,
  );
  assert.throws(
    () => validateManifest({ ...manifest(), channel: "beta" }),
    /wrong schema, channel, or architecture/,
  );
});

test("bootstrap ceremony runs on main while preserving source release provenance", () => {
  const environment = {
    GITHUB_REPOSITORY: "PatchTray/PatchTray-Source",
    GITHUB_SHA: "d".repeat(40),
    GITHUB_RUN_ID: "31927165666",
    GITHUB_RUN_ATTEMPT: "1",
    GITHUB_ACTOR_ID: "20752426",
    GITHUB_REF: "refs/heads/main",
    GITHUB_REF_TYPE: "branch",
    GITHUB_EVENT_NAME: "workflow_dispatch",
  };
  assert.equal(
    provenanceFromEnvironment(environment, "release", "0.5.6", true).github_run_id,
    environment.GITHUB_RUN_ID,
  );
  assert.throws(
    () =>
      provenanceFromEnvironment(
        { ...environment, GITHUB_EVENT_NAME: "push" },
        "release",
        "0.5.6",
        true,
      ),
    /not authorized/,
  );
});
