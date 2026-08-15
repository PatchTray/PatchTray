import { createHash } from "node:crypto";
import fs, { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";

export const LICENSE_INPUT_PATHS = [
  "package.json",
  "package-lock.json",
  "src-tauri/Cargo.toml",
  "src-tauri/Cargo.lock",
  "src-tauri/about.toml",
  "src-tauri/about.hbs",
  "installer/launcher/Cargo.toml",
  "installer/launcher/Cargo.lock",
  "installer/launcher/about.toml",
  "installer/launcher/about.hbs",
  "installer/launcher/rust-toolchain.toml",
  "installer/launcher/resources/THIRD_PARTY_NOTICES.txt",
  "src/data/licenses.curated.json",
  "scripts/licenses/cache.mjs",
  "scripts/licenses/generate-licenses.mjs",
];

export const LICENSE_OUTPUT_PATHS = [
  "src/data/licenses.generated.ts",
  "THIRD_PARTY_NOTICES.txt",
];

export const LICENSE_STATE_PATH = "scripts/licenses/generated-state.json";

const STATE_VERSION = 1;

const LAUNCHER_WORKSPACE_PATTERNS = [
  /^Cargo\.toml$/,
  /^Cargo\.lock$/,
  /^build\.rs$/,
  /^about\.toml$/,
  /^about\.hbs$/,
  /^rust-toolchain\.toml$/,
  /^THIRD_PARTY_NOTICES\.txt$/,
];

const IGNORED_DIRS = new Set([
  "target",
  "node_modules",
  ".git",
]);

export function collectLauncherWorkspaceFiles(dir, repoRoot, options = {}) {
  if (!existsSync(dir)) return [];
  const readdir = options.readdirSync ?? fs.readdirSync;
  const entries = [];
  const items = readdir(dir, { withFileTypes: true });
  for (const item of items) {
    const fullPath = path.join(dir, item.name);
    if (item.isDirectory()) {
      if (!IGNORED_DIRS.has(item.name)) {
        entries.push(...collectLauncherWorkspaceFiles(fullPath, repoRoot, options));
      }
    } else if (item.isFile()) {
      if (LAUNCHER_WORKSPACE_PATTERNS.some((p) => p.test(item.name))) {
        const relPath = path.relative(repoRoot, fullPath).replace(/\\/g, "/");
        entries.push(relPath);
      }
    }
  }
  return entries;
}

export function getAllLicenseInputPaths(repoRoot) {
  const paths = new Set(LICENSE_INPUT_PATHS);
  const launcherDir = path.join(repoRoot, "installer", "launcher");
  if (existsSync(launcherDir)) {
    const workspaceFiles = collectLauncherWorkspaceFiles(launcherDir, repoRoot);
    for (const file of workspaceFiles) {
      paths.add(file);
    }
  }
  return Array.from(paths).sort((a, b) => a.localeCompare(b));
}

function readNormalizedText(filePath) {
  return readFileSync(filePath, "utf8").replace(/\r\n?/g, "\n");
}

function digestFile(filePath) {
  return createHash("sha256").update(readNormalizedText(filePath)).digest("hex");
}

function digestInputs(repoRoot) {
  const hash = createHash("sha256");
  const allPaths = getAllLicenseInputPaths(repoRoot);
  for (const relativePath of allPaths) {
    hash.update(relativePath);
    hash.update("\0");
    const fullPath = path.join(repoRoot, relativePath);
    if (existsSync(fullPath)) {
      hash.update(readNormalizedText(fullPath));
    } else {
      hash.update("<MISSING>");
    }
    hash.update("\0");
  }
  return hash.digest("hex");
}

function createState(repoRoot) {
  return {
    version: STATE_VERSION,
    inputHash: digestInputs(repoRoot),
    outputHashes: Object.fromEntries(
      LICENSE_OUTPUT_PATHS.map((relativePath) => [
        relativePath,
        digestFile(path.join(repoRoot, relativePath)),
      ]),
    ),
  };
}

export function isLicenseStateCurrent(repoRoot) {
  const statePath = path.join(repoRoot, LICENSE_STATE_PATH);
  const outputMissing = LICENSE_OUTPUT_PATHS.some((file) => !existsSync(path.join(repoRoot, file)));
  if (!existsSync(statePath) || outputMissing) {
    return false;
  }

  try {
    const stored = JSON.parse(readFileSync(statePath, "utf8"));
    const current = createState(repoRoot);
    return (
      stored.version === current.version &&
      stored.inputHash === current.inputHash &&
      LICENSE_OUTPUT_PATHS.every(
        (relativePath) => stored.outputHashes?.[relativePath] === current.outputHashes[relativePath],
      )
    );
  } catch {
    return false;
  }
}

export function writeLicenseState(repoRoot) {
  const statePath = path.join(repoRoot, LICENSE_STATE_PATH);
  writeFileSync(statePath, `${JSON.stringify(createState(repoRoot), null, 2)}\n`);
  return statePath;
}
