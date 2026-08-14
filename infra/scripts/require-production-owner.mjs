import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const DEFAULT_POLICY_URL = new URL("../../installer/phase0-trust-policy.json", import.meta.url);

export async function requireProductionOwner(env, policyUrl = DEFAULT_POLICY_URL) {
  const policy = JSON.parse(await readFile(policyUrl, "utf8"));
  const gate = policy.workerDeploymentIsolation?.productionGate;
  if (gate?.mode !== "owner-triggered-workflow-dispatch") {
    throw new Error("The Phase 0 production gate policy is missing or unsupported.");
  }

  const checks = [
    [env.DEPLOYMENT_TARGET === "production", "target must be production"],
    [env.DEPLOYMENT_EVENT === gate.requiredEvent, `event must be ${gate.requiredEvent}`],
    [env.DEPLOYMENT_REF === gate.requiredRef, `ref must be ${gate.requiredRef}`],
    [env.DEPLOYMENT_ACTOR_ID === gate.releaseOwnerGithubActorId, "actor ID must match the designated release owner"],
    [env.DEPLOYMENT_RUN_ATTEMPT === gate.requiredRunAttempt, "production reruns are not authorized; start a fresh manual dispatch"],
  ];
  const failures = checks.filter(([passed]) => !passed).map(([, message]) => message);
  if (failures.length > 0) {
    throw new Error(`Production owner gate rejected this run: ${failures.join("; ")}.`);
  }

  return {
    actorId: env.DEPLOYMENT_ACTOR_ID,
    actorLoginDiagnostic: env.DEPLOYMENT_ACTOR,
    ref: env.DEPLOYMENT_REF,
  };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const result = await requireProductionOwner(process.env);
  console.log(`Authorized fresh production dispatch by ${result.actorLoginDiagnostic} (${result.actorId}) from ${result.ref}.`);
}
