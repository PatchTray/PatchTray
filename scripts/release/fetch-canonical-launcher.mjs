import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs, readJson, requiredArg } from "./release-utils.mjs";

const SHA256 = /^[a-f0-9]{64}$/;
const DURABLE_IDENTITY = /^\d+(?:\.\d+)+$/;
const SIGNED_AT = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/;
const CANONICAL_URL = "https://download.patchtray.io/PatchTrayInstaller.exe";
const LAUNCHER_GENERATION = 2;
const RECORD_FIELDS = [
  "archive_url",
  "authenticode_durable_identity",
  "authenticode_subject",
  "canonical_url",
  "file_name",
  "launcher_generation",
  "launcher_version",
  "schema_version",
  "sha256",
  "signed_at",
  "size",
];

export async function fetchCanonicalLauncher(record, outputPath, fetchImpl = fetch) {
  let archiveUrl;
  try {
    archiveUrl = new URL(record?.archive_url);
  } catch {
    archiveUrl = null;
  }
  if (
    !record ||
    JSON.stringify(Object.keys(record).sort()) !== JSON.stringify(RECORD_FIELDS) ||
    record?.schema_version !== 1 ||
    record.launcher_generation !== LAUNCHER_GENERATION ||
    record.launcher_version !== "1.0.0" ||
    record.file_name !== "PatchTrayInstaller.exe" ||
    record.canonical_url !== CANONICAL_URL ||
    !Number.isSafeInteger(record.size) ||
    record.size <= 0 ||
    !SHA256.test(record.sha256 ?? "") ||
    !DURABLE_IDENTITY.test(record.authenticode_durable_identity ?? "") ||
    typeof record.authenticode_subject !== "string" ||
    record.authenticode_subject.length === 0 ||
    record.authenticode_subject.length > 256 ||
    record.authenticode_subject.trim() !== record.authenticode_subject ||
    !SIGNED_AT.test(record.signed_at ?? "") ||
    Number.isNaN(Date.parse(record.signed_at)) ||
    archiveUrl?.href !== `https://download.patchtray.io/launcher/v${LAUNCHER_GENERATION}/${record.sha256}/PatchTrayInstaller.exe`
  ) {
    throw new Error("Canonical launcher record is invalid or unpublished.");
  }

  const response = await fetchImpl(record.canonical_url, {
    headers: { "Accept-Encoding": "identity" },
  });
  if (!response.ok) {
    throw new Error(`Canonical launcher returned HTTP ${response.status}.`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  if (bytes.length !== record.size || sha256 !== record.sha256) {
    throw new Error("Canonical launcher bytes do not match the reviewed record.");
  }
  await writeFile(outputPath, bytes, { flag: "wx" });
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const recordPath = path.resolve(requiredArg(args, "record"));
  await fetchCanonicalLauncher(
    await readJson(recordPath),
    path.resolve(requiredArg(args, "output")),
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
