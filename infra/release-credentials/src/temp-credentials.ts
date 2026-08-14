import { SignJWT } from "jose";

export const RELEASE_ACTIONS = ["PutObject", "HeadObject", "GetObject"] as const;

export interface CredentialPaths {
  prefixPaths: string[];
  objectPaths: string[];
}

export interface TemporaryCredentials {
  accessKeyId: string;
  secretAccessKey: string;
  sessionToken: string;
  issuedAt: number;
  expiresAt: number;
}

export async function createTemporaryCredentials(options: {
  endpoint: string;
  accountId: string;
  parentAccessKeyId: string;
  parentSecretAccessKey: string;
  bucket: string;
  ttlSeconds: number;
  paths: CredentialPaths;
  now?: number;
}): Promise<TemporaryCredentials> {
  const issuedAt = options.now ?? Math.floor(Date.now() / 1000);
  const expiresAt = issuedAt + options.ttlSeconds;
  const jwt = await new SignJWT({
    bucket: options.bucket,
    scope: "object-read-write",
    actions: [...RELEASE_ACTIONS],
    paths: options.paths,
  })
    .setProtectedHeader({ alg: "HS256", typ: "JWT" })
    .setSubject(options.accountId)
    .setIssuer(options.parentAccessKeyId)
    .setAudience(new URL(options.endpoint).host)
    .setIssuedAt(issuedAt)
    .setExpirationTime(expiresAt)
    .sign(new TextEncoder().encode(options.parentSecretAccessKey));

  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(jwt));
  const secretAccessKey = Array.from(new Uint8Array(digest), (value) => value.toString(16).padStart(2, "0")).join("");
  return {
    accessKeyId: options.parentAccessKeyId,
    secretAccessKey,
    sessionToken: btoa(`jwt/${jwt}`),
    issuedAt,
    expiresAt,
  };
}
