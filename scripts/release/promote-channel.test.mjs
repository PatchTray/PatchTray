import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { S3Client } from "@aws-sdk/client-s3";
import {
  assertPromotionAllowed,
  promoteChannel,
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
    source_repository: "PatchTray/PatchTray",
    source_commit: "c".repeat(40),
    github_run_id: "1234567890",
    github_run_attempt: 1,
  };
}

function jsonBytes(value) {
  return Buffer.from(`${JSON.stringify(value, null, 2)}\n`);
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

/** What GitHub sets for the job that promotes a release or a refreshed feed. */
function jobEnvironment(mode, overrides = {}) {
  return {
    ACTIONS_ID_TOKEN_REQUEST_URL: "https://github.invalid/token?version=1",
    ACTIONS_ID_TOKEN_REQUEST_TOKEN: "request-token",
    GITHUB_REPOSITORY: "PatchTray/PatchTray",
    GITHUB_SHA: "d".repeat(40),
    GITHUB_RUN_ID: "2345678901",
    GITHUB_RUN_ATTEMPT: "1",
    GITHUB_ACTOR: "release-owner",
    GITHUB_ACTOR_ID: "123",
    ...(mode === "release"
      ? {
          GITHUB_EVENT_NAME: "push",
          GITHUB_REF: "refs/tags/v1.2.4",
          GITHUB_REF_TYPE: "tag",
        }
      : {
          GITHUB_EVENT_NAME: "workflow_dispatch",
          GITHUB_REF: "refs/heads/main",
          GITHUB_REF_TYPE: "branch",
        }),
    ...overrides,
  };
}

/** Stands in for GitHub, the credential broker, the download site and R2. */
function fakeServices(t, currentFeed, currentPointer) {
  const objects = new Map([["stable/v1.json", jsonBytes(currentPointer)]]);
  const requests = [];
  t.mock.method(console, "log", () => {});
  t.mock.method(globalThis, "fetch", async (url, init) => {
    requests.push(url);
    if (url.startsWith("https://github.invalid/token")) {
      return Response.json({ value: "t".repeat(40) });
    }
    if (url === "https://release-auth.patchtray.io/v1/r2-credentials") {
      const { bucket, ttl_seconds, actions, paths } = JSON.parse(init.body);
      return Response.json({
        access_key_id: "access",
        secret_access_key: "secret",
        session_token: "session",
        bucket,
        ttl_seconds,
        actions,
        permitted_paths: paths,
        expiration: new Date(Date.now() + ttl_seconds * 1000).toISOString(),
      });
    }
    const feedId = sha256(currentFeed);
    assert.equal(url, `https://download.patchtray.io/installer/v1/feeds/${feedId}/manifest.json`);
    return new Response(currentFeed, { headers: { "x-patchtray-feed-id": feedId } });
  });
  t.mock.method(S3Client.prototype, "send", async ({ input }) => {
    const stored = objects.get(input.Key);
    const etag = stored && `"${sha256(stored)}"`;
    if (input.Body) {
      assert.ok(input.IfMatch ? input.IfMatch === etag : !stored);
      objects.set(input.Key, input.Body);
      return {};
    }
    return { ETag: etag, Body: { transformToByteArray: async () => stored } };
  });
  return { objects, requests };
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

test("pointers name the source repository or its former name, and nothing else", () => {
  for (const source_repository of ["PatchTray/PatchTray", "PatchTray/PatchTray-Source"]) {
    assert.equal(
      validatePointer({ ...pointer(), source_repository }).source_repository,
      source_repository,
    );
  }
  for (const source_repository of [
    "CyR1en/PatchTray",
    "PatchTray/PatchTray-Releases",
    "PatchTray/PatchTray-Source-Copy",
    "PatchTray/PatchTray ",
    "patchtray/patchtray",
    "",
    null,
    ["PatchTray/PatchTray"],
  ]) {
    assert.throws(
      () => validatePointer({ ...pointer(), source_repository }),
      /wrong source repository/,
      JSON.stringify(source_repository),
    );
  }
});

for (const mode of ["release", "refresh"]) {
  for (const source_repository of ["PatchTray/PatchTray", "PatchTray/PatchTray-Source"]) {
    test(`a ${mode} replaces a pointer from ${source_repository} under the current name`, async (t) => {
      const currentFeed = jsonBytes(manifest("1.2.3"));
      const { objects, requests } = fakeServices(t, currentFeed, {
        ...pointer("1.2.3"),
        feed_id: sha256(currentFeed),
        source_repository,
      });
      const candidate = {
        ...manifest(mode === "release" ? "1.2.4" : "1.2.3"),
        published_at: "2026-09-20T12:00:00Z",
        expires_at: "2026-12-19T12:00:00Z",
      };
      const directory = await mkdtemp(path.join(os.tmpdir(), "patchtray-promotion-"));
      t.after(() => rm(directory, { recursive: true, force: true }));
      const candidateManifestPath = path.join(directory, "installer-manifest-v1.json");
      await writeFile(candidateManifestPath, jsonBytes(candidate));

      await assert.rejects(
        promoteChannel({
          mode,
          candidateManifestPath,
          promotedAt: "2026-09-20T12:05:00Z",
          environment: jobEnvironment(mode, { GITHUB_REPOSITORY: "PatchTray/PatchTray-Source" }),
        }),
        /Only PatchTray\/PatchTray may promote/,
      );
      assert.deepEqual(requests, []);

      const result = await promoteChannel({
        mode,
        candidateManifestPath,
        promotedAt: "2026-09-20T12:05:00Z",
        environment: jobEnvironment(mode),
      });
      const written = JSON.parse(objects.get("stable/v1.json"));
      assert.deepEqual(written, result.pointer);
      assert.equal(written.source_repository, "PatchTray/PatchTray");
      assert.equal(written.feed_id, sha256(jsonBytes(candidate)));
      const record = JSON.parse(objects.get(result.promotionKey));
      assert.deepEqual(record.new_pointer, written);
      assert.equal(record.previous_feed_id, sha256(currentFeed));
      assert.equal(
        record.workflow_identity,
        mode === "release"
          ? "PatchTray/PatchTray/.github/workflows/publish-installer-r2-reusable.yml@refs/tags/v1.2.4"
          : "PatchTray/PatchTray/.github/workflows/refresh-installer-feed-reusable.yml@refs/heads/main",
      );

      // Running the finished job again finds its own feed and leaves everything as it is.
      const before = new Map(objects);
      const repeated = await promoteChannel({
        mode,
        candidateManifestPath,
        promotedAt: "2026-09-20T12:45:00Z",
        environment: jobEnvironment(mode, { GITHUB_RUN_ATTEMPT: "2" }),
      });
      assert.deepEqual(repeated.pointer, written);
      assert.equal(repeated.promotionKey, null);
      assert.deepEqual(objects, before);
    });
  }
}
