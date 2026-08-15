import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs, requiredArg } from "./release-utils.mjs";
import { decodeTauriSignature } from "./tauri-signature-utils.mjs";

export async function decodeFeedSignature(inputPath, outputPath) {
  const envelope = decodeTauriSignature(await readFile(inputPath, "utf8"));
  await writeFile(outputPath, envelope, { flag: "wx" });
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  await decodeFeedSignature(
    path.resolve(requiredArg(args, "input")),
    path.resolve(requiredArg(args, "output")),
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
