import { writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { normalizeVersion, parseArgs, requiredArg } from "./release-utils.mjs";
import { hashFile } from "./r2-publication-plan.mjs";

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const output = path.resolve(requiredArg(args, "output"));
  if (path.basename(output) !== "release-record.json") {
    throw new Error("--output must name release-record.json.");
  }
  const runId = requiredArg(args, "github-run-id");
  const runAttempt = requiredArg(args, "github-run-attempt");
  if (!/^\d{1,20}$/.test(runId) || !/^[1-9]\d{0,9}$/.test(runAttempt)) {
    throw new Error("GitHub run provenance is invalid.");
  }
  const [bundle, updaterSignature, msi, feed] = await Promise.all(
    ["bundle", "updater-signature", "msi", "feed"].map((name) =>
      hashFile(path.resolve(requiredArg(args, name))),
    ),
  );
  const record = {
    schema_version: 1,
    version: normalizeVersion(requiredArg(args, "version"), { stableOnly: true }),
    feed_id: feed.sha256,
    bundle_sha256: bundle.sha256,
    updater_signature_sha256: updaterSignature.sha256,
    msi_sha256: msi.sha256,
    github_run_id: runId,
    github_run_attempt: Number(runAttempt),
  };
  await writeFile(output, `${JSON.stringify(record, null, 2)}\n`, { flag: "wx" });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
