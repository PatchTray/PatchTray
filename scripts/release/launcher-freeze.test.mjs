import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  canonicalRecord,
  createLauncherPlan,
  LAUNCHER_BUCKET,
  SYMBOLS_BUCKET,
  validateLauncherPlan,
} from "./launcher-freeze.mjs";

const sha = (value) => createHash("sha256").update(value).digest("hex");

test("launcher freeze plan binds signed bytes, PDB, matrix, and exact broker scopes", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "patchtray-freeze-"));
  const launcher = path.join(root, "PatchTrayInstaller.exe");
  const pdb = path.join(root, "PatchTrayInstaller.pdb");
  const signing = path.join(root, "signing-evidence.json");
  const notices = path.join(root, "THIRD_PARTY_NOTICES.txt");
  const vm = path.join(root, "phase4-vm-matrix.json");
  const policy = path.join(root, "phase0-trust-policy.json");
  const launcherBytes = Buffer.from("signed production launcher");
  const pdbBytes = Buffer.from("exact link symbols");
  const noticeBytes = Buffer.from("exact notices");
  const normalizedSubject = "CN=PatchTray";
  const oldestMsi = "8a599430dcf8188f91f64ab9124b9d8b7e89547c68dd860186f26ef7e37a25d6";
  const oldestBurn = "7670dbebf39bb7b7993ebc9695a86d1948532195bcd9fcca76564832fe15b0c7";
  const machines = [
    ["minimum-ltsc", 19044],
    ["windows-10-esu", 19045],
    ["windows-11-enterprise-oldest-serviced", 22631],
    ["windows-11-ltsc", 26100],
    ["windows-11-current-x64", 26200],
  ];
  await writeFile(launcher, launcherBytes);
  await writeFile(pdb, pdbBytes);
  await writeFile(notices, noticeBytes);
  await writeFile(policy, JSON.stringify({
    launcherV1: { compiledMinimumAppVersion: "0.5.6" },
    publisherPolicy: {
      durableIdentityEku: "1.3.6.1.4.1.311.97.1",
      normalizedSubjectDiagnosticOnly: normalizedSubject,
    },
    phase4QualificationFixtures: {
      oldestSupportedMsi: { version: "0.4.2", sha256: oldestMsi },
      oldestSupportedBurn: { version: "0.4.3", sha256: oldestBurn },
    },
    windowsVmMatrix: machines.map(([name, baseBuild]) => ({ name, baseBuild, architecture: "x64" })),
  }));
  await writeFile(signing, JSON.stringify({
    schema_version: 1,
    source_commit: "a".repeat(40),
    source_ref: "refs/heads/main",
    candidate_workflow_run_id: "123",
    candidate_workflow_run_attempt: 1,
    launcher_version: "1.0.0",
    unsigned_sha256: "b".repeat(64),
    signed_sha256: sha(launcherBytes),
    signed_size: launcherBytes.length,
    authenticode_durable_identity: "1.3.6.1.4.1.311.97.1",
    authenticode_subject: normalizedSubject,
    signed_at: "2026-08-15T12:00:00Z",
    rustc_version: "rustc 1.95.0 (test)",
    cargo_version: "cargo 1.95.0 (test)",
    windows_sdk_version: "10.0.22621.0",
    rc_sha256: "c".repeat(64),
    pdb_sha256: sha(pdbBytes),
    notices_sha256: sha(noticeBytes),
  }));
  const acceptance = Object.fromEntries([
    "administrator", "arp", "cancel_launcher", "clean_install", "dns_failure",
    "finish_launch", "invalid_clock", "live_production_feed", "maintenance",
    "offline_start", "repair", "standard_user", "temp_cleanup", "uac_approval",
    "uac_denial", "uninstall", "upgrade_burn", "upgrade_msi",
  ].map((key) => [key, "pass"]));
  const machineResults = Object.fromEntries([
    "administrator_account", "authenticated_proxy", "burn_cancel", "burn_consent",
    "chrome_acquisition", "clean_install", "direct_website_acquisition", "dns_failure",
    "domain_applocker_or_wdac", "edge_acquisition", "firefox_acquisition", "finish_launch",
    "github_mirror_acquisition", "incorrect_clock", "installed_version", "interrupted_network",
    "launcher_cancel", "maintenance", "no_launcher_elevation", "no_proxy", "only_burn_uac",
    "offline_start", "patchtray_active_audio", "patchtray_idle", "publisher_identity", "repair", "single_arp_entry",
    "slow_network", "standard_user_account", "temp_cleanup", "uac_approval", "uac_denial",
    "uac_default", "uac_maximum", "uninstall", "upgrade_burn", "upgrade_msi",
    "updater_next_release", "wpad_proxy", "live_production_feed",
  ].map((key) => [key, "pass"]));
  const evidenceByUrl = new Map();
  const vmEvidence = {
    schema_version: 1,
    candidate_sha256: sha(launcherBytes),
    candidate_workflow_run_id: "123",
    candidate_workflow_run_attempt: 1,
    completed_at: "2026-08-16T12:00:00Z",
    machines: machines.map(([name, base_build]) => {
      const evidenceUrl = `https://evidence.patchtray.test/${name}.json`;
      const evidenceBytes = Buffer.from(`exact ${name} evidence`);
      const evidenceHash = sha(evidenceBytes);
      evidenceByUrl.set(evidenceUrl, evidenceBytes);
      return {
        name,
        base_build,
        architecture: "x64",
        candidate_sha256: sha(launcherBytes),
        evidence_sha256: evidenceHash,
        snapshot_digest: "2".repeat(64),
        imported_dll_evidence_sha256: base_build === 19044 ? evidenceHash : null,
        fixtures: {
          upgrade_msi: { version: "0.4.2", sha256: oldestMsi },
          upgrade_burn: { version: "0.4.3", sha256: oldestBurn },
          maintenance: { version: "0.5.6", sha256: "6".repeat(64) },
        },
        result: "pass",
        results: machineResults,
        smart_app_control: base_build >= 22000 ? "pass" : "not_applicable",
        smartscreen: "warning",
        evidence_url: evidenceUrl,
      };
    }),
    acceptance,
  };
  await writeFile(vm, JSON.stringify(vmEvidence));
  const fetchImpl = async (url) => {
    const bytes = evidenceByUrl.get(String(url));
    return bytes
      ? new Response(bytes, { headers: { "Content-Length": String(bytes.length) } })
      : new Response("missing", { status: 404 });
  };

  try {
    const plan = await createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      vmEvidencePath: vm,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
      fetchImpl,
    });
    assert.equal(plan.objects[0].bucket, LAUNCHER_BUCKET);
    assert.equal(plan.objects[1].bucket, SYMBOLS_BUCKET);
    assert.equal(plan.credential_requests.launcher.role, "launcher-freeze");
    assert.equal(plan.credential_requests.symbols.role, "launcher-symbols");
    assert.equal(plan.objects[1].sha256, sha(pdbBytes));
    assert.equal(plan.objects[2].sha256, sha(noticeBytes));
    assert.equal(plan.notices_sha256, sha(noticeBytes));
    assert.equal(canonicalRecord(plan).sha256, sha(launcherBytes));
    assert.throws(
      () => validateLauncherPlan({ ...plan, sha256: "0".repeat(64) }),
      /unapproved target/,
    );
    const originalVm = await readFile(vm, "utf8");
    const wrongCandidateVm = JSON.parse(originalVm);
    wrongCandidateVm.machines[0].candidate_sha256 = "0".repeat(64);
    await writeFile(vm, JSON.stringify(wrongCandidateVm));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      vmEvidencePath: vm,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
      fetchImpl,
    }), /invalid for minimum-ltsc/);
    await writeFile(vm, originalVm);
    const wrongEvidenceVm = JSON.parse(originalVm);
    wrongEvidenceVm.machines[0].evidence_sha256 = "0".repeat(64);
    wrongEvidenceVm.machines[0].imported_dll_evidence_sha256 = "0".repeat(64);
    await writeFile(vm, JSON.stringify(wrongEvidenceVm));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      vmEvidencePath: vm,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
      fetchImpl,
    }), /evidence hash is invalid for minimum-ltsc/);
    await writeFile(vm, originalVm);
    const impossibleVm = JSON.parse(await readFile(vm, "utf8"));
    impossibleVm.completed_at = "2026-02-30T12:00:00Z";
    await writeFile(vm, JSON.stringify(impossibleVm));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      vmEvidencePath: vm,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
      fetchImpl,
    }), /does not approve/);
    impossibleVm.completed_at = "2026-08-14T12:00:00Z";
    await writeFile(vm, JSON.stringify(impossibleVm));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      vmEvidencePath: vm,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
      fetchImpl,
    }), /does not approve/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
