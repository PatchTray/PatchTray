import {
  DeleteObjectCommand,
  GetObjectCommand,
  HeadObjectCommand,
  ListObjectsV2Command,
  PutObjectCommand,
  S3Client,
} from "@aws-sdk/client-s3";
import { createHash } from "node:crypto";

const ACCOUNT_ID = "bbf40503411bd5303c04e14eb32ef814";
const BROKER = "https://release-auth-staging.patchtray.io";
const DOWNLOAD = "https://download-staging.patchtray.io";
const ENDPOINT = `https://${ACCOUNT_ID}.r2.cloudflarestorage.com`;
const ACTIONS = ["PutObject", "HeadObject", "GetObject"];
const RUN_ID = requireDigits("GITHUB_RUN_ID");
const RUN_ATTEMPT = requireDigits("GITHUB_RUN_ATTEMPT");
const SHA = process.env.GITHUB_SHA;
if (!/^[a-f0-9]{40}$/.test(SHA ?? "")) throw new Error("GITHUB_SHA must be a full lowercase commit SHA.");

const releaseBucket = "patchtray-releases-staging";
const channelBucket = "patchtray-channels-staging";
const launcherBucket = "patchtray-launcher-staging";
const version = "0.0.0";
const launcherBytes = bytes("PatchTray Phase 0 staging launcher fixture\n");
const launcherSha = sha256(launcherBytes);
const noticesBytes = bytes("PatchTray Phase 0 staging launcher notices\n");
const noticesSha = sha256(noticesBytes);
if (launcherSha !== "86d1eb13752a362434fddbe008005c1d95c0b0dc5dd752245b43ec9bd0aaa827") {
  throw new Error("The reviewed staging launcher fixture changed.");
}
const bundleBytes = bytes(`PatchTray Phase 0 staging bundle ${RUN_ID}/${RUN_ATTEMPT}\n`);
const bundleSha = sha256(bundleBytes);
const bundleKey = `releases/${version}/${bundleSha}/PatchTraySetup.exe`;
const bundleUrl = `${DOWNLOAD}/${bundleKey}`;
const manifestBytes = bytes(`${JSON.stringify({
  schema_version: 1,
  version,
  url: bundleUrl,
  size: bundleBytes.length,
  sha256: bundleSha,
  generated_for: "phase0-staging-proof",
})}\n`);
const feedId = sha256(manifestBytes);
const signatureBytes = bytes(`untrusted-phase0-fixture:${feedId}\n`);
const releaseRecordBytes = bytes(`${JSON.stringify({
  schema_version: 1,
  version,
  feed_id: feedId,
  bundle_sha256: bundleSha,
  github_run_id: RUN_ID,
  github_run_attempt: Number(RUN_ATTEMPT),
})}\n`);
const releaseRecordSha = sha256(releaseRecordBytes);
const releaseRecordKey = `records/releases/${version}/${releaseRecordSha}/release-record.json`;
const manifestKey = `feeds/v1/${feedId}/manifest.json`;
const signatureKey = `${manifestKey}.sig`;

const oidcToken = await getOidcToken(`${BROKER}`);

const releaseRequest = {
  role: "release-objects",
  bucket: releaseBucket,
  ttl_seconds: 1200,
  actions: ACTIONS,
  paths: {
    prefixPaths: [`releases/${version}/`, `feeds/v1/${feedId}/`],
    objectPaths: [releaseRecordKey],
  },
  version,
  feed_id: feedId,
  release_record_sha256: releaseRecordSha,
};
const releaseSession = await mint(releaseRequest);
const releaseClient = s3(releaseSession);
await putImmutable(releaseClient, releaseBucket, bundleKey, bundleBytes, {
  contentType: "application/vnd.microsoft.portable-executable",
  disposition: 'attachment; filename="PatchTraySetup.exe"',
  sha: bundleSha,
  version,
});
await putImmutable(releaseClient, releaseBucket, manifestKey, manifestBytes, {
  contentType: "application/json; charset=utf-8",
  disposition: 'inline; filename="manifest.json"',
  sha: feedId,
  version,
});
await putImmutable(releaseClient, releaseBucket, signatureKey, signatureBytes, {
  contentType: "text/plain; charset=utf-8",
  disposition: 'inline; filename="manifest.json.sig"',
  sha: sha256(signatureBytes),
  version,
});
await putImmutable(releaseClient, releaseBucket, releaseRecordKey, releaseRecordBytes, {
  contentType: "application/json; charset=utf-8",
  disposition: 'inline; filename="release-record.json"',
  sha: releaseRecordSha,
  version,
});

const refreshBytes = bytes(`${JSON.stringify({ schema_version: 1, source_feed_id: feedId, run_id: RUN_ID })}\n`);
const refreshFeedId = sha256(refreshBytes);
const refreshKey = `feeds/v1/${refreshFeedId}/manifest.json`;
const refreshRequest = {
  role: "feed-refresh-objects",
  bucket: releaseBucket,
  ttl_seconds: 600,
  actions: ACTIONS,
  paths: { prefixPaths: [`feeds/v1/${refreshFeedId}/`], objectPaths: [] },
  feed_id: refreshFeedId,
};
const refreshSession = await mint(refreshRequest);
const refreshClient = s3(refreshSession);
await putImmutable(refreshClient, releaseBucket, refreshKey, refreshBytes, {
  contentType: "application/json; charset=utf-8",
  disposition: 'inline; filename="manifest.json"',
  sha: refreshFeedId,
});

const launcherRequest = {
  role: "launcher-freeze",
  bucket: launcherBucket,
  ttl_seconds: 1200,
  actions: ACTIONS,
  paths: { prefixPaths: [], objectPaths: [
    `launcher/v1/${launcherSha}/PatchTrayInstaller.exe`,
    `launcher/v1/${launcherSha}/${noticesSha}/THIRD_PARTY_NOTICES.txt`,
  ] },
  launcher_sha256: launcherSha,
  notices_sha256: noticesSha,
};
const launcherSession = await mint(launcherRequest);
const launcherClient = s3(launcherSession);
const launcherKey = launcherRequest.paths.objectPaths[0];
await putImmutable(launcherClient, launcherBucket, launcherKey, launcherBytes, {
  contentType: "application/vnd.microsoft.portable-executable",
  disposition: 'attachment; filename="PatchTrayInstaller.exe"',
  sha: launcherSha,
});
await putImmutable(launcherClient, launcherBucket, launcherRequest.paths.objectPaths[1], noticesBytes, {
  contentType: "text/plain; charset=utf-8",
  disposition: 'attachment; filename="THIRD_PARTY_NOTICES.txt"',
  sha: noticesSha,
});

let previous = null;
try {
  previous = await new S3Client({ ...clientOptions(releaseSession), credentials: credentials(releaseSession) }).send(
    new HeadObjectCommand({ Bucket: channelBucket, Key: "stable/v1.json" }),
  );
  throw new Error("A releases-bucket credential unexpectedly crossed into the channels bucket.");
} catch (error) {
  if (status(error) !== 403) throw error;
}

const channelRequest = {
  role: "channel-promotion",
  bucket: channelBucket,
  ttl_seconds: 300,
  actions: ACTIONS,
  paths: { prefixPaths: [], objectPaths: ["stable/v1.json"] },
};
const channelSession = await mint(channelRequest);
const channelClient = s3(channelSession);
try {
  previous = await channelClient.send(new HeadObjectCommand({ Bucket: channelBucket, Key: "stable/v1.json" }));
} catch (error) {
  if (status(error) !== 404) throw error;
}

const promotedAt = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
const pointerBytes = bytes(`${JSON.stringify({
  schema_version: 1,
  channel: "stable",
  feed_id: feedId,
  version,
  promoted_at: promotedAt,
  source_repository: "PatchTray/PatchTray-Source",
  source_commit: SHA,
  github_run_id: RUN_ID,
  github_run_attempt: Number(RUN_ATTEMPT),
})}\n`);
const compactTime = promotedAt.replace(/:/g, "");
const promotionKey = `records/promotions/stable/v1/${compactTime}-${feedId}-${RUN_ID}.json`;
const promotionBytes = bytes(`${JSON.stringify({
  schema_version: 1,
  previous_etag: previous?.ETag ?? null,
  new_pointer_sha256: sha256(pointerBytes),
  new_pointer: JSON.parse(new TextDecoder().decode(pointerBytes)),
  workflow_identity: "phase0-staging-proof-reusable.yml@refs/heads/main",
})}\n`);
const promotionRequest = {
  role: "promotion-record",
  bucket: releaseBucket,
  ttl_seconds: 300,
  actions: ACTIONS,
  paths: { prefixPaths: [], objectPaths: [promotionKey] },
  promotion_record_key: promotionKey,
};
const promotionSession = await mint(promotionRequest);
const promotionClient = s3(promotionSession);
await putImmutable(promotionClient, releaseBucket, promotionKey, promotionBytes, {
  contentType: "application/json; charset=utf-8",
  disposition: 'inline; filename="promotion-record.json"',
  sha: sha256(promotionBytes),
});

const pointerPut = {
  Bucket: channelBucket,
  Key: "stable/v1.json",
  Body: pointerBytes,
  ContentLength: pointerBytes.length,
  ContentType: "application/json; charset=utf-8",
  CacheControl: "no-store",
  Metadata: {
    sha256: sha256(pointerBytes),
    "github-run-id": RUN_ID,
    "github-run-attempt": RUN_ATTEMPT,
  },
  ...(previous ? { IfMatch: previous.ETag } : { IfNoneMatch: "*" }),
};
await channelClient.send(new PutObjectCommand(pointerPut));
const storedPointer = await channelClient.send(new GetObjectCommand({ Bucket: channelBucket, Key: "stable/v1.json" }));
assertBytes(await bodyBytes(storedPointer.Body), pointerBytes, "conditional channel pointer");
try {
  await channelClient.send(new PutObjectCommand(pointerPut));
  throw new Error("A stale pointer precondition unexpectedly succeeded.");
} catch (error) {
  if (status(error) !== 412) throw error;
}

const sessions = [
  { name: "release-objects", request: releaseRequest, session: releaseSession, client: releaseClient, bucket: releaseBucket, key: bundleKey, otherBucket: channelBucket },
  { name: "feed-refresh-objects", request: refreshRequest, session: refreshSession, client: refreshClient, bucket: releaseBucket, key: refreshKey, otherBucket: launcherBucket },
  { name: "launcher-freeze", request: launcherRequest, session: launcherSession, client: launcherClient, bucket: launcherBucket, key: launcherKey, otherBucket: releaseBucket },
  { name: "promotion-record", request: promotionRequest, session: promotionSession, client: promotionClient, bucket: releaseBucket, key: promotionKey, otherBucket: channelBucket },
  { name: "channel-promotion", request: channelRequest, session: channelSession, client: channelClient, bucket: channelBucket, key: "stable/v1.json", otherBucket: releaseBucket },
];
for (const item of sessions) {
  await item.client.send(new HeadObjectCommand({ Bucket: item.bucket, Key: item.key }));
  await expectDenied(item.client, new ListObjectsV2Command({ Bucket: item.bucket }), `${item.name} list action`);
  await expectDenied(item.client, new DeleteObjectCommand({ Bucket: item.bucket, Key: item.key }), `${item.name} delete action`);
  await expectDenied(item.client, new HeadObjectCommand({ Bucket: item.bucket, Key: "outside/denied" }), `${item.name} path scope`);
  await expectDenied(item.client, new HeadObjectCommand({ Bucket: item.otherBucket, Key: item.key }), `${item.name} bucket scope`);
}

await verifyPublicFixture();

const expiring = await Promise.all(sessions.map(async (item) => {
  const session = await mint({ ...item.request, ttl_seconds: 10 });
  const client = s3(session);
  await client.send(new HeadObjectCommand({ Bucket: item.bucket, Key: item.key }));
  return { ...item, session, client };
}));
await new Promise((resolve) => setTimeout(resolve, 20_000));
for (const item of expiring) {
  await expectDenied(item.client, new HeadObjectCommand({ Bucket: item.bucket, Key: item.key }), `${item.name} expiration`);
}

console.log(JSON.stringify({
  result: "phase0-staging-proof-passed",
  roles: sessions.map((item) => ({ role: item.name, maximum_ttl_seconds: item.request.ttl_seconds, actual_maximum_ttl_seconds: item.session.ttl_seconds })),
  feed_id: feedId,
  bundle_sha256: bundleSha,
  launcher_sha256: launcherSha,
}));

async function getOidcToken(audience) {
  const requestUrl = process.env.ACTIONS_ID_TOKEN_REQUEST_URL;
  const requestToken = process.env.ACTIONS_ID_TOKEN_REQUEST_TOKEN;
  if (!requestUrl || !requestToken) throw new Error("GitHub OIDC request variables are unavailable.");
  const separator = requestUrl.includes("?") ? "&" : "?";
  const response = await fetch(`${requestUrl}${separator}audience=${encodeURIComponent(audience)}`, {
    headers: { Authorization: `bearer ${requestToken}` },
  });
  if (!response.ok) throw new Error(`GitHub OIDC request failed with ${response.status}.`);
  const body = await response.json();
  if (typeof body.value !== "string") throw new Error("GitHub OIDC response did not contain a token.");
  return body.value;
}

async function mint(request) {
  const response = await fetch(`${BROKER}/v1/r2-credentials`, {
    method: "POST",
    headers: { Authorization: `Bearer ${oidcToken}`, "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!response.ok) throw new Error(`Broker denied ${request.role} with ${response.status}.`);
  const session = await response.json();
  for (const name of ["access_key_id", "secret_access_key", "session_token"]) {
    if (typeof session[name] !== "string" || session[name].length < 3) throw new Error(`Broker omitted ${name}.`);
    console.log(`::add-mask::${session[name]}`);
  }
  if (session.bucket !== request.bucket || session.ttl_seconds !== request.ttl_seconds) throw new Error(`Broker returned the wrong ${request.role} scope.`);
  const issued = Date.parse(session.issued_at) / 1000;
  const expiration = Date.parse(session.expiration) / 1000;
  if (expiration - issued !== request.ttl_seconds) throw new Error(`Broker returned the wrong ${request.role} expiration.`);
  const jwt = Buffer.from(session.session_token, "base64").toString("utf8");
  if (!jwt.startsWith("jwt/")) throw new Error("R2 session token envelope is invalid.");
  const claims = JSON.parse(Buffer.from(jwt.slice(4).split(".")[1], "base64url").toString("utf8"));
  if (claims.exp - claims.iat !== request.ttl_seconds || claims.bucket !== request.bucket) throw new Error(`Locally signed ${request.role} JWT has the wrong TTL or bucket.`);
  if (JSON.stringify(claims.actions) !== JSON.stringify(ACTIONS) || JSON.stringify(claims.paths) !== JSON.stringify(request.paths)) {
    throw new Error(`Locally signed ${request.role} JWT has an unexpected action/path scope.`);
  }
  return session;
}

function s3(session) {
  return new S3Client({ ...clientOptions(session), credentials: credentials(session) });
}

function clientOptions() {
  return { endpoint: ENDPOINT, region: "auto", forcePathStyle: true, maxAttempts: 3 };
}

function credentials(session) {
  return { accessKeyId: session.access_key_id, secretAccessKey: session.secret_access_key, sessionToken: session.session_token };
}

async function putImmutable(client, bucket, key, body, metadata) {
  const input = {
    Bucket: bucket,
    Key: key,
    Body: body,
    ContentLength: body.length,
    ContentType: metadata.contentType,
    CacheControl: "public, max-age=31536000, immutable",
    ContentDisposition: metadata.disposition,
    IfNoneMatch: "*",
    Metadata: {
      sha256: metadata.sha,
      ...(metadata.version ? { "release-version": metadata.version } : {}),
      "github-run-id": RUN_ID,
      "github-run-attempt": RUN_ATTEMPT,
    },
  };
  let created = true;
  try {
    await client.send(new PutObjectCommand(input));
  } catch (error) {
    if (status(error) !== 412) throw error;
    created = false;
  }
  const head = await client.send(new HeadObjectCommand({ Bucket: bucket, Key: key }));
  const provenanceMatches = created
    ? head.Metadata?.["github-run-id"] === RUN_ID && head.Metadata?.["github-run-attempt"] === RUN_ATTEMPT
    : /^\d{1,20}$/.test(head.Metadata?.["github-run-id"] ?? "") && /^[1-9]\d{0,9}$/.test(head.Metadata?.["github-run-attempt"] ?? "");
  if (head.ContentLength !== body.length ||
      head.ContentType !== metadata.contentType ||
      head.CacheControl !== "public, max-age=31536000, immutable" ||
      head.ContentDisposition !== metadata.disposition ||
      head.Metadata?.sha256 !== metadata.sha ||
      !provenanceMatches ||
      (metadata.version && head.Metadata?.["release-version"] !== metadata.version)) {
    throw new Error(`Stored metadata differs for ${key}.`);
  }
  const stored = await client.send(new GetObjectCommand({ Bucket: bucket, Key: key }));
  assertBytes(await bodyBytes(stored.Body), body, key);
}

async function verifyPublicFixture() {
  const bundle = await fetch(bundleUrl);
  if (bundle.status !== 200) throw new Error(`Public bundle returned ${bundle.status}.`);
  if (bundle.headers.get("x-patchtray-cache") !== "MISS") throw new Error("The first unique immutable request was not a Custom Domain cache miss.");
  const bundleEtag = bundle.headers.get("etag");
  if (!bundleEtag) throw new Error("Public bundle omitted ETag.");
  assertBytes(new Uint8Array(await bundle.arrayBuffer()), bundleBytes, "public bundle");
  if (bundle.headers.get("cache-control") !== "public, max-age=31536000, immutable") throw new Error("Public immutable cache header is wrong.");
  let cacheHit = null;
  for (let attempt = 0; attempt < 8; attempt += 1) {
    cacheHit = await fetch(bundleUrl);
    if (cacheHit.headers.get("x-patchtray-cache") === "HIT") break;
    await cacheHit.arrayBuffer();
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  if (cacheHit?.status !== 200 || cacheHit.headers.get("x-patchtray-cache") !== "HIT") throw new Error("Custom Domain immutable cache hit was not observed.");
  assertBytes(new Uint8Array(await cacheHit.arrayBuffer()), bundleBytes, "cached public bundle");
  const conditional = await fetch(bundleUrl, { headers: { "If-None-Match": bundleEtag } });
  if (conditional.status !== 304 || conditional.headers.get("x-patchtray-cache") !== "HIT") throw new Error("Cached conditional GET contract failed.");
  const range = await fetch(bundleUrl, { headers: { Range: "bytes=0-7" } });
  if (range.status !== 206 || range.headers.get("content-range") !== `bytes 0-7/${bundleBytes.length}`) throw new Error("Public range contract failed.");

  const manifest = await fetch(`${DOWNLOAD}/installer/v1/manifest.json`);
  if (manifest.status !== 200 || manifest.headers.get("x-patchtray-feed-id") !== feedId) throw new Error("Stable manifest feed-ID binding failed.");
  assertBytes(new Uint8Array(await manifest.arrayBuffer()), manifestBytes, "stable manifest");
  const manifestHead = await fetch(`${DOWNLOAD}/installer/v1/manifest.json`, {
    method: "HEAD",
    headers: { "Accept-Encoding": "identity" },
  });
  if (manifestHead.status !== 200 || manifestHead.headers.get("x-patchtray-feed-id") !== feedId || Number(manifestHead.headers.get("content-length")) !== manifestBytes.length) {
    throw new Error("Stable manifest HEAD contract failed.");
  }
  const signature = await fetch(`${DOWNLOAD}/installer/v1/manifest.json.sig?feed=${feedId}`);
  if (signature.status !== 200 || signature.headers.get("x-patchtray-feed-id") !== feedId) throw new Error("Signature feed-ID binding failed.");
  assertBytes(new Uint8Array(await signature.arrayBuffer()), signatureBytes, "stable signature");

  const futureManifest = await fetch(`${DOWNLOAD}/installer/v1/feeds/${feedId}/manifest.json`);
  if (futureManifest.status !== 200) throw new Error("Content-addressed feed route failed.");
  const launcher = await fetch(`${DOWNLOAD}/PatchTrayInstaller.exe`);
  if (launcher.status !== 200 || sha256(new Uint8Array(await launcher.arrayBuffer())) !== launcherSha) throw new Error("Canonical staging launcher route failed.");
  if ((await fetch(`${DOWNLOAD}/PatchTrayInstaller.exe`, { method: "POST" })).status !== 405) throw new Error("Public mutation method was not rejected.");
  if ((await fetch(`${DOWNLOAD}/records/promotions/stable/v1/anything.json`)).status !== 404) throw new Error("Internal records became publicly routable.");
}

async function expectDenied(client, command, label) {
  try {
    await client.send(command);
    throw new Error(`${label} unexpectedly succeeded.`);
  } catch (error) {
    if (status(error) !== 403) throw error;
  }
}

async function bodyBytes(body) {
  if (!body?.transformToByteArray) throw new Error("S3 response body is unavailable.");
  return new Uint8Array(await body.transformToByteArray());
}

function status(error) {
  return error?.$metadata?.httpStatusCode ?? error?.statusCode ?? 0;
}

function assertBytes(actual, expected, label) {
  if (actual.length !== expected.length || sha256(actual) !== sha256(expected)) throw new Error(`Byte verification failed for ${label}.`);
}

function bytes(value) {
  return new TextEncoder().encode(value);
}

function sha256(value) {
  return createHash("sha256").update(value).digest("hex");
}

function requireDigits(name) {
  const value = process.env[name];
  if (!/^\d+$/.test(value ?? "")) throw new Error(`${name} must contain only digits.`);
  return value;
}
