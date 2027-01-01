import { decodeJwt, exportJWK, generateKeyPair, SignJWT, UnsecuredJWT } from "jose";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { authorizeScope, handleRequest, testing, validateBaseClaims, type Env, type GitHubClaims } from "../src/index";
import { createTemporaryCredentials, RELEASE_ACTIONS } from "../src/temp-credentials";

const FEED_ID = "a".repeat(64);
const RECORD_SHA = "b".repeat(64);
const NOW = Math.floor(Date.now() / 1000);
const WORKFLOWS = "PatchTray/PatchTray/.github/workflows";
const SUBJECT = "repo:PatchTray@309547892/PatchTray@1286877003";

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
  };
}

/** The claims of the publishing job when a release tag is pushed. */
function baseClaims(overrides: Partial<GitHubClaims> = {}): GitHubClaims {
  return {
    iss: testing.ISSUER,
    aud: "https://release-auth.patchtray.io",
    sub: `${SUBJECT}:environment:production-downloads`,
    iat: NOW - 10,
    nbf: NOW - 10,
    exp: NOW + 300,
    repository: "PatchTray/PatchTray",
    repository_owner_id: testing.OWNER_ID,
    repository_id: testing.REPOSITORY_ID,
    repository_visibility: "public",
    environment: "production-downloads",
    event_name: "push",
    ref: "refs/tags/v0.5.6",
    ref_type: "tag",
    job_workflow_ref: `${WORKFLOWS}/publish-installer-r2-reusable.yml@refs/tags/v0.5.6`,
    workflow_ref: `${WORKFLOWS}/beta-release.yml@refs/tags/v0.5.6`,
    run_id: "123456",
    run_attempt: "1",
    ...overrides,
  };
}

/** The claims of the publishing job of the weekly feed refresh. */
function refreshClaims(overrides: Partial<GitHubClaims> = {}): GitHubClaims {
  return baseClaims({
    event_name: "schedule",
    ref: "refs/heads/main",
    ref_type: "branch",
    job_workflow_ref: `${WORKFLOWS}/refresh-installer-feed-reusable.yml@refs/heads/main`,
    workflow_ref: `${WORKFLOWS}/refresh-installer-feed.yml@refs/heads/main`,
    ...overrides,
  });
}

/** The claims of the workflow that deploys this Worker. */
function deployClaims(overrides: Partial<GitHubClaims> = {}): GitHubClaims {
  return baseClaims({
    sub: `${SUBJECT}:environment:release-credential-infrastructure`,
    environment: "release-credential-infrastructure",
    event_name: "workflow_dispatch",
    ref: "refs/heads/main",
    ref_type: "branch",
    job_workflow_ref: `${WORKFLOWS}/deploy-release-credentials.yml@refs/heads/main`,
    workflow_ref: `${WORKFLOWS}/deploy-release-credentials.yml@refs/heads/main`,
    ...overrides,
  });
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

function channelRequest() {
  return {
    role: "channel-promotion",
    bucket: "patchtray-channels-production",
    ttl_seconds: 300,
    actions: [...RELEASE_ACTIONS],
    paths: { prefixPaths: [], objectPaths: ["stable/v1.json"] },
  };
}

function recordRequest(runId = "123456") {
  const key = `records/promotions/stable/v1/2026-08-13T120000Z-${FEED_ID}-${runId}.json`;
  return {
    role: "promotion-record",
    bucket: "patchtray-releases-production",
    ttl_seconds: 300,
    actions: [...RELEASE_ACTIONS],
    paths: { prefixPaths: [], objectPaths: [key] },
    promotion_record_key: key,
  };
}

function refreshRequest() {
  return {
    role: "feed-refresh-objects",
    bucket: "patchtray-releases-production",
    ttl_seconds: 600,
    actions: [...RELEASE_ACTIONS],
    paths: { prefixPaths: [`feeds/v1/${FEED_ID}/`], objectPaths: [] },
    feed_id: FEED_ID,
  };
}

function credentialRequest(body: unknown, headers: Record<string, string> = { Authorization: "Bearer token" }): Request {
  return new Request("https://release-auth.patchtray.io/v1/r2-credentials", {
    method: "POST",
    headers: { "Content-Type": "application/json", ...headers },
    body: JSON.stringify(body),
  });
}

function probeRequest(): Request {
  return new Request("https://release-auth.patchtray.io/v1/authorization-probe", {
    method: "POST", headers: { Authorization: "Bearer token" },
  });
}

// Every request writes an audit line, which would bury the test results.
beforeEach(() => { vi.spyOn(console, "info").mockImplementation(() => undefined); });
afterEach(() => { vi.restoreAllMocks(); });

describe("GitHub OIDC policy", () => {
  it("requires issuer, audience, temporal claims, and dedicated immutable IDs", () => {
    expect(() => validateBaseClaims(baseClaims(), env(), NOW)).not.toThrow();
    for (const override of [
      { iss: "https://attacker.invalid" },
      { aud: "wrong" },
      { aud: "https://release-auth-staging.patchtray.io" },
      { aud: ["https://release-auth.patchtray.io"] },
      { repository: undefined },
      { repository: "patchtray/patchtray" },
      { repository_owner_id: "1" },
      { repository_owner_id: undefined },
      { repository_id: "1" },
      { repository_id: undefined },
      { iat: undefined },
      { iat: NOW + 60 },
      { iat: NOW - 301 },
      { nbf: NOW + 60 },
      { exp: NOW - 60 },
      { exp: NOW - 60, iat: NOW - 120, nbf: NOW - 120 },
      { exp: NOW - 10, iat: NOW - 10 },
      { exp: NOW + 2, iat: NOW + 3 },
      { exp: NOW + 3, nbf: NOW + 4 },
      { run_id: undefined },
      { run_attempt: "0" },
    ]) expect(() => validateBaseClaims(baseClaims(override), env(), NOW), JSON.stringify(override)).toThrow();
  });

  it("keeps the numeric IDs of the repository and its owner", () => {
    expect(testing.OWNER_ID).toBe("309547892");
    expect(testing.REPOSITORY_ID).toBe("1286877003");
  });

  it("accepts legacy and immutable-ID subject forms only alongside dedicated IDs", () => {
    for (const subject of ["repo:PatchTray/PatchTray", SUBJECT]) {
      const sub = `${subject}:environment:production-downloads`;
      expect(() => validateBaseClaims(baseClaims({ sub }), env(), NOW)).not.toThrow();
      expect(() => validateBaseClaims(baseClaims({ sub, repository_id: "1" }), env(), NOW)).toThrow();
      expect(() => validateBaseClaims(baseClaims({ sub, repository_owner_id: "1" }), env(), NOW)).toThrow();
    }
    for (const subject of [
      "repo:PatchTray/PatchTray-Source",
      "repo:PatchTray@309547892/PatchTray-Source@1286877003",
      "repo:PatchTray/PatchTray-Evil",
      "repo:PatchTray@309547892/repo@1286877003",
      "repo:PatchTray@309547892/PatchTray@1",
      "repo:PatchTray@1/PatchTray@1286877003",
    ]) {
      expect(() => validateBaseClaims(baseClaims({ sub: `${subject}:environment:production-downloads` }), env(), NOW), subject).toThrow();
    }
    expect(() => validateBaseClaims(baseClaims({ sub: undefined }), env(), NOW)).toThrow();
  });

  it("does not depend on the visibility of the repository", () => {
    for (const repository_visibility of ["public", "private", "internal", undefined]) {
      expect(() => validateBaseClaims(baseClaims({ repository_visibility }), env(), NOW)).not.toThrow();
    }
  });

  it("binds a normal release to its exact tag and reusable workflow", () => {
    expect(authorizeScope(releaseRequest(), baseClaims(), env()).paths).toEqual(releaseRequest().paths);
    expect(() => authorizeScope(releaseRequest(), baseClaims({ ref: "refs/tags/v0.5.7" }), env())).toThrow();
    expect(() => authorizeScope(releaseRequest(), baseClaims({ job_workflow_ref: `${WORKFLOWS}/publish-installer-r2-reusable.yml@refs/heads/main` }), env())).toThrow();
    expect(() => authorizeScope(releaseRequest(), baseClaims({ job_workflow_ref: `${WORKFLOWS}/other.yml@refs/heads/main` }), env())).toThrow();
    const nextRelease = baseClaims({
      ref: "refs/tags/v0.5.7",
      job_workflow_ref: `${WORKFLOWS}/publish-installer-r2-reusable.yml@refs/tags/v0.5.7`,
      workflow_ref: `${WORKFLOWS}/beta-release.yml@refs/tags/v0.5.7`,
    });
    expect(() => authorizeScope(releaseRequest(), nextRelease, env())).toThrow();
    expect(() => authorizeScope(channelRequest(), nextRelease, env())).not.toThrow();
  });

  it("rejects retired staging credential identities", () => {
    const request = releaseRequest();
    request.bucket = "patchtray-releases-staging";
    const claims = baseClaims({
      aud: "https://release-auth-staging.patchtray.io",
      sub: `${SUBJECT}:environment:downloads-staging`,
      environment: "downloads-staging",
      event_name: "workflow_dispatch",
      ref: "refs/heads/main",
      ref_type: "branch",
      job_workflow_ref: `${WORKFLOWS}/phase0-staging-proof-reusable.yml@refs/heads/main`,
    });
    validateBaseClaims(claims, env("staging"), NOW);
    expect(() => authorizeScope(request, claims, env("staging"))).toThrow();
  });

  it("issues nothing on staging, even to the identities production accepts", async () => {
    const aud = "https://release-auth-staging.patchtray.io";
    for (const claims of [baseClaims({ aud }), refreshClaims({ aud })]) {
      for (const request of [releaseRequest(), channelRequest(), recordRequest(), refreshRequest()]) {
        request.bucket = request.bucket.replace("-production", "-staging");
        const response = await handleRequest(credentialRequest(request), env("staging"), async () => claims);
        expect(response.status, request.role).toBe(403);
        expect(await response.json()).toEqual({ error: "identity_not_allowed" });
      }
    }
  });
});

// GitHub signs a token for any run that asks for one, with the audience the run chooses. Each case is such
// a genuine token, as close to an accepted one as that kind of run can get.
describe("runs that get no credentials", () => {
  const stranger = {
    repository: "stranger/PatchTray",
    repository_id: "999",
    repository_owner_id: "42",
    sub: "repo:stranger@42/PatchTray@999:environment:production-downloads",
  };
  const cases: Array<[string, GitHubClaims]> = [
    ["a fork that pushes a release tag", baseClaims({
      ...stranger,
      job_workflow_ref: "stranger/PatchTray/.github/workflows/publish-installer-r2-reusable.yml@refs/tags/v0.5.6",
      workflow_ref: "stranger/PatchTray/.github/workflows/beta-release.yml@refs/tags/v0.5.6",
    })],
    ["another repository that calls the reusable release workflow", baseClaims({
      ...stranger,
      workflow_ref: "stranger/PatchTray/.github/workflows/beta-release.yml@refs/tags/v0.5.6",
    })],
    ["another repository that calls the reusable refresh workflow", refreshClaims({
      ...stranger,
      workflow_ref: "stranger/PatchTray/.github/workflows/refresh-installer-feed.yml@refs/heads/main",
    })],
    ["another repository of the same organization", baseClaims({
      repository: "PatchTray/PatchTray-Web",
      repository_id: "1000",
      sub: "repo:PatchTray@309547892/PatchTray-Web@1000:environment:production-downloads",
      workflow_ref: "PatchTray/PatchTray-Web/.github/workflows/beta-release.yml@refs/tags/v0.5.6",
    })],
    ["a different repository with the same name", baseClaims({
      repository_id: "1000",
      sub: "repo:PatchTray/PatchTray:environment:production-downloads",
    })],
    ["the repository under its old name", baseClaims({
      repository: "PatchTray/PatchTray-Source",
      sub: "repo:PatchTray/PatchTray-Source:environment:production-downloads",
      job_workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/publish-installer-r2-reusable.yml@refs/tags/v0.5.6",
      workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/beta-release.yml@refs/tags/v0.5.6",
    })],
    ["a pull request", baseClaims({
      sub: `${SUBJECT}:pull_request`,
      environment: undefined,
      event_name: "pull_request",
      ref: "refs/pull/12/merge",
      ref_type: "branch",
      job_workflow_ref: `${WORKFLOWS}/rune-windows.yml@refs/pull/12/merge`,
      workflow_ref: `${WORKFLOWS}/rune-windows.yml@refs/pull/12/merge`,
    })],
    ["a pull request that edits the release workflows", baseClaims({
      event_name: "pull_request",
      ref: "refs/pull/12/merge",
      ref_type: "branch",
      job_workflow_ref: `${WORKFLOWS}/publish-installer-r2-reusable.yml@refs/pull/12/merge`,
      workflow_ref: `${WORKFLOWS}/beta-release.yml@refs/pull/12/merge`,
    })],
    ["a pull request that calls the reusable refresh workflow on main", refreshClaims({
      event_name: "pull_request",
      ref: "refs/pull/12/merge",
      workflow_ref: `${WORKFLOWS}/refresh-installer-feed.yml@refs/pull/12/merge`,
    })],
    // These events run in the context of main, so only the event tells them apart from a refresh.
    ...["pull_request_target", "workflow_run", "issue_comment", "issues", "repository_dispatch", "release", "merge_group", "push"]
      .map((event_name): [string, GitHubClaims] => [`a run on main started by ${event_name}`, refreshClaims({ event_name })]),
    ["a branch named like a release tag", baseClaims({
      ref: "refs/heads/v0.5.6",
      ref_type: "branch",
      job_workflow_ref: `${WORKFLOWS}/publish-installer-r2-reusable.yml@refs/heads/v0.5.6`,
      workflow_ref: `${WORKFLOWS}/beta-release.yml@refs/heads/v0.5.6`,
    })],
    ["a tag that is not a stable version", baseClaims({
      ref: "refs/tags/v0.5.6-beta.1",
      job_workflow_ref: `${WORKFLOWS}/publish-installer-r2-reusable.yml@refs/tags/v0.5.6-beta.1`,
      workflow_ref: `${WORKFLOWS}/beta-release.yml@refs/tags/v0.5.6-beta.1`,
    })],
    ["a ref type that contradicts the ref", baseClaims({ ref_type: "branch" })],
    ["a manual run on a release tag", baseClaims({ event_name: "workflow_dispatch" })],
    ["a manual refresh on another branch", refreshClaims({
      event_name: "workflow_dispatch",
      ref: "refs/heads/patch-1",
      workflow_ref: `${WORKFLOWS}/refresh-installer-feed.yml@refs/heads/patch-1`,
    })],
    ["a manual refresh on a tag named main", refreshClaims({
      event_name: "workflow_dispatch",
      ref: "refs/tags/main",
      ref_type: "tag",
      workflow_ref: `${WORKFLOWS}/refresh-installer-feed.yml@refs/tags/main`,
    })],
    ["another workflow that calls the reusable release workflow", baseClaims({
      workflow_ref: `${WORKFLOWS}/launcher.yml@refs/tags/v0.5.6`,
    })],
    ["another workflow that calls the reusable refresh workflow", refreshClaims({
      event_name: "workflow_dispatch",
      workflow_ref: `${WORKFLOWS}/launcher.yml@refs/heads/main`,
    })],
    ["another job of the release run", baseClaims({
      sub: `${SUBJECT}:ref:refs/tags/v0.5.6`,
      environment: undefined,
      job_workflow_ref: `${WORKFLOWS}/beta-release.yml@refs/tags/v0.5.6`,
    })],
    ["a release job in another environment", baseClaims({
      sub: `${SUBJECT}:environment:production-feed-signing`,
      environment: "production-feed-signing",
    })],
    ["a refresh job without an environment", refreshClaims({
      sub: `${SUBJECT}:ref:refs/heads/main`,
      environment: undefined,
    })],
    ["the workflow that deploys this Worker", deployClaims()],
  ];

  it.each(cases)("%s", async (_name, claims) => {
    for (const request of [releaseRequest(), channelRequest(), recordRequest(), refreshRequest()]) {
      const response = await handleRequest(credentialRequest(request), env(), async () => claims);
      expect(response.status, request.role).toBe(403);
      expect(await response.json()).toEqual({ error: "identity_not_allowed" });
    }
  });

  it.each(["repository", "sub", "job_workflow_ref", "workflow_ref"])("the old repository name in %s alone", async (claim) => {
    for (const [request, claims] of [[releaseRequest(), baseClaims()], [refreshRequest(), refreshClaims()]] as const) {
      const old = { ...claims, [claim]: String(claims[claim]).replace("/PatchTray", "/PatchTray-Source") };
      expect(old[claim]).not.toBe(claims[claim]);
      expect((await handleRequest(credentialRequest(request), env(), async () => claims)).status).toBe(200);
      expect((await handleRequest(credentialRequest(request), env(), async () => old)).status).toBe(403);
    }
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
    expect(() => authorizeScope(recordRequest("999"), baseClaims(), env())).toThrow();
  });

  it("pins active role TTLs, buckets, and paths", () => {
    const cases = [
      { request: releaseRequest(), claims: baseClaims(), ttl: 1200, bucket: "patchtray-releases-production" },
      { request: channelRequest(), claims: baseClaims(), ttl: 300, bucket: "patchtray-channels-production" },
      { request: recordRequest(), claims: baseClaims(), ttl: 300, bucket: "patchtray-releases-production" },
      { request: refreshRequest(), claims: refreshClaims(), ttl: 600, bucket: "patchtray-releases-production" },
    ];
    for (const item of cases) {
      const result = authorizeScope(item.request, item.claims, env());
      expect(result.ttlSeconds).toBe(item.ttl);
      expect(result.bucket).toBe(item.bucket);
    }
  });

  it("gives a release and a feed refresh only their own roles", () => {
    const release = baseClaims();
    expect(() => authorizeScope(refreshRequest(), release, env())).toThrow();
    for (const refresh of [refreshClaims(), refreshClaims({ event_name: "workflow_dispatch" })]) {
      for (const request of [channelRequest(), recordRequest(), refreshRequest()]) {
        expect(() => authorizeScope(request, refresh, env())).not.toThrow();
      }
      expect(() => authorizeScope(releaseRequest(), refresh, env())).toThrow();
    }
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

describe("token verification", () => {
  const header = { alg: "RS256", kid: "github-key", typ: "JWT" };
  let github: Awaited<ReturnType<typeof generateKeyPair>>;
  let elliptic: Awaited<ReturnType<typeof generateKeyPair>>;
  let publicKeys: Array<Record<string, unknown>>;
  const fetchKeys = vi.fn(async (_url: string | URL | Request) => Response.json({ keys: publicKeys }));

  beforeAll(async () => {
    github = await generateKeyPair("RS256");
    elliptic = await generateKeyPair("ES256");
    publicKeys = [
      { ...await exportJWK(github.publicKey), kid: header.kid, alg: "RS256", use: "sig" },
      { ...await exportJWK(elliptic.publicKey), kid: "elliptic-key", alg: "ES256", use: "sig" },
    ];
    vi.stubGlobal("fetch", fetchKeys);
  });
  afterAll(() => { vi.unstubAllGlobals(); });

  const sign = (claims: GitHubClaims, key = github.privateKey) => new SignJWT(claims).setProtectedHeader(header).sign(key);
  const send = (body: unknown, token: string) => handleRequest(credentialRequest(body, { Authorization: `Bearer ${token}` }), env());

  it("accepts one genuine token for both sessions a promotion needs", async () => {
    const token = await sign(baseClaims());
    expect((await send(channelRequest(), token)).status).toBe(200);
    expect((await send(recordRequest(), token)).status).toBe(200);
    expect(new Set(fetchKeys.mock.calls.map(([url]) => String(url)))).toEqual(new Set([`${testing.ISSUER}/.well-known/jwks`]));
  });

  it("rejects tokens GitHub did not sign for this Worker within the last five minutes", async () => {
    const { privateKey: otherKey } = await generateKeyPair("RS256");
    const sharedSecret = new TextEncoder().encode(JSON.stringify(publicKeys[0]));
    const tokens = {
      "another signing key": await sign(baseClaims(), otherKey),
      "no signature": new UnsecuredJWT(baseClaims()).encode(),
      "another algorithm": await new SignJWT(baseClaims()).setProtectedHeader({ alg: "ES256", kid: "elliptic-key" }).sign(elliptic.privateKey),
      "the public key as a shared secret": await new SignJWT(baseClaims()).setProtectedHeader({ ...header, alg: "HS256" }).sign(sharedSecret),
      "another issuer": await sign(baseClaims({ iss: "https://token.actions.githubusercontent.com.attacker.invalid" })),
      "the default audience": await sign(baseClaims({ aud: "https://github.com/PatchTray" })),
      "the audience of Azure": await sign(baseClaims({ aud: "api://AzureADTokenExchange" })),
      "the audience of staging": await sign(baseClaims({ aud: "https://release-auth-staging.patchtray.io" })),
      "an expired token": await sign(baseClaims({ iat: NOW - 120, nbf: NOW - 120, exp: NOW - 60 })),
      "a replayed token that has not expired yet": await sign(baseClaims({ iat: NOW - 400, nbf: NOW - 400, exp: NOW + 600 })),
      "a token without an issue time": await sign(baseClaims({ iat: undefined })),
      "a token from the future": await sign(baseClaims({ nbf: NOW + 600, exp: NOW + 900 })),
    };
    for (const [name, token] of Object.entries(tokens)) {
      const response = await send(channelRequest(), token);
      expect(response.status, name).toBe(401);
      expect(await response.json(), name).toEqual({ error: "invalid_oidc_token" });
    }
    const withoutBearer: Array<Record<string, string>> = [{}, { Authorization: "Bearer " }, { Authorization: `Basic ${await sign(baseClaims())}` }];
    for (const headers of withoutBearer) {
      const response = await handleRequest(credentialRequest(channelRequest(), headers), env());
      expect(response.status).toBe(401);
      expect(await response.json()).toEqual({ error: "missing_oidc_token" });
    }
  });

  it("rejects a genuine token of another repository that asks for this audience", async () => {
    const token = await sign(baseClaims({ repository: "stranger/PatchTray", repository_id: "999", repository_owner_id: "42" }));
    const response = await send(channelRequest(), token);
    expect(response.status).toBe(403);
    expect(await response.json()).toEqual({ error: "identity_not_allowed" });
  });
});

describe("HTTP and redaction", () => {
  it("never logs bearer, parent, or temporary credentials", async () => {
    const logs: string[] = [];
    const spy = vi.spyOn(console, "info").mockImplementation((value) => logs.push(String(value)));
    const request = credentialRequest(releaseRequest(), { Authorization: "Bearer OIDC_TOKEN_MARKER" });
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
    for (const event_name of ["push", "workflow_dispatch"]) {
      const response = await handleRequest(probeRequest(), env(), async () => deployClaims({ event_name }));
      expect(response.status).toBe(204);
      expect(await response.text()).toBe("");
    }
  });

  it("answers the probe only for the deploy workflow on main", async () => {
    for (const claims of [
      baseClaims(),
      refreshClaims(),
      deployClaims({ repository_id: "999" }),
      deployClaims({ environment: undefined }),
      deployClaims({ event_name: "pull_request_target" }),
      deployClaims({ ref: "refs/heads/patch-1" }),
      deployClaims({ ref_type: "tag" }),
      deployClaims({ workflow_ref: `${WORKFLOWS}/launcher.yml@refs/heads/main` }),
      deployClaims({ workflow_ref: "PatchTray/PatchTray-Source/.github/workflows/deploy-release-credentials.yml@refs/heads/main" }),
    ]) expect((await handleRequest(probeRequest(), env(), async () => claims)).status).toBe(403);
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
