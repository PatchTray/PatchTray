import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { parseArgs, requiredArg } from "./release-utils.mjs";
import {
  hashFile,
  readPublicationPlan,
  validatePublicationPlan,
} from "./r2-publication-plan.mjs";

export const LATEST_JSON_URL =
  "https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json";

async function responseHash(response) {
  if (!response.body) throw new Error("Public response omitted its body.");
  const digest = createHash("sha256");
  let size = 0;
  for await (const chunk of response.body) {
    const bytes = Buffer.from(chunk);
    digest.update(bytes);
    size += bytes.length;
  }
  return { size, sha256: digest.digest("hex") };
}

async function verifyPublicObject(object, feedId, fetchImpl) {
  const local = await hashFile(object.source);
  if (local.size !== object.size || local.sha256 !== object.sha256) {
    throw new Error(`Local bytes changed after publication: ${object.source}`);
  }
  const response = await fetchImpl(object.public_url, {
    headers: { "Accept-Encoding": "identity" },
  });
  if (response.status !== 200) {
    throw new Error(`Public verification returned ${response.status} for ${object.key}.`);
  }
  const expectedCache = ["feed", "feed-signature"].includes(object.kind)
    ? "no-store"
    : object.headers["Cache-Control"];
  if (
    response.headers.get("content-length") !== String(object.size) ||
    response.headers.get("content-type") !== object.headers["Content-Type"] ||
    response.headers.get("content-disposition") !==
      object.headers["Content-Disposition"] ||
    response.headers.get("cache-control") !== expectedCache
  ) {
    throw new Error(`Public headers differ for ${object.key}.`);
  }
  if (
    ["feed", "feed-signature"].includes(object.kind) &&
    response.headers.get("x-patchtray-feed-id") !== feedId
  ) {
    throw new Error(`Public feed-ID binding differs for ${object.key}.`);
  }
  const downloaded = await responseHash(response);
  if (downloaded.size !== object.size || downloaded.sha256 !== object.sha256) {
    throw new Error(`Public bytes differ for ${object.key}.`);
  }
}

export async function verifyPublication(
  plan,
  { fetchImpl = fetch, latestJsonUrl = LATEST_JSON_URL, stable = false } = {},
) {
  validatePublicationPlan(plan);
  for (const object of plan.objects) {
    if (object.public_url) {
      await verifyPublicObject(object, plan.feed_id, fetchImpl);
    }
  }

  const latestResponse = await fetchImpl(latestJsonUrl, {
    headers: { "Accept-Encoding": "identity", "Cache-Control": "no-cache" },
  });
  if (latestResponse.status !== 200) {
    throw new Error(`Public latest.json returned ${latestResponse.status}.`);
  }
  const latestBytes = Buffer.from(await latestResponse.arrayBuffer());
  if (latestBytes.length === 0 || latestBytes.length > 64 * 1024) {
    throw new Error("Public latest.json is empty or oversized.");
  }
  let latest;
  try {
    latest = JSON.parse(latestBytes.toString("utf8"));
  } catch {
    throw new Error("Public latest.json is not valid JSON.");
  }
  const expectedBundleUrl =
    `https://github.com/PatchTray/PatchTray/releases/download/v${plan.version}/PatchTraySetup.exe`;
  if (
    latest?.version !== plan.version ||
    latest.platforms?.["windows-x86_64"]?.url !== expectedBundleUrl
  ) {
    throw new Error("Public latest.json does not target the versioned PatchTraySetup.exe bundle.");
  }
  const feedObject = plan.objects.find((object) => object.kind === "feed");
  const feed = JSON.parse(await readFile(feedObject.source, "utf8"));
  if (
    latest.platforms["windows-x86_64"].signature !==
    feed.payload.updater_signature
  ) {
    throw new Error("Public latest.json and installer feed use different updater signatures.");
  }
  if (stable) {
    const signatureObject = plan.objects.find(
      (object) => object.kind === "feed-signature",
    );
    await verifyPublicObject(
      {
        ...feedObject,
        public_url: "https://download.patchtray.io/installer/v1/manifest.json",
      },
      plan.feed_id,
      fetchImpl,
    );
    await verifyPublicObject(
      {
        ...signatureObject,
        public_url: `https://download.patchtray.io/installer/v1/manifest.json.sig?feed=${plan.feed_id}`,
      },
      plan.feed_id,
      fetchImpl,
    );
  }
  return { version: plan.version, feedId: plan.feed_id };
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const stable = args.get("stable") ?? "false";
  if (stable !== "true" && stable !== "false") {
    throw new Error("--stable must be true or false.");
  }
  const plan = await readPublicationPlan(requiredArg(args, "plan"));
  const result = await verifyPublication(plan, { stable: stable === "true" });
  console.log(`verified_version=${result.version}`);
  console.log(`verified_feed_id=${result.feedId}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
