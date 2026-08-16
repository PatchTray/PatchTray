import { decodeJwt } from "jose";
import { describe, expect, it, vi } from "vitest";
import { authorizeScope, handleRequest, testing, validateBaseClaims, type Env, type GitHubClaims } from "../src/index";
import { createTemporaryCredentials, RELEASE_ACTIONS } from "../src/temp-credentials";

const FEED_ID = "a".repeat(64);
const RECORD_SHA = "b".repeat(64);
const LAUNCHER_SHA = "c".repeat(64);
const SYMBOLS_SHA = "d".repeat(64);
const NOTICES_SHA = "e".repeat(64);
const BOOTSTRAP = {
  version: "0.5.6",
  feed_id: "b00da2076d3cae059293e76c7bcdb4b46f5affa917a5c77b9cfab6a092108314",
  source_run_id: "31926323298",
  source_run_attempt: 1,
  source_commit: "f7c677eca05f698fd56badd10e68a5635c9e7f3d",
};
const NOW = Math.floor(Date.now() / 1000);

function env(environment: "staging" | "production" = "production"): Env {
  return {
    DEPLOYMENT_ENVIRONMENT: environment,
    DEPLOYMENT_COMMIT_SHA: "unit-test",
    OIDC_AUDIENCE: environment === "production" ? "https://release-auth.patchtray.io" : "https://release-auth-staging.patchtray.io",
    R2_ENDPOINT: `https://${testing.ACCOUNT_ID}.r2.cloudflarestorage.com`,
    R2_RELEASES_ACCESS_KEY_ID: "RELEASES_ACCESS_MARKER",
    R2_RELEASES_SECRET_ACCESS_KEY: "RELEASES_SECRET_MARKER",
    R2_CHANNELS_ACCESS_KEY_ID: "CHANNELS_ACCESS_MARKER",
    R2_CHANNELS_SECRET_ACCESS_KEY: "CHANNELS_SECRET_MARKER",
    R2_LAUNCHER_ACCESS_KEY_ID: "LAUNCHER_ACCESS_MARKER",
    R2_LAUNCHER_SECRET_ACCESS_KEY: "LAUNCHER_SECRET_MARKER",
    R2_SYMBOLS_ACCESS_KEY_ID: "SYMBOLS_ACCESS_MARKER",
    R2_SYMBOLS_SECRET_ACCESS_KEY: "SYMBOLS_SECRET_MARKER",
  };
}

function baseClaims(overrides: Partial<GitHubClaims> = {}): GitHubClaims {
  return {
    iss: testing.ISSUER,
    aud: "https://release-auth.patchtray.io",
    sub: "repo:PatchTray/PatchTray-Source:ref:refs/tags/v0.5.6",
    iat: NOW - 10,
    nbf: NOW - 10,
    exp: NOW + 300,
    repository_owner_id: testing.OWNER_ID,
    repository_id: testing.REPOSITORY_ID,
    environment: "production-downloads",
    event_name: "push",
    ref: "refs/tags/v0.5.6",
    ref_type: "tag",
    job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/publish-installer-r2-reusable.yml@refs/tags/v0.5.6",
    workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/beta-release.yml@refs/tags/v0.5.6",
    run_id: "123456",
    run_attempt: "1",
    ...overrides,
  };
}

function releaseRequest() {
  return {
    role: "release-objects",
    bucket: "patchtray-releases-production",
    ttl_seconds: 1200,
    actions: [...RELEASE_ACTIONS],
    paths: {
      prefixPaths: ["releases/0.5.6/", `feeds/v1/${FEED_ID}/`],
      objectPaths: [`records/releases/0.5.6/${RECORD_SHA}/release-record.json`],
    },
    version: "0.5.6",
    feed_id: FEED_ID,
    release_record_sha256: RECORD_SHA,
  };
}

describe("GitHub OIDC policy", () => {
  it("requires issuer, audience, temporal claims, and dedicated immutable IDs", () => {
    expect(() => validateBaseClaims(baseClaims(), env(), NOW)).not.toThrow();
    for (const override of [
      { iss: "https://attacker.invalid" },
      { aud: "wrong" },
      { repository_owner_id: "1" },
      { repository_id: "1" },
      { iat: undefined },
      { nbf: NOW + 60 },
      { exp: NOW - 60 },
      { exp: NOW - 10, iat: NOW - 10 },
      { run_id: undefined },
      { run_attempt: "0" },
    ]) expect(() => validateBaseClaims(baseClaims(override), env(), NOW)).toThrow();
  });

  it("accepts legacy and immutable-ID subject forms only alongside dedicated IDs", () => {
    expect(() => validateBaseClaims(baseClaims(), env(), NOW)).not.toThrow();
    expect(() => validateBaseClaims(baseClaims({
      sub: `repo:PatchTray@${testing.OWNER_ID}/PatchTray-Source@${testing.REPOSITORY_ID}:ref:refs/tags/v0.5.6`,
    }), env(), NOW)).not.toThrow();
    expect(() => validateBaseClaims(baseClaims({
      sub: `repo:PatchTray@${testing.OWNER_ID}/repo@${testing.REPOSITORY_ID}:ref:refs/tags/v0.5.6`,
    }), env(), NOW)).toThrow();
    expect(() => validateBaseClaims(baseClaims({ sub: "repo:PatchTray/PatchTray-Source-Evil:ref:refs/tags/v0.5.6" }), env(), NOW)).toThrow();
  });

  it("binds a normal release to its exact tag and reusable workflow", () => {
    expect(authorizeScope(releaseRequest(), baseClaims(), env()).paths).toEqual(releaseRequest().paths);
    expect(() => authorizeScope(releaseRequest(), baseClaims({ ref: "refs/tags/v0.5.7" }), env())).toThrow();
    expect(() => authorizeScope(releaseRequest(), baseClaims({ job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/publish-installer-r2-reusable.yml@refs/heads/main" }), env())).toThrow();
    expect(() => authorizeScope(releaseRequest(), baseClaims({ job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/other.yml@refs/heads/main" }), env())).toThrow();
  });

  it("binds staging to the staging proof reusable workflow and environment", () => {
    const request = releaseRequest();
    request.bucket = "patchtray-releases-staging";
    const claims = baseClaims({
      aud: "https://release-auth-staging.patchtray.io",
      sub: "repo:PatchTray/PatchTray-Source:ref:refs/heads/main",
      environment: "downloads-staging",
      event_name: "workflow_dispatch",
      ref: "refs/heads/main",
      ref_type: "branch",
      job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/phase0-staging-proof-reusable.yml@refs/heads/main",
    });
    validateBaseClaims(claims, env("staging"), NOW);
    expect(authorizeScope(request, claims, env("staging")).bucket).toBe("patchtray-releases-staging");
  });
});

describe("role scopes", () => {
  it("uses the exact documented action set and denies list/delete additions", () => {
    const request = releaseRequest();
    (request as { actions: string[] }).actions = [...RELEASE_ACTIONS, "ListObjectsV2"];
    expect(() => authorizeScope(request, baseClaims(), env())).toThrow();
    (request as { actions: string[] }).actions = ["PutObject", "HeadObject", "DeleteObject"];
    expect(() => authorizeScope(request, baseClaims(), env())).toThrow();
  });

  it("rejects TTL, bucket, and path expansion", () => {
    const tooLong = releaseRequest();
    tooLong.ttl_seconds = 1201;
    expect(() => authorizeScope(tooLong, baseClaims(), env())).toThrow();
    const wrongBucket = releaseRequest();
    wrongBucket.bucket = "patchtray-channels-production";
    expect(() => authorizeScope(wrongBucket, baseClaims(), env())).toThrow();
    const wildcard = releaseRequest();
    wildcard.paths.prefixPaths[0] = "releases/";
    expect(() => authorizeScope(wildcard, baseClaims(), env())).toThrow();
    const shorter = releaseRequest();
    shorter.ttl_seconds = 60;
    expect(authorizeScope(shorter, baseClaims(), env()).ttlSeconds).toBe(60);
  });

  it("rejects unreviewed request fields and binds promotion records to the run ID", () => {
    expect(() => authorizeScope({ ...releaseRequest(), unexpected: true }, baseClaims(), env())).toThrow();
    const nested = releaseRequest();
    (nested.paths as Record<string, unknown>).unexpected = [];
    expect(() => authorizeScope(nested, baseClaims(), env())).toThrow();

    const promotion = {
      role: "promotion-record",
      bucket: "patchtray-releases-production",
      ttl_seconds: 300,
      actions: [...RELEASE_ACTIONS],
      paths: { prefixPaths: [], objectPaths: [`records/promotions/stable/v1/2026-08-13T120000Z-${FEED_ID}-999.json`] },
      promotion_record_key: `records/promotions/stable/v1/2026-08-13T120000Z-${FEED_ID}-999.json`,
    };
    expect(() => authorizeScope(promotion, baseClaims(), env())).toThrow();
  });

  it("pins all six role TTLs, buckets, and paths", () => {
    const cases = [
      { request: releaseRequest(), claims: baseClaims(), ttl: 1200, bucket: "patchtray-releases-production" },
      {
        request: { role: "channel-promotion", bucket: "patchtray-channels-production", ttl_seconds: 300, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [], objectPaths: ["stable/v1.json"] } },
        claims: baseClaims(), ttl: 300, bucket: "patchtray-channels-production",
      },
      {
        request: { role: "promotion-record", bucket: "patchtray-releases-production", ttl_seconds: 300, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [], objectPaths: [`records/promotions/stable/v1/2026-08-13T120000Z-${FEED_ID}-123456.json`] }, promotion_record_key: `records/promotions/stable/v1/2026-08-13T120000Z-${FEED_ID}-123456.json` },
        claims: baseClaims(), ttl: 300, bucket: "patchtray-releases-production",
      },
      {
        request: { role: "feed-refresh-objects", bucket: "patchtray-releases-production", ttl_seconds: 600, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [`feeds/v1/${FEED_ID}/`], objectPaths: [] }, feed_id: FEED_ID },
        claims: baseClaims({ sub: "repo:PatchTray/PatchTray-Source:ref:refs/heads/main", environment: "production-downloads", event_name: "schedule", ref: "refs/heads/main", ref_type: "branch", job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/refresh-installer-feed-reusable.yml@refs/heads/main" }),
        ttl: 600, bucket: "patchtray-releases-production",
      },
      {
        request: { role: "launcher-freeze", bucket: "patchtray-launcher-production", ttl_seconds: 1200, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [], objectPaths: [`launcher/v1/${LAUNCHER_SHA}/PatchTrayInstaller.exe`, `launcher/v1/${LAUNCHER_SHA}/${NOTICES_SHA}/THIRD_PARTY_NOTICES.txt`] }, launcher_sha256: LAUNCHER_SHA, notices_sha256: NOTICES_SHA },
        claims: baseClaims({ sub: "repo:PatchTray/PatchTray-Source:ref:refs/heads/main", environment: "launcher-freeze", event_name: "workflow_dispatch", ref: "refs/heads/main", ref_type: "branch", actor_id: "20752426", job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/freeze-launcher-r2-reusable.yml@refs/heads/main" }),
        ttl: 1200, bucket: "patchtray-launcher-production",
      },
      {
        request: { role: "launcher-symbols", bucket: "patchtray-symbols-private", ttl_seconds: 1200, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [], objectPaths: [`launcher/v1/${LAUNCHER_SHA}/${SYMBOLS_SHA}/PatchTrayInstaller.pdb`] }, launcher_sha256: LAUNCHER_SHA, symbols_sha256: SYMBOLS_SHA },
        claims: baseClaims({ sub: "repo:PatchTray/PatchTray-Source:ref:refs/heads/main", environment: "launcher-freeze", event_name: "workflow_dispatch", ref: "refs/heads/main", ref_type: "branch", actor_id: "20752426", job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/freeze-launcher-r2-reusable.yml@refs/heads/main" }),
        ttl: 1200, bucket: "patchtray-symbols-private",
      },
    ];
    for (const item of cases) {
      const result = authorizeScope(item.request, item.claims, env());
      expect(result.ttlSeconds).toBe(item.ttl);
      expect(result.bucket).toBe(item.bucket);
    }
  });

  it("requires the release owner and first attempt for launcher freeze roles", () => {
    const request = { role: "launcher-freeze", bucket: "patchtray-launcher-production", ttl_seconds: 1200, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [], objectPaths: [`launcher/v1/${LAUNCHER_SHA}/PatchTrayInstaller.exe`, `launcher/v1/${LAUNCHER_SHA}/${NOTICES_SHA}/THIRD_PARTY_NOTICES.txt`] }, launcher_sha256: LAUNCHER_SHA, notices_sha256: NOTICES_SHA };
    const claims = baseClaims({ sub: "repo:PatchTray/PatchTray-Source:ref:refs/heads/main", environment: "launcher-freeze", event_name: "workflow_dispatch", ref: "refs/heads/main", ref_type: "branch", actor_id: "20752426", job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/freeze-launcher-r2-reusable.yml@refs/heads/main" });
    expect(() => authorizeScope(request, claims, env())).not.toThrow();
    expect(() => authorizeScope(request, { ...claims, actor_id: "1" }, env())).toThrow();
    expect(() => authorizeScope(request, { ...claims, run_attempt: "2" }, env())).toThrow();
  });

  it("binds initial channel bootstrap to the fresh owner-dispatched workflow", () => {
    const request = { role: "channel-promotion", bucket: "patchtray-channels-production", ttl_seconds: 300, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [], objectPaths: ["stable/v1.json"] }, bootstrap: BOOTSTRAP };
    const claims = baseClaims({
      sub: "repo:PatchTray/PatchTray-Source:ref:refs/heads/main",
      environment: "production-downloads",
      event_name: "workflow_dispatch",
      ref: "refs/heads/main",
      ref_type: "branch",
      job_workflow_ref: undefined,
      workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/bootstrap-installer-stable.yml@refs/heads/main",
      actor_id: "20752426",
    });
    expect(() => authorizeScope(request, claims, env())).not.toThrow();
    const promotionKey = `records/promotions/stable/v1/2026-08-15T120000Z-${BOOTSTRAP.feed_id}-123456.json`;
    expect(() => authorizeScope({
      role: "promotion-record",
      bucket: "patchtray-releases-production",
      ttl_seconds: 300,
      actions: [...RELEASE_ACTIONS],
      paths: { prefixPaths: [], objectPaths: [promotionKey] },
      promotion_record_key: promotionKey,
      bootstrap: BOOTSTRAP,
    }, claims, env())).not.toThrow();
    expect(() => authorizeScope(request, { ...claims, actor_id: "1" }, env())).toThrow();
    expect(() => authorizeScope(request, { ...claims, run_attempt: "2" }, env())).toThrow();
    expect(() => authorizeScope(request, { ...claims, workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/other.yml@refs/heads/main" }, env())).toThrow();
    expect(() => authorizeScope({ ...request, bootstrap: { ...BOOTSTRAP, feed_id: FEED_ID } }, claims, env())).toThrow();
    expect(() => authorizeScope({ ...releaseRequest(), bootstrap: BOOTSTRAP }, baseClaims(), env())).toThrow();
  });

  it("never grants private lifetime symbol custody to staging", () => {
    const request = { role: "launcher-symbols", bucket: "patchtray-symbols-private", ttl_seconds: 1200, actions: [...RELEASE_ACTIONS], paths: { prefixPaths: [], objectPaths: [`launcher/v1/${LAUNCHER_SHA}/${SYMBOLS_SHA}/PatchTrayInstaller.pdb`] }, launcher_sha256: LAUNCHER_SHA, symbols_sha256: SYMBOLS_SHA };
    expect(() => authorizeScope(request, baseClaims(), env("staging"))).toThrow();
  });
});

describe("local R2 credential signing", () => {
  it("creates an action/path-scoped JWT with the exact expiration", async () => {
    const credentials = await createTemporaryCredentials({
      endpoint: env().R2_ENDPOINT,
      accountId: testing.ACCOUNT_ID,
      parentAccessKeyId: "access",
      parentSecretAccessKey: "secret",
      bucket: "patchtray-releases-production",
      ttlSeconds: 300,
      paths: { prefixPaths: [], objectPaths: ["stable/v1.json"] },
      now: 1_800_000_000,
    });
    const jwt = atob(credentials.sessionToken).slice(4);
    const payload = decodeJwt(jwt);
    expect(payload.actions).toEqual([...RELEASE_ACTIONS]);
    expect(payload.scope).toBeUndefined();
    expect(payload.paths).toEqual({ prefixPaths: [], objectPaths: ["stable/v1.json"] });
    expect(payload.exp! - payload.iat!).toBe(300);
    expect(credentials.secretAccessKey).toMatch(/^[a-f0-9]{64}$/);
    expect(credentials.expiresAt - credentials.issuedAt).toBe(300);
  });
});

describe("HTTP and redaction", () => {
  it("never logs bearer, parent, or temporary credentials", async () => {
    const logs: string[] = [];
    const spy = vi.spyOn(console, "info").mockImplementation((value) => logs.push(String(value)));
    const request = new Request("https://release-auth.patchtray.io/v1/r2-credentials", {
      method: "POST",
      headers: { Authorization: "Bearer OIDC_TOKEN_MARKER", "Content-Type": "application/json" },
      body: JSON.stringify(releaseRequest()),
    });
    const response = await handleRequest(request, env(), async () => baseClaims());
    expect(response.status).toBe(200);
    const output = logs.join("\n");
    expect(output).not.toContain("OIDC_TOKEN_MARKER");
    expect(output).not.toContain("RELEASES_SECRET_MARKER");
    expect(output).not.toContain("RELEASES_ACCESS_MARKER");
    const responseBody = await response.json() as Record<string, unknown>;
    expect(output).not.toContain(String(responseBody.session_token));
    expect(output).not.toContain(String(responseBody.secret_access_key));
    spy.mockRestore();
  });

  it("has a non-credential authorization probe", async () => {
    const claims = baseClaims({
      sub: "repo:PatchTray/PatchTray-Source:ref:refs/heads/main",
      environment: "release-credential-infrastructure",
      event_name: "workflow_dispatch",
      ref: "refs/heads/main",
      ref_type: "branch",
      workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/deploy-release-credentials.yml@refs/heads/main",
    });
    const response = await handleRequest(new Request("https://release-auth.patchtray.io/v1/authorization-probe", {
      method: "POST", headers: { Authorization: "Bearer token" },
    }), env(), async () => claims);
    expect(response.status).toBe(204);
    expect(await response.text()).toBe("");
  });

  it("rejects unknown paths and methods", async () => {
    const verifier = async () => baseClaims();
    expect((await handleRequest(new Request("https://release-auth.patchtray.io/v1/r2-credentials"), env(), verifier)).status).toBe(405);
    expect((await handleRequest(new Request("https://release-auth.patchtray.io/download"), env(), verifier)).status).toBe(404);
  });

  it("rejects an oversized streamed body before OIDC verification", async () => {
    const verifier = vi.fn(async () => baseClaims());
    const response = await handleRequest(new Request("https://release-auth.patchtray.io/v1/r2-credentials", {
      method: "POST",
      headers: { Authorization: "Bearer token", "Content-Type": "application/json" },
      body: "x".repeat(8193),
    }), env(), verifier);
    expect(response.status).toBe(413);
    expect(verifier).not.toHaveBeenCalled();
  });
});
