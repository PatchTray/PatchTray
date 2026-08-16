import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs, requiredArg } from "./release-utils.mjs";
import {
  BROKER_ORIGIN,
  R2_ENDPOINT,
  hashFile,
  readPublicationPlan,
  validatePublicationPlan,
} from "./r2-publication-plan.mjs";

function status(error) {
  return error?.$metadata?.httpStatusCode ?? error?.statusCode ?? 0;
}

export function maskSecret(value, name, mask) {
  if (
    typeof value !== "string" ||
    value.length < 3 ||
    value.length > 16_384 ||
    /[\x00-\x1f\x7f]/.test(value)
  ) {
    throw new Error(`Credential broker returned an invalid ${name}.`);
  }
  mask(value);
}

async function bodyHash(body) {
  if (!body) throw new Error("R2 GetObject response omitted its body.");
  const digest = createHash("sha256");
  let size = 0;
  if (Buffer.isBuffer(body) || body instanceof Uint8Array) {
    digest.update(body);
    size = body.byteLength;
  } else if (body[Symbol.asyncIterator]) {
    for await (const chunk of body) {
      const bytes = Buffer.from(chunk);
      digest.update(bytes);
      size += bytes.length;
    }
  } else if (body.transformToByteArray) {
    const bytes = await body.transformToByteArray();
    digest.update(bytes);
    size = bytes.byteLength;
  } else {
    throw new Error("R2 GetObject body is not readable.");
  }
  return { size, sha256: digest.digest("hex") };
}

function validateHead(object, head, created) {
  const metadata = head.Metadata ?? {};
  const provenanceMatches = created
    ? metadata["github-run-id"] === object.metadata["github-run-id"] &&
      metadata["github-run-attempt"] === object.metadata["github-run-attempt"]
    : /^\d{1,20}$/.test(metadata["github-run-id"] ?? "") &&
      /^[1-9]\d{0,9}$/.test(metadata["github-run-attempt"] ?? "");
  if (
    head.ContentLength !== object.size ||
    head.ContentType !== object.headers["Content-Type"] ||
    head.CacheControl !== object.headers["Cache-Control"] ||
    head.ContentDisposition !== object.headers["Content-Disposition"] ||
    metadata.sha256 !== object.sha256 ||
    metadata["release-version"] !== object.metadata["release-version"] ||
    !provenanceMatches
  ) {
    throw new Error(`Stored metadata differs for ${object.key}.`);
  }
}

export async function publishObject(object, operations) {
  const local = await hashFile(object.source);
  if (local.size !== object.size || local.sha256 !== object.sha256) {
    throw new Error(`Local bytes changed after planning: ${object.source}`);
  }

  const input = {
    Bucket: object.bucket,
    Key: object.key,
    Body: createReadStream(object.source),
    ContentLength: object.size,
    ContentType: object.headers["Content-Type"],
    CacheControl: object.headers["Cache-Control"],
    ContentDisposition: object.headers["Content-Disposition"],
    Metadata: object.metadata,
    IfNoneMatch: "*",
  };
  let created = true;
  try {
    await operations.put(input);
  } catch (error) {
    if (status(error) !== 412) throw error;
    created = false;
  } finally {
    input.Body.destroy();
  }

  const head = await operations.head({ Bucket: object.bucket, Key: object.key });
  validateHead(object, head, created);
  const stored = await operations.get({ Bucket: object.bucket, Key: object.key });
  const downloaded = await bodyHash(stored.Body);
  if (downloaded.size !== object.size || downloaded.sha256 !== object.sha256) {
    throw new Error(`Stored bytes differ for ${object.key}.`);
  }
  return { key: object.key, created };
}

export async function publishPublicationPlan(plan, operations) {
  validatePublicationPlan(plan);
  const results = [];
  for (const object of plan.objects) {
    results.push(await publishObject(object, operations));
  }
  return results;
}

export async function requestOidcToken(fetchImpl, environment) {
  const requestUrl = environment.ACTIONS_ID_TOKEN_REQUEST_URL;
  const requestToken = environment.ACTIONS_ID_TOKEN_REQUEST_TOKEN;
  if (!requestUrl || !requestToken) {
    throw new Error("GitHub OIDC request variables are unavailable.");
  }
  const separator = requestUrl.includes("?") ? "&" : "?";
  const response = await fetchImpl(
    `${requestUrl}${separator}audience=${encodeURIComponent(BROKER_ORIGIN)}`,
    { headers: { Authorization: `bearer ${requestToken}` } },
  );
  if (!response.ok) {
    throw new Error(`GitHub OIDC request failed with ${response.status}.`);
  }
  const body = await response.json();
  if (typeof body.value !== "string" || body.value.length < 16) {
    throw new Error("GitHub OIDC response did not contain a token.");
  }
  return body.value;
}

export async function mintReleaseSession(
  plan,
  {
    fetchImpl = fetch,
    environment = process.env,
    mask = (value) => console.log(`::add-mask::${value}`),
    now = Date.now(),
  } = {},
) {
  validatePublicationPlan(plan);
  const oidcToken = await requestOidcToken(fetchImpl, environment);
  maskSecret(oidcToken, "OIDC token", mask);
  const response = await fetchImpl(`${BROKER_ORIGIN}/v1/r2-credentials`, {
    method: "POST",
    headers: {
      Authorization: `Bearer ${oidcToken}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify(plan.credential_request),
  });
  if (!response.ok) {
    throw new Error(`Credential broker denied release publication with ${response.status}.`);
  }
  const session = await response.json();
  for (const name of ["access_key_id", "secret_access_key", "session_token"]) {
    maskSecret(session[name], name, mask);
  }
  if (
    session.bucket !== plan.bucket ||
    session.ttl_seconds !== plan.credential_request.ttl_seconds ||
    JSON.stringify(session.actions) !== JSON.stringify(plan.credential_request.actions) ||
    JSON.stringify(session.permitted_paths) !==
      JSON.stringify(plan.credential_request.paths)
  ) {
    throw new Error("Credential broker returned an unexpected release scope.");
  }
  const expiration = Date.parse(session.expiration);
  const transferSeconds = Math.ceil(
    plan.objects.reduce((total, object) => total + object.size, 0) * 2 /
      (1024 * 1024),
  );
  if (!Number.isFinite(expiration) || expiration - now < (transferSeconds + 60) * 1000) {
    throw new Error("R2 session expires before publication can safely finish.");
  }
  return session;
}

export async function sdkOperations(session) {
  const {
    GetObjectCommand,
    HeadObjectCommand,
    PutObjectCommand,
    S3Client,
  } = await import("@aws-sdk/client-s3");
  const client = new S3Client({
    endpoint: R2_ENDPOINT,
    region: "auto",
    forcePathStyle: true,
    maxAttempts: 3,
    credentials: {
      accessKeyId: session.access_key_id,
      secretAccessKey: session.secret_access_key,
      sessionToken: session.session_token,
    },
  });
  return {
    put: (input) => client.send(new PutObjectCommand(input)),
    head: (input) => client.send(new HeadObjectCommand(input)),
    get: (input) => client.send(new GetObjectCommand(input)),
  };
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const plan = await readPublicationPlan(requiredArg(args, "plan"));
  const session = await mintReleaseSession(plan);
  const results = await publishPublicationPlan(plan, await sdkOperations(session));
  for (const result of results) {
    console.log(`${result.created ? "published" : "verified_existing"}=${result.key}`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
