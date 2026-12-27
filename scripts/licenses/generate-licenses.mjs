#!/usr/bin/env node
/**
 * Generates PatchTray's third-party license notices:
 *
 *   npm production dependencies -> GENERATED_NPM_LICENSE_GROUPS (license-checker-rseidelsohn,
 *                                  grouped by identical license text)
 *   Rust crate trees            -> RUST_NOTICES_TEXT (cargo-about for src-tauri and installer/launcher)
 *   both + curated entries      -> THIRD_PARTY_NOTICES.txt (repo root)
 *
 * Usage: node scripts/licenses/generate-licenses.mjs [--require-tools] [--force]
 *
 * If cargo-about is not on PATH the existing RUST_NOTICES_TEXT is preserved
 * and the run still succeeds, unless --require-tools is passed or CI is set.
 * A cargo-about run that fails (e.g. a crate license outside the accepted
 * list in about.toml) always fails the script — that is a deliberate
 * human decision point, not something to paper over.
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as checkerModule from "license-checker-rseidelsohn";
import {
  isLicenseStateCurrent,
  LICENSE_STATE_PATH,
  writeLicenseState,
} from "./cache.mjs";

const checker = checkerModule.default ?? checkerModule;

// ---------------------------------------------------------------- npm section

export function collectNpmPackages(startDir) {
  if (typeof checker.init !== "function") {
    throw new Error("license-checker-rseidelsohn does not expose `init` — unexpected package version");
  }
  return new Promise((resolve, reject) => {
    // customFormat must be a (truthy) object or licenseText is never read
    // from disk — an empty object enables it without adding default fields.
    checker.init({ start: startDir, production: true, customFormat: {} }, (error, packages) => {
      if (error) {
        reject(error);
      } else {
        resolve(packages);
      }
    });
  });
}

// license-checker only recognizes a narrow set of license file names
// (LICENSE, LICENSE-<x>, COPYING, then README as a last resort). Packages
// like @tauri-apps/api ship LICENSE_MIT / LICENSE_APACHE-2.0, which it
// doesn't recognize, so it reports the README as the "license text".
// Recover by reading real license files straight from the package directory.
const LICENSE_FILE_PATTERN = /^(LICEN[SC]E|COPYING)[-_.]?/i;

export function readLicenseFilesFromPackageDir(info) {
  if (!info.path) {
    return "";
  }
  let files;
  try {
    files = readdirSync(info.path);
  } catch {
    return "";
  }
  const candidates = files
    .filter((file) => LICENSE_FILE_PATTERN.test(file))
    .filter((file) => {
      try {
        return statSync(path.join(info.path, file)).isFile();
      } catch {
        return false;
      }
    })
    .sort();
  if (candidates.length === 0) {
    return "";
  }
  return candidates.map((file) => readFileSync(path.join(info.path, file), "utf8").trim()).join("\n\n");
}

export function toLicenseEntries(packages) {
  const entries = [];
  for (const [key, info] of Object.entries(packages)) {
    // Keys are "name@version"; scoped names contain an earlier "@".
    const at = key.lastIndexOf("@");
    const packageName = key.slice(0, at);
    const version = key.slice(at + 1);
    if (packageName === "patchtray") {
      continue; // the application itself, not a third party
    }
    let text = (info.licenseText ?? "").trim();
    if (!text || /readme/i.test(info.licenseFile ?? "")) {
      text = readLicenseFilesFromPackageDir(info) || text;
    }
    if (!text) {
      console.warn(`warning: skipping ${key} — no license text found`);
      continue;
    }
    const copyrightLine = text.match(/^copyright.*$/im);
    const licenseIds = (Array.isArray(info.licenses) ? info.licenses : [info.licenses])
      .filter(Boolean)
      .map((id) => String(id).toLowerCase());
    entries.push({
      name: `${packageName} (${version})`,
      copyright: copyrightLine ? copyrightLine[0].trim() : "",
      license: licenseIds.join(" or ") || "unknown",
      text,
    });
  }
  entries.sort((a, b) => a.name.localeCompare(b.name));
  return entries;
}

// Packages whose license bodies are identical modulo copyright lines and
// whitespace share one LicenseGroup: the shared text is emitted once and each
// member keeps its own copyright notice in `packages`.
export function groupByLicenseText(entries) {
  const groups = new Map();
  for (const entry of entries) {
    const key = entry.text.replace(/^copyright.*$/gim, "").replace(/\s+/g, " ").trim();
    let group = groups.get(key);
    if (!group) {
      group = { license: entry.license, text: entry.text, packages: [] };
      groups.set(key, group);
    }
    group.packages.push({ name: entry.name, copyright: entry.copyright });
  }
  const result = [...groups.values()];
  for (const group of result) {
    group.packages.sort((a, b) => a.name.localeCompare(b.name));
  }
  result.sort((a, b) => a.packages[0].name.localeCompare(b.packages[0].name));
  return result;
}

// -------------------------------------------------------------- rust section

export function readExistingRustNotices(generatedTsPath) {
  try {
    const current = readFileSync(generatedTsPath, "utf8");
    const match = current.match(/export const RUST_NOTICES_TEXT = ("(?:[^"\\]|\\.)*");/);
    return match ? JSON.parse(match[1]) : "";
  } catch {
    return "";
  }
}

export function parseCargoAboutOutput(raw) {
  if (typeof raw !== "string" || !raw.trim()) {
    throw new Error("cargo-about output contains no license blocks");
  }
  const normalized = raw.replace(/\r\n/g, "\n");

  const firstDividerIndex = normalized.indexOf("=".repeat(80));
  if (firstDividerIndex === -1) {
    throw new Error("cargo-about output contains no license block dividers");
  }
  const prefix = normalized.slice(0, firstDividerIndex);
  if (prefix.trim().length > 0) {
    throw new Error(`Unparsed prefix in cargo-about output: "${prefix.trim()}"`);
  }

  const blockRegex = /={80}\n([^\n]+)\n={80}\n\nUsed by:\n([\s\S]*?)\n\n([\s\S]*?)(?=(?:\n={80}\n[^\n]+\n={80}\n\nUsed by:|$))/g;
  blockRegex.lastIndex = firstDividerIndex;

  const blocks = [];
  let lastIndex = firstDividerIndex;
  let match;

  while ((match = blockRegex.exec(normalized)) !== null) {
    if (match.index !== lastIndex) {
      const gap = normalized.slice(lastIndex, match.index);
      if (gap.trim().length > 0) {
        throw new Error(`Malformed separator or unparsed content between blocks: "${gap.trim()}"`);
      }
    }

    const header = match[1].trim();
    if (!header) {
      throw new Error("License block has an empty header");
    }

    const usedByRaw = match[2];
    const crateLines = usedByRaw
      .split("\n")
      .map((l) => l.trim())
      .filter(Boolean);

    const crates = [];
    for (const line of crateLines) {
      if (!line.startsWith("- ")) {
        throw new Error(`Malformed crate line in "Used by" section: "${line}"`);
      }
      const crateName = line.slice(2).trim();
      if (!crateName) {
        throw new Error("Empty crate entry in 'Used by' section");
      }
      crates.push(crateName);
    }

    if (crates.length === 0) {
      throw new Error(`License block "${header}" has no crates listed in "Used by"`);
    }

    const text = match[3].trim();
    if (!text) {
      throw new Error(`License block "${header}" has empty license text`);
    }

    if (/^(?:={80}|-{80})$/m.test(text) || /\nUsed by:\n/.test(text)) {
      throw new Error(`Malformed separator or unparsed content between blocks: "${header}"`);
    }

    blocks.push({
      header,
      crates,
      text,
    });

    lastIndex = match.index + match[0].length;
  }

  if (blocks.length === 0) {
    throw new Error("cargo-about output contains zero valid license blocks");
  }

  const suffix = normalized.slice(lastIndex);
  if (suffix.trim().length > 0) {
    throw new Error(`Unparsed trailing content in cargo-about output: "${suffix.trim()}"`);
  }

  return blocks;
}

export function formatNoticeBlocks(blocks) {
  if (!blocks || blocks.length === 0) {
    return "";
  }

  const mergedMap = new Map();
  for (const block of blocks) {
    const key = `${block.header}\n---\n${block.text}`;
    let existing = mergedMap.get(key);
    if (!existing) {
      existing = {
        header: block.header,
        crates: new Set(),
        text: block.text,
      };
      mergedMap.set(key, existing);
    }
    for (const crate of block.crates) {
      existing.crates.add(crate);
    }
  }

  const sortedBlocks = Array.from(mergedMap.values()).sort((a, b) => {
    const headerCmp = a.header.localeCompare(b.header);
    if (headerCmp !== 0) return headerCmp;
    return a.text.localeCompare(b.text);
  });

  const formattedBlocks = sortedBlocks.map((block) => {
    const sortedCrates = Array.from(block.crates).sort((a, b) => a.localeCompare(b));
    const usedByLines = sortedCrates.map((c) => `  - ${c}`).join("\n");
    return `${"=".repeat(80)}
${block.header}
${"=".repeat(80)}

Used by:
${usedByLines}

${block.text}
`;
  });

  return formattedBlocks.join("\n") + "\n";
}

export function mergeRustNotices(outputs) {
  const allBlocks = [];
  for (const rawOutput of outputs) {
    const blocks = parseCargoAboutOutput(rawOutput);
    allBlocks.push(...blocks);
  }
  return formatNoticeBlocks(allBlocks);
}

export function getProductionMetadataArgs(workspaceDir, options = {}) {
  const targetPlatform = options.targetPlatform ?? "x86_64-pc-windows-msvc";
  return [
    "metadata",
    "--manifest-path",
    path.join(workspaceDir, "Cargo.toml"),
    "--locked",
    "--filter-platform",
    targetPlatform,
    "--format-version",
    "1",
  ];
}

export function getProductionTreeArgs(
  workspaceDir,
  rootPackageName = "patchtray-installer",
  options = {}
) {
  const targetPlatform = options.targetPlatform ?? "x86_64-pc-windows-msvc";
  return [
    "tree",
    "--manifest-path",
    path.join(workspaceDir, "Cargo.toml"),
    "-p",
    rootPackageName,
    "--target",
    targetPlatform,
    "--edges",
    "normal",
    "--prefix",
    "none",
    "--format",
    "{p}",
    "--locked",
  ];
}

const CARGO_TREE_LINE_REGEX = /^([a-zA-Z0-9_-]+)\s+v([0-9][0-9A-Za-z.-]*(?:\+[0-9A-Za-z.-]*)?)(?:\s+.*)?$/;

export function parseCargoTreeOutput(raw) {
  if (typeof raw !== "string" || !raw.trim()) {
    throw new Error("cargo tree output contains no packages or is empty");
  }

  const lines = raw
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);

  if (lines.length === 0) {
    throw new Error("cargo tree output contains no packages or is empty");
  }

  const unique = new Map();
  for (const line of lines) {
    const match = line.match(CARGO_TREE_LINE_REGEX);
    if (!match) {
      throw new Error(`Malformed cargo tree line: "${line}"`);
    }
    const name = match[1];
    const version = match[2];
    const key = `${name} ${version}`;
    if (!unique.has(key)) {
      unique.set(key, { name, version, key });
    }
  }

  return Array.from(unique.values());
}

export function getProductionDependencyClosure(
  workspaceDir,
  rootPackageName = "patchtray-installer",
  options = {}
) {
  let meta;
  if (options.metadata) {
    meta = options.metadata;
  } else if (options.metadataRunner) {
    meta = options.metadataRunner(workspaceDir, options);
  } else {
    try {
      const args = getProductionMetadataArgs(workspaceDir, options);
      const stdout = execFileSync("cargo", args, {
        stdio: ["ignore", "pipe", "pipe"],
        encoding: "utf8",
      });
      meta = JSON.parse(stdout);
    } catch (err) {
      throw new Error(`Failed to execute or parse cargo metadata for ${workspaceDir}: ${err.message}`);
    }
  }

  if (!meta || !Array.isArray(meta.packages) || !meta.resolve || !Array.isArray(meta.resolve.nodes)) {
    throw new Error("Invalid cargo metadata structure");
  }

  const rootPkg = meta.packages.find((p) => p.name === rootPackageName);
  if (!rootPkg) {
    throw new Error(`Root package "${rootPackageName}" not found in cargo metadata`);
  }

  let treeRaw;
  if (typeof options.treeOutput === "string") {
    treeRaw = options.treeOutput;
  } else if (options.treeRunner) {
    treeRaw = options.treeRunner(workspaceDir, rootPackageName, options);
  } else {
    try {
      const args = getProductionTreeArgs(workspaceDir, rootPackageName, options);
      treeRaw = execFileSync("cargo", args, {
        stdio: ["ignore", "pipe", "pipe"],
        encoding: "utf8",
      });
    } catch (err) {
      throw new Error(`Failed to execute cargo tree for ${workspaceDir}: ${err.message}`);
    }
  }

  const treeEntries = parseCargoTreeOutput(treeRaw);
  const treeRoot = treeEntries.find((entry) => entry.name === rootPackageName);
  if (!treeRoot) {
    throw new Error(`Root package "${rootPackageName}" not found in cargo tree output`);
  }

  const pkgMap = new Map(meta.packages.map((p) => [p.id, p]));
  const workspaceMemberIds = new Set(meta.workspace_members ?? []);
  const workspaceMemberNames = new Set(
    (meta.workspace_members ?? [])
      .map((id) => pkgMap.get(id)?.name)
      .filter(Boolean)
  );

  const prodPackages = [];
  const crateKeys = new Set();

  for (const entry of treeEntries) {
    const matches = meta.packages.filter(
      (p) => p.name === entry.name && p.version === entry.version
    );

    if (matches.length === 0) {
      throw new Error(`Package from cargo tree not found in cargo metadata: "${entry.name} ${entry.version}"`);
    }
    if (matches.length > 1) {
      const distinctIds = new Set(matches.map((p) => p.id));
      if (distinctIds.size > 1) {
        throw new Error(`Ambiguous package name-version mapping in cargo metadata for "${entry.name} ${entry.version}"`);
      }
    }

    const pkg = matches[0];
    prodPackages.push(pkg);

    const isWorkspaceMember =
      workspaceMemberIds.has(pkg.id) || workspaceMemberNames.has(pkg.name);
    if (!isWorkspaceMember) {
      crateKeys.add(`${pkg.name} ${pkg.version}`);
    }
  }

  return {
    rootPackage: rootPkg,
    packages: prodPackages,
    crateKeys,
  };
}

export function filterBlocksToProductionClosure(blocks, exactProductionCrateKeys) {
  const filteredBlocks = [];
  for (const block of blocks) {
    const remainingCrates = block.crates.filter((crateStr) => exactProductionCrateKeys.has(crateStr));
    if (remainingCrates.length > 0) {
      filteredBlocks.push({
        header: block.header,
        crates: remainingCrates,
        text: block.text,
      });
    }
  }
  return filteredBlocks;
}

export function getCargoAboutArgs(hbsPath, outputPath, options = {}) {
  const targetPlatform = options.targetPlatform ?? "x86_64-pc-windows-msvc";
  return [
    "about",
    "generate",
    hbsPath,
    "-o",
    outputPath,
    "--target",
    targetPlatform,
    "--locked",
  ];
}

export function runCargoAbout(workspaceDir, hbsPath, options = {}) {
  // cargo-about refuses piped/redirected stdout when it detects PowerShell
  // (encoding hazards), so write to a temp file with -o and read it back.
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "patchtray-licenses-"));
  const outputPath = path.join(tempDir, "rust-notices.txt");
  try {
    const args = getCargoAboutArgs(hbsPath, outputPath, options);
    execFileSync("cargo", args, {
      cwd: workspaceDir,
      stdio: ["ignore", "pipe", "pipe"],
    });
    return readFileSync(outputPath, "utf8");
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
}

export function getRustWorkspaces(repoRoot) {
  const workspaces = [];
  const srcTauriDir = path.join(repoRoot, "src-tauri");
  if (existsSync(path.join(srcTauriDir, "Cargo.toml"))) {
    const srcTauriHbs = existsSync(path.join(srcTauriDir, "about.hbs"))
      ? path.join(srcTauriDir, "about.hbs")
      : "about.hbs";
    workspaces.push({
      name: "src-tauri",
      dir: srcTauriDir,
      hbsPath: srcTauriHbs,
      tomlPath: path.join(srcTauriDir, "about.toml"),
    });
  }

  const launcherDir = path.join(repoRoot, "installer", "launcher");
  if (existsSync(path.join(launcherDir, "Cargo.toml"))) {
    const launcherHbs = existsSync(path.join(launcherDir, "about.hbs"))
      ? path.join(launcherDir, "about.hbs")
      : (existsSync(path.join(srcTauriDir, "about.hbs"))
          ? path.join(srcTauriDir, "about.hbs")
          : "about.hbs");
    workspaces.push({
      name: "installer/launcher",
      dir: launcherDir,
      hbsPath: launcherHbs,
      tomlPath: path.join(launcherDir, "about.toml"),
    });
  }

  return workspaces;
}

export function generateLauncherProductionNotices(repoRoot, options = {}) {
  const launcherDir = path.join(repoRoot, "installer", "launcher");
  if (!existsSync(path.join(launcherDir, "Cargo.toml"))) {
    throw new Error("installer/launcher workspace not found");
  }

  const closure = getProductionDependencyClosure(launcherDir, "patchtray-installer", options);
  const runner = options.runner ?? runCargoAbout;
  const hbsPath = existsSync(path.join(launcherDir, "about.hbs"))
    ? path.join(launcherDir, "about.hbs")
    : "about.hbs";

  const rawOutput = runner(launcherDir, hbsPath, options);
  const blocks = parseCargoAboutOutput(rawOutput);
  const filteredBlocks = filterBlocksToProductionClosure(blocks, closure.crateKeys);

  const includedCrateKeys = new Set();
  for (const block of filteredBlocks) {
    for (const crate of block.crates) {
      if (!closure.crateKeys.has(crate)) {
        throw new Error(`Selected crate "${crate}" is not in the exact production dependency closure`);
      }
      includedCrateKeys.add(crate);
    }
  }

  for (const crateKey of closure.crateKeys) {
    if (!includedCrateKeys.has(crateKey)) {
      throw new Error(`Production package "${crateKey}" is missing from generated third-party notice blocks`);
    }
  }

  const geistLicensePath = path.join(
    repoRoot,
    "installer",
    "src",
    "Resources",
    "Geist-LICENSE.txt",
  );
  if (!existsSync(geistLicensePath)) {
    throw new Error(`Geist font license not found at ${geistLicensePath}`);
  }
  const geistLicense = readFileSync(geistLicensePath, "utf8").trim();
  return formatNoticeBlocks([
    ...filteredBlocks,
    {
      header: "SIL Open Font License 1.1 (OFL-1.1)",
      crates: ["Geist and Geist Mono 1.7.2"],
      text: geistLicense,
    },
  ]);
}

export function checkLauncherNotices(repoRoot, options = {}) {
  const launcherDir = path.join(repoRoot, "installer", "launcher");
  const resourcePath = path.join(launcherDir, "resources", "THIRD_PARTY_NOTICES.txt");

  if (!existsSync(path.join(launcherDir, "Cargo.toml"))) {
    throw new Error("installer/launcher Cargo.toml not found");
  }
  if (!existsSync(resourcePath)) {
    throw new Error(`Launcher notice resource not found at ${resourcePath}`);
  }

  const resourceContent = readFileSync(resourcePath, "utf8").replace(/\r\n/g, "\n");
  const expectedNotices = generateLauncherProductionNotices(repoRoot, options).replace(/\r\n/g, "\n");

  if (!expectedNotices.trim()) {
    throw new Error("Generated launcher production notices are unexpectedly empty");
  }

  if (resourceContent.trim() !== expectedNotices.trim()) {
    throw new Error(
      `Launcher notice resource (${path.relative(repoRoot, resourcePath)}) is stale or differs from generated production notices.\n` +
      `Expected length: ${expectedNotices.length}, resource length: ${resourceContent.length}`
    );
  }

  return { ok: true };
}

export function generateRustNotices(repoRoot, options = {}) {
  const requireTools =
    options.requireTools ?? (process.argv.includes("--require-tools") || Boolean(process.env.CI));
  const runner = options.runner ?? runCargoAbout;
  const generatedTsPath = path.join(repoRoot, "src", "data", "licenses.generated.ts");
  const workspaces = getRustWorkspaces(repoRoot);
  const allBlocks = [];

  for (const ws of workspaces) {
    try {
      const output = runner(ws.dir, ws.hbsPath, options);
      const blocks = parseCargoAboutOutput(output);
      if (ws.name === "installer/launcher") {
        const closure = getProductionDependencyClosure(ws.dir, "patchtray-installer", options);
        const filtered = filterBlocksToProductionClosure(blocks, closure.crateKeys);
        allBlocks.push(...filtered);
      } else {
        allBlocks.push(...blocks);
      }
    } catch (error) {
      // Tool unavailable means either cargo itself is missing (ENOENT) or cargo
      // is present without the about subcommand (exit 101, "no such command").
      const aboutMissing =
        error.code === "ENOENT" ||
        (error.status === 101 && /no such command/.test(String(error.stderr ?? "")));
      if (aboutMissing) {
        if (requireTools) {
          console.error("error: cargo-about is not installed (CI is set or --require-tools was passed)");
          if (options.throwOnError) {
            throw new Error("cargo-about is not installed");
          }
          process.exit(1);
        }
        console.warn("warning: cargo-about is not installed; preserving existing RUST_NOTICES_TEXT");
        return readExistingRustNotices(generatedTsPath);
      }
      // cargo-about ran and failed — most likely a crate license outside the
      // accepted list in about.toml. Surface its output verbatim.
      if (error.stdout) process.stderr.write(error.stdout);
      if (error.stderr) process.stderr.write(error.stderr);
      console.error(`error: cargo about generate failed for ${ws.name} (exit code ${error.status ?? "unknown"})`);
      if (options.throwOnError) {
        throw error;
      }
      process.exit(1);
    }
  }

  return formatNoticeBlocks(allBlocks);
}

// ------------------------------------------------------------------- outputs

const GENERATED_HEADER = `// GENERATED FILE — do not edit by hand.
// Regenerate with \`npm run generate:licenses\` (runs license-checker for npm
// packages — grouped by identical license text — and cargo-about for the
// Rust crate tree, then rewrites this file and THIRD_PARTY_NOTICES.txt).
`;

export function writeGeneratedTs(generatedTsPath, npmGroups, rustNotices) {
  const content = `${GENERATED_HEADER}import type { LicenseGroup } from "./licenses";

/** Notices for production npm dependencies, grouped by identical license text. */
export const GENERATED_NPM_LICENSE_GROUPS: LicenseGroup[] = ${JSON.stringify(npmGroups, null, 2)};

/** Plain-text notices for the Rust crate tree (from cargo-about). */
export const RUST_NOTICES_TEXT = ${JSON.stringify(rustNotices)};
`;
  writeFileSync(generatedTsPath, content);
}

const DIVIDER = "=".repeat(80);
const ENTRY_DIVIDER = "-".repeat(80);

export function writeNotices(noticesPath, curatedEntries, npmGroups, rustNotices) {
  const lines = [
    "PatchTray — Third-Party Notices",
    `Generated on ${new Date().toISOString().slice(0, 10)} by scripts/licenses/generate-licenses.mjs.`,
    "PatchTray incorporates the third-party software components listed below,",
    "each used under the terms of its respective license.",
    "",
    DIVIDER,
    "APPLICATION COMPONENTS",
    DIVIDER,
  ];
  for (const entry of curatedEntries) {
    lines.push("", entry.name, entry.copyright, `License: ${entry.license}`);
    if (entry.note) {
      lines.push(entry.note);
    }
    if (entry.text) {
      lines.push("", entry.text);
    }
  }
  lines.push("", DIVIDER, "NPM PACKAGES", DIVIDER);
  for (const group of npmGroups) {
    lines.push("", ENTRY_DIVIDER, `License: ${group.license}`, "");
    for (const pkg of group.packages) {
      lines.push(`- ${pkg.name}`);
      if (pkg.copyright) {
        lines.push(`  ${pkg.copyright}`);
      }
    }
    lines.push("", group.text);
  }
  lines.push("", DIVIDER, "RUST CRATES", DIVIDER, "", rustNotices.trimEnd(), "");
  writeFileSync(noticesPath, lines.join("\n"));
}

// ---------------------------------------------------------------------- main

export async function main(options = {}) {
  const repoRoot = options.repoRoot ?? path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
  const generatedTsPath = path.join(repoRoot, "src", "data", "licenses.generated.ts");
  const curatedJsonPath = path.join(repoRoot, "src", "data", "licenses.curated.json");
  const noticesPath = path.join(repoRoot, "THIRD_PARTY_NOTICES.txt");

  const requireTools =
    options.requireTools ?? (process.argv.includes("--require-tools") || Boolean(process.env.CI));
  const force = options.force ?? process.argv.includes("--force");

  if (!force && isLicenseStateCurrent(repoRoot)) {
    console.log("license inputs and generated outputs are unchanged; skipping regeneration");
    return;
  }

  const curatedEntries = JSON.parse(readFileSync(curatedJsonPath, "utf8"));

  const npmPackages = await collectNpmPackages(repoRoot);
  const npmEntries = toLicenseEntries(npmPackages);
  const npmGroups = groupByLicenseText(npmEntries);
  console.log(`grouped ${npmEntries.length} npm packages into ${npmGroups.length} license groups`);

  const rustNotices = generateRustNotices(repoRoot, { requireTools });
  console.log(`collected rust crate notices (${rustNotices.length} characters)`);

  writeGeneratedTs(generatedTsPath, npmGroups, rustNotices);
  writeNotices(noticesPath, curatedEntries, npmGroups, rustNotices);
  writeLicenseState(repoRoot);
  console.log(`wrote ${path.relative(repoRoot, generatedTsPath)}`);
  console.log(`wrote ${path.relative(repoRoot, noticesPath)}`);
  console.log(`wrote ${LICENSE_STATE_PATH}`);
}

const isDirectExecution =
  process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1]);

if (isDirectExecution) {
  if (process.argv.includes("--check-launcher")) {
    const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
    try {
      checkLauncherNotices(repoRoot, {
        requireTools: process.argv.includes("--require-tools") || Boolean(process.env.CI),
        throwOnError: true,
      });
      console.log("Launcher third-party notices resource is up to date.");
      process.exit(0);
    } catch (err) {
      console.error(`error: ${err.message}`);
      process.exit(1);
    }
  } else {
    await main();
  }
}
