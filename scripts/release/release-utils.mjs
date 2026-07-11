import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const repoRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../..",
);

const semverPattern =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

export function parseArgs(argv) {
  const args = new Map();

  for (let index = 0; index < argv.length; index += 2) {
    const key = argv[index];
    const value = argv[index + 1];
    if (!key?.startsWith("--") || value === undefined) {
      throw new Error(`Expected --name value arguments; received '${key ?? ""}'.`);
    }
    args.set(key.slice(2), value);
  }

  return args;
}

export function requiredArg(args, name) {
  const value = args.get(name);
  if (!value) {
    throw new Error(`Missing required --${name} argument.`);
  }
  return value;
}

export function normalizeVersion(
  value,
  { stableOnly = false, prereleaseOnly = false } = {},
) {
  if (stableOnly && prereleaseOnly) {
    throw new Error("A version cannot be both stable-only and prerelease-only.");
  }

  const version = value;
  const match = semverPattern.exec(version);
  if (!match) {
    throw new Error(`'${value}' is not a valid Semantic Version.`);
  }
  if (stableOnly && (match[4] || match[5])) {
    throw new Error("Production tags must use a stable x.y.z version.");
  }
  if (prereleaseOnly && !match[4]) {
    throw new Error(
      "Beta versions must include a Semantic Version prerelease identifier.",
    );
  }
  return version;
}

export function releaseTag(channel, version) {
  if (channel === "production") {
    return `v${normalizeVersion(version, { stableOnly: true })}`;
  }
  if (channel === "beta") {
    return `beta-v${normalizeVersion(version, { prereleaseOnly: true })}`;
  }
  throw new Error(`Unknown release channel '${channel}'.`);
}

export function assertReleaseTag(channel, version, tag) {
  const expectedTag = releaseTag(channel, version);
  if (tag !== expectedTag) {
    throw new Error(
      `${channel} tag '${tag}' does not match version '${version}'; expected '${expectedTag}'.`,
    );
  }
  return tag;
}

export async function readJson(filePath) {
  return JSON.parse(await readFile(filePath, "utf8"));
}

export async function committedVersions() {
  const packageJson = await readJson(path.join(repoRoot, "package.json"));
  const packageLock = await readJson(path.join(repoRoot, "package-lock.json"));
  const tauriConfig = await readJson(
    path.join(repoRoot, "src-tauri", "tauri.conf.json"),
  );
  const cargoToml = await readFile(
    path.join(repoRoot, "src-tauri", "Cargo.toml"),
    "utf8",
  );
  const cargoLock = await readFile(
    path.join(repoRoot, "src-tauri", "Cargo.lock"),
    "utf8",
  );

  const cargoPackage = /^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(
    cargoToml,
  );
  const cargoLockPackage =
    /\[\[package\]\]\s*\nname = "patchtray"\s*\nversion = "([^"]+)"/.exec(
      cargoLock.replaceAll("\r\n", "\n"),
    );

  if (!cargoPackage || !cargoLockPackage) {
    throw new Error("Could not read the PatchTray Cargo package versions.");
  }

  return {
    "package.json": packageJson.version,
    "package-lock.json": packageLock.version,
    "package-lock root package": packageLock.packages?.[""]?.version,
    "src-tauri/Cargo.toml": cargoPackage[1],
    "src-tauri/Cargo.lock": cargoLockPackage[1],
    "src-tauri/tauri.conf.json": tauriConfig.version,
  };
}

export async function assertCommittedVersionsAligned() {
  const versions = await committedVersions();
  const uniqueVersions = new Set(Object.values(versions));
  if (uniqueVersions.size !== 1 || uniqueVersions.has(undefined)) {
    const details = Object.entries(versions)
      .map(([file, version]) => `${file}=${version ?? "missing"}`)
      .join(", ");
    throw new Error(`Committed versions are not aligned: ${details}`);
  }
  return Object.values(versions)[0];
}

export function validateHttpsUrl(value, name) {
  const url = new URL(value);
  if (url.protocol !== "https:") {
    throw new Error(`${name} must use HTTPS.`);
  }
  return url.toString();
}
