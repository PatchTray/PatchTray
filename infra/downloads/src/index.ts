const FEED_ID = /^[a-f0-9]{64}$/;
const RELEASE_SHA = /^[a-f0-9]{64}$/;
const VERSION = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const RFC3339_UTC = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,3})?Z$/;
const MAX_POINTER_BYTES = 4096;
const MAX_PAYLOAD_BYTES = 500_000_000;
const MAX_LAUNCHER_BYTES = 5_000_000;
const MAX_NOTICES_BYTES = 1_000_000;
const MAX_FEED_MANIFEST_BYTES = 64 * 1024;
const MAX_SIGNATURE_BYTES = 8 * 1024;
const IMMUTABLE_CACHE = "public, max-age=31536000, immutable";
const FEED_CACHE = "no-store";
// Pointers written before the repository was renamed carry its old name. The live pointer keeps it until
// the next promotion, and restoring an older pointer brings it back.
const SOURCE_REPOSITORIES = ["PatchTray/PatchTray", "PatchTray/PatchTray-Source"] as const;

export type Env = DownloadWorkerEnv;

interface StablePointer {
  schema_version: 1;
  channel: "stable";
  feed_id: string;
  version: string;
  promoted_at: string;
  source_repository: (typeof SOURCE_REPOSITORIES)[number];
  source_commit: string;
  github_run_id: string;
  github_run_attempt: number;
}

interface Resolution {
  bucket: R2Bucket;
  key: string;
  cacheControl: string;
  disposition?: string;
  contentType: string;
  expectedSha?: string;
  expectedVersion?: string;
  feedId?: string;
  missingIsInfrastructureFault?: boolean;
  immutable: boolean;
  maxBytes: number;
}

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    try {
      return deploymentResponse(await handleRequest(request, env, ctx), env);
    } catch (error) {
      console.error(JSON.stringify({
        event: "download_worker_failure",
        environment: env.DEPLOYMENT_ENVIRONMENT,
        error: error instanceof Error ? error.name : "UnknownError",
      }));
      return deploymentResponse(errorResponse(500, "Internal server error"), env);
    }
  },
} satisfies ExportedHandler<Env>;

export async function handleRequest(
  request: Request,
  env: Env,
  ctx: Pick<ExecutionContext, "waitUntil">,
): Promise<Response> {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return errorResponse(405, "Method not allowed", { Allow: "GET, HEAD" });
  }

  const url = new URL(request.url);
  if (!isCanonicalPath(url)) return errorResponse(404, "Not found");

  const resolution = await resolve(url, env);
  if (resolution instanceof Response) return resolution;
  return serve(request, resolution, ctx);
}

function isCanonicalPath(url: URL): boolean {
  if (
    url.pathname.length > 240 ||
    url.pathname.includes("%") ||
    url.pathname.includes("\\") ||
    url.pathname.includes("//") ||
    url.pathname.includes("/./") ||
    url.pathname.includes("/../") ||
    /[\u0000-\u001f\u007f-\uffff]/u.test(url.pathname)
  ) return false;
  return true;
}

async function resolve(url: URL, env: Env): Promise<Resolution | Response> {
  const params = [...url.searchParams.entries()];
  const noQuery = params.length === 0;

  if (url.pathname === "/PatchTrayInstaller.exe" && noQuery) {
    if (!/^launcher\/v[12]\/[a-f0-9]{64}\/PatchTrayInstaller\.exe$/.test(env.CANONICAL_LAUNCHER_KEY)) {
      return errorResponse(404, "Not found");
    }
    const sha = env.CANONICAL_LAUNCHER_KEY.split("/")[2];
    return {
      bucket: env.LAUNCHER_BUCKET,
      key: env.CANONICAL_LAUNCHER_KEY,
      cacheControl: FEED_CACHE,
      disposition: 'attachment; filename="PatchTrayInstaller.exe"',
      contentType: "application/vnd.microsoft.portable-executable",
      expectedSha: FEED_ID.test(sha) ? sha : undefined,
      immutable: true,
      maxBytes: MAX_PAYLOAD_BYTES,
    };
  }

  const archivedLauncher = url.pathname.match(/^\/launcher\/(v[12])\/([a-f0-9]{64})\/PatchTrayInstaller\.exe$/);
  if (archivedLauncher && noQuery) {
    return {
      bucket: env.LAUNCHER_BUCKET,
      key: `launcher/${archivedLauncher[1]}/${archivedLauncher[2]}/PatchTrayInstaller.exe`,
      cacheControl: IMMUTABLE_CACHE,
      disposition: 'attachment; filename="PatchTrayInstaller.exe"',
      contentType: "application/vnd.microsoft.portable-executable",
      expectedSha: archivedLauncher[2],
      immutable: true,
      maxBytes: MAX_LAUNCHER_BYTES,
    };
  }

  const archivedNotices = url.pathname.match(/^\/launcher\/(v[12])\/([a-f0-9]{64})\/([a-f0-9]{64})\/THIRD_PARTY_NOTICES\.txt$/);
  if (archivedNotices && noQuery) {
    return {
      bucket: env.LAUNCHER_BUCKET,
      key: `launcher/${archivedNotices[1]}/${archivedNotices[2]}/${archivedNotices[3]}/THIRD_PARTY_NOTICES.txt`,
      cacheControl: IMMUTABLE_CACHE,
      disposition: 'attachment; filename="THIRD_PARTY_NOTICES.txt"',
      contentType: "text/plain; charset=utf-8",
      expectedSha: archivedNotices[3],
      immutable: true,
      maxBytes: MAX_NOTICES_BYTES,
    };
  }

  if (url.pathname === "/installer/v1/manifest.json" && noQuery) {
    const pointer = await readPointer(env.CHANNELS_BUCKET);
    if (pointer instanceof Response) return pointer;
    if (!await validateFeedPair(env.RELEASES_BUCKET, pointer.feed_id)) return errorResponse(503, "Feed pair unavailable");
    return feedResolution(env.RELEASES_BUCKET, pointer.feed_id, false, true);
  }

  if (url.pathname === "/installer/v1/manifest.json.sig") {
    let feedId: string;
    if (noQuery) {
      const pointer = await readPointer(env.CHANNELS_BUCKET);
      if (pointer instanceof Response) return pointer;
      feedId = pointer.feed_id;
    } else if (params.length === 1 && params[0][0] === "feed" && FEED_ID.test(params[0][1])) {
      feedId = params[0][1];
    } else {
      return errorResponse(404, "Not found");
    }
    const consistent = await validateFeedPair(env.RELEASES_BUCKET, feedId);
    if (!consistent) return errorResponse(503, "Feed pair unavailable");
    return feedResolution(env.RELEASES_BUCKET, feedId, true, true);
  }

  if (!noQuery) return errorResponse(404, "Not found");

  const directFeed = url.pathname.match(/^\/installer\/v1\/feeds\/([a-f0-9]{64})\/manifest\.json(\.sig)?$/);
  if (directFeed) {
    const feedId = directFeed[1];
    if (directFeed[2]) {
      const manifest = await env.RELEASES_BUCKET.head(`feeds/v1/${feedId}/manifest.json`);
      if (!manifest) return errorResponse(404, "Not found");
      if (manifest.customMetadata?.sha256 !== feedId) return errorResponse(503, "Feed pair unavailable");
    }
    return feedResolution(env.RELEASES_BUCKET, feedId, Boolean(directFeed[2]), false);
  }

  const bundle = url.pathname.match(/^\/releases\/([^/]+)\/([a-f0-9]{64})\/PatchTraySetup\.exe(\.sig)?$/);
  if (bundle && VERSION.test(bundle[1]) && RELEASE_SHA.test(bundle[2])) {
    return {
      bucket: env.RELEASES_BUCKET,
      key: `releases/${bundle[1]}/${bundle[2]}/PatchTraySetup.exe${bundle[3] ?? ""}`,
      cacheControl: IMMUTABLE_CACHE,
      disposition: bundle[3] ? 'attachment; filename="PatchTraySetup.exe.sig"' : 'attachment; filename="PatchTraySetup.exe"',
      contentType: bundle[3] ? "text/plain; charset=utf-8" : "application/vnd.microsoft.portable-executable",
      expectedSha: bundle[3] ? undefined : bundle[2],
      expectedVersion: bundle[1],
      immutable: true,
      maxBytes: bundle[3] ? MAX_SIGNATURE_BYTES : MAX_PAYLOAD_BYTES,
    };
  }

  const msi = url.pathname.match(/^\/releases\/([^/]+)\/msi\/([a-f0-9]{64})\/([^/]+\.msi)$/);
  if (msi && VERSION.test(msi[1]) && RELEASE_SHA.test(msi[2]) && msi[3] === `PatchTray_${msi[1]}_x64_en-US.msi`) {
    return {
      bucket: env.RELEASES_BUCKET,
      key: `releases/${msi[1]}/msi/${msi[2]}/${msi[3]}`,
      cacheControl: IMMUTABLE_CACHE,
      disposition: `attachment; filename="${msi[3]}"`,
      contentType: "application/x-msi",
      expectedSha: msi[2],
      expectedVersion: msi[1],
      immutable: true,
      maxBytes: MAX_PAYLOAD_BYTES,
    };
  }

  return errorResponse(404, "Not found");
}

function feedResolution(bucket: R2Bucket, feedId: string, signature: boolean, pointerBased: boolean): Resolution {
  return {
    bucket,
    key: `feeds/v1/${feedId}/manifest.json${signature ? ".sig" : ""}`,
    cacheControl: FEED_CACHE,
    disposition: signature ? 'inline; filename="manifest.json.sig"' : 'inline; filename="manifest.json"',
    contentType: signature ? "text/plain; charset=utf-8" : "application/json; charset=utf-8",
    expectedSha: signature ? undefined : feedId,
    feedId,
    missingIsInfrastructureFault: pointerBased,
    immutable: false,
    maxBytes: signature ? MAX_SIGNATURE_BYTES : MAX_FEED_MANIFEST_BYTES,
  };
}

async function readPointer(bucket: R2Bucket): Promise<StablePointer | Response> {
  const object = await bucket.get("stable/v1.json");
  if (!object) return errorResponse(503, "Channel unavailable");
  if (object.size > MAX_POINTER_BYTES) return errorResponse(503, "Channel unavailable");
  let value: unknown;
  try {
    value = JSON.parse(await object.text());
  } catch {
    return errorResponse(503, "Channel unavailable");
  }
  if (!isPointer(value)) return errorResponse(503, "Channel unavailable");
  return value;
}

function isPointer(value: unknown): value is StablePointer {
  if (!value || typeof value !== "object") return false;
  const p = value as Record<string, unknown>;
  const expectedKeys = [
    "channel", "feed_id", "github_run_attempt", "github_run_id", "promoted_at",
    "schema_version", "source_commit", "source_repository", "version",
  ];
  return Object.keys(p).sort().every((key, index) => key === expectedKeys[index]) && Object.keys(p).length === expectedKeys.length &&
    p.schema_version === 1 && p.channel === "stable" &&
    typeof p.feed_id === "string" && FEED_ID.test(p.feed_id) &&
    typeof p.version === "string" && VERSION.test(p.version) &&
    typeof p.promoted_at === "string" && RFC3339_UTC.test(p.promoted_at) && !Number.isNaN(Date.parse(p.promoted_at)) &&
    SOURCE_REPOSITORIES.some((repository) => repository === p.source_repository) &&
    typeof p.source_commit === "string" && /^[a-f0-9]{40}$/.test(p.source_commit) &&
    typeof p.github_run_id === "string" && /^\d{1,20}$/.test(p.github_run_id) &&
    Number.isInteger(p.github_run_attempt) && Number(p.github_run_attempt) >= 1;
}

async function validateFeedPair(bucket: R2Bucket, feedId: string): Promise<boolean> {
  const [manifest, signature] = await Promise.all([
    bucket.head(`feeds/v1/${feedId}/manifest.json`),
    bucket.head(`feeds/v1/${feedId}/manifest.json.sig`),
  ]);
  return Boolean(
    manifest && signature &&
    manifest.size <= MAX_FEED_MANIFEST_BYTES &&
    signature.size <= MAX_SIGNATURE_BYTES &&
    manifest.customMetadata?.sha256 === feedId,
  );
}

async function serve(
  request: Request,
  resolution: Resolution,
  ctx: Pick<ExecutionContext, "waitUntil">,
): Promise<Response> {
  const isHead = request.method === "HEAD";
  const rangeHeader = isHead ? null : request.headers.get("Range");
  if (rangeHeader && !resolution.immutable) return errorResponse(416, "Range not satisfiable", { "Content-Range": "bytes */*" });

  const cacheEligible = resolution.immutable && resolution.cacheControl === IMMUTABLE_CACHE && isCustomDomain(new URL(request.url).hostname);
  const cacheRequest = new Request(request.url, {
    method: isHead ? "GET" : request.method,
    headers: rangeHeader ? { Range: rangeHeader } : undefined,
  });
  if (cacheEligible) {
    const cached = await caches.default.match(cacheRequest);
    if (cached) {
      const headers = new Headers(cached.headers);
      headers.set("X-PatchTray-Cache", "HIT");
      if (isNotModified(request, headers)) return new Response(null, { status: 304, headers });
      const response = new Response(cached.body, {
        status: cached.status,
        statusText: cached.statusText,
        headers,
      });
      return response;
    }
  }

  if (isHead) {
    const object = await resolution.bucket.get(resolution.key);
    if (!object) return errorResponse(resolution.missingIsInfrastructureFault ? 503 : 404, resolution.missingIsInfrastructureFault ? "Feed pair unavailable" : "Not found");
    if (object.size > resolution.maxBytes || !metadataMatches(object, resolution)) return errorResponse(503, "Stored object is inconsistent");
    const headers = objectHeaders(object, resolution);
    if (cacheEligible) headers.set("X-PatchTray-Cache", "MISS");
    if (isNotModified(request, headers)) return new Response(null, { status: 304, headers });
    // Workers ignores a manually supplied Content-Length. Returning R2's
    // fixed-length stream lets the runtime derive the header; the HTTP layer
    // suppresses the bytes because the incoming request method is HEAD.
    return new Response(object.body, { status: 200, headers });
  }

  const head = await resolution.bucket.head(resolution.key);
  if (!head) return errorResponse(resolution.missingIsInfrastructureFault ? 503 : 404, resolution.missingIsInfrastructureFault ? "Feed pair unavailable" : "Not found");
  if (head.size > resolution.maxBytes || !metadataMatches(head, resolution)) return errorResponse(503, "Stored object is inconsistent");

  const commonHeaders = objectHeaders(head, resolution);
  if (cacheEligible) commonHeaders.set("X-PatchTray-Cache", "MISS");
  if (isNotModified(request, commonHeaders)) return new Response(null, { status: 304, headers: commonHeaders });

  if (rangeHeader) {
    const range = parseRange(rangeHeader, head.size);
    if (!range) return errorResponse(416, "Range not satisfiable", { "Content-Range": `bytes */${head.size}` });
    const object = await resolution.bucket.get(resolution.key, { range });
    if (!object) return errorResponse(404, "Not found");
    const headers = new Headers(commonHeaders);
    headers.set("Content-Range", `bytes ${range.offset}-${range.offset + range.length - 1}/${head.size}`);
    headers.set("Content-Length", String(range.length));
    return new Response(object.body, { status: 206, headers });
  }

  const object = await resolution.bucket.get(resolution.key);
  if (!object) return errorResponse(404, "Not found");
  const response = new Response(object.body, { status: 200, headers: commonHeaders });
  if (cacheEligible) {
    ctx.waitUntil(caches.default.put(cacheRequest, response.clone()).catch((error: unknown) => {
      console.warn(JSON.stringify({ event: "cache_put_failed", error: error instanceof Error ? error.name : "UnknownError" }));
    }));
  }
  return response;
}

function metadataMatches(object: R2Object, resolution: Resolution): boolean {
  if (resolution.expectedSha && object.customMetadata?.sha256 !== resolution.expectedSha) return false;
  if (resolution.expectedVersion && object.customMetadata?.["release-version"] !== resolution.expectedVersion) return false;
  return true;
}

function objectHeaders(object: R2Object, resolution: Resolution): Headers {
  const headers = new Headers();
  object.writeHttpMetadata(headers);
  headers.set("Content-Type", resolution.contentType);
  headers.set("Cache-Control", resolution.cacheControl);
  headers.set("Content-Length", String(object.size));
  headers.set("ETag", object.httpEtag);
  headers.set("Last-Modified", object.uploaded.toUTCString());
  headers.set("Accept-Ranges", "bytes");
  headers.set("X-Content-Type-Options", "nosniff");
  if (resolution.disposition) headers.set("Content-Disposition", resolution.disposition);
  if (resolution.feedId) headers.set("X-PatchTray-Feed-Id", resolution.feedId);
  return headers;
}

function isNotModified(request: Request, headers: Headers): boolean {
  const etag = request.headers.get("If-None-Match");
  if (etag !== null) {
    const current = headers.get("ETag");
    if (!current) return false;
    const normalize = (value: string) => value.trim().replace(/^W\//, "");
    return etag.split(",").some((value) => value.trim() === "*" || normalize(value) === normalize(current));
  }
  const since = request.headers.get("If-Modified-Since");
  if (!since) return false;
  const uploaded = Date.parse(headers.get("Last-Modified") ?? "");
  const supplied = Date.parse(since);
  return Number.isFinite(uploaded) && Number.isFinite(supplied) && uploaded <= supplied;
}

function parseRange(value: string, size: number): { offset: number; length: number } | null {
  if (!/^bytes=\d*-\d*$/.test(value) || value.includes(",")) return null;
  const [startText, endText] = value.slice(6).split("-");
  if (!startText && !endText) return null;
  let start: number;
  let end: number;
  if (!startText) {
    const suffix = Number(endText);
    if (!Number.isSafeInteger(suffix) || suffix <= 0) return null;
    start = Math.max(0, size - suffix);
    end = size - 1;
  } else {
    start = Number(startText);
    end = endText ? Number(endText) : size - 1;
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || start >= size || end < start) return null;
    end = Math.min(end, size - 1);
  }
  return { offset: start, length: end - start + 1 };
}

function isCustomDomain(hostname: string): boolean {
  return hostname === "download.patchtray.io" || hostname === "download-staging.patchtray.io";
}

function errorResponse(status: number, message: string, extra?: HeadersInit): Response {
  const headers = new Headers(extra);
  headers.set("Content-Type", "text/plain; charset=utf-8");
  headers.set("Cache-Control", "no-store");
  headers.set("X-Content-Type-Options", "nosniff");
  return new Response(`${message}\n`, { status, headers });
}

function deploymentResponse(response: Response, env: Env): Response {
  const headers = new Headers(response.headers);
  headers.set("X-PatchTray-Deployment-Commit", env.DEPLOYMENT_COMMIT_SHA);
  return new Response(response.body, {
    status: response.status,
    statusText: response.statusText,
    headers,
  });
}

export const testing = { isPointer, parseRange };
