import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { readFile, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { TextDecoder } from "node:util";
import {
  normalizeVersion,
  parseArgs,
  requiredArg,
} from "./release-utils.mjs";
import { decodeTauriSignature } from "./tauri-signature-utils.mjs";

export const RELEASE_BUCKET = "patchtray-releases-production";
export const R2_ENDPOINT =
  "https://bbf40503411bd5303c04e14eb32ef814.r2.cloudflarestorage.com";
export const BROKER_ORIGIN = "https://release-auth.patchtray.io";

const DOWNLOAD_ORIGIN = "https://download.patchtray.io";
const ACTIONS = ["PutObject", "HeadObject", "GetObject"];
const IMMUTABLE_CACHE = "public, max-age=31536000, immutable";
const SHA256 = /^[a-f0-9]{64}$/;
const RUN_ID = /^\d{1,20}$/;
const RUN_ATTEMPT = /^[1-9]\d{0,9}$/;
const MAX_PAYLOAD_BYTES = 500_000_000;
const RELEASE_KINDS = [
  "bundle",
  "updater-signature",
  "msi",
  "feed",
  "feed-signature",
  "release-record",
];
const REFRESH_KINDS = ["feed", "feed-signature"];
const MAX_SIZES = {
  bundle: MAX_PAYLOAD_BYTES,
  "updater-signature": 8192,
  msi: MAX_PAYLOAD_BYTES,
  feed: 64 * 1024,
  "feed-signature": 8192,
  "release-record": 1024 * 1024,
};

function exactKeys(value, expected, name) {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`${name} must be an object.`);
  }
  const actual = Object.keys(value).sort();
  const wanted = [...expected].sort();
  if (
    actual.length !== wanted.length ||
    !actual.every((key, index) => key === wanted[index])
  ) {
    throw new Error(`${name} has an unexpected shape.`);
  }
}

function safeInteger(value, name, maximum = Number.MAX_SAFE_INTEGER) {
  if (!Number.isSafeInteger(value) || value < 1 || value > maximum) {
    throw new Error(`${name} is outside its allowed size.`);
  }
}

export async function hashFile(filePath) {
  const details = await stat(filePath);
  if (!details.isFile()) throw new Error(`Not a file: ${filePath}`);
  safeInteger(details.size, filePath);
  const digest = createHash("sha256");
  for await (const chunk of createReadStream(filePath)) digest.update(chunk);
  return { size: details.size, sha256: digest.digest("hex") };
}

function assertFileName(filePath, expected, option) {
  if (path.basename(filePath) !== expected) {
    throw new Error(`${option} must name ${expected}.`);
  }
}

function validateFeedSignature(bytes) {
  if (bytes.length === 0 || bytes.length > 8192) {
    throw new Error("Feed signature must be between 1 byte and 8 KiB.");
  }
  let text;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    throw new Error("Feed signature must be valid UTF-8.");
  }
  if (text.includes("\r") || !text.endsWith("\n")) {
    throw new Error("Feed signature must use LF and one trailing newline.");
  }
  const lines = text.slice(0, -1).split("\n");
  if (
    lines.length !== 4 ||
    !lines[0].startsWith("untrusted comment:") ||
    !lines[2].startsWith("trusted comment:") ||
    !/^[A-Za-z0-9+/]+={0,2}$/.test(lines[1]) ||
    !/^[A-Za-z0-9+/]+={0,2}$/.test(lines[3])
  ) {
    throw new Error("Feed signature must be a four-line Minisign envelope.");
  }
  const forbidden = /[\x00-\x08\x0a-\x1f\x7f]/;
  if (
    forbidden.test(lines[0]) ||
    forbidden.test(lines[1]) ||
    forbidden.test(lines[2]) ||
    forbidden.test(lines[3]) ||
    lines[0].includes("\t") ||
    lines[1].includes("\t") ||
    lines[3].includes("\t")
  ) {
    throw new Error("Feed signature contains forbidden control characters.");
  }
}

function headers(kind, version) {
  const fixed = {
    bundle: [
      "application/vnd.microsoft.portable-executable",
      'attachment; filename="PatchTraySetup.exe"',
    ],
    "updater-signature": [
      "text/plain; charset=utf-8",
      'attachment; filename="PatchTraySetup.exe.sig"',
    ],
    msi: [
      "application/x-msi",
      `attachment; filename="PatchTray_${version}_x64_en-US.msi"`,
    ],
    feed: [
      "application/json; charset=utf-8",
      'inline; filename="manifest.json"',
    ],
    "feed-signature": [
      "text/plain; charset=utf-8",
      'inline; filename="manifest.json.sig"',
    ],
    "release-record": [
      "application/json; charset=utf-8",
      'inline; filename="release-record.json"',
    ],
  }[kind];
  return {
    "Content-Type": fixed[0],
    "Cache-Control": IMMUTABLE_CACHE,
    "Content-Disposition": fixed[1],
  };
}

function target(kind, version, hashes) {
  const bundlePrefix = `releases/${version}/${hashes.bundle}/`;
  const feedPrefix = `feeds/v1/${hashes.feed}/`;
  switch (kind) {
    case "bundle":
      return `${bundlePrefix}PatchTraySetup.exe`;
    case "updater-signature":
      return `${bundlePrefix}PatchTraySetup.exe.sig`;
    case "msi":
      return `releases/${version}/msi/${hashes.msi}/PatchTray_${version}_x64_en-US.msi`;
    case "feed":
      return `${feedPrefix}manifest.json`;
    case "feed-signature":
      return `${feedPrefix}manifest.json.sig`;
    case "release-record":
      return `records/releases/${version}/${hashes.record}/release-record.json`;
  }
}

function publicUrl(kind, key) {
  if (kind === "release-record") return null;
  if (["feed", "feed-signature"].includes(kind)) {
    return `${DOWNLOAD_ORIGIN}/${key.replace(
      /^feeds\/v1\//,
      "installer/v1/feeds/",
    )}`;
  }
  return `${DOWNLOAD_ORIGIN}/${key}`;
}

function artifact(kind, source, version, hashes, runId, runAttempt, facts) {
  const { size, sha256 } = facts;
  if (["bundle", "msi"].includes(kind) && size > MAX_PAYLOAD_BYTES) {
    throw new Error(`${path.basename(source)} exceeds ${MAX_PAYLOAD_BYTES} bytes.`);
  }
  const key = target(kind, version, hashes);
  return {
    kind,
    source: path.resolve(source),
    bucket: RELEASE_BUCKET,
    key,
    size,
    sha256,
    headers: { ...headers(kind, version), "Content-Length": String(size) },
    metadata: {
      sha256,
      "release-version": version,
      "github-run-id": runId,
      "github-run-attempt": runAttempt,
    },
    public_url: publicUrl(kind, key),
  };
}

export async function createPublicationPlan({
  version: versionInput,
  bundlePath,
  updaterSignaturePath,
  msiPath,
  feedPath,
  feedSignaturePath,
  releaseRecordPath,
  githubRunId,
  githubRunAttempt,
}) {
  const version = normalizeVersion(versionInput, { stableOnly: true });
  if (!RUN_ID.test(githubRunId)) throw new Error("GitHub run ID is invalid.");
  if (!RUN_ATTEMPT.test(githubRunAttempt)) {
    throw new Error("GitHub run attempt is invalid.");
  }

  assertFileName(bundlePath, "PatchTraySetup.exe", "--bundle");
  assertFileName(
    updaterSignaturePath,
    "PatchTraySetup.exe.sig",
    "--updater-signature",
  );
  assertFileName(
    msiPath,
    `PatchTray_${version}_x64_en-US.msi`,
    "--msi",
  );
  assertFileName(feedPath, "installer-manifest-v1.json", "--feed");
  assertFileName(
    feedSignaturePath,
    "installer-manifest-v1.json.sig",
    "--feed-signature",
  );
  assertFileName(releaseRecordPath, "release-record.json", "--release-record");

  const sources = {
    bundle: bundlePath,
    "updater-signature": updaterSignaturePath,
    msi: msiPath,
    feed: feedPath,
    "feed-signature": feedSignaturePath,
    "release-record": releaseRecordPath,
  };
  const facts = Object.fromEntries(
    await Promise.all(
      RELEASE_KINDS.map(async (kind) => [kind, await hashFile(sources[kind])]),
    ),
  );
  const bundle = facts.bundle;
  const updaterSignature = facts["updater-signature"];
  const msi = facts.msi;
  const feed = facts.feed;
  const record = facts["release-record"];
  if (bundle.size > MAX_PAYLOAD_BYTES || msi.size > MAX_PAYLOAD_BYTES) {
    throw new Error(`Release payloads may not exceed ${MAX_PAYLOAD_BYTES} bytes.`);
  }

  const updaterText = await readFile(updaterSignaturePath, "utf8");
  const canonicalUpdaterSignature = Buffer.from(
    decodeTauriSignature(updaterText),
    "utf8",
  ).toString("base64");
  const feedBytes = await readFile(feedPath);
  if (feedBytes.length > 64 * 1024) throw new Error("Feed exceeds 64 KiB.");
  let feedValue;
  try {
    feedValue = JSON.parse(feedBytes.toString("utf8"));
  } catch {
    throw new Error("Feed is not valid JSON.");
  }
  const expectedBundleUrl = `${DOWNLOAD_ORIGIN}/releases/${version}/${bundle.sha256}/PatchTraySetup.exe`;
  if (
    feedValue?.schema_version !== 1 ||
    feedValue.channel !== "stable" ||
    feedValue.payload?.architecture !== "x86_64" ||
    feedValue.payload?.version !== version ||
    feedValue.payload?.url !== expectedBundleUrl ||
    feedValue.payload?.size !== bundle.size ||
    feedValue.payload?.sha256 !== bundle.sha256 ||
    feedValue.payload?.updater_signature !== canonicalUpdaterSignature
  ) {
    throw new Error("Feed does not describe the exact release bundle and updater signature.");
  }
  validateFeedSignature(await readFile(feedSignaturePath));
  let releaseRecord;
  try {
    releaseRecord = JSON.parse(await readFile(releaseRecordPath, "utf8"));
  } catch {
    throw new Error("Release record is not valid JSON.");
  }
  exactKeys(
    releaseRecord,
    [
      "schema_version",
      "version",
      "feed_id",
      "bundle_sha256",
      "updater_signature_sha256",
      "msi_sha256",
      "github_run_id",
      "github_run_attempt",
    ],
    "Release record",
  );
  // Re-running only the failed jobs raises the attempt and keeps the record that
  // an earlier attempt of the same run staged.
  if (
    releaseRecord.schema_version !== 1 ||
    releaseRecord.version !== version ||
    releaseRecord.feed_id !== feed.sha256 ||
    releaseRecord.bundle_sha256 !== bundle.sha256 ||
    releaseRecord.updater_signature_sha256 !== updaterSignature.sha256 ||
    releaseRecord.msi_sha256 !== msi.sha256 ||
    releaseRecord.github_run_id !== githubRunId ||
    !Number.isSafeInteger(releaseRecord.github_run_attempt) ||
    releaseRecord.github_run_attempt < 1 ||
    releaseRecord.github_run_attempt > Number(githubRunAttempt)
  ) {
    throw new Error("Release record does not describe the exact planned release.");
  }

  const hashes = {
    bundle: bundle.sha256,
    msi: msi.sha256,
    feed: feed.sha256,
    record: record.sha256,
  };
  const objects = [];
  for (const kind of RELEASE_KINDS) {
    objects.push(
      artifact(
        kind,
        sources[kind],
        version,
        hashes,
        githubRunId,
        githubRunAttempt,
        facts[kind],
      ),
    );
  }

  const releaseRecordKey = target("release-record", version, hashes);
  const plan = {
    schema_version: 1,
    kind: "release",
    version,
    feed_id: feed.sha256,
    release_record_sha256: record.sha256,
    github_run_id: githubRunId,
    github_run_attempt: Number(githubRunAttempt),
    bucket: RELEASE_BUCKET,
    credential_request: {
      role: "release-objects",
      bucket: RELEASE_BUCKET,
      ttl_seconds: 1200,
      actions: ACTIONS,
      paths: {
        prefixPaths: [`releases/${version}/`, `feeds/v1/${feed.sha256}/`],
        objectPaths: [releaseRecordKey],
      },
      version,
      feed_id: feed.sha256,
      release_record_sha256: record.sha256,
    },
    objects,
  };
  validatePublicationPlan(plan);
  return plan;
}

export async function createRefreshPublicationPlan({
  feedPath,
  feedSignaturePath,
  githubRunId,
  githubRunAttempt,
}) {
  if (!RUN_ID.test(githubRunId)) throw new Error("GitHub run ID is invalid.");
  if (!RUN_ATTEMPT.test(githubRunAttempt)) {
    throw new Error("GitHub run attempt is invalid.");
  }
  assertFileName(feedPath, "installer-manifest-v1.json", "--feed");
  assertFileName(
    feedSignaturePath,
    "installer-manifest-v1.json.sig",
    "--feed-signature",
  );

  const feedBytes = await readFile(feedPath);
  if (feedBytes.length === 0 || feedBytes.length > 64 * 1024) {
    throw new Error("Feed must be between 1 byte and 64 KiB.");
  }
  let feedValue;
  try {
    feedValue = JSON.parse(feedBytes.toString("utf8"));
  } catch {
    throw new Error("Feed is not valid JSON.");
  }
  const version = normalizeVersion(feedValue?.payload?.version, {
    stableOnly: true,
  });
  const payload = feedValue.payload;
  if (
    feedValue.schema_version !== 1 ||
    feedValue.channel !== "stable" ||
    payload.architecture !== "x86_64" ||
    !Number.isSafeInteger(payload.size) ||
    payload.size < 1 ||
    payload.size > MAX_PAYLOAD_BYTES ||
    typeof payload.sha256 !== "string" ||
    !SHA256.test(payload.sha256) ||
    payload.url !==
      `${DOWNLOAD_ORIGIN}/releases/${version}/${payload.sha256}/PatchTraySetup.exe`
  ) {
    throw new Error("Refresh feed does not describe an approved release payload.");
  }
  let decodedUpdaterSignature;
  try {
    decodedUpdaterSignature = decodeTauriSignature(payload.updater_signature);
  } catch {
    throw new Error("Refresh feed contains an invalid updater signature.");
  }
  if (
    typeof payload.updater_signature !== "string" ||
    payload.updater_signature.length > 8192 ||
    Buffer.from(decodedUpdaterSignature, "utf8").toString("base64") !==
      payload.updater_signature
  ) {
    throw new Error("Refresh feed contains a noncanonical updater signature.");
  }
  validateFeedSignature(await readFile(feedSignaturePath));

  const sources = {
    feed: feedPath,
    "feed-signature": feedSignaturePath,
  };
  const facts = Object.fromEntries(
    await Promise.all(
      REFRESH_KINDS.map(async (kind) => [kind, await hashFile(sources[kind])]),
    ),
  );
  const hashes = { feed: facts.feed.sha256 };
  const objects = REFRESH_KINDS.map((kind) =>
    artifact(
      kind,
      sources[kind],
      version,
      hashes,
      githubRunId,
      githubRunAttempt,
      facts[kind],
    ),
  );
  const plan = {
    schema_version: 1,
    kind: "refresh",
    version,
    feed_id: facts.feed.sha256,
    github_run_id: githubRunId,
    github_run_attempt: Number(githubRunAttempt),
    bucket: RELEASE_BUCKET,
    credential_request: {
      role: "feed-refresh-objects",
      bucket: RELEASE_BUCKET,
      ttl_seconds: 600,
      actions: ACTIONS,
      paths: {
        prefixPaths: [`feeds/v1/${facts.feed.sha256}/`],
        objectPaths: [],
      },
      feed_id: facts.feed.sha256,
    },
    objects,
  };
  validatePublicationPlan(plan);
  return plan;
}

export function validatePublicationPlan(plan) {
  if (
    !plan ||
    typeof plan !== "object" ||
    Array.isArray(plan) ||
    !["release", "refresh"].includes(plan.kind)
  ) {
    throw new Error("Publication plan kind must be release or refresh.");
  }
  const release = plan.kind === "release";
  exactKeys(
    plan,
    [
      "schema_version",
      "kind",
      "version",
      "feed_id",
      ...(release ? ["release_record_sha256"] : []),
      "github_run_id",
      "github_run_attempt",
      "bucket",
      "credential_request",
      "objects",
    ],
    "Publication plan",
  );
  if (plan.schema_version !== 1 || plan.bucket !== RELEASE_BUCKET) {
    throw new Error("Publication plan targets an unsupported schema or bucket.");
  }
  const version = normalizeVersion(plan.version, { stableOnly: true });
  if (
    !SHA256.test(plan.feed_id) ||
    (release && !SHA256.test(plan.release_record_sha256))
  ) {
    throw new Error("Publication plan contains an invalid content hash.");
  }
  if (!RUN_ID.test(plan.github_run_id) || !RUN_ATTEMPT.test(String(plan.github_run_attempt))) {
    throw new Error("Publication plan provenance is invalid.");
  }
  const kinds = release ? RELEASE_KINDS : REFRESH_KINDS;
  if (!Array.isArray(plan.objects) || plan.objects.length !== kinds.length) {
    throw new Error(
      `Publication plan must contain the ${release ? "six release" : "two refresh"} objects.`,
    );
  }

  const byKind = new Map();
  for (const [index, object] of plan.objects.entries()) {
    exactKeys(
      object,
      [
        "kind",
        "source",
        "bucket",
        "key",
        "size",
        "sha256",
        "headers",
        "metadata",
        "public_url",
      ],
      "Publication object",
    );
    if (object.kind !== kinds[index] || byKind.has(object.kind)) {
      throw new Error("Publication objects are missing, duplicated, or reordered.");
    }
    if (typeof object.source !== "string" || !path.isAbsolute(object.source)) {
      throw new Error("Publication object source must be an absolute local path.");
    }
    const expectedSourceNames = {
      bundle: "PatchTraySetup.exe",
      "updater-signature": "PatchTraySetup.exe.sig",
      msi: `PatchTray_${version}_x64_en-US.msi`,
      feed: "installer-manifest-v1.json",
      "feed-signature": "installer-manifest-v1.json.sig",
      "release-record": "release-record.json",
    };
    if (path.basename(object.source) !== expectedSourceNames[object.kind]) {
      throw new Error(`Publication object source is invalid for ${object.kind}.`);
    }
    if (object.bucket !== RELEASE_BUCKET || !SHA256.test(object.sha256)) {
      throw new Error("Publication object target or hash is invalid.");
    }
    safeInteger(object.size, object.kind, MAX_SIZES[object.kind]);
    byKind.set(object.kind, object);
  }

  const hashes = {
    feed: plan.feed_id,
    ...(release
      ? {
          bundle: byKind.get("bundle").sha256,
          msi: byKind.get("msi").sha256,
          record: plan.release_record_sha256,
        }
      : {}),
  };
  if (
    byKind.get("feed").sha256 !== hashes.feed ||
    (release && byKind.get("release-record").sha256 !== hashes.record)
  ) {
    throw new Error("Publication plan identifiers do not match object bytes.");
  }

  for (const kind of kinds) {
    const object = byKind.get(kind);
    const expectedKey = target(kind, version, hashes);
    const expectedHeaders = {
      ...headers(kind, version),
      "Content-Length": String(object.size),
    };
    const expectedMetadata = {
      sha256: object.sha256,
      "release-version": version,
      "github-run-id": plan.github_run_id,
      "github-run-attempt": String(plan.github_run_attempt),
    };
    exactKeys(object.headers, Object.keys(expectedHeaders), "Object headers");
    exactKeys(object.metadata, Object.keys(expectedMetadata), "Object metadata");
    if (
      object.key !== expectedKey ||
      object.public_url !== publicUrl(kind, expectedKey) ||
      JSON.stringify(object.headers) !== JSON.stringify(expectedHeaders) ||
      JSON.stringify(object.metadata) !== JSON.stringify(expectedMetadata)
    ) {
      throw new Error(`Publication plan contains an unapproved ${kind} target.`);
    }
  }

  const expectedRequest = release
    ? {
        role: "release-objects",
        bucket: RELEASE_BUCKET,
        ttl_seconds: 1200,
        actions: ACTIONS,
        paths: {
          prefixPaths: [`releases/${version}/`, `feeds/v1/${hashes.feed}/`],
          objectPaths: [target("release-record", version, hashes)],
        },
        version,
        feed_id: hashes.feed,
        release_record_sha256: hashes.record,
      }
    : {
        role: "feed-refresh-objects",
        bucket: RELEASE_BUCKET,
        ttl_seconds: 600,
        actions: ACTIONS,
        paths: {
          prefixPaths: [`feeds/v1/${hashes.feed}/`],
          objectPaths: [],
        },
        feed_id: hashes.feed,
      };
  if (JSON.stringify(plan.credential_request) !== JSON.stringify(expectedRequest)) {
    throw new Error("Publication plan requests an unapproved credential scope.");
  }
  return plan;
}

export async function readPublicationPlan(planPath) {
  let plan;
  try {
    plan = JSON.parse(await readFile(planPath, "utf8"));
  } catch {
    throw new Error("Publication plan is not valid JSON.");
  }
  return validatePublicationPlan(plan);
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const kind = requiredArg(args, "kind");
  const expectedArgs =
    kind === "release"
      ? [
          "kind",
          "version",
          "bundle",
          "updater-signature",
          "msi",
          "feed",
          "feed-signature",
          "release-record",
          "github-run-id",
          "github-run-attempt",
          "output",
        ]
      : kind === "refresh"
        ? [
            "kind",
            "feed",
            "feed-signature",
            "github-run-id",
            "github-run-attempt",
            "output",
          ]
        : null;
  if (
    !expectedArgs ||
    args.size !== expectedArgs.length ||
    !expectedArgs.every((name) => args.has(name))
  ) {
    throw new Error(`Unexpected or missing arguments for --kind ${kind}.`);
  }
  const outputPath = path.resolve(requiredArg(args, "output"));
  assertFileName(outputPath, "r2-publication-plan.json", "--output");
  const common = {
    feedPath: path.resolve(requiredArg(args, "feed")),
    feedSignaturePath: path.resolve(requiredArg(args, "feed-signature")),
    githubRunId: requiredArg(args, "github-run-id"),
    githubRunAttempt: requiredArg(args, "github-run-attempt"),
  };
  const plan =
    kind === "release"
      ? await createPublicationPlan({
          ...common,
          version: requiredArg(args, "version"),
          bundlePath: path.resolve(requiredArg(args, "bundle")),
          updaterSignaturePath: path.resolve(
            requiredArg(args, "updater-signature"),
          ),
          msiPath: path.resolve(requiredArg(args, "msi")),
          releaseRecordPath: path.resolve(requiredArg(args, "release-record")),
        })
      : await createRefreshPublicationPlan(common);
  await writeFile(outputPath, `${JSON.stringify(plan, null, 2)}\n`, { flag: "wx" });
  console.log(`publication_plan=${outputPath}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
