#!/usr/bin/env node

import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const repoRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);

const semverPattern =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

type JsonObject = Record<string, unknown>;

type VersionFiles = {
  packageJson: string;
  packageLock: string;
  cargoToml: string;
  cargoLock: string;
  tauriConfig: string;
};

function parseJson(source: string, fileName: string): JsonObject {
  let value: unknown;

  try {
    value = JSON.parse(source);
  } catch (error) {
    throw new Error(
      `${fileName} is not valid JSON: ${error instanceof Error ? error.message : String(error)}`,
    );
  }

  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`${fileName} must contain a JSON object.`);
  }

  return value as JsonObject;
}

function requiredString(
  value: unknown,
  fieldName: string,
  fileName: string,
): string {
  if (typeof value !== "string" || value.length === 0) {
    throw new Error(`${fileName} is missing string field '${fieldName}'.`);
  }
  return value;
}

function replaceVersionMatch(
  source: string,
  pattern: RegExp,
  currentVersion: string,
  nextVersion: string,
  fileName: string,
): string {
  const match = pattern.exec(source);
  if (match?.[2] !== currentVersion) {
    throw new Error(`The ${fileName} version changed unexpectedly.`);
  }

  return source.replace(
    pattern,
    (_match, prefix: string, _version: string, suffix: string) =>
      `${prefix}${nextVersion}${suffix}`,
  );
}

function replacePackageJsonVersion(
  source: string,
  currentVersion: string,
  nextVersion: string,
): string {
  return replaceVersionMatch(
    source,
    /("name"\s*:\s*"patchtray",\r?\n\s*"private"\s*:\s*true,\r?\n\s*"version"\s*:\s*")([^"]+)(")/,
    currentVersion,
    nextVersion,
    "package.json",
  );
}

function replacePackageLockVersions(
  source: string,
  currentVersion: string,
  nextVersion: string,
): string {
  const topLevel = replaceVersionMatch(
    source,
    /^(\{\r?\n\s*"name"\s*:\s*"patchtray",\r?\n\s*"version"\s*:\s*")([^"]+)(")/,
    currentVersion,
    nextVersion,
    "package-lock.json top-level",
  );

  return replaceVersionMatch(
    topLevel,
    /("packages"\s*:\s*\{\r?\n\s*""\s*:\s*\{\r?\n\s*"name"\s*:\s*"patchtray",\r?\n\s*"version"\s*:\s*")([^"]+)(")/,
    currentVersion,
    nextVersion,
    "package-lock.json root package",
  );
}

function replaceTauriConfigVersion(
  source: string,
  currentVersion: string,
  nextVersion: string,
): string {
  return replaceVersionMatch(
    source,
    /("productName"\s*:\s*"PatchTray",\r?\n\s*"version"\s*:\s*")([^"]+)(")/,
    currentVersion,
    nextVersion,
    "src-tauri/tauri.conf.json",
  );
}

function normalizeVersionArgument(value: string | undefined): string {
  if (!value) {
    throw new Error(
      "Missing version. Usage: npx tsx scripts/bump-version.ts <version|v-tag>",
    );
  }

  const version = value.startsWith("v") ? value.slice(1) : value;
  if (!semverPattern.test(version)) {
    throw new Error(`'${value}' is not a valid Semantic Version or v-prefixed tag.`);
  }

  return version;
}

function cargoPackageVersion(source: string, fileName: string): string {
  const match = /^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(source);
  if (!match?.[1]) {
    throw new Error(`Could not find the [package] version in ${fileName}.`);
  }
  return match[1];
}

function cargoLockPackageVersion(source: string): string {
  const match =
    /\[\[package\]\]\r?\nname = "patchtray"\r?\nversion = "([^"]+)"/.exec(
      source,
    );
  if (!match?.[1]) {
    throw new Error("Could not find the PatchTray package version in src-tauri/Cargo.lock.");
  }
  return match[1];
}

function replaceCargoPackageVersion(
  source: string,
  currentVersion: string,
  nextVersion: string,
): string {
  const packageBlock = /(^\[package\][\s\S]*?^version\s*=\s*")([^"]+)(")/m;
  const match = packageBlock.exec(source);
  if (match?.[2] !== currentVersion) {
    throw new Error("The src-tauri/Cargo.toml package version changed unexpectedly.");
  }
  return source.replace(
    packageBlock,
    (_match, prefix: string, _version: string, suffix: string) =>
      `${prefix}${nextVersion}${suffix}`,
  );
}

function replaceCargoLockVersion(
  source: string,
  currentVersion: string,
  nextVersion: string,
): string {
  const patchtrayPackage =
    /(\[\[package\]\]\r?\nname = "patchtray"\r?\nversion = ")([^"]+)(")/;
  const match = patchtrayPackage.exec(source);
  if (match?.[2] !== currentVersion) {
    throw new Error("The src-tauri/Cargo.lock package version changed unexpectedly.");
  }
  return source.replace(
    patchtrayPackage,
    (_match, prefix: string, _version: string, suffix: string) =>
      `${prefix}${nextVersion}${suffix}`,
  );
}

async function readVersionFiles(): Promise<VersionFiles> {
  const file = (relativePath: string) => readFile(path.join(repoRoot, relativePath), "utf8");

  const [packageJson, packageLock, cargoToml, cargoLock, tauriConfig] =
    await Promise.all([
      file("package.json"),
      file("package-lock.json"),
      file("src-tauri/Cargo.toml"),
      file("src-tauri/Cargo.lock"),
      file("src-tauri/tauri.conf.json"),
    ]);

  return { packageJson, packageLock, cargoToml, cargoLock, tauriConfig };
}

async function bumpVersion(nextVersion: string): Promise<void> {
  const sources = await readVersionFiles();
  const packageJson = parseJson(sources.packageJson, "package.json");
  const packageLock = parseJson(sources.packageLock, "package-lock.json");
  const tauriConfig = parseJson(
    sources.tauriConfig,
    "src-tauri/tauri.conf.json",
  );
  const lockPackages = packageLock.packages;

  if (
    typeof lockPackages !== "object" ||
    lockPackages === null ||
    Array.isArray(lockPackages)
  ) {
    throw new Error("package-lock.json is missing its packages object.");
  }

  const lockRoot = (lockPackages as JsonObject)[""];
  if (typeof lockRoot !== "object" || lockRoot === null || Array.isArray(lockRoot)) {
    throw new Error("package-lock.json is missing its root package entry.");
  }

  const versions = {
    "package.json": requiredString(packageJson.version, "version", "package.json"),
    "package-lock.json": requiredString(
      packageLock.version,
      "version",
      "package-lock.json",
    ),
    "package-lock root package": requiredString(
      (lockRoot as JsonObject).version,
      "version",
      "package-lock.json root package",
    ),
    "src-tauri/Cargo.toml": cargoPackageVersion(
      sources.cargoToml,
      "src-tauri/Cargo.toml",
    ),
    "src-tauri/Cargo.lock": cargoLockPackageVersion(sources.cargoLock),
    "src-tauri/tauri.conf.json": requiredString(
      tauriConfig.version,
      "version",
      "src-tauri/tauri.conf.json",
    ),
  };
  const currentVersions = new Set(Object.values(versions));

  if (currentVersions.size !== 1) {
    const details = Object.entries(versions)
      .map(([fileName, version]) => `${fileName}=${version}`)
      .join(", ");
    throw new Error(`Current versions are not aligned: ${details}`);
  }

  const currentVersion = versions["package.json"];
  if (currentVersion === nextVersion) {
    console.log(`PatchTray is already at ${nextVersion}; no files changed.`);
    return;
  }

  const updates = new Map<string, string>([
    [
      "package.json",
      replacePackageJsonVersion(sources.packageJson, currentVersion, nextVersion),
    ],
    [
      "package-lock.json",
      replacePackageLockVersions(sources.packageLock, currentVersion, nextVersion),
    ],
    [
      "src-tauri/Cargo.toml",
      replaceCargoPackageVersion(sources.cargoToml, currentVersion, nextVersion),
    ],
    [
      "src-tauri/Cargo.lock",
      replaceCargoLockVersion(sources.cargoLock, currentVersion, nextVersion),
    ],
    [
      "src-tauri/tauri.conf.json",
      replaceTauriConfigVersion(sources.tauriConfig, currentVersion, nextVersion),
    ],
  ]);

  await Promise.all(
    [...updates].map(([relativePath, contents]) =>
      writeFile(path.join(repoRoot, relativePath), contents, "utf8"),
    ),
  );

  console.log(`Updated PatchTray ${currentVersion} -> ${nextVersion}:`);
  for (const relativePath of updates.keys()) {
    console.log(`- ${relativePath}`);
  }
}

async function main(): Promise<void> {
  if (process.argv.length !== 3) {
    throw new Error(
      "Usage: npx tsx scripts/bump-version.ts <version|v-tag>",
    );
  }
  await bumpVersion(normalizeVersionArgument(process.argv[2]));
}

const invokedAsScript =
  process.argv[1] !== undefined &&
  pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url;

if (invokedAsScript) {
  main().catch((error: unknown) => {
    console.error(`error: ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  });
}
