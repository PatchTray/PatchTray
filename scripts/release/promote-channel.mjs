import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import {
  normalizeVersion,
  parseArgs,
  requiredArg,
} from "./release-utils.mjs";
import { decodeTauriSignature } from "./tauri-signature-utils.mjs";

const ACCOUNT_ID = "bbf40503411bd5303c04e14eb32ef814";
const BROKER_ORIGIN = "https://release-auth.patchtray.io";
const DOWNLOAD_ORIGIN = "https://download.patchtray.io";
const R2_ENDPOINT = `https://${ACCOUNT_ID}.r2.cloudflarestorage.com`;
const RELEASES_BUCKET = "patchtray-releases-production";
const CHANNELS_BUCKET = "patchtray-channels-production";
const POINTER_KEY = "stable/v1.json";
const ACTIONS = ["PutObject", "HeadObject", "GetObject"];
const SHA256 = /^[a-f0-9]{64}$/;
const COMMIT_SHA = /^[a-f0-9]{40}$/;
const RUN_ID = /^\d{1,20}$/;
const RUN_ATTEMPT = /^[1-9]\d{0,9}$/;
const MAX_POINTER_BYTES = 4 * 1024;
const MAX_MANIFEST_BYTES = 64 * 1024;
const MAX_PAYLOAD_BYTES = 500_000_000;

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
    throw new Error(`${name} has an unexpected schema.`);
  }
}

function wholeSecondUtc(value, name) {
  const milliseconds = Date.parse(value);
  if (
    typeof value !== "string" ||
    !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/.test(value) ||
    !Number.isFinite(milliseconds) ||
    new Date(milliseconds).toISOString().replace(".000Z", "Z") !== value
  ) {
    throw new Error(`${name} must be a valid whole-second RFC 3339 UTC timestamp.`);
  }
  return value;
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

function canonicalJson(value) {
  return Buffer.from(`${JSON.stringify(value, null, 2)}\n`, "utf8");
}

function validateProvenance(value) {
  exactKeys(
    value,
    ["source_repository", "source_commit", "github_run_id", "github_run_attempt"],
    "Pointer provenance",
  );
  if (value.source_repository !== "PatchTray/PatchTray-Source") {
    throw new Error("Pointer provenance has the wrong source repository.");
  }
  if (!COMMIT_SHA.test(value.source_commit)) {
    throw new Error("Pointer provenance requires a full lowercase source commit.");
  }
  if (!RUN_ID.test(value.github_run_id)) {
    throw new Error("Pointer provenance has an invalid GitHub run ID.");
  }
  if (
    !Number.isSafeInteger(value.github_run_attempt) ||
    value.github_run_attempt < 1 ||
    !RUN_ATTEMPT.test(String(value.github_run_attempt))
  ) {
    throw new Error("Pointer provenance has an invalid GitHub run attempt.");
  }
}

export function validatePointer(pointer) {
  exactKeys(
    pointer,
    [
      "schema_version",
      "channel",
      "feed_id",
      "version",
      "promoted_at",
      "source_repository",
      "source_commit",
      "github_run_id",
      "github_run_attempt",
    ],
    "Stable channel pointer",
  );
  if (pointer.schema_version !== 1 || pointer.channel !== "stable") {
    throw new Error("Stable channel pointer has the wrong schema version or channel.");
  }
  if (!SHA256.test(pointer.feed_id)) {
    throw new Error("Stable channel pointer has an invalid feed ID.");
  }
  normalizeVersion(pointer.version, { stableOnly: true });
  wholeSecondUtc(pointer.promoted_at, "promoted_at");
  validateProvenance({
    source_repository: pointer.source_repository,
    source_commit: pointer.source_commit,
    github_run_id: pointer.github_run_id,
    github_run_attempt: pointer.github_run_attempt,
  });
  if (canonicalJson(pointer).length > MAX_POINTER_BYTES) {
    throw new Error("Stable channel pointer exceeds 4 KiB.");
  }
  return pointer;
}

export function validateManifest(manifest) {
  exactKeys(
    manifest,
    [
      "schema_version",
      "channel",
      "published_at",
      "expires_at",
      "minimum_launcher_version",
      "payload",
    ],
    "Installer manifest",
  );
  exactKeys(
    manifest.payload,
    ["architecture", "version", "url", "size", "sha256", "updater_signature"],
    "Installer manifest payload",
  );
  if (
    manifest.schema_version !== 1 ||
    manifest.channel !== "stable" ||
    manifest.payload.architecture !== "x86_64"
  ) {
    throw new Error("Installer manifest has the wrong schema, channel, or architecture.");
  }
  wholeSecondUtc(manifest.published_at, "published_at");
  wholeSecondUtc(manifest.expires_at, "expires_at");
  const lifetime = Date.parse(manifest.expires_at) - Date.parse(manifest.published_at);
  if (lifetime <= 0 || lifetime > 92 * 24 * 60 * 60 * 1000) {
    throw new Error("Installer manifest has an invalid validity window.");
  }
  normalizeVersion(manifest.minimum_launcher_version, { stableOnly: true });
  const version = normalizeVersion(manifest.payload.version, { stableOnly: true });
  if (!SHA256.test(manifest.payload.sha256)) {
    throw new Error("Installer manifest payload has an invalid SHA-256.");
  }
  if (
    !Number.isSafeInteger(manifest.payload.size) ||
    manifest.payload.size < 1 ||
    manifest.payload.size > MAX_PAYLOAD_BYTES
  ) {
    throw new Error("Installer manifest payload has an invalid size.");
  }
  if (
    typeof manifest.payload.updater_signature !== "string" ||
    manifest.payload.updater_signature.length < 1 ||
    manifest.payload.updater_signature.length > 8192 ||
    !/^[A-Za-z0-9+/]+={0,2}$/.test(manifest.payload.updater_signature)
  ) {
    throw new Error("Installer manifest payload has an invalid updater signature.");
  }
  decodeTauriSignature(manifest.payload.updater_signature);
  const expectedUrl = `${DOWNLOAD_ORIGIN}/releases/${version}/${manifest.payload.sha256}/PatchTraySetup.exe`;
  if (manifest.payload.url !== expectedUrl) {
    throw new Error("Installer manifest payload URL is not the approved content-addressed URL.");
  }
  return manifest;
}

function stableVersionParts(version) {
  normalizeVersion(version, { stableOnly: true });
  return version.split(".").map(BigInt);
}

function compareVersions(left, right) {
  const a = stableVersionParts(left);
  const b = stableVersionParts(right);
  for (let index = 0; index < 3; index += 1) {
    if (a[index] < b[index]) return -1;
    if (a[index] > b[index]) return 1;
  }
  return 0;
}

function payloadTuple(manifest) {
  const payload = validateManifest(manifest).payload;
  return [
    payload.url,
    payload.size,
    payload.sha256,
    payload.updater_signature,
    payload.version,
  ];
}

function workflowIdentity(mode, version, initialBootstrap) {
  if (initialBootstrap) {
    return "PatchTray/PatchTray-Source/.github/workflows/bootstrap-installer-stable.yml@refs/heads/main";
  }
  const workflow =
    mode === "release"
      ? "publish-installer-r2-reusable.yml"
      : "refresh-installer-feed-reusable.yml";
  const ref = mode === "release" ? `refs/tags/v${version}` : "refs/heads/main";
  return `PatchTray/PatchTray-Source/.github/workflows/${workflow}@${ref}`;
}

export function assertPromotionAllowed({
  mode,
  currentPointer,
  currentManifest,
  candidateManifest,
  initialBootstrap = false,
}) {
  if (mode !== "release" && mode !== "refresh") {
    throw new Error("Promotion mode must be release or refresh.");
  }
  validateManifest(candidateManifest);
  if (!currentPointer) {
    if (mode === "release" && initialBootstrap) return "initial-bootstrap";
    throw new Error(
      "The initial stable pointer requires the separately approved bootstrap procedure.",
    );
  }
  if (initialBootstrap) {
    throw new Error("Initial bootstrap is allowed only when the stable pointer is absent.");
  }
  validatePointer(currentPointer);

  if (mode === "release") {
    if (compareVersions(candidateManifest.payload.version, currentPointer.version) <= 0) {
      throw new Error("A normal release must be strictly newer than the stable pointer.");
    }
    return "strict-version-increase";
  }

  if (!currentManifest) {
    throw new Error("A feed refresh requires the current stable manifest.");
  }
  if (
    candidateManifest.payload.version !== currentPointer.version ||
    JSON.stringify(payloadTuple(candidateManifest)) !==
      JSON.stringify(payloadTuple(currentManifest))
  ) {
    throw new Error("A feed refresh must preserve the exact version and payload tuple.");
  }
  return "identical-payload-refresh";
}

export function provenanceFromEnvironment(
  environment,
  mode,
  version,
  initialBootstrap = false,
) {
  const value = {
    source_repository: environment.GITHUB_REPOSITORY,
    source_commit: environment.GITHUB_SHA,
    github_run_id: environment.GITHUB_RUN_ID,
    github_run_attempt: Number(environment.GITHUB_RUN_ATTEMPT),
  };
  validateProvenance(value);
  const expectedRef =
    mode === "release" && !initialBootstrap
      ? `refs/tags/v${version}`
      : "refs/heads/main";
  const expectedType = mode === "release" && !initialBootstrap ? "tag" : "branch";
  const allowedEvents = initialBootstrap
    ? ["workflow_dispatch"]
    : mode === "release"
      ? ["push"]
      : ["schedule", "workflow_dispatch"];
  if (
    environment.GITHUB_REF !== expectedRef ||
    environment.GITHUB_REF_TYPE !== expectedType ||
    !allowedEvents.includes(environment.GITHUB_EVENT_NAME)
  ) {
    throw new Error("GitHub event/ref provenance is not authorized for this promotion mode.");
  }
  if (!RUN_ID.test(environment.GITHUB_ACTOR_ID ?? "")) {
    throw new Error("GITHUB_ACTOR_ID must be an immutable numeric actor ID.");
  }
  return value;
}

async function readBoundedFile(filePath, maximum) {
  const bytes = await readFile(filePath);
  if (bytes.length < 1 || bytes.length > maximum) {
    throw new Error(`${filePath} must be between 1 and ${maximum} bytes.`);
  }
  return bytes;
}

function parseExactJson(bytes, name) {
  if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) {
    throw new Error(`${name} must not contain a UTF-8 BOM.`);
  }
  const text = bytes.toString("utf8");
  if (text.includes("\r") || !text.endsWith("\n") || text.endsWith("\n\n")) {
    throw new Error(`${name} must use LF and exactly one trailing newline.`);
  }
  return JSON.parse(text);
}

async function responseBytes(body, maximum, name) {
  if (!body) throw new Error(`${name} omitted its body.`);
  const bytes = Buffer.from(await body.transformToByteArray());
  if (bytes.length < 1 || bytes.length > maximum) {
    throw new Error(`${name} has an invalid size.`);
  }
  return bytes;
}

function httpStatus(error) {
  return error?.$metadata?.httpStatusCode ?? error?.statusCode ?? error?.status;
}

async function githubOidcToken(environment) {
  const requestUrl = environment.ACTIONS_ID_TOKEN_REQUEST_URL;
  const requestToken = environment.ACTIONS_ID_TOKEN_REQUEST_TOKEN;
  if (!requestUrl || !requestToken) {
    throw new Error("GitHub OIDC request variables are unavailable.");
  }
  const separator = requestUrl.includes("?") ? "&" : "?";
  const response = await fetch(
    `${requestUrl}${separator}audience=${encodeURIComponent(BROKER_ORIGIN)}`,
    { headers: { Authorization: `bearer ${requestToken}` } },
  );
  if (!response.ok) throw new Error(`GitHub OIDC request failed with ${response.status}.`);
  const body = await response.json();
  if (typeof body.value !== "string" || body.value.length < 32) {
    throw new Error("GitHub OIDC response did not contain a token.");
  }
  console.log(`::add-mask::${body.value}`);
  return body.value;
}

async function mintSession(oidcToken, request) {
  const response = await fetch(`${BROKER_ORIGIN}/v1/r2-credentials`, {
    method: "POST",
    headers: {
      Authorization: `Bearer ${oidcToken}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify(request),
  });
  if (!response.ok) {
    throw new Error(`Credential broker denied ${request.role} with ${response.status}.`);
  }
  const session = await response.json();
  for (const name of ["access_key_id", "secret_access_key", "session_token"]) {
    if (
      typeof session[name] !== "string" ||
      session[name].length < 3 ||
      session[name].length > 16_384 ||
      /[\x00-\x1f\x7f]/.test(session[name])
    ) {
      throw new Error(`Credential broker omitted ${name}.`);
    }
    console.log(`::add-mask::${session[name]}`);
  }
  if (
    session.bucket !== request.bucket ||
    session.ttl_seconds !== request.ttl_seconds ||
    JSON.stringify(session.actions) !== JSON.stringify(ACTIONS) ||
    JSON.stringify(session.permitted_paths) !== JSON.stringify(request.paths) ||
    !Number.isFinite(Date.parse(session.expiration)) ||
    Date.parse(session.expiration) - Date.now() < 120_000
  ) {
    throw new Error(`Credential broker returned an invalid ${request.role} session.`);
  }
  return session;
}

function s3Credentials(session) {
  return {
    accessKeyId: session.access_key_id,
    secretAccessKey: session.secret_access_key,
    sessionToken: session.session_token,
  };
}

async function fetchCurrentManifest(feedId) {
  const response = await fetch(
    `${DOWNLOAD_ORIGIN}/installer/v1/feeds/${feedId}/manifest.json`,
    { headers: { "Cache-Control": "no-cache" } },
  );
  if (!response.ok || response.headers.get("x-patchtray-feed-id") !== feedId) {
    throw new Error(`Current stable feed could not be resolved exactly (${response.status}).`);
  }
  const declared = Number(response.headers.get("content-length"));
  if (declared > MAX_MANIFEST_BYTES) throw new Error("Current stable feed exceeds 64 KiB.");
  const bytes = Buffer.from(await response.arrayBuffer());
  if (bytes.length < 1 || bytes.length > MAX_MANIFEST_BYTES || sha256(bytes) !== feedId) {
    throw new Error("Current stable feed bytes do not match its feed ID.");
  }
  return parseExactJson(bytes, "Current stable feed");
}

export async function promoteChannel({
  mode,
  candidateManifestPath,
  promotedAt,
  initialBootstrap = false,
  sourceCommit,
  sourceRunId,
  sourceRunAttempt,
  environment = process.env,
}) {
  const manifestBytes = await readBoundedFile(candidateManifestPath, MAX_MANIFEST_BYTES);
  const candidateManifest = validateManifest(
    parseExactJson(manifestBytes, "Candidate installer manifest"),
  );
  const feedId = sha256(manifestBytes);
  const version = candidateManifest.payload.version;
  const ceremonyProvenance = provenanceFromEnvironment(
    environment,
    mode,
    version,
    initialBootstrap,
  );
  const sourceProvenance = initialBootstrap
    ? {
        source_repository: "PatchTray/PatchTray-Source",
        source_commit: sourceCommit,
        github_run_id: sourceRunId,
        github_run_attempt: Number(sourceRunAttempt),
      }
    : ceremonyProvenance;
  validateProvenance(sourceProvenance);
  wholeSecondUtc(promotedAt, "promoted_at");

  const pointer = validatePointer({
    schema_version: 1,
    channel: "stable",
    feed_id: feedId,
    version,
    promoted_at: promotedAt,
    ...sourceProvenance,
  });
  const pointerBytes = canonicalJson(pointer);
  const compactTime = promotedAt.replaceAll(":", "");
  const promotionKey = `records/promotions/stable/v1/${compactTime}-${feedId}-${ceremonyProvenance.github_run_id}.json`;
  const bootstrap = initialBootstrap
    ? {
        version,
        feed_id: feedId,
        source_run_id: sourceProvenance.github_run_id,
        source_run_attempt: sourceProvenance.github_run_attempt,
        source_commit: sourceProvenance.source_commit,
      }
    : undefined;

  const oidcToken = await githubOidcToken(environment);
  const channelRequest = {
    role: "channel-promotion",
    bucket: CHANNELS_BUCKET,
    ttl_seconds: 300,
    actions: ACTIONS,
    paths: { prefixPaths: [], objectPaths: [POINTER_KEY] },
    ...(bootstrap ? { bootstrap } : {}),
  };
  const recordRequest = {
    role: "promotion-record",
    bucket: RELEASES_BUCKET,
    ttl_seconds: 300,
    actions: ACTIONS,
    paths: { prefixPaths: [], objectPaths: [promotionKey] },
    promotion_record_key: promotionKey,
    ...(bootstrap ? { bootstrap } : {}),
  };
  const [channelSession, recordSession] = await Promise.all([
    mintSession(oidcToken, channelRequest),
    mintSession(oidcToken, recordRequest),
  ]);

  const { GetObjectCommand, PutObjectCommand, S3Client } = await import(
    "@aws-sdk/client-s3"
  );
  const clientOptions = {
    endpoint: R2_ENDPOINT,
    region: "auto",
    forcePathStyle: true,
    maxAttempts: 3,
  };
  const channelClient = new S3Client({
    ...clientOptions,
    credentials: s3Credentials(channelSession),
  });
  const recordClient = new S3Client({
    ...clientOptions,
    credentials: s3Credentials(recordSession),
  });

  let currentPointer = null;
  let currentEtag = null;
  try {
    const current = await channelClient.send(
      new GetObjectCommand({ Bucket: CHANNELS_BUCKET, Key: POINTER_KEY }),
    );
    currentEtag = current.ETag;
    if (
      typeof currentEtag !== "string" ||
      currentEtag.length < 1 ||
      currentEtag.length > 256 ||
      /[\x00-\x20\x7f]/.test(currentEtag)
    ) {
      throw new Error("Current stable pointer has an invalid ETag.");
    }
    const currentBytes = await responseBytes(
      current.Body,
      MAX_POINTER_BYTES,
      "Current stable pointer",
    );
    currentPointer = validatePointer(parseExactJson(currentBytes, "Current stable pointer"));
  } catch (error) {
    if (httpStatus(error) !== 404) throw error;
  }

  const currentManifest =
    mode === "refresh" && currentPointer
      ? validateManifest(await fetchCurrentManifest(currentPointer.feed_id))
      : null;
  const monotonicResult = assertPromotionAllowed({
    mode,
    currentPointer,
    currentManifest,
    candidateManifest,
    initialBootstrap,
  });

  const record = {
    schema_version: 1,
    channel: "stable",
    previous_etag: currentEtag,
    previous_feed_id: currentPointer?.feed_id ?? null,
    new_pointer_sha256: sha256(pointerBytes),
    new_pointer: pointer,
    actor: {
      github_actor: environment.GITHUB_ACTOR,
      github_actor_id: environment.GITHUB_ACTOR_ID,
    },
    workflow_identity: workflowIdentity(mode, version, initialBootstrap),
    ...(initialBootstrap ? { ceremony_provenance: ceremonyProvenance } : {}),
    recorded_at: promotedAt,
    verification_results: {
      candidate_manifest_sha256: feedId,
      candidate_manifest_size: manifestBytes.length,
      monotonic_rule: monotonicResult,
    },
  };
  if (
    typeof record.actor.github_actor !== "string" ||
    !/^[A-Za-z0-9-]{1,39}$/.test(record.actor.github_actor)
  ) {
    throw new Error("GITHUB_ACTOR has an invalid value.");
  }
  const recordBytes = canonicalJson(record);
  try {
    await recordClient.send(
      new PutObjectCommand({
        Bucket: RELEASES_BUCKET,
        Key: promotionKey,
        Body: recordBytes,
        ContentLength: recordBytes.length,
        ContentType: "application/json; charset=utf-8",
        CacheControl: "public, max-age=31536000, immutable",
        ContentDisposition: 'inline; filename="promotion-record.json"',
        IfNoneMatch: "*",
        Metadata: {
          sha256: sha256(recordBytes),
          "github-run-id": ceremonyProvenance.github_run_id,
          "github-run-attempt": String(ceremonyProvenance.github_run_attempt),
        },
      }),
    );
  } catch (error) {
    if (httpStatus(error) === 412) {
      throw new Error("Promotion record already exists; stop and inspect the concurrent publisher.");
    }
    throw error;
  }
  const storedRecord = await recordClient.send(
    new GetObjectCommand({ Bucket: RELEASES_BUCKET, Key: promotionKey }),
  );
  if (
    !Buffer.from(await responseBytes(storedRecord.Body, 64 * 1024, "Promotion record")).equals(
      recordBytes,
    )
  ) {
    throw new Error("Stored promotion record differs from the exact local bytes.");
  }

  try {
    await channelClient.send(
      new PutObjectCommand({
        Bucket: CHANNELS_BUCKET,
        Key: POINTER_KEY,
        Body: pointerBytes,
        ContentLength: pointerBytes.length,
        ContentType: "application/json; charset=utf-8",
        CacheControl: "no-store",
        Metadata: {
          sha256: sha256(pointerBytes),
          "github-run-id": sourceProvenance.github_run_id,
          "github-run-attempt": String(sourceProvenance.github_run_attempt),
        },
        ...(currentEtag ? { IfMatch: currentEtag } : { IfNoneMatch: "*" }),
      }),
    );
  } catch (error) {
    if (httpStatus(error) === 412) {
      throw new Error("Stable pointer changed concurrently; stop and inspect the new current pointer.");
    }
    throw error;
  }

  return { feedId, pointer, promotionKey };
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const allowed = new Set([
    "mode",
    "candidate-manifest",
    "promoted-at",
    "initial-bootstrap",
    "source-commit",
    "source-run-id",
    "source-run-attempt",
  ]);
  if ([...args.keys()].some((key) => !allowed.has(key))) {
    throw new Error("Unexpected promote-channel argument.");
  }
  const initialBootstrap = args.get("initial-bootstrap") ?? "false";
  if (initialBootstrap !== "true" && initialBootstrap !== "false") {
    throw new Error("initial-bootstrap must be true or false.");
  }
  const sourceArgs = ["source-commit", "source-run-id", "source-run-attempt"];
  if (
    sourceArgs.some((name) => args.has(name)) !==
    sourceArgs.every((name) => args.has(name))
  ) {
    throw new Error("Bootstrap source provenance must be supplied completely.");
  }
  if (initialBootstrap === "true" !== sourceArgs.every((name) => args.has(name))) {
    throw new Error("Bootstrap source provenance is allowed only for initial bootstrap.");
  }
  const promotedAt =
    args.get("promoted-at") ?? new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
  const result = await promoteChannel({
    mode: requiredArg(args, "mode"),
    candidateManifestPath: path.resolve(requiredArg(args, "candidate-manifest")),
    promotedAt,
    initialBootstrap: initialBootstrap === "true",
    sourceCommit: args.get("source-commit"),
    sourceRunId: args.get("source-run-id"),
    sourceRunAttempt: args.get("source-run-attempt"),
  });
  console.log(`feed_id=${result.feedId}`);
  console.log(`promotion_record_key=${result.promotionKey}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
