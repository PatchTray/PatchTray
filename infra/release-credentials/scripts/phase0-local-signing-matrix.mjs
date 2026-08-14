import {
  DeleteObjectCommand,
  HeadObjectCommand,
  ListObjectsV2Command,
  S3Client,
} from "@aws-sdk/client-s3";

const ACCOUNT_ID = "bbf40503411bd5303c04e14eb32ef814";
const BROKER = "https://release-auth-staging.patchtray.io";
const ENDPOINT = `https://${ACCOUNT_ID}.r2.cloudflarestorage.com`;

const oidcToken = await getOidcToken(BROKER);
const response = await fetch(`${BROKER}/v1/phase0-local-signing-matrix`, {
  method: "POST",
  headers: { Authorization: `Bearer ${oidcToken}` },
});
if (!response.ok) throw new Error(`The staging broker returned ${response.status} for the local-signing matrix.`);
const matrix = await response.json();
if (!matrix || typeof matrix !== "object" || !Array.isArray(matrix.variants) ||
    typeof matrix.bucket !== "string" || typeof matrix.key !== "string") {
  throw new Error("The staging broker returned a malformed local-signing matrix.");
}

const results = [];
for (const variant of matrix.variants) {
  const client = new S3Client({
    region: "auto",
    endpoint: ENDPOINT,
    forcePathStyle: true,
    credentials: {
      accessKeyId: variant.access_key_id,
      secretAccessKey: variant.secret_access_key,
      sessionToken: variant.session_token,
    },
  });
  const head = await outcome(client, new HeadObjectCommand({ Bucket: matrix.bucket, Key: matrix.key }));
  const entry = {
    name: variant.name,
    jwt_length: variant.jwt_length,
    session_token_length: variant.session_token_length,
    head,
  };
  if (head.status === 404) {
    entry.list = await outcome(client, new ListObjectsV2Command({ Bucket: matrix.bucket, MaxKeys: 1 }));
    entry.delete = await outcome(client, new DeleteObjectCommand({ Bucket: matrix.bucket, Key: matrix.key }));
  }
  results.push(entry);
}

console.log(JSON.stringify({ bucket: matrix.bucket, key: matrix.key, results }, null, 2));

async function outcome(client, command) {
  try {
    const result = await client.send(command);
    return { status: result?.$metadata?.httpStatusCode ?? 200, code: "success" };
  } catch (error) {
    return {
      status: error?.$metadata?.httpStatusCode ?? null,
      code: typeof error?.name === "string" ? error.name : "unknown",
    };
  }
}

async function getOidcToken(audience) {
  const requestUrl = process.env.ACTIONS_ID_TOKEN_REQUEST_URL;
  const requestToken = process.env.ACTIONS_ID_TOKEN_REQUEST_TOKEN;
  if (!requestUrl || !requestToken) throw new Error("GitHub OIDC is unavailable.");
  const separator = requestUrl.includes("?") ? "&" : "?";
  const oidc = await fetch(`${requestUrl}${separator}audience=${encodeURIComponent(audience)}`, {
    headers: { Authorization: `bearer ${requestToken}` },
  });
  if (!oidc.ok) throw new Error(`OIDC request failed with ${oidc.status}.`);
  const body = await oidc.json();
  if (typeof body.value !== "string") throw new Error("OIDC response did not contain a token.");
  return body.value;
}
