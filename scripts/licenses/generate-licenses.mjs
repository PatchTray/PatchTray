#!/usr/bin/env node
/**
 * Generates PatchTray's third-party license notices:
 *
 *   npm production dependencies -> GENERATED_NPM_LICENSE_GROUPS (license-checker-rseidelsohn,
 *                                  grouped by identical license text)
 *   Rust crate tree             -> RUST_NOTICES_TEXT (cargo-about)
 *   both + curated entries      -> THIRD_PARTY_NOTICES.txt (repo root)
 *
 * Usage: node scripts/licenses/generate-licenses.mjs [--require-tools] [--force]
 *
 * If cargo-about is not on PATH the existing RUST_NOTICES_TEXT is preserved
 * and the run still succeeds, unless --require-tools is passed or CI is set.
 * A cargo-about run that fails (e.g. a crate license outside the accepted
 * list in src-tauri/about.toml) always fails the script — that is a deliberate
 * human decision point, not something to paper over.
 */
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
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
if (typeof checker.init !== "function") {
  console.error("error: license-checker-rseidelsohn does not expose `init` — unexpected package version");
  process.exit(1);
}

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const srcTauriDir = path.join(repoRoot, "src-tauri");
const generatedTsPath = path.join(repoRoot, "src", "data", "licenses.generated.ts");
const curatedJsonPath = path.join(repoRoot, "src", "data", "licenses.curated.json");
const noticesPath = path.join(repoRoot, "THIRD_PARTY_NOTICES.txt");

const requireTools = process.argv.includes("--require-tools") || Boolean(process.env.CI);
const force = process.argv.includes("--force");

if (!force && isLicenseStateCurrent(repoRoot)) {
  console.log("license inputs and generated outputs are unchanged; skipping regeneration");
  process.exit(0);
}

// ---------------------------------------------------------------- npm section

function collectNpmPackages() {
  return new Promise((resolve, reject) => {
    // customFormat must be a (truthy) object or licenseText is never read
    // from disk — an empty object enables it without adding default fields.
    checker.init({ start: repoRoot, production: true, customFormat: {} }, (error, packages) => {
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

function readLicenseFilesFromPackageDir(info) {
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

function toLicenseEntries(packages) {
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
function groupByLicenseText(entries) {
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

function readExistingRustNotices() {
  try {
    const current = readFileSync(generatedTsPath, "utf8");
    const match = current.match(/export const RUST_NOTICES_TEXT = ("(?:[^"\\]|\\.)*");/);
    return match ? JSON.parse(match[1]) : "";
  } catch {
    return "";
  }
}

function generateRustNotices() {
  // cargo-about refuses piped/redirected stdout when it detects PowerShell
  // (encoding hazards), so write to a temp file with -o and read it back.
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "patchtray-licenses-"));
  const outputPath = path.join(tempDir, "rust-notices.txt");
  try {
    execFileSync("cargo", ["about", "generate", "about.hbs", "-o", outputPath], {
      cwd: srcTauriDir,
      stdio: ["ignore", "pipe", "pipe"],
    });
    return readFileSync(outputPath, "utf8");
  } catch (error) {
    // Tool unavailable means either cargo itself is missing (ENOENT) or cargo
    // is present without the about subcommand (exit 101, "no such command").
    const aboutMissing =
      error.code === "ENOENT" ||
      (error.status === 101 && /no such command/.test(String(error.stderr ?? "")));
    if (aboutMissing) {
      if (requireTools) {
        console.error("error: cargo-about is not installed (CI is set or --require-tools was passed)");
        process.exit(1);
      }
      console.warn("warning: cargo-about is not installed; preserving existing RUST_NOTICES_TEXT");
      return readExistingRustNotices();
    }
    // cargo-about ran and failed — most likely a crate license outside the
    // accepted list in src-tauri/about.toml. Surface its output verbatim.
    if (error.stdout) process.stderr.write(error.stdout);
    if (error.stderr) process.stderr.write(error.stderr);
    console.error(`error: cargo about generate failed (exit code ${error.status ?? "unknown"})`);
    process.exit(1);
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
}

// ------------------------------------------------------------------- outputs

const GENERATED_HEADER = `// GENERATED FILE — do not edit by hand.
// Regenerate with \`npm run generate:licenses\` (runs license-checker for npm
// packages — grouped by identical license text — and cargo-about for the
// Rust crate tree, then rewrites this file and THIRD_PARTY_NOTICES.txt).
`;

function writeGeneratedTs(npmGroups, rustNotices) {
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

function writeNotices(curatedEntries, npmGroups, rustNotices) {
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

const curatedEntries = JSON.parse(readFileSync(curatedJsonPath, "utf8"));

const npmPackages = await collectNpmPackages();
const npmEntries = toLicenseEntries(npmPackages);
const npmGroups = groupByLicenseText(npmEntries);
console.log(`grouped ${npmEntries.length} npm packages into ${npmGroups.length} license groups`);

const rustNotices = generateRustNotices();
console.log(`collected rust crate notices (${rustNotices.length} characters)`);

writeGeneratedTs(npmGroups, rustNotices);
writeNotices(curatedEntries, npmGroups, rustNotices);
writeLicenseState(repoRoot);
console.log(`wrote ${path.relative(repoRoot, generatedTsPath)}`);
console.log(`wrote ${path.relative(repoRoot, noticesPath)}`);
console.log(`wrote ${LICENSE_STATE_PATH}`);
