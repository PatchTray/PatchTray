import { createHash } from "node:crypto";
import { copyFile, mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import {
  assertReleaseTag,
  normalizeVersion,
  parseArgs,
  requiredArg,
  validateHttpsUrl,
} from "./release-utils.mjs";

async function filesBelow(directory) {
  const entries = await readdir(directory, { withFileTypes: true });
  const files = [];
  for (const entry of entries) {
    const fullPath = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      files.push(...(await filesBelow(fullPath)));
    } else if (entry.isFile()) {
      files.push(fullPath);
    }
  }
  return files;
}

async function sha256(filePath) {
  return createHash("sha256").update(await readFile(filePath)).digest("hex");
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const channel = requiredArg(args, "channel");
  if (channel !== "beta" && channel !== "production") {
    throw new Error("--channel must be either 'beta' or 'production'.");
  }
  const version = normalizeVersion(requiredArg(args, "version"), {
    stableOnly: channel === "production",
    prereleaseOnly: channel === "beta",
  });
  const tag = assertReleaseTag(channel, version, requiredArg(args, "tag"));
  const bundleDirectory = path.resolve(requiredArg(args, "bundle-dir"));
  const outputDirectory = path.resolve(requiredArg(args, "output-dir"));
  const bootstrapperPath = args.has("bootstrapper")
    ? path.resolve(requiredArg(args, "bootstrapper"))
    : null;

  const bundleFiles = await filesBelow(bundleDirectory);
  const installers = bundleFiles.filter((file) => file.endsWith(".msi"));
  if (installers.length !== 1) {
    throw new Error(`Expected exactly one MSI, found ${installers.length}.`);
  }
  if (channel === "beta" && bundleFiles.some((file) => file.endsWith(".sig"))) {
    throw new Error("Unsigned beta output unexpectedly contains updater signatures.");
  }

  await rm(outputDirectory, { recursive: true, force: true });
  await mkdir(outputDirectory, { recursive: true });

  const installer = installers[0];
  const installerName = path.basename(installer);
  const stagedInstaller = path.join(outputDirectory, installerName);
  await copyFile(installer, stagedInstaller);

  const checksumTargets = [stagedInstaller];

  // Stage the Burn bootstrapper alongside the MSI if provided.
  //
  // When present it becomes the updater target: latest.json points at the
  // bootstrapper, not the MSI. Installing a bare MSI over a bundle install
  // strands Burn's ARP registration — the old hidden MSI product is removed
  // by RemoveExistingProducts and the new one registers visibly, leaving two
  // visible entries and a bundle entry pointing at a product that is no
  // longer installed. See docs/burn-bootstrapper-installer-plan.md, Phase 4.
  //
  // The MSI stays published for enterprise `msiexec /qn` deployment.
  let updaterAssetName = installerName;
  let updaterSignaturePath = `${installer}.sig`;

  if (bootstrapperPath) {
    if (!bootstrapperPath.endsWith(".exe")) {
      throw new Error(`--bootstrapper must point to an .exe file: ${bootstrapperPath}`);
    }
    const bootstrapperName = path.basename(bootstrapperPath);
    const stagedBootstrapper = path.join(outputDirectory, bootstrapperName);
    await copyFile(bootstrapperPath, stagedBootstrapper);
    checksumTargets.push(stagedBootstrapper);

    updaterAssetName = bootstrapperName;
    updaterSignaturePath = `${bootstrapperPath}.sig`;
  }

  if (channel === "production") {
    const signaturePath = updaterSignaturePath;
    const signature = (await readFile(signaturePath, "utf8")).trim();
    if (!signature) {
      throw new Error(`Updater signature is empty: ${signaturePath}`);
    }

    const stagedSignature = path.join(
      outputDirectory,
      path.basename(signaturePath),
    );
    await copyFile(signaturePath, stagedSignature);

    const serverUrl = validateHttpsUrl(
      requiredArg(args, "server-url"),
      "--server-url",
    ).replace(/\/$/, "");
    const repository = requiredArg(args, "repository");
    if (!/^[^/\s]+\/[^/\s]+$/.test(repository)) {
      throw new Error("--repository must be in owner/name form.");
    }

    const assetUrl = `${serverUrl}/${repository}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(updaterAssetName)}`;
    const latestManifest = {
      version,
      notes: `PatchTray ${version}`,
      pub_date: new Date().toISOString(),
      platforms: {
        "windows-x86_64": {
          signature,
          url: assetUrl,
        },
      },
    };
    const latestPath = path.join(outputDirectory, "latest.json");
    await writeFile(latestPath, `${JSON.stringify(latestManifest, null, 2)}\n`);
    checksumTargets.push(stagedSignature, latestPath);
  }

  const checksumLines = [];
  for (const file of checksumTargets.sort()) {
    checksumLines.push(`${await sha256(file)}  ${path.basename(file)}`);
  }
  await writeFile(
    path.join(outputDirectory, "SHA256SUMS.txt"),
    `${checksumLines.join("\n")}\n`,
  );

  console.log(`Staged ${channel} release assets in ${outputDirectory}.`);
}

main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
