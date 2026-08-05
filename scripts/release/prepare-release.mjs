import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  assertCommittedVersionsAligned,
  normalizeVersion,
  parseArgs,
  requiredArg,
  validateHttpsUrl,
} from "./release-utils.mjs";
import { decodeTauriPublicKey } from "./tauri-signature-utils.mjs";

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const channel = requiredArg(args, "channel");
  const output = path.resolve(requiredArg(args, "output"));

  if (channel !== "beta" && channel !== "production" && channel !== "release") {
    throw new Error("--channel must be 'beta', 'production', or 'release'.");
  }

  const version = normalizeVersion(requiredArg(args, "version"), {
    stableOnly: channel === "production" || channel === "release",
    prereleaseOnly: channel === "beta",
  });
  const committedVersion = await assertCommittedVersionsAligned();

  const overlay = {
    version,
    bundle: {
      // Production signs the final MSI with Authenticode before manually
      // creating its updater signature. Tauri must not generate (or require a
      // private key for) updater artifacts during either bundle invocation.
      createUpdaterArtifacts: false,
    },
  };

  if (channel === "release") {
    // Tauri patches the application executable with its bundle type immediately
    // before packaging. Its signing hook runs after that mutation, which keeps
    // the embedded executable signature valid and also signs the resulting MSI.
    const signScript = path.join(
      path.dirname(fileURLToPath(import.meta.url)),
      "sign-artifact.ps1",
    );
    overlay.bundle.windows = {
      signCommand: {
        cmd: "pwsh",
        args: [
          "-NoProfile",
          "-ExecutionPolicy",
          "Bypass",
          "-File",
          signScript,
          "-FilePath",
          "%1",
        ],
      },
    };
  }

  if (channel === "production") {
    const publicKey = process.env.TAURI_UPDATER_PUBLIC_KEY?.trim();
    const endpointValue = process.env.TAURI_UPDATER_ENDPOINT?.trim();
    const repository = process.env.GITHUB_REPOSITORY?.trim();
    const serverUrl = process.env.GITHUB_SERVER_URL?.trim();

    if (!publicKey) {
      throw new Error("TAURI_UPDATER_PUBLIC_KEY is required for production.");
    }
    decodeTauriPublicKey(publicKey);
    if (!endpointValue) {
      throw new Error("TAURI_UPDATER_ENDPOINT is required for production.");
    }
    if (!repository || !serverUrl) {
      throw new Error("GITHUB_REPOSITORY and GITHUB_SERVER_URL are required.");
    }

    const endpoint = validateHttpsUrl(endpointValue, "TAURI_UPDATER_ENDPOINT");
    const expectedEndpoint = `${serverUrl}/${repository}/releases/latest/download/latest.json`;
    if (endpoint !== new URL(expectedEndpoint).toString()) {
      throw new Error(
        `TAURI_UPDATER_ENDPOINT must be '${expectedEndpoint}' for this repository.`,
      );
    }

    overlay.plugins = {
      updater: {
        pubkey: publicKey,
        endpoints: [endpoint],
      },
    };
  }

  await mkdir(path.dirname(output), { recursive: true });
  await writeFile(output, `${JSON.stringify(overlay, null, 2)}\n`, {
    flag: "wx",
  });

  console.log(
    `Prepared ${channel} Tauri overlay for ${version} (committed version ${committedVersion}).`,
  );
}

main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
