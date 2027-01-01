import assert from "node:assert/strict";
import test from "node:test";

import { requireProductionOwner } from "./require-production-owner.mjs";

const valid = {
  DEPLOYMENT_TARGET: "production",
  DEPLOYMENT_EVENT: "workflow_dispatch",
  DEPLOYMENT_REF: "refs/heads/main",
  DEPLOYMENT_ACTOR_ID: "20752426",
  DEPLOYMENT_ACTOR: "release-owner",
  DEPLOYMENT_RUN_ATTEMPT: "1",
};

test("accepts a fresh owner-triggered production dispatch from main", async () => {
  await assert.doesNotReject(requireProductionOwner(valid));
});

for (const [name, overrides, pattern] of [
  ["non-production target", { DEPLOYMENT_TARGET: "staging" }, /target must be production/],
  ["push event", { DEPLOYMENT_EVENT: "push" }, /event must be workflow_dispatch/],
  ["non-main ref", { DEPLOYMENT_REF: "refs/heads/feature" }, /ref must be refs\/heads\/main/],
  ["different actor", { DEPLOYMENT_ACTOR_ID: "1" }, /actor ID must match/],
  ["rerun", { DEPLOYMENT_RUN_ATTEMPT: "2" }, /reruns are not authorized/],
]) {
  test(`rejects a ${name}`, async () => {
    await assert.rejects(requireProductionOwner({ ...valid, ...overrides }), pattern);
  });
}
