import { createHash } from "node:crypto";
import { readdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs, requiredArg } from "./release-utils.mjs";

export async function writeChecksums(directory) {
  const names = (await readdir(directory, { withFileTypes: true }))
    .filter((entry) => entry.isFile() && entry.name !== "SHA256SUMS.txt")
    .map((entry) => entry.name)
    .sort();
  const lines = [];
  for (const name of names) {
    const sha256 = createHash("sha256")
      .update(await readFile(path.join(directory, name)))
      .digest("hex");
    lines.push(`${sha256}  ${name}`);
  }
  await writeFile(path.join(directory, "SHA256SUMS.txt"), `${lines.join("\n")}\n`);
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  await writeChecksums(path.resolve(requiredArg(args, "directory")));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
