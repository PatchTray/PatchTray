import { createHash } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";

export const LICENSE_INPUT_PATHS = [
  "package.json",
  "package-lock.json",
  "src-tauri/Cargo.toml",
  "src-tauri/Cargo.lock",
  "src-tauri/about.toml",
  "src-tauri/about.hbs",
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

function readNormalizedText(filePath) {
  return readFileSync(filePath, "utf8").replace(/\r\n?/g, "\n");
}

function digestFile(filePath) {
  return createHash("sha256").update(readNormalizedText(filePath)).digest("hex");
}

function digestInputs(repoRoot) {
  const hash = createHash("sha256");
  for (const relativePath of LICENSE_INPUT_PATHS) {
    hash.update(relativePath);
    hash.update("\0");
    hash.update(readNormalizedText(path.join(repoRoot, relativePath)));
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
