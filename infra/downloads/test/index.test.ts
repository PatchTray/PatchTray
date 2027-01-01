import { beforeEach, describe, expect, it } from "vitest";
import { handleRequest, type Env, testing } from "../src/index";

const FEED_ID = "a".repeat(64);
const BUNDLE_SHA = "b".repeat(64);

interface Stored {
  bytes: Uint8Array;
  customMetadata?: Record<string, string>;
  httpMetadata?: R2HTTPMetadata;
  etag?: string;
  uploaded?: Date;
}

class FakeBucket {
  readonly objects = new Map<string, Stored>();

  put(key: string, value: string, options: Omit<Stored, "bytes"> = {}): void {
    this.objects.set(key, { bytes: new TextEncoder().encode(value), ...options });
  }

  async head(key: string): Promise<R2Object | null> {
    const stored = this.objects.get(key);
    return stored ? makeObject(key, stored) : null;
  }

  async get(key: string, options?: R2GetOptions): Promise<R2ObjectBody | null> {
    const stored = this.objects.get(key);
    if (!stored) return null;
    let bytes = stored.bytes;
    const range = options?.range;
    if (range && "offset" in range && typeof range.offset === "number") bytes = bytes.slice(range.offset, range.offset + (range.length ?? stored.bytes.length));
    const blobBytes = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
    const object = makeObject(key, { ...stored, bytes }) as R2ObjectBody;
    Object.assign(object, {
      body: new Blob([blobBytes]).stream(),
      bodyUsed: false,
      arrayBuffer: async () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
      bytes: async () => bytes,
      blob: async () => new Blob([blobBytes]),
      json: async () => JSON.parse(new TextDecoder().decode(bytes)),
      text: async () => new TextDecoder().decode(bytes),
    });
    return object;
  }
}

function makeObject(key: string, stored: Stored): R2Object {
  const etag = stored.etag ?? `etag-${key}`;
  const object = {
    key,
    version: "test",
    size: stored.bytes.length,
    etag,
    httpEtag: `"${etag}"`,
    checksums: {},
    uploaded: stored.uploaded ?? new Date("2026-08-13T00:00:00Z"),
    httpMetadata: stored.httpMetadata ?? { contentType: "application/octet-stream" },
    customMetadata: stored.customMetadata ?? {},
    storageClass: "Standard",
    ssecKeyMd5: undefined,
    range: undefined,
    writeHttpMetadata(headers: Headers) {
      if (stored.httpMetadata?.contentType) headers.set("Content-Type", stored.httpMetadata.contentType);
    },
  };
  return object as unknown as R2Object;
}

class FakeCache {
  readonly values = new Map<string, Response>();

  async match(request: RequestInfo): Promise<Response | undefined> {
    const requestObject = request instanceof Request ? request : new Request(request);
    const key = `${requestObject.method}:${requestObject.url}:${requestObject.headers.get("range") ?? ""}`;
    return this.values.get(key)?.clone();
  }

  async put(request: RequestInfo, response: Response): Promise<void> {
    const requestObject = request instanceof Request ? request : new Request(request);
    const key = `${requestObject.method}:${requestObject.url}:${requestObject.headers.get("range") ?? ""}`;
    this.values.set(key, response.clone());
  }
}

function pointer(overrides: Record<string, unknown> = {}): string {
  return JSON.stringify({
    schema_version: 1,
    channel: "stable",
    feed_id: FEED_ID,
    version: "0.5.6",
    promoted_at: "2026-08-13T00:00:00Z",
    source_repository: "PatchTray/PatchTray",
    source_commit: "c".repeat(40),
    github_run_id: "1234",
    github_run_attempt: 1,
    ...overrides,
  });
}

function makeEnv(): { env: Env; launcher: FakeBucket; releases: FakeBucket; channels: FakeBucket } {
  const launcher = new FakeBucket();
  const releases = new FakeBucket();
  const channels = new FakeBucket();
  return {
    launcher,
    releases,
    channels,
    env: {
      LAUNCHER_BUCKET: launcher as unknown as R2Bucket,
      RELEASES_BUCKET: releases as unknown as R2Bucket,
      CHANNELS_BUCKET: channels as unknown as R2Bucket,
      CANONICAL_LAUNCHER_KEY: `launcher/v1/${"d".repeat(64)}/PatchTrayInstaller.exe`,
      DEPLOYMENT_ENVIRONMENT: "staging",
      DEPLOYMENT_COMMIT_SHA: "unit-test",
    },
  };
}

function context(): { ctx: Pick<ExecutionContext, "waitUntil">; waits: Promise<unknown>[] } {
  const waits: Promise<unknown>[] = [];
  return { ctx: { waitUntil(value) { waits.push(value); } }, waits };
}

beforeEach(() => {
  Object.defineProperty(globalThis, "caches", { configurable: true, value: { default: new FakeCache() } });
});

describe("route allowlist", () => {
  it("rejects mutation methods and exposes only GET and HEAD", async () => {
    const { env } = makeEnv();
    const { ctx } = context();
    const response = await handleRequest(new Request("https://download.patchtray.io/PatchTrayInstaller.exe", { method: "PUT" }), env, ctx);
    expect(response.status).toBe(405);
    expect(response.headers.get("allow")).toBe("GET, HEAD");
  });

  it.each([
    "/releases%2f0.5.6/" + BUNDLE_SHA + "/PatchTraySetup.exe",
    "/installer/v1/../manifest.json",
    "/installer//v1/manifest.json",
    "/unknown",
  ])("rejects noncanonical or unknown path %s", async (path) => {
    const { env } = makeEnv();
    const { ctx } = context();
    expect((await handleRequest(new Request(`https://download.patchtray.io${path}`), env, ctx)).status).toBe(404);
  });

  it("rejects unexpected query parameters", async () => {
    const { env } = makeEnv();
    const { ctx } = context();
    const response = await handleRequest(new Request("https://download.patchtray.io/installer/v1/manifest.json?key=x"), env, ctx);
    expect(response.status).toBe(404);
  });
});

describe("launcher archive", () => {
  it("does not cache the mutable stable launcher mapping", async () => {
    const { env, launcher } = makeEnv();
    const firstSha = "d".repeat(64);
    const secondSha = "e".repeat(64);
    launcher.put(`launcher/v1/${firstSha}/PatchTrayInstaller.exe`, "first", { customMetadata: { sha256: firstSha } });
    launcher.put(`launcher/v2/${secondSha}/PatchTrayInstaller.exe`, "second", { customMetadata: { sha256: secondSha } });

    const url = "https://download.patchtray.io/PatchTrayInstaller.exe";
    const first = await handleRequest(new Request(url), env, context().ctx);
    expect(await first.text()).toBe("first");
    expect(first.headers.get("cache-control")).toBe("no-store");

    env.CANONICAL_LAUNCHER_KEY = `launcher/v2/${secondSha}/PatchTrayInstaller.exe`;
    expect(await (await handleRequest(new Request(url), env, context().ctx)).text()).toBe("second");
  });

  it("serves only the exact content-addressed launcher bytes", async () => {
    const { env, launcher } = makeEnv();
    const sha = "e".repeat(64);
    const key = `launcher/v1/${sha}/PatchTrayInstaller.exe`;
    launcher.put(key, "launcher", { customMetadata: { sha256: sha } });
    const response = await handleRequest(
      new Request(`https://download.patchtray.io/${key}`),
      env,
      context().ctx,
    );
    expect(response.status).toBe(200);
    expect(response.headers.get("content-disposition")).toBe('attachment; filename="PatchTrayInstaller.exe"');
    expect(await response.text()).toBe("launcher");
    expect((await handleRequest(
      new Request(`https://download.patchtray.io/launcher/v1/${sha}/wrong.exe`),
      env,
      context().ctx,
    )).status).toBe(404);
  });

  it("serves the hash-bound standalone launcher notices", async () => {
    const { env, launcher } = makeEnv();
    const launcherSha = "e".repeat(64);
    const noticesSha = "f".repeat(64);
    const key = `launcher/v1/${launcherSha}/${noticesSha}/THIRD_PARTY_NOTICES.txt`;
    launcher.put(key, "notices", { customMetadata: { sha256: noticesSha } });
    const response = await handleRequest(
      new Request(`https://download.patchtray.io/${key}`),
      env,
      context().ctx,
    );
    expect(response.status).toBe(200);
    expect(response.headers.get("content-type")).toBe("text/plain; charset=utf-8");
    expect(await response.text()).toBe("notices");
  });

  it("serves generation 2 launcher and notice archives without changing v1", async () => {
    const { env, launcher } = makeEnv();
    const launcherSha = "a".repeat(64);
    const noticesSha = "b".repeat(64);
    const launcherKey = `launcher/v2/${launcherSha}/PatchTrayInstaller.exe`;
    const noticesKey = `launcher/v2/${launcherSha}/${noticesSha}/THIRD_PARTY_NOTICES.txt`;
    launcher.put(launcherKey, "launcher-v2", { customMetadata: { sha256: launcherSha } });
    launcher.put(noticesKey, "notices-v2", { customMetadata: { sha256: noticesSha } });

    expect((await handleRequest(new Request(`https://download.patchtray.io/${launcherKey}`), env, context().ctx)).status).toBe(200);
    expect((await handleRequest(new Request(`https://download.patchtray.io/${noticesKey}`), env, context().ctx)).status).toBe(200);
  });
});

describe("feed pairing", () => {
  it("serves stable GET and HEAD with the pointer-bound feed ID", async () => {
    const { env, channels, releases } = makeEnv();
    channels.put("stable/v1.json", pointer());
    releases.put(`feeds/v1/${FEED_ID}/manifest.json`, "manifest", {
      customMetadata: { sha256: FEED_ID },
      httpMetadata: { contentType: "application/json" },
    });
    releases.put(`feeds/v1/${FEED_ID}/manifest.json.sig`, "signature");
    for (const method of ["GET", "HEAD"]) {
      const { ctx } = context();
      const response = await handleRequest(new Request("https://download.patchtray.io/installer/v1/manifest.json", { method }), env, ctx);
      expect(response.status).toBe(200);
      expect(response.headers.get("x-patchtray-feed-id")).toBe(FEED_ID);
      expect(response.headers.get("cache-control")).toBe("no-store");
      if (method === "HEAD") expect(response.headers.get("content-length")).toBe(String("manifest".length));
    }
  });

  it.each(["PatchTray/PatchTray-Source", "PatchTray/PatchTray"])("serves a feed promoted from %s", async (source_repository) => {
    const { env, channels, releases } = makeEnv();
    channels.put("stable/v1.json", pointer({ source_repository }));
    releases.put(`feeds/v1/${FEED_ID}/manifest.json`, "manifest", { customMetadata: { sha256: FEED_ID } });
    releases.put(`feeds/v1/${FEED_ID}/manifest.json.sig`, "signature");
    for (const file of ["manifest.json", "manifest.json.sig"]) {
      const response = await handleRequest(new Request(`https://download.patchtray.io/installer/v1/${file}`), env, context().ctx);
      expect(response.status).toBe(200);
      expect(response.headers.get("x-patchtray-feed-id")).toBe(FEED_ID);
    }
  });

  it("answers 503 for a pointer from any other repository", async () => {
    const { env, channels, releases } = makeEnv();
    releases.put(`feeds/v1/${FEED_ID}/manifest.json`, "manifest", { customMetadata: { sha256: FEED_ID } });
    releases.put(`feeds/v1/${FEED_ID}/manifest.json.sig`, "signature");
    for (const source_repository of [
      "CyR1en/PatchTray",
      "CyR1en/PatchTray-Source",
      "CyR1en/PatchTray-Releases",
      "patchtray/patchtray",
      "PatchTray/patchtray-source",
      "PATCHTRAY/PATCHTRAY",
      " PatchTray/PatchTray",
      "PatchTray/PatchTray ",
      "PatchTray/PatchTray-Source ",
      "PatchTray/PatchTray\n",
      "PatchTray / PatchTray",
      "PatchTray/PatchTray-Web",
      "PatchTray/PatchTray-Source-Copy",
      "https://github.com/PatchTray/PatchTray",
      "PatchTray",
      "",
      null,
      undefined,
      ["PatchTray/PatchTray"],
    ]) {
      channels.put("stable/v1.json", pointer({ source_repository }));
      for (const file of ["manifest.json", "manifest.json.sig"]) {
        const response = await handleRequest(new Request(`https://download.patchtray.io/installer/v1/${file}`), env, context().ctx);
        expect(response.status, JSON.stringify(source_repository)).toBe(503);
        expect(await response.text()).toBe("Channel unavailable\n");
      }
    }
  });

  it("fails closed on a malformed pointer or mismatched manifest metadata", async () => {
    const { env, channels, releases } = makeEnv();
    channels.put("stable/v1.json", pointer({ feed_id: "wrong" }));
    const { ctx } = context();
    expect((await handleRequest(new Request("https://download.patchtray.io/installer/v1/manifest.json"), env, ctx)).status).toBe(503);

    channels.put("stable/v1.json", pointer());
    releases.put(`feeds/v1/${FEED_ID}/manifest.json`, "manifest", { customMetadata: { sha256: "e".repeat(64) } });
    expect((await handleRequest(new Request("https://download.patchtray.io/installer/v1/manifest.json"), env, ctx)).status).toBe(503);
  });

  it("binds a signature query to an existing matching manifest", async () => {
    const { env, releases } = makeEnv();
    releases.put(`feeds/v1/${FEED_ID}/manifest.json`, "manifest", { customMetadata: { sha256: FEED_ID } });
    releases.put(`feeds/v1/${FEED_ID}/manifest.json.sig`, "signature");
    const { ctx } = context();
    const ok = await handleRequest(new Request(`https://download.patchtray.io/installer/v1/manifest.json.sig?feed=${FEED_ID}`), env, ctx);
    expect(ok.status).toBe(200);
    expect(ok.headers.get("x-patchtray-feed-id")).toBe(FEED_ID);
    const invalid = await handleRequest(new Request("https://download.patchtray.io/installer/v1/manifest.json.sig?feed=nope"), env, ctx);
    expect(invalid.status).toBe(404);
  });

  it("uses 404 for a missing direct future feed and 503 for current feed inconsistency", async () => {
    const { env, channels } = makeEnv();
    channels.put("stable/v1.json", pointer());
    const { ctx } = context();
    expect((await handleRequest(new Request(`https://download.patchtray.io/installer/v1/feeds/${FEED_ID}/manifest.json`), env, ctx)).status).toBe(404);
    expect((await handleRequest(new Request("https://download.patchtray.io/installer/v1/manifest.json"), env, ctx)).status).toBe(503);
  });

  it("enforces the manifest and signature response size limits", async () => {
    const { env, channels, releases } = makeEnv();
    channels.put("stable/v1.json", pointer());
    releases.put(`feeds/v1/${FEED_ID}/manifest.json`, "m".repeat(64 * 1024 + 1), { customMetadata: { sha256: FEED_ID } });
    releases.put(`feeds/v1/${FEED_ID}/manifest.json.sig`, "signature");
    expect((await handleRequest(new Request("https://download.patchtray.io/installer/v1/manifest.json"), env, context().ctx)).status).toBe(503);

    releases.put(`feeds/v1/${FEED_ID}/manifest.json`, "manifest", { customMetadata: { sha256: FEED_ID } });
    releases.put(`feeds/v1/${FEED_ID}/manifest.json.sig`, "s".repeat(8 * 1024 + 1));
    expect((await handleRequest(new Request(`https://download.patchtray.io/installer/v1/manifest.json.sig?feed=${FEED_ID}`), env, context().ctx)).status).toBe(503);
  });
});

describe("immutable objects", () => {
  it("serves a validated bundle and rejects storage metadata drift", async () => {
    const { env, releases } = makeEnv();
    const key = `releases/0.5.6/${BUNDLE_SHA}/PatchTraySetup.exe`;
    releases.put(key, "0123456789", { customMetadata: { sha256: BUNDLE_SHA, "release-version": "0.5.6" } });
    const { ctx, waits } = context();
    const url = `https://download.patchtray.io/${key}`;
    const response = await handleRequest(new Request(url), env, ctx);
    expect(response.status).toBe(200);
    expect(response.headers.get("content-disposition")).toContain("PatchTraySetup.exe");
    expect(response.headers.get("cache-control")).toBe("public, max-age=31536000, immutable");
    await Promise.all(waits);

    releases.objects.get(key)!.customMetadata!.sha256 = "f".repeat(64);
    Object.defineProperty(globalThis, "caches", { configurable: true, value: { default: new FakeCache() } });
    expect((await handleRequest(new Request(url), env, context().ctx)).status).toBe(503);
  });

  it("serves immutable cache hits and applies conditional requests to cached metadata", async () => {
    const { env, releases } = makeEnv();
    const key = `releases/0.5.6/${BUNDLE_SHA}/PatchTraySetup.exe`;
    releases.put(key, "cached-body", {
      customMetadata: { sha256: BUNDLE_SHA, "release-version": "0.5.6" },
      etag: "immutable-etag",
    });
    const url = `https://download.patchtray.io/${key}`;
    const firstContext = context();
    const first = await handleRequest(new Request(url), env, firstContext.ctx);
    expect(first.headers.get("x-patchtray-cache")).toBe("MISS");
    expect(await first.text()).toBe("cached-body");
    await Promise.all(firstContext.waits);

    releases.objects.delete(key);
    const hit = await handleRequest(new Request(url), env, context().ctx);
    expect(hit.status).toBe(200);
    expect(hit.headers.get("x-patchtray-cache")).toBe("HIT");
    expect(await hit.text()).toBe("cached-body");

    const weakMatch = await handleRequest(new Request(url, {
      headers: { "If-None-Match": 'W/"immutable-etag"' },
    }), env, context().ctx);
    expect(weakMatch.status).toBe(304);
    expect(weakMatch.headers.get("x-patchtray-cache")).toBe("HIT");

    const nonmatchWinsOverDate = await handleRequest(new Request(url, {
      headers: {
        "If-None-Match": '"different"',
        "If-Modified-Since": "2099-01-01T00:00:00Z",
      },
    }), env, context().ctx);
    expect(nonmatchWinsOverDate.status).toBe(200);
  });

  it("supports one bounded range and rejects multiple or invalid ranges", async () => {
    const { env, releases } = makeEnv();
    const key = `releases/0.5.6/${BUNDLE_SHA}/PatchTraySetup.exe`;
    releases.put(key, "0123456789", { customMetadata: { sha256: BUNDLE_SHA, "release-version": "0.5.6" } });
    const url = `https://download.patchtray.io/${key}`;
    const partial = await handleRequest(new Request(url, { headers: { Range: "bytes=2-5" } }), env, context().ctx);
    expect(partial.status).toBe(206);
    expect(partial.headers.get("content-range")).toBe("bytes 2-5/10");
    expect(await partial.text()).toBe("2345");
    for (const value of ["bytes=1-2,4-5", "bytes=99-100", "items=1-2"]) {
      expect((await handleRequest(new Request(url, { headers: { Range: value } }), env, context().ctx)).status).toBe(416);
    }
  });

  it("allows only the fixed canonical MSI filename", async () => {
    const { env } = makeEnv();
    const { ctx } = context();
    const base = `https://download.patchtray.io/releases/0.5.6/msi/${BUNDLE_SHA}/`;
    expect((await handleRequest(new Request(base + "wrong.msi"), env, ctx)).status).toBe(404);
  });
});

describe("pure validators", () => {
  it("parses prefix, suffix, and open-ended ranges", () => {
    expect(testing.parseRange("bytes=0-0", 10)).toEqual({ offset: 0, length: 1 });
    expect(testing.parseRange("bytes=-3", 10)).toEqual({ offset: 7, length: 3 });
    expect(testing.parseRange("bytes=7-", 10)).toEqual({ offset: 7, length: 3 });
  });

  it("requires every stable pointer trust-routing field", () => {
    expect(testing.isPointer(JSON.parse(pointer()))).toBe(true);
    expect(testing.isPointer(JSON.parse(pointer({ source_repository: "other/repo" })))).toBe(false);
    expect(testing.isPointer(JSON.parse(pointer({ promoted_at: "2026-08-13T00:00:00-06:00" })))).toBe(false);
    expect(testing.isPointer(JSON.parse(pointer({ extra: "not-allowed" })))).toBe(false);
  });
});
