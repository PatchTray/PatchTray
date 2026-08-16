import { createRemoteJWKSet, jwtVerify, type JWTPayload } from "jose";
import { createTemporaryCredentials, RELEASE_ACTIONS, type CredentialPaths } from "./temp-credentials";

const ACCOUNT_ID = "bbf40503411bd5303c04e14eb32ef814";
const OWNER_ID = "309547892";
const REPOSITORY_ID = "1286877003";
const ISSUER = "https://token.actions.githubusercontent.com";
const JWKS = createRemoteJWKSet(new URL("https://token.actions.githubusercontent.com/.well-known/jwks"));
const SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const SHA256 = /^[a-f0-9]{64}$/;
const MAX_BODY_BYTES = 8192;

type Role = "release-objects" | "channel-promotion" | "promotion-record" | "feed-refresh-objects" | "launcher-freeze" | "launcher-symbols";

export type Env = ReleaseCredentialEnv;

export interface GitHubClaims extends JWTPayload {
  repository_id?: string;
  repository_owner_id?: string;
  environment?: string;
  event_name?: string;
  ref?: string;
  ref_type?: string;
  job_workflow_ref?: string;
  workflow_ref?: string;
  run_id?: string;
  run_attempt?: string;
  actor_id?: string;
}

interface ScopeRequest {
  role: Role;
  bucket: string;
  ttl_seconds: number;
  actions: string[];
  paths: CredentialPaths;
  version?: string;
  feed_id?: string;
  release_record_sha256?: string;
  promotion_record_key?: string;
  launcher_sha256?: string;
  notices_sha256?: string;
  symbols_sha256?: string;
  bootstrap?: {
    version: string;
    feed_id: string;
    source_run_id: string;
    source_run_attempt: number;
    source_commit: string;
  };
}

interface AuthorizedScope {
  role: Role;
  bucket: string;
  ttlSeconds: number;
  paths: CredentialPaths;
  parentAccessKeyId: string;
  parentSecretAccessKey: string;
}

type OidcVerifier = (token: string, env: Env) => Promise<GitHubClaims>;

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    return deploymentResponse(await handleRequest(request, env), env);
  },
} satisfies ExportedHandler<Env>;

export async function handleRequest(request: Request, env: Env, verifyOidc: OidcVerifier = verifyGitHubOidc): Promise<Response> {
  const url = new URL(request.url);
  if (url.search) return errorResponse(404, "not_found");
  if (url.pathname === "/healthz") {
    if (request.method !== "GET") return errorResponse(405, "method_not_allowed", { Allow: "GET" });
    return jsonResponse({ ok: true, environment: env.DEPLOYMENT_ENVIRONMENT, deployment_commit: env.DEPLOYMENT_COMMIT_SHA }, 200);
  }

  if (url.pathname === "/v1/authorization-probe") {
    if (request.method !== "POST") return errorResponse(405, "method_not_allowed", { Allow: "POST" });
    try {
      const claims = await verifyBearer(request, env, verifyOidc);
      validateBaseClaims(claims, env);
      validateProbeIdentity(claims);
      audit("authorization_probe_allowed", env, claims);
      return new Response(null, { status: 204, headers: securityHeaders() });
    } catch (error) {
      audit("authorization_probe_denied", env);
      return mapError(error);
    }
  }

  if (url.pathname !== "/v1/r2-credentials") return errorResponse(404, "not_found");
  if (request.method !== "POST") return errorResponse(405, "method_not_allowed", { Allow: "POST" });
  if (request.headers.get("Content-Type")?.split(";", 1)[0].trim().toLowerCase() !== "application/json") {
    return errorResponse(415, "unsupported_media_type");
  }

  try {
    const raw = await readBoundedBody(request, MAX_BODY_BYTES);
    let body: unknown;
    try { body = JSON.parse(raw); } catch { throw new BrokerError(400, "invalid_json"); }

    const claims = await verifyBearer(request, env, verifyOidc);
    validateBaseClaims(claims, env);
    const authorized = authorizeScope(body, claims, env);
    const credentials = await createTemporaryCredentials({
      endpoint: env.R2_ENDPOINT,
      accountId: ACCOUNT_ID,
      parentAccessKeyId: authorized.parentAccessKeyId,
      parentSecretAccessKey: authorized.parentSecretAccessKey,
      bucket: authorized.bucket,
      ttlSeconds: authorized.ttlSeconds,
      paths: authorized.paths,
    });

    audit("credentials_issued", env, claims, authorized.role, authorized.ttlSeconds);
    return jsonResponse({
      access_key_id: credentials.accessKeyId,
      secret_access_key: credentials.secretAccessKey,
      session_token: credentials.sessionToken,
      issued_at: new Date(credentials.issuedAt * 1000).toISOString(),
      expiration: new Date(credentials.expiresAt * 1000).toISOString(),
      ttl_seconds: authorized.ttlSeconds,
      bucket: authorized.bucket,
      actions: [...RELEASE_ACTIONS],
      permitted_paths: authorized.paths,
    }, 200);
  } catch (error) {
    audit("credential_request_denied", env);
    return mapError(error);
  }
}

async function verifyBearer(request: Request, env: Env, verifier: OidcVerifier): Promise<GitHubClaims> {
  const authorization = request.headers.get("Authorization");
  if (!authorization?.startsWith("Bearer ") || authorization.length > 16_384) throw new BrokerError(401, "missing_oidc_token");
  return verifier(authorization.slice(7), env);
}

async function verifyGitHubOidc(token: string, env: Env): Promise<GitHubClaims> {
  try {
    const { payload } = await jwtVerify(token, JWKS, {
      issuer: ISSUER,
      audience: env.OIDC_AUDIENCE,
      algorithms: ["RS256"],
      clockTolerance: 5,
      maxTokenAge: "5 minutes",
    });
    return payload as GitHubClaims;
  } catch {
    throw new BrokerError(401, "invalid_oidc_token");
  }
}

export function validateBaseClaims(claims: GitHubClaims, env: Env, now = Math.floor(Date.now() / 1000)): void {
  if (claims.iss !== ISSUER || claims.aud !== env.OIDC_AUDIENCE) throw new BrokerError(403, "identity_not_allowed");
  if (claims.repository_owner_id !== OWNER_ID || claims.repository_id !== REPOSITORY_ID) throw new BrokerError(403, "identity_not_allowed");
  if (typeof claims.iat !== "number" || typeof claims.nbf !== "number" || typeof claims.exp !== "number") throw new BrokerError(403, "identity_not_allowed");
  if (claims.nbf > now + 5 || claims.iat > now + 5 || claims.iat < now - 300 || claims.exp <= now - 5 || claims.exp <= claims.iat || claims.nbf > claims.exp) {
    throw new BrokerError(403, "identity_not_allowed");
  }
  if (typeof claims.run_id !== "string" || !/^\d{1,20}$/.test(claims.run_id) ||
      typeof claims.run_attempt !== "string" || !/^[1-9]\d{0,9}$/.test(claims.run_attempt)) {
    throw new BrokerError(403, "identity_not_allowed");
  }
  const legacy = claims.sub?.startsWith("repo:PatchTray/PatchTray-Source:");
  const immutable = claims.sub?.startsWith(`repo:PatchTray@${OWNER_ID}/PatchTray-Source@${REPOSITORY_ID}:`);
  if (!legacy && !immutable) throw new BrokerError(403, "identity_not_allowed");
}

export function authorizeScope(body: unknown, claims: GitHubClaims, env: Env): AuthorizedScope {
  if (!isRecord(body)) throw new BrokerError(400, "invalid_request");
  const role = body.role;
  if (!isRole(role)) throw new BrokerError(400, "invalid_role");
  validateRequestShape(body, role);
  const expected = expectedScope(body, claims, env, role);
  if (body.bucket !== expected.bucket || !Number.isInteger(body.ttl_seconds) || Number(body.ttl_seconds) < 1 || Number(body.ttl_seconds) > expected.ttlSeconds) {
    throw new BrokerError(403, "scope_not_allowed");
  }
  if (!stringArrayEquals(body.actions, [...RELEASE_ACTIONS]) || !pathsEqual(body.paths, expected.paths)) throw new BrokerError(403, "scope_not_allowed");
  validateRoleIdentity(
    claims,
    env,
    role,
    typeof body.version === "string" ? body.version : undefined,
    body.bootstrap,
  );
  return { ...expected, ttlSeconds: Number(body.ttl_seconds) };
}

function expectedScope(body: Record<string, unknown>, claims: GitHubClaims, env: Env, role: Role): AuthorizedScope {
  const suffix = env.DEPLOYMENT_ENVIRONMENT;
  if (suffix === "staging" && role === "launcher-symbols") {
    throw new BrokerError(403, "scope_not_allowed");
  }
  const releases = `patchtray-releases-${suffix}`;
  const channels = `patchtray-channels-${suffix}`;
  const launcher = `patchtray-launcher-${suffix}`;
  const symbols = "patchtray-symbols-private";
  switch (role) {
    case "release-objects": {
      const version = requireString(body.version, SEMVER);
      const feed = requireString(body.feed_id, SHA256);
      const record = requireString(body.release_record_sha256, SHA256);
      return scope(role, releases, 1200, {
        prefixPaths: [`releases/${version}/`, `feeds/v1/${feed}/`],
        objectPaths: [`records/releases/${version}/${record}/release-record.json`],
      }, env.R2_RELEASES_ACCESS_KEY_ID, env.R2_RELEASES_SECRET_ACCESS_KEY);
    }
    case "channel-promotion":
      return scope(role, channels, 300, { prefixPaths: [], objectPaths: ["stable/v1.json"] }, env.R2_CHANNELS_ACCESS_KEY_ID, env.R2_CHANNELS_SECRET_ACCESS_KEY);
    case "promotion-record": {
      const key = requireString(body.promotion_record_key, /^records\/promotions\/stable\/v1\/\d{4}-\d{2}-\d{2}T\d{6}Z-[a-f0-9]{64}-\d+\.json$/);
      if (!key.endsWith(`-${claims.run_id}.json`)) throw new BrokerError(403, "scope_not_allowed");
      return scope(role, releases, 300, { prefixPaths: [], objectPaths: [key] }, env.R2_RELEASES_ACCESS_KEY_ID, env.R2_RELEASES_SECRET_ACCESS_KEY);
    }
    case "feed-refresh-objects": {
      const feed = requireString(body.feed_id, SHA256);
      return scope(role, releases, 600, { prefixPaths: [`feeds/v1/${feed}/`], objectPaths: [] }, env.R2_RELEASES_ACCESS_KEY_ID, env.R2_RELEASES_SECRET_ACCESS_KEY);
    }
    case "launcher-freeze": {
      const sha = requireString(body.launcher_sha256, SHA256);
      const noticesSha = requireString(body.notices_sha256, SHA256);
      return scope(role, launcher, 1200, { prefixPaths: [], objectPaths: [
        `launcher/v1/${sha}/PatchTrayInstaller.exe`,
        `launcher/v1/${sha}/${noticesSha}/THIRD_PARTY_NOTICES.txt`,
      ] }, env.R2_LAUNCHER_ACCESS_KEY_ID, env.R2_LAUNCHER_SECRET_ACCESS_KEY);
    }
    case "launcher-symbols": {
      const launcherSha = requireString(body.launcher_sha256, SHA256);
      const symbolsSha = requireString(body.symbols_sha256, SHA256);
      return scope(role, symbols, 1200, { prefixPaths: [], objectPaths: [`launcher/v1/${launcherSha}/${symbolsSha}/PatchTrayInstaller.pdb`] }, env.R2_SYMBOLS_ACCESS_KEY_ID, env.R2_SYMBOLS_SECRET_ACCESS_KEY);
    }
  }
}

function scope(role: Role, bucket: string, ttlSeconds: number, paths: CredentialPaths, parentAccessKeyId: string, parentSecretAccessKey: string): AuthorizedScope {
  if (!parentAccessKeyId || !parentSecretAccessKey) throw new BrokerError(503, "broker_not_configured");
  return { role, bucket, ttlSeconds, paths, parentAccessKeyId, parentSecretAccessKey };
}

function validateRoleIdentity(
  claims: GitHubClaims,
  env: Env,
  role: Role,
  version?: string,
  bootstrap?: unknown,
): void {
  if (bootstrap !== undefined) {
    if (env.DEPLOYMENT_ENVIRONMENT !== "production" ||
        (role !== "channel-promotion" && role !== "promotion-record") ||
        !isRecord(bootstrap) ||
        !exactKeys(bootstrap, ["feed_id", "source_commit", "source_run_attempt", "source_run_id", "version"]) ||
        bootstrap.version !== "0.5.6" ||
        bootstrap.feed_id !== "b00da2076d3cae059293e76c7bcdb4b46f5affa917a5c77b9cfab6a092108314" ||
        bootstrap.source_run_id !== "31926323298" || bootstrap.source_run_attempt !== 1 ||
        bootstrap.source_commit !== "f7c677eca05f698fd56badd10e68a5635c9e7f3d" ||
        claims.actor_id !== "20752426" || claims.run_attempt !== "1" ||
        claims.environment !== "production-downloads" || claims.event_name !== "workflow_dispatch" ||
        claims.ref !== "refs/heads/main" || claims.ref_type !== "branch" ||
        claims.workflow_ref !== "PatchTray/PatchTray-Source/.github/workflows/bootstrap-installer-stable.yml@refs/heads/main") {
      throw new BrokerError(403, "identity_not_allowed");
    }
    return;
  }
  if (env.DEPLOYMENT_ENVIRONMENT === "staging") {
    requireIdentity(claims, {
      environment: "downloads-staging",
      jobWorkflow: "PatchTray/PatchTray-Source/.github/workflows/phase0-staging-proof-reusable.yml@refs/heads/main",
      events: ["workflow_dispatch"],
      refs: ["refs/heads/main"],
      refType: "branch",
    });
    return;
  }

  if (role === "launcher-freeze" || role === "launcher-symbols") {
    if (claims.actor_id !== "20752426" || claims.run_attempt !== "1") {
      throw new BrokerError(403, "identity_not_allowed");
    }
    requireIdentity(claims, {
      environment: "launcher-freeze",
      jobWorkflow: "PatchTray/PatchTray-Source/.github/workflows/freeze-launcher-r2-reusable.yml@refs/heads/main",
      events: ["workflow_dispatch"], refs: ["refs/heads/main"], refType: "branch",
    });
    return;
  }

  if (role === "feed-refresh-objects") {
    requireIdentity(claims, {
      environment: "production-downloads",
      jobWorkflow: "PatchTray/PatchTray-Source/.github/workflows/refresh-installer-feed-reusable.yml@refs/heads/main",
      events: ["schedule", "workflow_dispatch"], refs: ["refs/heads/main"], refType: "branch",
    });
    return;
  }

  const releaseIdentity = () => requireIdentity(claims, {
    environment: "production-downloads",
    jobWorkflow: `PatchTray/PatchTray-Source/.github/workflows/publish-installer-r2-reusable.yml@${claims.ref}`,
    events: ["push"], refs: version ? [`refs/tags/v${version}`] : [/^refs\/tags\/v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/], refType: "tag",
  });
  const refreshIdentity = () => requireIdentity(claims, {
    environment: "production-downloads",
    jobWorkflow: "PatchTray/PatchTray-Source/.github/workflows/refresh-installer-feed-reusable.yml@refs/heads/main",
    events: ["schedule", "workflow_dispatch"], refs: ["refs/heads/main"], refType: "branch",
  });
  if (role === "release-objects") return releaseIdentity();
  try { releaseIdentity(); return; } catch {}
  refreshIdentity();
}

function requireIdentity(claims: GitHubClaims, expected: {
  environment: string;
  jobWorkflow: string;
  events: string[];
  refs: Array<string | RegExp>;
  refType: string;
}): void {
  if (claims.environment !== expected.environment || claims.job_workflow_ref !== expected.jobWorkflow ||
      !expected.events.includes(claims.event_name ?? "") || claims.ref_type !== expected.refType ||
      !expected.refs.some((value) => typeof value === "string" ? claims.ref === value : value.test(claims.ref ?? ""))) {
    throw new BrokerError(403, "identity_not_allowed");
  }
}

function validateProbeIdentity(claims: GitHubClaims): void {
  if (claims.environment !== "release-credential-infrastructure" ||
      claims.workflow_ref !== "PatchTray/PatchTray-Source/.github/workflows/deploy-release-credentials.yml@refs/heads/main" ||
      claims.ref !== "refs/heads/main" || claims.ref_type !== "branch" ||
      !["push", "workflow_dispatch"].includes(claims.event_name ?? "")) throw new BrokerError(403, "identity_not_allowed");
}

function requireString(value: unknown, pattern: RegExp): string {
  if (typeof value !== "string" || value.length > 240 || !pattern.test(value)) throw new BrokerError(400, "invalid_request");
  return value;
}

function pathsEqual(value: unknown, expected: CredentialPaths): boolean {
  if (!isRecord(value)) return false;
  return exactKeys(value, ["objectPaths", "prefixPaths"]) &&
    stringArrayEquals(value.prefixPaths, expected.prefixPaths) && stringArrayEquals(value.objectPaths, expected.objectPaths);
}

function validateRequestShape(value: Record<string, unknown>, role: Role): void {
  const roleKeys: Record<Role, string[]> = {
    "release-objects": ["feed_id", "release_record_sha256", "version"],
    "channel-promotion": [],
    "promotion-record": ["promotion_record_key"],
    "feed-refresh-objects": ["feed_id"],
    "launcher-freeze": ["launcher_sha256", "notices_sha256"],
    "launcher-symbols": ["launcher_sha256", "symbols_sha256"],
  };
  const hasBootstrap = value.bootstrap !== undefined;
  if (hasBootstrap && role !== "channel-promotion" && role !== "promotion-record") {
    throw new BrokerError(400, "invalid_request");
  }
  if (!exactKeys(value, ["actions", "bucket", "paths", "role", "ttl_seconds", ...roleKeys[role], ...(hasBootstrap ? ["bootstrap"] : [])])) {
    throw new BrokerError(400, "invalid_request");
  }
}

function exactKeys(value: Record<string, unknown>, expected: string[]): boolean {
  const actual = Object.keys(value).sort();
  const sortedExpected = [...expected].sort();
  return actual.length === sortedExpected.length && actual.every((key, index) => key === sortedExpected[index]);
}

async function readBoundedBody(request: Request, maxBytes: number): Promise<string> {
  const declared = request.headers.get("Content-Length");
  if (declared !== null) {
    if (!/^\d+$/.test(declared)) throw new BrokerError(400, "invalid_request");
    if (Number(declared) > maxBytes) throw new BrokerError(413, "request_too_large");
  }
  if (!request.body) return "";

  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel().catch(() => undefined);
        throw new BrokerError(413, "request_too_large");
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }

  const bytes = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.byteLength;
  }
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes);
  } catch {
    throw new BrokerError(400, "invalid_json");
  }
}

function stringArrayEquals(value: unknown, expected: string[]): boolean {
  return Array.isArray(value) && value.length === expected.length && value.every((item, index) => item === expected[index]);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function isRole(value: unknown): value is Role {
  return ["release-objects", "channel-promotion", "promotion-record", "feed-refresh-objects", "launcher-freeze", "launcher-symbols"].includes(String(value));
}

function audit(event: string, env: Env, claims?: GitHubClaims, role?: Role, ttlSeconds?: number): void {
  console.info(JSON.stringify({
    event,
    environment: env.DEPLOYMENT_ENVIRONMENT,
    repository_id: claims?.repository_id,
    run_id: claims?.run_id,
    role,
    ttl_seconds: ttlSeconds,
  }));
}

class BrokerError extends Error {
  constructor(readonly status: number, readonly code: string) { super(code); }
}

function mapError(error: unknown): Response {
  return error instanceof BrokerError ? errorResponse(error.status, error.code) : errorResponse(500, "internal_error");
}

function securityHeaders(): Headers {
  return new Headers({
    "Cache-Control": "no-store",
    "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'",
    "X-Content-Type-Options": "nosniff",
  });
}

function jsonResponse(body: unknown, status: number): Response {
  const headers = securityHeaders();
  headers.set("Content-Type", "application/json; charset=utf-8");
  return new Response(JSON.stringify(body), { status, headers });
}

function errorResponse(status: number, code: string, extra?: HeadersInit): Response {
  const headers = securityHeaders();
  for (const [key, value] of new Headers(extra)) headers.set(key, value);
  headers.set("Content-Type", "application/json; charset=utf-8");
  return new Response(JSON.stringify({ error: code }), { status, headers });
}

function deploymentResponse(response: Response, env: Env): Response {
  const headers = new Headers(response.headers);
  headers.set("X-PatchTray-Deployment-Commit", env.DEPLOYMENT_COMMIT_SHA);
  return new Response(response.body, {
    status: response.status,
    statusText: response.statusText,
    headers,
  });
}

export const testing = { ACCOUNT_ID, OWNER_ID, REPOSITORY_ID, ISSUER };
