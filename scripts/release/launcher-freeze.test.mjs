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
  LAUNCHER_GENERATION,
  SYMBOLS_BUCKET,
  validateLauncherPlan,
} from "./launcher-freeze.mjs";

const sha = (value) => createHash("sha256").update(value).digest("hex");

test("launcher freeze plan binds signed bytes, PDB, 25H2 qualification, and exact broker scopes", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "patchtray-freeze-"));
  const launcher = path.join(root, "PatchTrayInstaller.exe");
  const pdb = path.join(root, "PatchTrayInstaller.pdb");
  const signing = path.join(root, "signing-evidence.json");
  const notices = path.join(root, "THIRD_PARTY_NOTICES.txt");
  const qualification = path.join(root, "phase4-windows-11-25h2.json");
  const policy = path.join(root, "phase0-trust-policy.json");
  const launcherBytes = Buffer.from("signed production launcher");
  const pdbBytes = Buffer.from("exact link symbols");
  const noticeBytes = Buffer.from("exact notices");
  const normalizedSubject = "CN=PatchTray";
  const machines = [["windows-11-current-x64", 26200]];
  await writeFile(launcher, launcherBytes);
  await writeFile(pdb, pdbBytes);
  await writeFile(notices, noticeBytes);
  await writeFile(policy, JSON.stringify({
    launcherV1: { compiledMinimumAppVersion: "0.5.6" },
    publisherPolicy: {
      durableIdentityEku: "1.3.6.1.4.1.311.97.1",
      normalizedSubjectDiagnosticOnly: normalizedSubject,
    },
    phase4QualificationTargets: machines.map(([name, baseBuild]) => ({ name, baseBuild, architecture: "x64" })),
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
  const machineResults = Object.fromEntries([
    "authenticode", "bare_launch", "burn_consent",
    "cancel_without_install", "defender_scan", "live_production_feed",
  ].map((key) => [key, "pass"]));
  const qualificationEvidence = {
    schema_version: 2,
    candidate_sha256: sha(launcherBytes),
    candidate_workflow_run_id: "123",
    candidate_workflow_run_attempt: 1,
    completed_at: "2026-08-16T12:00:00Z",
    machines: machines.map(([name, base_build]) => {
      return {
        name,
        base_build,
        architecture: "x64",
        candidate_sha256: sha(launcherBytes),
        display_version: "25H2",
        edition_id: "Professional",
        host_kind: "physical",
        os_name: "Microsoft Windows 11 Pro",
        os_version: "10.0.26200.8655",
        result: "pass",
        results: machineResults,
      };
    }),
  };
  await writeFile(qualification, JSON.stringify(qualificationEvidence));

  try {
    const plan = await createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      qualificationEvidencePath: qualification,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
    });
    assert.equal(plan.objects[0].bucket, LAUNCHER_BUCKET);
    assert.equal(plan.launcher_generation, LAUNCHER_GENERATION);
    assert.match(plan.objects[0].key, /^launcher\/v2\//);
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
    const originalQualification = await readFile(qualification, "utf8");
    const wrongCandidate = JSON.parse(originalQualification);
    wrongCandidate.machines[0].candidate_sha256 = "0".repeat(64);
    await writeFile(qualification, JSON.stringify(wrongCandidate));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      qualificationEvidencePath: qualification,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
    }), /invalid for windows-11-current-x64/);
    await writeFile(qualification, originalQualification);
    const wrongOs = JSON.parse(originalQualification);
    wrongOs.machines[0].os_version = "10.0.26100.1";
    await writeFile(qualification, JSON.stringify(wrongOs));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      qualificationEvidencePath: qualification,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
    }), /invalid for windows-11-current-x64/);
    await writeFile(qualification, originalQualification);
    const impossibleDate = JSON.parse(await readFile(qualification, "utf8"));
    impossibleDate.completed_at = "2026-02-30T12:00:00Z";
    await writeFile(qualification, JSON.stringify(impossibleDate));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      qualificationEvidencePath: qualification,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
    }), /does not approve/);
    impossibleDate.completed_at = "2026-08-14T12:00:00Z";
    await writeFile(qualification, JSON.stringify(impossibleDate));
    await assert.rejects(createLauncherPlan({
      launcherPath: launcher,
      pdbPath: pdb,
      noticesPath: notices,
      signingEvidencePath: signing,
      qualificationEvidencePath: qualification,
      policyPath: policy,
      githubRunId: "456",
      githubRunAttempt: "2",
    }), /does not approve/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
