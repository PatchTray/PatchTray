import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import {
  normalizeVersion,
  parseArgs,
  requiredArg,
} from "./release-utils.mjs";
import { decodeTauriSignature } from "./tauri-signature-utils.mjs";

const DELIVERY_ORIGIN = "https://download.patchtray.io";
const MAX_PAYLOAD_BYTES = 500_000_000;
const MAX_FEED_LIFETIME_MS = 90 * 24 * 60 * 60 * 1000;
const MINIMUM_LAUNCHER_VERSION = "1.0.0";

function utcTimestamp(value, name) {
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/.test(value)) {
    throw new Error(`${name} must be a whole-second RFC 3339 UTC timestamp.`);
  }
  const milliseconds = Date.parse(value);
  if (
    !Number.isFinite(milliseconds) ||
    new Date(milliseconds).toISOString().replace(".000Z", "Z") !== value
  ) {
    throw new Error(`${name} is not a valid UTC timestamp.`);
  }
  return milliseconds;
}

function normalizeProductVersion(value) {
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:\.0)?$/.exec(
    value,
  );
  if (!match) {
    throw new Error(
      "--verified-product-version must be canonical x.y.z or numeric x.y.z.0.",
    );
  }
  return `${match[1]}.${match[2]}.${match[3]}`;
}

function canonicalUpdaterSignature(encodedSignature) {
  const envelope = decodeTauriSignature(encodedSignature);
  const lines = envelope.slice(0, -1).split("\n");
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
    throw new Error("Tauri updater signature contains forbidden controls.");
  }
  const canonical = Buffer.from(envelope, "utf8").toString("base64");
  if (canonical.length > 8192) {
    throw new Error("Tauri updater signature exceeds the 8 KiB feed limit.");
  }
  return canonical;
}

export async function generateInstallerFeed({
  bundlePath,
  signaturePath,
  version: versionInput,
  verifiedProductVersion,
  publishedAt,
  expiresAt,
  outputPath,
}) {
  if (path.basename(bundlePath) !== "PatchTraySetup.exe") {
    throw new Error("--bundle must name the final PatchTraySetup.exe bundle.");
  }
  if (path.basename(outputPath) !== "installer-manifest-v1.json") {
    throw new Error("--output must end with installer-manifest-v1.json.");
  }

  const version = normalizeVersion(versionInput, { stableOnly: true });
  if (normalizeProductVersion(verifiedProductVersion) !== version) {
    throw new Error("Verified ProductVersion does not match the release version.");
  }

  const publishedMilliseconds = utcTimestamp(publishedAt, "--published-at");
  const expiresMilliseconds = utcTimestamp(expiresAt, "--expires-at");
  const lifetime = expiresMilliseconds - publishedMilliseconds;
  if (lifetime <= 0 || lifetime > MAX_FEED_LIFETIME_MS) {
    throw new Error("Feed expiry must be after publication and at most 90 days later.");
  }

  const bundle = await readFile(bundlePath);
  if (bundle.length === 0 || bundle.length > MAX_PAYLOAD_BYTES) {
    throw new Error(
      `PatchTraySetup.exe must be between 1 and ${MAX_PAYLOAD_BYTES} bytes.`,
    );
  }
  const sha256 = createHash("sha256").update(bundle).digest("hex");
  const updaterSignature = canonicalUpdaterSignature(
    await readFile(signaturePath, "utf8"),
  );

  const manifest = {
    schema_version: 1,
    channel: "stable",
    published_at: publishedAt,
    expires_at: expiresAt,
    minimum_launcher_version: MINIMUM_LAUNCHER_VERSION,
    payload: {
      architecture: "x86_64",
      version,
      url: `${DELIVERY_ORIGIN}/releases/${version}/${sha256}/PatchTraySetup.exe`,
      size: bundle.length,
      sha256,
      updater_signature: updaterSignature,
    },
  };
  const bytes = Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  JSON.parse(bytes.toString("utf8"));
  const feedId = createHash("sha256").update(bytes).digest("hex");

  await writeFile(outputPath, bytes, { flag: "wx" });
  return { bytes, feedId, manifest };
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const result = await generateInstallerFeed({
    bundlePath: path.resolve(requiredArg(args, "bundle")),
    signaturePath: path.resolve(requiredArg(args, "signature")),
    version: requiredArg(args, "version"),
    verifiedProductVersion: requiredArg(args, "verified-product-version"),
    publishedAt: requiredArg(args, "published-at"),
    expiresAt: requiredArg(args, "expires-at"),
    outputPath: path.resolve(requiredArg(args, "output")),
  });
  console.log(`feed_id=${result.feedId}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
