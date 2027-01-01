import { Miniflare, NoOpLog } from "miniflare";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

const launcherBytes = new TextEncoder().encode("PatchTray Phase 0 staging launcher fixture\n");
const launcherSha = createHash("sha256").update(launcherBytes).digest("hex");
const feedBytes = new TextEncoder().encode('{"phase0":true}\n');
const feedId = createHash("sha256").update(feedBytes).digest("hex");
const scriptPath = resolve(".wrangler/runtime-test/index.js");
const script = await readFile(scriptPath, "utf8");
const modulesRoot = resolve(".wrangler/runtime-test");

const mf = new Miniflare({
  workers: [{
    config: {
      name: "downloads-runtime-contract",
      type: "worker",
      compatibilityDate: "2026-08-13",
      compatibilityFlags: ["nodejs_compat"],
      manifest: {
        mainModule: "index.js",
        modulesRoot,
        modules: { "index.js": { type: "esm", contents: script } },
      },
      env: {
        LAUNCHER_BUCKET: { type: "r2", name: "launcher" },
        RELEASES_BUCKET: { type: "r2", name: "releases" },
        CHANNELS_BUCKET: { type: "r2", name: "channels" },
        CANONICAL_LAUNCHER_KEY: { type: "text", value: `launcher/v1/${launcherSha}/PatchTrayInstaller.exe` },
        DEPLOYMENT_ENVIRONMENT: { type: "text", value: "staging" },
        DEPLOYMENT_COMMIT_SHA: { type: "text", value: "runtime-contract" },
      },
    },
  }],
  log: new NoOpLog(),
});

try {
  const launcher = await mf.getR2Bucket("LAUNCHER_BUCKET");
  const releases = await mf.getR2Bucket("RELEASES_BUCKET");
  const channels = await mf.getR2Bucket("CHANNELS_BUCKET");
  await launcher.put(`launcher/v1/${launcherSha}/PatchTrayInstaller.exe`, launcherBytes, {
    httpMetadata: { contentType: "application/vnd.microsoft.portable-executable" },
    customMetadata: { sha256: launcherSha },
  });
  await releases.put(`feeds/v1/${feedId}/manifest.json`, feedBytes, {
    httpMetadata: { contentType: "application/json" },
    customMetadata: { sha256: feedId },
  });
  await releases.put(`feeds/v1/${feedId}/manifest.json.sig`, "fixture-signature", {
    customMetadata: { sha256: createHash("sha256").update("fixture-signature").digest("hex") },
  });
  const promoteFrom = (sourceRepository) => channels.put("stable/v1.json", JSON.stringify({
    schema_version: 1,
    channel: "stable",
    feed_id: feedId,
    version: "0.5.6",
    promoted_at: "2026-08-13T00:00:00Z",
    source_repository: sourceRepository,
    source_commit: "a".repeat(40),
    github_run_id: "1",
    github_run_attempt: 1,
  }));
  for (const [sourceRepository, expected] of [["PatchTray/PatchTray-Source", 200], ["CyR1en/PatchTray", 503]]) {
    await promoteFrom(sourceRepository);
    const response = await mf.dispatchFetch("https://download-staging.patchtray.io/installer/v1/manifest.json");
    assert(response.status === expected, `manifest status ${response.status} for a pointer from ${sourceRepository}`);
    await response.arrayBuffer();
  }

  await promoteFrom("PatchTray/PatchTray");
  const manifest = await mf.dispatchFetch("https://download-staging.patchtray.io/installer/v1/manifest.json");
  assert(manifest.status === 200, `manifest status ${manifest.status}`);
  assert(manifest.headers.get("x-patchtray-deployment-commit") === "runtime-contract", "deployment commit header");
  assert(manifest.headers.get("x-patchtray-feed-id") === feedId, "manifest feed ID");
  assert(new Uint8Array(await manifest.arrayBuffer()).length === feedBytes.length, "manifest body");

  const manifestHead = await mf.dispatchFetch("https://download-staging.patchtray.io/installer/v1/manifest.json", {
    method: "HEAD",
    headers: { "Accept-Encoding": "identity" },
  });
  assert(manifestHead.status === 200, `manifest HEAD status ${manifestHead.status}`);
  assert(manifestHead.headers.get("x-patchtray-feed-id") === feedId, "manifest HEAD feed ID");
  assert(Number(manifestHead.headers.get("content-length")) === feedBytes.length, "manifest HEAD content length");
  assert((await manifestHead.arrayBuffer()).byteLength === 0, "manifest HEAD has no response body");

  const signature = await mf.dispatchFetch(`https://download-staging.patchtray.io/installer/v1/manifest.json.sig?feed=${feedId}`);
  assert(signature.status === 200, `signature status ${signature.status}`);
  assert(signature.headers.get("x-patchtray-feed-id") === feedId, "signature feed ID");

  const launcherFull = await mf.dispatchFetch("https://download-staging.patchtray.io/PatchTrayInstaller.exe");
  assert(launcherFull.status === 200, `launcher status ${launcherFull.status}`);
  assert(launcherFull.headers.get("cache-control") === "no-store", "stable launcher mapping bypasses cache");
  assert(launcherFull.headers.get("x-patchtray-cache") === null, "stable launcher has no cache marker");
  assert((await launcherFull.arrayBuffer()).byteLength === launcherBytes.length, "launcher length");

  const range = await mf.dispatchFetch("https://download-staging.patchtray.io/PatchTrayInstaller.exe", {
    headers: { Range: "bytes=0-7" },
  });
  assert(range.status === 206, `range status ${range.status}`);
  assert(range.headers.get("x-patchtray-cache") === null, "stable launcher range bypasses cache");
  assert(range.headers.get("content-range") === `bytes 0-7/${launcherBytes.length}`, "content range");
  assert((await range.arrayBuffer()).byteLength === 8, "range length");

  const method = await mf.dispatchFetch("https://download-staging.patchtray.io/PatchTrayInstaller.exe", { method: "POST" });
  assert(method.status === 405 && method.headers.get("allow") === "GET, HEAD", "method allowlist");
  const record = await mf.dispatchFetch("https://download-staging.patchtray.io/records/releases/secret.json");
  assert(record.status === 404, "internal records are not public");
  console.log("workerd runtime contract passed");
} finally {
  await mf.dispose();
}

function assert(condition, label) {
  if (!condition) throw new Error(`Runtime contract failed: ${label}`);
}
