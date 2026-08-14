import { SignJWT } from "jose";

const ACTIONS = ["PutObject", "HeadObject", "GetObject"];

interface VariantOptions {
  name: string;
  payload: Record<string, unknown>;
  protectedHeader?: { alg: "HS256"; typ?: "JWT" };
  sessionEncoding?: "base64" | "base64-unpadded" | "base64url";
}

export interface Phase0CredentialVariant {
  name: string;
  access_key_id: string;
  secret_access_key: string;
  session_token: string;
  jwt_length: number;
  session_token_length: number;
}

export interface Phase0CredentialMatrix {
  bucket: string;
  key: string;
  variants: Phase0CredentialVariant[];
}

/**
 * Temporary staging-only diagnostic for Cloudflare's April 2026 local-signing
 * contract. The caller is authenticated in index.ts and this module never logs
 * either the parent credential or the generated session credentials.
 */
export async function createPhase0LocalSigningMatrix(options: {
  endpoint: string;
  accountId: string;
  parentAccessKeyId: string;
  parentSecretAccessKey: string;
  runId: string;
  runAttempt: string;
  now?: number;
}): Promise<Phase0CredentialMatrix> {
  const now = options.now ?? Math.floor(Date.now() / 1000);
  const expiresAt = now + 300;
  const audience = new URL(options.endpoint).host;
  const bucket = "patchtray-releases-staging";
  const key = `phase0-local-signing/${options.runId}-${options.runAttempt}.bin`;
  const shortObjectPaths = { prefixPaths: [], objectPaths: [key] };
  const shortPrefixPaths = { prefixPaths: ["phase0-local-signing/"], objectPaths: [] };
  const realisticPaths = {
    prefixPaths: ["releases/0.0.0/", `feeds/v1/${"a".repeat(64)}/`],
    objectPaths: [`records/releases/0.0.0/${"b".repeat(64)}/release-record.json`],
  };
  const registered = {
    sub: options.accountId,
    iss: options.parentAccessKeyId,
    aud: audience,
    iat: now,
    exp: expiresAt,
  };
  const apiOrderedRegistered = {
    sub: options.accountId,
    iat: now,
    iss: options.parentAccessKeyId,
    aud: audience,
    exp: expiresAt,
  };

  const specifications: VariantOptions[] = [
    {
      name: "docs-realistic-paths",
      payload: { bucket, scope: "object-read-write", actions: ACTIONS, paths: realisticPaths, ...registered },
    },
    {
      name: "docs-short-object",
      payload: { bucket, scope: "object-read-write", actions: ACTIONS, paths: shortObjectPaths, ...registered },
    },
    {
      name: "docs-short-prefix",
      payload: { bucket, scope: "object-read-write", actions: ACTIONS, paths: shortPrefixPaths, ...registered },
    },
    {
      name: "docs-no-paths",
      payload: { bucket, scope: "object-read-write", actions: ACTIONS, ...registered },
    },
    {
      name: "actions-only-short-object",
      payload: { bucket, actions: ACTIONS, paths: shortObjectPaths, ...registered },
    },
    {
      name: "scope-only-short-object",
      payload: { bucket, scope: "object-read-write", paths: shortObjectPaths, ...registered },
    },
    {
      name: "api-order-scope-only",
      payload: { bucket, paths: shortObjectPaths, scope: "object-read-write", ...apiOrderedRegistered },
    },
    {
      name: "api-order-actions-last",
      payload: { bucket, paths: shortObjectPaths, scope: "object-read-write", ...apiOrderedRegistered, actions: ACTIONS },
    },
    {
      name: "s3-prefixed-actions",
      payload: { bucket, scope: "object-read-write", actions: ACTIONS.map((action) => `s3:${action}`), paths: shortObjectPaths, ...registered },
    },
    {
      name: "no-typ-header",
      protectedHeader: { alg: "HS256" },
      payload: { bucket, scope: "object-read-write", actions: ACTIONS, paths: shortObjectPaths, ...registered },
    },
    {
      name: "base64-unpadded-session",
      sessionEncoding: "base64-unpadded",
      payload: { bucket, scope: "object-read-write", actions: ACTIONS, paths: shortObjectPaths, ...registered },
    },
    {
      name: "base64url-session",
      sessionEncoding: "base64url",
      payload: { bucket, scope: "object-read-write", actions: ACTIONS, paths: shortObjectPaths, ...registered },
    },
    {
      name: "full-url-audience",
      payload: {
        bucket,
        scope: "object-read-write",
        actions: ACTIONS,
        paths: shortObjectPaths,
        ...registered,
        aud: options.endpoint,
      },
    },
    {
      name: "sixty-second-iat-skew",
      payload: {
        bucket,
        scope: "object-read-write",
        actions: ACTIONS,
        paths: shortObjectPaths,
        ...registered,
        iat: now - 60,
      },
    },
  ];

  const signingKey = new TextEncoder().encode(options.parentSecretAccessKey);
  const variants = await Promise.all(specifications.map(async (specification): Promise<Phase0CredentialVariant> => {
    const jwt = await new SignJWT(specification.payload)
      .setProtectedHeader(specification.protectedHeader ?? { alg: "HS256", typ: "JWT" })
      .sign(signingKey);
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(jwt));
    const secretAccessKey = Array.from(new Uint8Array(digest), (value) => value.toString(16).padStart(2, "0")).join("");
    const encoded = btoa(`jwt/${jwt}`);
    const sessionToken = specification.sessionEncoding === "base64url"
      ? encoded.replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "")
      : specification.sessionEncoding === "base64-unpadded"
        ? encoded.replace(/=+$/, "")
        : encoded;
    return {
      name: specification.name,
      access_key_id: options.parentAccessKeyId,
      secret_access_key: secretAccessKey,
      session_token: sessionToken,
      jwt_length: jwt.length,
      session_token_length: sessionToken.length,
    };
  }));

  return { bucket, key, variants };
}
