import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { parseArgs, requiredArg } from "./release-utils.mjs";
import {
  decodeTauriPublicKey,
  decodeTauriSignature,
} from "./tauri-signature-utils.mjs";

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const signaturePath = path.resolve(requiredArg(args, "signature"));
  const outputDirectory = path.resolve(requiredArg(args, "output-dir"));
  const encodedPublicKey = process.env.TAURI_UPDATER_PUBLIC_KEY?.trim();

  if (!encodedPublicKey) {
    throw new Error("TAURI_UPDATER_PUBLIC_KEY is required.");
  }

  const publicKey = decodeTauriPublicKey(encodedPublicKey);
  const signature = decodeTauriSignature(await readFile(signaturePath, "utf8"));

  await mkdir(outputDirectory, { recursive: true });
  await writeFile(path.join(outputDirectory, "updater.pub"), publicKey, {
    flag: "wx",
  });
  await writeFile(path.join(outputDirectory, "updater.minisig"), signature, {
    flag: "wx",
  });

  console.log("Decoded Tauri updater key and signature for minisign verification.");
}

main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
