import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs, requiredArg } from "./release-utils.mjs";
import {
  BROKER_ORIGIN,
  hashFile,
} from "./r2-publication-plan.mjs";
import {
  maskSecret,
  publishObject,
  requestOidcToken,
  sdkOperations,
} from "./r2-publish.mjs";

export const LAUNCHER_BUCKET = "patchtray-launcher-production";
export const SYMBOLS_BUCKET = "patchtray-symbols-private";
export const LAUNCHER_VERSION = "1.0.0";
export const CANONICAL_URL = "https://download.patchtray.io/PatchTrayInstaller.exe";
const ARCHIVE_ORIGIN = "https://download.patchtray.io";
const MAX_LAUNCHER_BYTES = 5_000_000;
const MAX_PDB_BYTES = 100_000_000;
const MAX_VM_EVIDENCE_BYTES = 10_000_000;
const SHA256 = /^[a-f0-9]{64}$/;
const RUN_ID = /^\d{1,20}$/;
const COMMIT = /^[a-f0-9]{40}$/;
const RFC3339 = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/;
const ACTIONS = ["PutObject", "HeadObject", "GetObject"];
const ACCEPTANCE_KEYS = [
  "administrator",
  "arp",
  "cancel_launcher",
  "clean_install",
  "dns_failure",
  "finish_launch",
  "invalid_clock",
  "live_production_feed",
  "maintenance",
  "offline_start",
  "repair",
  "standard_user",
  "temp_cleanup",
  "uac_approval",
  "uac_denial",
  "uninstall",
  "upgrade_burn",
  "upgrade_msi",
];
const MACHINE_RESULT_KEYS = [
  "administrator_account",
  "authenticated_proxy",
  "burn_cancel",
  "burn_consent",
  "chrome_acquisition",
  "clean_install",
  "direct_website_acquisition",
  "dns_failure",
  "domain_applocker_or_wdac",
  "edge_acquisition",
  "firefox_acquisition",
  "finish_launch",
  "github_mirror_acquisition",
  "incorrect_clock",
  "installed_version",
  "interrupted_network",
  "launcher_cancel",
  "maintenance",
  "no_launcher_elevation",
  "no_proxy",
  "offline_start",
  "only_burn_uac",
  "patchtray_active_audio",
  "patchtray_idle",
  "publisher_identity",
  "repair",
  "single_arp_entry",
  "slow_network",
  "live_production_feed",
  "standard_user_account",
  "temp_cleanup",
  "uac_approval",
  "uac_denial",
  "uac_default",
  "uac_maximum",
  "uninstall",
  "upgrade_burn",
  "upgrade_msi",
  "updater_next_release",
  "wpad_proxy",
];
const FIXTURE_KEYS = ["maintenance", "upgrade_burn", "upgrade_msi"];
const SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;

function exactKeys(value, expected, name) {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`${name} must be an object.`);
  }
  const actual = Object.keys(value).sort();
  const wanted = [...expected].sort();
  if (
    actual.length !== wanted.length ||
    !actual.every((key, index) => key === wanted[index])
  ) {
    throw new Error(`${name} has an unexpected shape.`);
  }
}

function validTimestamp(value) {
  if (typeof value !== "string" || !RFC3339.test(value)) return false;
  const parsed = new Date(value);
  return !Number.isNaN(parsed.valueOf()) && parsed.toISOString().replace(".000Z", "Z") === value;
}

async function readBoundedResponse(response, limit) {
  if (!response.body) throw new Error("VM evidence response has no body.");
  const reader = response.body.getReader();
  const chunks = [];
  let size = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > limit) throw new Error("VM evidence exceeds 10,000,000 bytes.");
      chunks.push(Buffer.from(value));
    }
  } catch (error) {
    await reader.cancel();
    throw error;
  } finally {
    reader.releaseLock();
  }
  return Buffer.concat(chunks, size);
}

function validateSigningEvidence(evidence, facts, policy) {
  exactKeys(
    evidence,
    [
      "authenticode_durable_identity",
      "authenticode_subject",
      "candidate_workflow_run_attempt",
      "candidate_workflow_run_id",
      "cargo_version",
      "launcher_version",
      "notices_sha256",
      "pdb_sha256",
      "rc_sha256",
      "rustc_version",
      "schema_version",
      "signed_at",
      "signed_sha256",
      "signed_size",
      "source_commit",
      "source_ref",
      "unsigned_sha256",
      "windows_sdk_version",
    ],
    "Signing evidence",
  );
  const durableIdentity = policy?.publisherPolicy?.durableIdentityEku;
  const subject = policy?.publisherPolicy?.normalizedSubjectDiagnosticOnly;
  if (
    evidence.schema_version !== 1 ||
    evidence.launcher_version !== LAUNCHER_VERSION ||
    evidence.source_ref !== "refs/heads/main" ||
    !COMMIT.test(evidence.source_commit ?? "") ||
    !RUN_ID.test(evidence.candidate_workflow_run_id ?? "") ||
    !Number.isSafeInteger(evidence.candidate_workflow_run_attempt) ||
    evidence.candidate_workflow_run_attempt < 1 ||
    evidence.signed_sha256 !== facts.sha256 ||
    evidence.signed_size !== facts.size ||
    !SHA256.test(evidence.unsigned_sha256 ?? "") ||
    evidence.unsigned_sha256 === evidence.signed_sha256 ||
    !SHA256.test(evidence.pdb_sha256 ?? "") ||
    !SHA256.test(evidence.notices_sha256 ?? "") ||
    !SHA256.test(evidence.rc_sha256 ?? "") ||
    evidence.windows_sdk_version !== "10.0.22621.0" ||
    typeof evidence.rustc_version !== "string" ||
    !evidence.rustc_version.startsWith("rustc 1.95.0") ||
    typeof evidence.cargo_version !== "string" ||
    !evidence.cargo_version.startsWith("cargo 1.95.0") ||
    evidence.authenticode_durable_identity !== durableIdentity ||
    evidence.authenticode_subject !== subject ||
    !validTimestamp(evidence.signed_at)
  ) {
    throw new Error("Signing evidence does not describe the exact production launcher candidate.");
  }
  return evidence;
}

async function validateVmEvidence(evidence, signing, policy, fetchImpl) {
  exactKeys(
    evidence,
    [
      "acceptance",
      "candidate_sha256",
      "candidate_workflow_run_attempt",
      "candidate_workflow_run_id",
      "completed_at",
      "machines",
      "schema_version",
    ],
    "VM evidence",
  );
  exactKeys(evidence.acceptance, ACCEPTANCE_KEYS, "VM acceptance results");
  if (
    evidence.schema_version !== 1 ||
    evidence.candidate_sha256 !== signing.signed_sha256 ||
    evidence.candidate_workflow_run_id !== signing.candidate_workflow_run_id ||
    evidence.candidate_workflow_run_attempt !== signing.candidate_workflow_run_attempt ||
    !validTimestamp(evidence.completed_at) ||
    Date.parse(evidence.completed_at) < Date.parse(signing.signed_at) ||
    !ACCEPTANCE_KEYS.every((key) => evidence.acceptance[key] === "pass")
  ) {
    throw new Error("VM evidence does not approve the exact signed candidate.");
  }
  const expectedMachines = policy?.windowsVmMatrix;
  const reviewedFixtures = policy?.phase4QualificationFixtures;
  if (!Array.isArray(expectedMachines) || !Array.isArray(evidence.machines) ||
      evidence.machines.length !== expectedMachines.length ||
      !reviewedFixtures?.oldestSupportedMsi ||
      !reviewedFixtures?.oldestSupportedBurn) {
    throw new Error("VM evidence does not cover the reviewed machine matrix.");
  }
  for (const [index, machine] of evidence.machines.entries()) {
    exactKeys(machine, ["architecture", "base_build", "candidate_sha256", "evidence_sha256", "evidence_url", "fixtures", "imported_dll_evidence_sha256", "name", "result", "results", "smart_app_control", "smartscreen", "snapshot_digest"], "VM result");
    exactKeys(machine.results, MACHINE_RESULT_KEYS, "VM dimension results");
    exactKeys(machine.fixtures, FIXTURE_KEYS, "VM fixture identities");
    for (const key of FIXTURE_KEYS) {
      exactKeys(machine.fixtures[key], ["sha256", "version"], "VM fixture identity");
      if (!SEMVER.test(machine.fixtures[key].version ?? "") || !SHA256.test(machine.fixtures[key].sha256 ?? "")) {
        throw new Error(`VM fixture identity is invalid for ${machine.name}/${key}.`);
      }
    }
    let evidenceUrl;
    try { evidenceUrl = new URL(machine.evidence_url); } catch { evidenceUrl = null; }
    const expected = expectedMachines[index];
    const expectedMsi = reviewedFixtures.oldestSupportedMsi;
    const expectedBurn = reviewedFixtures.oldestSupportedBurn;
    if (
      machine.name !== expected.name ||
      machine.base_build !== expected.baseBuild ||
      machine.architecture !== expected.architecture ||
      machine.candidate_sha256 !== signing.signed_sha256 ||
      !SHA256.test(machine.evidence_sha256 ?? "") ||
      !SHA256.test(machine.snapshot_digest ?? "") ||
      machine.imported_dll_evidence_sha256 !== (expected.baseBuild === 19044 ? machine.evidence_sha256 : null) ||
      machine.fixtures.upgrade_msi.version !== expectedMsi.version ||
      machine.fixtures.upgrade_msi.sha256 !== expectedMsi.sha256 ||
      machine.fixtures.upgrade_burn.version !== expectedBurn.version ||
      machine.fixtures.upgrade_burn.sha256 !== expectedBurn.sha256 ||
      machine.fixtures.maintenance.version !== policy?.launcherV1?.compiledMinimumAppVersion ||
      machine.result !== "pass" ||
      !MACHINE_RESULT_KEYS.every((key) => machine.results[key] === "pass") ||
      !["clear", "warning", "blocked"].includes(machine.smartscreen) ||
      machine.smart_app_control !== (expected.baseBuild >= 22000 ? "pass" : "not_applicable") ||
      evidenceUrl?.protocol !== "https:"
    ) {
      throw new Error(`VM evidence is invalid for ${expected.name}.`);
    }

    const response = await fetchImpl(machine.evidence_url, { redirect: "error" });
    const declared = Number(response.headers.get("content-length"));
    if (!response.ok || (Number.isFinite(declared) && declared > MAX_VM_EVIDENCE_BYTES)) {
      throw new Error(`VM evidence could not be fetched for ${expected.name}.`);
    }
    const bytes = await readBoundedResponse(response, MAX_VM_EVIDENCE_BYTES);
    if (
      bytes.length < 1 ||
      bytes.length > MAX_VM_EVIDENCE_BYTES ||
      createHash("sha256").update(bytes).digest("hex") !== machine.evidence_sha256
    ) {
      throw new Error(`VM evidence hash is invalid for ${expected.name}.`);
    }
  }
  return evidence;
}

async function readJson(filePath, name) {
  try {
    return JSON.parse(await readFile(filePath, "utf8"));
  } catch {
    throw new Error(`${name} is not valid JSON.`);
  }
}

export async function createLauncherPlan({
  launcherPath,
  pdbPath,
  noticesPath,
  signingEvidencePath,
  vmEvidencePath,
  policyPath,
  githubRunId,
  githubRunAttempt,
  fetchImpl = fetch,
}) {
  if (path.basename(launcherPath) !== "PatchTrayInstaller.exe") {
    throw new Error("Launcher input must be named PatchTrayInstaller.exe.");
  }
  if (path.basename(pdbPath) !== "PatchTrayInstaller.pdb") {
    throw new Error("Symbols input must be named PatchTrayInstaller.pdb.");
  }
  if (path.basename(noticesPath) !== "THIRD_PARTY_NOTICES.txt") {
    throw new Error("Notices input must be named THIRD_PARTY_NOTICES.txt.");
  }
  if (!RUN_ID.test(githubRunId) || !/^[1-9]\d{0,9}$/.test(githubRunAttempt)) {
    throw new Error("Publication workflow provenance is invalid.");
  }
  const facts = await hashFile(launcherPath);
  const pdbFacts = await hashFile(pdbPath);
  const noticesFacts = await hashFile(noticesPath);
  if (facts.size > MAX_LAUNCHER_BYTES) throw new Error("Launcher exceeds 5,000,000 bytes.");
  if (pdbFacts.size > MAX_PDB_BYTES) throw new Error("Launcher PDB exceeds 100,000,000 bytes.");
  const policy = await readJson(policyPath, "Trust policy");
  const signing = validateSigningEvidence(
    await readJson(signingEvidencePath, "Signing evidence"),
    facts,
    policy,
  );
  const vmBytes = await readFile(vmEvidencePath);
  const vmEvidence = await validateVmEvidence(
    JSON.parse(vmBytes.toString("utf8")),
    signing,
    policy,
    fetchImpl,
  );
  const vmEvidenceSha256 = createHash("sha256").update(vmBytes).digest("hex");
  const key = `launcher/v1/${facts.sha256}/PatchTrayInstaller.exe`;
  if (pdbFacts.sha256 !== signing.pdb_sha256) {
    throw new Error("Signing evidence does not identify the exact launcher PDB.");
  }
  if (noticesFacts.sha256 !== signing.notices_sha256) {
    throw new Error("Signing evidence does not identify the exact standalone notices.");
  }
  const symbolsKey = `launcher/v1/${facts.sha256}/${pdbFacts.sha256}/PatchTrayInstaller.pdb`;
  const noticesKey = `launcher/v1/${facts.sha256}/${noticesFacts.sha256}/THIRD_PARTY_NOTICES.txt`;
  const launcherObject = {
    kind: "launcher",
    source: path.resolve(launcherPath),
    bucket: LAUNCHER_BUCKET,
    key,
    size: facts.size,
    sha256: facts.sha256,
    headers: {
      "Content-Type": "application/vnd.microsoft.portable-executable",
      "Cache-Control": "public, max-age=31536000, immutable",
      "Content-Disposition": 'attachment; filename="PatchTrayInstaller.exe"',
      "Content-Length": String(facts.size),
    },
    metadata: {
      sha256: facts.sha256,
      "release-version": LAUNCHER_VERSION,
      "github-run-id": githubRunId,
      "github-run-attempt": githubRunAttempt,
    },
    public_url: `${ARCHIVE_ORIGIN}/${key}`,
  };
  const symbolsObject = {
    kind: "symbols",
    source: path.resolve(pdbPath),
    bucket: SYMBOLS_BUCKET,
    key: symbolsKey,
    size: pdbFacts.size,
    sha256: pdbFacts.sha256,
    headers: {
      "Content-Type": "application/octet-stream",
      "Cache-Control": "private, no-store",
      "Content-Disposition": 'attachment; filename="PatchTrayInstaller.pdb"',
      "Content-Length": String(pdbFacts.size),
    },
    metadata: {
      sha256: pdbFacts.sha256,
      "release-version": LAUNCHER_VERSION,
      "github-run-id": githubRunId,
      "github-run-attempt": githubRunAttempt,
    },
    public_url: null,
  };
  const noticesObject = {
    kind: "notices",
    source: path.resolve(noticesPath),
    bucket: LAUNCHER_BUCKET,
    key: noticesKey,
    size: noticesFacts.size,
    sha256: noticesFacts.sha256,
    headers: {
      "Content-Type": "text/plain; charset=utf-8",
      "Cache-Control": "public, max-age=31536000, immutable",
      "Content-Disposition": 'attachment; filename="THIRD_PARTY_NOTICES.txt"',
      "Content-Length": String(noticesFacts.size),
    },
    metadata: {
      sha256: noticesFacts.sha256,
      "release-version": LAUNCHER_VERSION,
      "github-run-id": githubRunId,
      "github-run-attempt": githubRunAttempt,
    },
    public_url: `${ARCHIVE_ORIGIN}/${noticesKey}`,
  };
  const plan = {
    schema_version: 1,
    kind: "launcher-freeze",
    launcher_generation: 1,
    launcher_version: LAUNCHER_VERSION,
    sha256: facts.sha256,
    size: facts.size,
    pdb_sha256: pdbFacts.sha256,
    pdb_size: pdbFacts.size,
    notices_sha256: noticesFacts.sha256,
    notices_size: noticesFacts.size,
    source_commit: signing.source_commit,
    candidate_workflow_run_id: signing.candidate_workflow_run_id,
    candidate_workflow_run_attempt: signing.candidate_workflow_run_attempt,
    publication_workflow_run_id: githubRunId,
    publication_workflow_run_attempt: Number(githubRunAttempt),
    vm_evidence_sha256: vmEvidenceSha256,
    signed_at: signing.signed_at,
    authenticode_durable_identity: signing.authenticode_durable_identity,
    authenticode_subject: signing.authenticode_subject,
    credential_requests: {
      launcher: {
        role: "launcher-freeze",
        bucket: LAUNCHER_BUCKET,
        ttl_seconds: 1200,
        actions: ACTIONS,
        paths: { prefixPaths: [], objectPaths: [key, noticesKey] },
        launcher_sha256: facts.sha256,
        notices_sha256: noticesFacts.sha256,
      },
      symbols: {
        role: "launcher-symbols",
        bucket: SYMBOLS_BUCKET,
        ttl_seconds: 1200,
        actions: ACTIONS,
        paths: { prefixPaths: [], objectPaths: [symbolsKey] },
        launcher_sha256: facts.sha256,
        symbols_sha256: pdbFacts.sha256,
      },
    },
    objects: [launcherObject, symbolsObject, noticesObject],
  };
  validateLauncherPlan(plan);
  void vmEvidence;
  return plan;
}

export function validateLauncherPlan(plan) {
  exactKeys(
    plan,
    [
      "authenticode_durable_identity",
      "authenticode_subject",
      "candidate_workflow_run_attempt",
      "candidate_workflow_run_id",
      "credential_requests",
      "kind",
      "launcher_generation",
      "launcher_version",
      "objects",
      "notices_sha256",
      "notices_size",
      "pdb_sha256",
      "pdb_size",
      "publication_workflow_run_attempt",
      "publication_workflow_run_id",
      "schema_version",
      "sha256",
      "signed_at",
      "size",
      "source_commit",
      "vm_evidence_sha256",
    ],
    "Launcher publication plan",
  );
  if (
    plan.schema_version !== 1 ||
    plan.kind !== "launcher-freeze" ||
    plan.launcher_generation !== 1 ||
    plan.launcher_version !== LAUNCHER_VERSION ||
    !SHA256.test(plan.sha256 ?? "") ||
    !Number.isSafeInteger(plan.size) ||
    plan.size < 1 ||
    plan.size > MAX_LAUNCHER_BYTES ||
    !SHA256.test(plan.pdb_sha256 ?? "") ||
    !Number.isSafeInteger(plan.pdb_size) ||
    plan.pdb_size < 1 ||
    plan.pdb_size > MAX_PDB_BYTES ||
    !SHA256.test(plan.notices_sha256 ?? "") ||
    !Number.isSafeInteger(plan.notices_size) ||
    plan.notices_size < 1 ||
    !COMMIT.test(plan.source_commit ?? "") ||
    !RUN_ID.test(plan.candidate_workflow_run_id ?? "") ||
    !RUN_ID.test(plan.publication_workflow_run_id ?? "") ||
    !Number.isSafeInteger(plan.candidate_workflow_run_attempt) ||
    plan.candidate_workflow_run_attempt < 1 ||
    !Number.isSafeInteger(plan.publication_workflow_run_attempt) ||
    plan.publication_workflow_run_attempt < 1 ||
    !SHA256.test(plan.vm_evidence_sha256 ?? "") ||
    !validTimestamp(plan.signed_at) ||
    !Array.isArray(plan.objects) ||
    plan.objects.length !== 3
  ) {
    throw new Error("Launcher publication plan is invalid.");
  }
  const key = `launcher/v1/${plan.sha256}/PatchTrayInstaller.exe`;
  const object = plan.objects[0];
  const symbols = plan.objects[1];
  const notices = plan.objects[2];
  exactKeys(object, ["bucket", "headers", "key", "kind", "metadata", "public_url", "sha256", "size", "source"], "Launcher object");
  exactKeys(notices, ["bucket", "headers", "key", "kind", "metadata", "public_url", "sha256", "size", "source"], "Notices object");
  exactKeys(symbols, ["bucket", "headers", "key", "kind", "metadata", "public_url", "sha256", "size", "source"], "Symbols object");
  const expectedHeaders = {
    "Content-Type": "application/vnd.microsoft.portable-executable",
    "Cache-Control": "public, max-age=31536000, immutable",
    "Content-Disposition": 'attachment; filename="PatchTrayInstaller.exe"',
    "Content-Length": String(plan.size),
  };
  const expectedMetadata = {
    sha256: plan.sha256,
    "release-version": LAUNCHER_VERSION,
    "github-run-id": plan.publication_workflow_run_id,
    "github-run-attempt": String(plan.publication_workflow_run_attempt),
  };
  const symbolsKey = `launcher/v1/${plan.sha256}/${plan.pdb_sha256}/PatchTrayInstaller.pdb`;
  const noticesKey = `launcher/v1/${plan.sha256}/${plan.notices_sha256}/THIRD_PARTY_NOTICES.txt`;
  const expectedRequest = {
    role: "launcher-freeze",
    bucket: LAUNCHER_BUCKET,
    ttl_seconds: 1200,
    actions: ACTIONS,
    paths: { prefixPaths: [], objectPaths: [key, noticesKey] },
    launcher_sha256: plan.sha256,
    notices_sha256: plan.notices_sha256,
  };
  const expectedSymbolsRequest = {
    role: "launcher-symbols",
    bucket: SYMBOLS_BUCKET,
    ttl_seconds: 1200,
    actions: ACTIONS,
    paths: { prefixPaths: [], objectPaths: [symbolsKey] },
    launcher_sha256: plan.sha256,
    symbols_sha256: plan.pdb_sha256,
  };
  const expectedSymbolsHeaders = {
    "Content-Type": "application/octet-stream",
    "Cache-Control": "private, no-store",
    "Content-Disposition": 'attachment; filename="PatchTrayInstaller.pdb"',
    "Content-Length": String(plan.pdb_size),
  };
  const expectedSymbolsMetadata = {
    sha256: plan.pdb_sha256,
    "release-version": LAUNCHER_VERSION,
    "github-run-id": plan.publication_workflow_run_id,
    "github-run-attempt": String(plan.publication_workflow_run_attempt),
  };
  const expectedNoticesHeaders = {
    "Content-Type": "text/plain; charset=utf-8",
    "Cache-Control": "public, max-age=31536000, immutable",
    "Content-Disposition": 'attachment; filename="THIRD_PARTY_NOTICES.txt"',
    "Content-Length": String(plan.notices_size),
  };
  const expectedNoticesMetadata = {
    sha256: plan.notices_sha256,
    "release-version": LAUNCHER_VERSION,
    "github-run-id": plan.publication_workflow_run_id,
    "github-run-attempt": String(plan.publication_workflow_run_attempt),
  };
  if (
    object.kind !== "launcher" ||
    path.basename(object.source ?? "") !== "PatchTrayInstaller.exe" ||
    !path.isAbsolute(object.source ?? "") ||
    object.bucket !== LAUNCHER_BUCKET ||
    object.key !== key ||
    object.size !== plan.size ||
    object.sha256 !== plan.sha256 ||
    object.public_url !== `${ARCHIVE_ORIGIN}/${key}` ||
    JSON.stringify(object.headers) !== JSON.stringify(expectedHeaders) ||
    JSON.stringify(object.metadata) !== JSON.stringify(expectedMetadata) ||
    JSON.stringify(plan.credential_requests) !== JSON.stringify({ launcher: expectedRequest, symbols: expectedSymbolsRequest }) ||
    notices.kind !== "notices" ||
    path.basename(notices.source ?? "") !== "THIRD_PARTY_NOTICES.txt" ||
    !path.isAbsolute(notices.source ?? "") ||
    notices.bucket !== LAUNCHER_BUCKET ||
    notices.key !== noticesKey ||
    notices.size !== plan.notices_size ||
    notices.sha256 !== plan.notices_sha256 ||
    notices.public_url !== `${ARCHIVE_ORIGIN}/${noticesKey}` ||
    JSON.stringify(notices.headers) !== JSON.stringify(expectedNoticesHeaders) ||
    JSON.stringify(notices.metadata) !== JSON.stringify(expectedNoticesMetadata) ||
    symbols.kind !== "symbols" ||
    path.basename(symbols.source ?? "") !== "PatchTrayInstaller.pdb" ||
    !path.isAbsolute(symbols.source ?? "") ||
    symbols.bucket !== SYMBOLS_BUCKET ||
    symbols.key !== symbolsKey ||
    symbols.size !== plan.pdb_size ||
    symbols.sha256 !== plan.pdb_sha256 ||
    symbols.public_url !== null ||
    JSON.stringify(symbols.headers) !== JSON.stringify(expectedSymbolsHeaders) ||
    JSON.stringify(symbols.metadata) !== JSON.stringify(expectedSymbolsMetadata)
  ) {
    throw new Error("Launcher publication plan requests an unapproved target.");
  }
  return plan;
}

export async function readLauncherPlan(planPath) {
  return validateLauncherPlan(await readJson(planPath, "Launcher publication plan"));
}

export async function mintLauncherSession(
  plan,
  purpose,
  {
    fetchImpl = fetch,
    environment = process.env,
    mask = (value) => console.log(`::add-mask::${value}`),
    now = Date.now(),
  } = {},
) {
  validateLauncherPlan(plan);
  if (purpose !== "launcher" && purpose !== "symbols") throw new Error("Launcher session purpose is invalid.");
  const request = plan.credential_requests[purpose];
  const token = await requestOidcToken(fetchImpl, environment);
  maskSecret(token, "OIDC token", mask);
  const response = await fetchImpl(`${BROKER_ORIGIN}/v1/r2-credentials`, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(request),
  });
  if (!response.ok) throw new Error(`Credential broker denied launcher publication with ${response.status}.`);
  const session = await response.json();
  for (const name of ["access_key_id", "secret_access_key", "session_token"]) {
    maskSecret(session[name], name, mask);
  }
  if (
    session.bucket !== request.bucket ||
    session.ttl_seconds !== 1200 ||
    JSON.stringify(session.actions) !== JSON.stringify(ACTIONS) ||
    JSON.stringify(session.permitted_paths) !== JSON.stringify(request.paths) ||
    !Number.isFinite(Date.parse(session.expiration)) ||
    Date.parse(session.expiration) - now < 120_000
  ) {
    throw new Error("Credential broker returned an unexpected launcher scope.");
  }
  return session;
}

export function canonicalRecord(plan) {
  validateLauncherPlan(plan);
  return {
    schema_version: 1,
    launcher_generation: 1,
    launcher_version: LAUNCHER_VERSION,
    file_name: "PatchTrayInstaller.exe",
    size: plan.size,
    sha256: plan.sha256,
    authenticode_durable_identity: plan.authenticode_durable_identity,
    authenticode_subject: plan.authenticode_subject,
    signed_at: plan.signed_at,
    canonical_url: CANONICAL_URL,
    archive_url: plan.objects[0].public_url,
  };
}

async function publishSymbols(plan) {
  const symbolsSession = await mintLauncherSession(plan, "symbols");
  const symbolsResult = await publishObject(plan.objects[1], await sdkOperations(symbolsSession));
  console.log(`${symbolsResult.created ? "published" : "verified_existing"}=${symbolsResult.key}`);
}

async function publishPublic(plan) {
  const launcherSession = await mintLauncherSession(plan, "launcher");
  const launcherOperations = await sdkOperations(launcherSession);
  for (const object of [plan.objects[0], plan.objects[2]]) {
    const result = await publishObject(object, launcherOperations);
    console.log(`${result.created ? "published" : "verified_existing"}=${result.key}`);
  }
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const action = requiredArg(args, "action");
  if (action === "plan") {
    const output = path.resolve(requiredArg(args, "output"));
    if (path.basename(output) !== "launcher-publication-plan.json") throw new Error("Plan output filename is invalid.");
    const plan = await createLauncherPlan({
      launcherPath: path.resolve(requiredArg(args, "launcher")),
      pdbPath: path.resolve(requiredArg(args, "pdb")),
      noticesPath: path.resolve(requiredArg(args, "notices")),
      signingEvidencePath: path.resolve(requiredArg(args, "signing-evidence")),
      vmEvidencePath: path.resolve(requiredArg(args, "vm-evidence")),
      policyPath: path.resolve(requiredArg(args, "policy")),
      githubRunId: requiredArg(args, "github-run-id"),
      githubRunAttempt: requiredArg(args, "github-run-attempt"),
    });
    await writeFile(output, `${JSON.stringify(plan, null, 2)}\n`, { flag: "wx" });
    return;
  }
  if (action === "publish-symbols") return publishSymbols(await readLauncherPlan(path.resolve(requiredArg(args, "plan"))));
  if (action === "publish-public") return publishPublic(await readLauncherPlan(path.resolve(requiredArg(args, "plan"))));
  if (action === "record") {
    const output = path.resolve(requiredArg(args, "output"));
    if (path.basename(output) !== "canonical-launcher-v1.json") throw new Error("Record output filename is invalid.");
    await writeFile(output, `${JSON.stringify(canonicalRecord(await readLauncherPlan(path.resolve(requiredArg(args, "plan")))), null, 2)}\n`, { flag: "wx" });
    return;
  }
  throw new Error("--action must be plan, publish-symbols, publish-public, or record.");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
