import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { generateInstallerFeed } from "./generate-installer-feed.mjs";
import {
  createPublicationPlan,
  createRefreshPublicationPlan,
  validatePublicationPlan,
} from "./r2-publication-plan.mjs";
import {
  mintReleaseSession,
  publishObject,
  publishPublicationPlan,
} from "./r2-publish.mjs";
import {
  LATEST_JSON_URL,
  verifyPublication,
} from "./verify-publication.mjs";

const updaterEnvelope = [
  "untrusted comment: signature from tauri secret key",
  "RWQabc123+/=",
  "trusted comment: timestamp:1786816575\tfile:PatchTraySetup.exe",
  "RWQdef456+/=",
  "",
].join("\n");
const updaterSignature = Buffer.from(updaterEnvelope).toString("base64");
const feedSignature = [
  "untrusted comment: signature from patchtray feed key",
  "RWQfeed123+/=",
  "trusted comment: timestamp:1786816575\tfile:installer-manifest-v1.json",
  "RWQfeed456+/=",
  "",
].join("\n");

async function fixture() {
  const directory = await mkdtemp(path.join(os.tmpdir(), "patchtray-r2-"));
  const bundlePath = path.join(directory, "PatchTraySetup.exe");
  const updaterSignaturePath = `${bundlePath}.sig`;
  const msiPath = path.join(directory, "PatchTray_0.5.6_x64_en-US.msi");
  const feedPath = path.join(directory, "installer-manifest-v1.json");
  const feedSignaturePath = `${feedPath}.sig`;
  const releaseRecordPath = path.join(directory, "release-record.json");
  await Promise.all([
    writeFile(bundlePath, "signed bundle bytes"),
    writeFile(updaterSignaturePath, `${updaterSignature}\n`),
    writeFile(msiPath, "signed MSI bytes"),
    writeFile(feedSignaturePath, feedSignature),
  ]);
  await generateInstallerFeed({
    bundlePath,
    signaturePath: updaterSignaturePath,
    version: "0.5.6",
    verifiedProductVersion: "0.5.6.0",
    publishedAt: "2026-08-15T00:00:00Z",
    expiresAt: "2026-11-13T00:00:00Z",
    outputPath: feedPath,
  });
  const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
  await writeFile(
    releaseRecordPath,
    `${JSON.stringify({
      schema_version: 1,
      version: "0.5.6",
      feed_id: sha256(await readFile(feedPath)),
      bundle_sha256: sha256(await readFile(bundlePath)),
      updater_signature_sha256: sha256(await readFile(updaterSignaturePath)),
      msi_sha256: sha256(await readFile(msiPath)),
      github_run_id: "1234567890",
      github_run_attempt: 2,
    })}\n`,
  );
  const options = {
    version: "0.5.6",
    bundlePath,
    updaterSignaturePath,
    msiPath,
    feedPath,
    feedSignaturePath,
    releaseRecordPath,
    githubRunId: "1234567890",
    githubRunAttempt: "2",
  };
  const plan = await createPublicationPlan(options);
  return { directory, options, plan };
}

function fakeR2() {
  const stored = new Map();
  const calls = [];
  return {
    stored,
    calls,
    operations: {
      async put(input) {
        calls.push(input);
        if (stored.has(input.Key)) {
          const error = new Error("precondition failed");
          error.$metadata = { httpStatusCode: 412 };
          throw error;
        }
        const chunks = [];
        for await (const chunk of input.Body) chunks.push(Buffer.from(chunk));
        stored.set(input.Key, { input, bytes: Buffer.concat(chunks) });
      },
      async head({ Key }) {
        const value = stored.get(Key);
        if (!value) throw new Error("missing");
        return {
          ContentLength: value.bytes.length,
          ContentType: value.input.ContentType,
          CacheControl: value.input.CacheControl,
          ContentDisposition: value.input.ContentDisposition,
          Metadata: value.input.Metadata,
        };
      },
      async get({ Key }) {
        return { Body: stored.get(Key)?.bytes };
      },
    },
  };
}

test("derives only the exact immutable production namespace", async () => {
  const { directory, options, plan } = await fixture();
  try {
    assert.deepEqual(
      plan.objects.map(({ kind, key }) => [kind, key]),
      [
        [
          "bundle",
          `releases/0.5.6/${plan.objects[0].sha256}/PatchTraySetup.exe`,
        ],
        [
          "updater-signature",
          `releases/0.5.6/${plan.objects[0].sha256}/PatchTraySetup.exe.sig`,
        ],
        [
          "msi",
          `releases/0.5.6/msi/${plan.objects[2].sha256}/PatchTray_0.5.6_x64_en-US.msi`,
        ],
        ["feed", `feeds/v1/${plan.feed_id}/manifest.json`],
        ["feed-signature", `feeds/v1/${plan.feed_id}/manifest.json.sig`],
        [
          "release-record",
          `records/releases/0.5.6/${plan.release_record_sha256}/release-record.json`,
        ],
      ],
    );
    assert.equal(plan.bucket, "patchtray-releases-production");
    assert.equal(plan.objects[0].metadata.sha256, plan.objects[0].sha256);
    assert.equal(
      plan.objects[3].public_url,
      `https://download.patchtray.io/installer/v1/feeds/${plan.feed_id}/manifest.json`,
    );
    assert.equal(
      plan.objects[4].public_url,
      `https://download.patchtray.io/installer/v1/feeds/${plan.feed_id}/manifest.json.sig`,
    );
    const tampered = structuredClone(plan);
    tampered.objects[0].key = "arbitrary/PatchTraySetup.exe";
    assert.throws(() => validatePublicationPlan(tampered), /unapproved bundle target/);

    const wrongRecord = JSON.parse(await readFile(options.releaseRecordPath, "utf8"));
    wrongRecord.bundle_sha256 = "0".repeat(64);
    await writeFile(options.releaseRecordPath, `${JSON.stringify(wrongRecord)}\n`);
    await assert.rejects(
      createPublicationPlan(options),
      /does not describe the exact planned release/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test("publishes conditionally and verifies both new and idempotent objects", async () => {
  const { directory, plan } = await fixture();
  const r2 = fakeR2();
  try {
    const first = await publishPublicationPlan(plan, r2.operations);
    assert.ok(first.every(({ created }) => created));
    assert.ok(r2.calls.every(({ IfNoneMatch }) => IfNoneMatch === "*"));
    const second = await publishPublicationPlan(plan, r2.operations);
    assert.ok(second.every(({ created }) => !created));

    const bundle = r2.stored.get(plan.objects[0].key);
    bundle.bytes = Buffer.alloc(bundle.bytes.length, 0x78);
    await assert.rejects(
      publishObject(plan.objects[0], r2.operations),
      /Stored bytes differ/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test("re-running the failed jobs of a run continues with its staged release", async () => {
  const { directory, options, plan } = await fixture();
  const r2 = fakeR2();
  try {
    await publishPublicationPlan(plan, r2.operations);
    const rerun = await createPublicationPlan({ ...options, githubRunAttempt: "3" });
    const results = await publishPublicationPlan(rerun, r2.operations);
    assert.ok(results.every(({ created }) => !created));

    for (const other of [{ githubRunAttempt: "1" }, { githubRunId: "1234567891" }]) {
      await assert.rejects(
        createPublicationPlan({ ...options, ...other }),
        /does not describe the exact planned release/,
      );
    }
    const record = JSON.parse(await readFile(options.releaseRecordPath, "utf8"));
    for (const github_run_attempt of [0, 1.5, "2", null]) {
      await writeFile(
        options.releaseRecordPath,
        `${JSON.stringify({ ...record, github_run_attempt })}\n`,
      );
      await assert.rejects(
        createPublicationPlan(options),
        /does not describe the exact planned release/,
      );
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test("refresh derives the version and publishes only the exact feed pair", async () => {
  const { directory, options, plan: releasePlan } = await fixture();
  const r2 = fakeR2();
  try {
    const plan = await createRefreshPublicationPlan({
      feedPath: options.feedPath,
      feedSignaturePath: options.feedSignaturePath,
      githubRunId: "9876543210",
      githubRunAttempt: "3",
    });
    assert.equal(plan.kind, "refresh");
    assert.equal(plan.version, releasePlan.version);
    assert.deepEqual(
      plan.objects.map(({ kind }) => kind),
      ["feed", "feed-signature"],
    );
    assert.ok(
      plan.objects.every(({ key }) =>
        key.startsWith(`feeds/v1/${plan.feed_id}/`),
      ),
    );
    assert.deepEqual(plan.credential_request, {
      role: "feed-refresh-objects",
      bucket: "patchtray-releases-production",
      ttl_seconds: 600,
      actions: ["PutObject", "HeadObject", "GetObject"],
      paths: {
        prefixPaths: [`feeds/v1/${plan.feed_id}/`],
        objectPaths: [],
      },
      feed_id: plan.feed_id,
    });
    assert.equal("release_record_sha256" in plan, false);
    const contaminated = structuredClone(plan);
    contaminated.objects.push(releasePlan.objects[0]);
    assert.throws(
      () => validatePublicationPlan(contaminated),
      /two refresh objects/,
    );

    const first = await publishPublicationPlan(plan, r2.operations);
    const second = await publishPublicationPlan(plan, r2.operations);
    assert.ok(first.every(({ created }) => created));
    assert.ok(second.every(({ created }) => !created));

    const publicBytes = new Map();
    for (const object of plan.objects) {
      publicBytes.set(object.public_url, await readFile(object.source));
    }
    const publicFetch = async (url) => {
      if (url === LATEST_JSON_URL) {
        return Response.json({
          version: plan.version,
          platforms: {
            "windows-x86_64": {
              url: `https://github.com/PatchTray/PatchTray/releases/download/v${plan.version}/PatchTraySetup.exe`,
              signature: updaterSignature,
            },
          },
        });
      }
      const object = plan.objects.find((item) => item.public_url === url);
      const bytes = publicBytes.get(url);
      return new Response(bytes, {
        status: 200,
        headers: {
          "Content-Length": String(bytes.length),
          "Content-Type": object.headers["Content-Type"],
          "Content-Disposition": object.headers["Content-Disposition"],
          "Cache-Control": "no-store",
          "X-PatchTray-Feed-Id": plan.feed_id,
        },
      });
    };
    assert.deepEqual(await verifyPublication(plan, { fetchImpl: publicFetch }), {
      version: plan.version,
      feedId: plan.feed_id,
    });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test("mints an in-memory exact-scope session and verifies public release bytes", async () => {
  const { directory, plan } = await fixture();
  try {
    const masked = [];
    let requestedScope;
    const now = Date.parse("2026-08-15T00:00:00Z");
    const session = {
      access_key_id: "temporary-access",
      secret_access_key: "temporary-secret",
      session_token: "temporary-session",
      expiration: new Date(now + 1_200_000).toISOString(),
      ttl_seconds: 1200,
      bucket: plan.bucket,
      actions: plan.credential_request.actions,
      permitted_paths: plan.credential_request.paths,
    };
    const brokerFetch = async (url, options) => {
      if (url.startsWith("https://github-oidc.example/")) {
        return Response.json({ value: "oidc-token-long-enough" });
      }
      requestedScope = JSON.parse(options.body);
      return Response.json(session);
    };
    assert.deepEqual(
      await mintReleaseSession(plan, {
        fetchImpl: brokerFetch,
        environment: {
          ACTIONS_ID_TOKEN_REQUEST_URL: "https://github-oidc.example/token",
          ACTIONS_ID_TOKEN_REQUEST_TOKEN: "request-token",
        },
        mask: (value) => masked.push(value),
        now,
      }),
      session,
    );
    assert.deepEqual(requestedScope, plan.credential_request);
    assert.deepEqual(masked, [
      "oidc-token-long-enough",
      "temporary-access",
      "temporary-secret",
      "temporary-session",
    ]);

    const publicBytes = new Map();
    for (const object of plan.objects) {
      if (object.public_url) publicBytes.set(object.public_url, await readFile(object.source));
    }
    const publicFetch = async (url) => {
      if (url === LATEST_JSON_URL) {
        return Response.json({
          version: plan.version,
          platforms: {
            "windows-x86_64": {
              url: `https://github.com/PatchTray/PatchTray/releases/download/v${plan.version}/PatchTraySetup.exe`,
              signature: updaterSignature,
            },
          },
        });
      }
      const stableKind =
        url === "https://download.patchtray.io/installer/v1/manifest.json"
          ? "feed"
          : url.startsWith(
                "https://download.patchtray.io/installer/v1/manifest.json.sig?feed=",
              )
            ? "feed-signature"
            : null;
      const object = plan.objects.find((item) =>
        stableKind ? item.kind === stableKind : item.public_url === url,
      );
      const bytes = publicBytes.get(object.public_url);
      const responseHeaders = {
        "Content-Length": String(bytes.length),
        "Content-Type": object.headers["Content-Type"],
        "Content-Disposition": object.headers["Content-Disposition"],
        "Cache-Control": ["feed", "feed-signature"].includes(object.kind)
          ? "no-store"
          : object.headers["Cache-Control"],
      };
      if (["feed", "feed-signature"].includes(object.kind)) {
        responseHeaders["X-PatchTray-Feed-Id"] = plan.feed_id;
      }
      return new Response(bytes, { status: 200, headers: responseHeaders });
    };
    assert.deepEqual(await verifyPublication(plan, { fetchImpl: publicFetch, stable: true }), {
      version: plan.version,
      feedId: plan.feed_id,
    });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
