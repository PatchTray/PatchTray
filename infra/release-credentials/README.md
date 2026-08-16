# PatchTray release credential broker

This Worker exchanges a narrowly allowlisted GitHub Actions OIDC identity for
locally signed, short-lived R2 S3 credentials. It is isolated from the public
download Worker and has no download route or R2 binding.

The broker validates GitHub's signature, issuer, audience, temporal claims,
immutable organization and repository IDs, environment, reusable-workflow
identity, event, ref type, and ref. It supports GitHub's legacy repository-name
`sub` prefix and the post-2026 immutable owner/repository-ID prefix, while
always requiring the dedicated immutable ID claims.

Every issued credential is bound to one bucket, exact reviewed paths, exactly
`PutObject`, `HeadObject`, and `GetObject`, and the role TTL recorded in the
Phase 0 trust policy. List, delete, copy, and multipart actions are absent.

## Worker secrets

Set these six secrets independently on both staging and production. Each parent
R2 token must be Object Read & Write and scoped to only its named bucket:

```text
R2_RELEASES_ACCESS_KEY_ID
R2_RELEASES_SECRET_ACCESS_KEY
R2_CHANNELS_ACCESS_KEY_ID
R2_CHANNELS_SECRET_ACCESS_KEY
R2_LAUNCHER_ACCESS_KEY_ID
R2_LAUNCHER_SECRET_ACCESS_KEY
R2_SYMBOLS_ACCESS_KEY_ID
R2_SYMBOLS_SECRET_ACCESS_KEY
```

The secrets are installed by an approved bootstrap/rotation procedure, never by
normal app release CI. Revoke and replace a parent token to invalidate all
sessions derived from it.

## Fixed infrastructure

| Environment | Worker | Domain |
| --- | --- | --- |
| Staging | `patchtray-release-credentials-staging` | `release-auth-staging.patchtray.io` |
| Production | `patchtray-release-credentials-production` | `release-auth.patchtray.io` |

`POST /v1/r2-credentials` is the credential endpoint. `POST
/v1/authorization-probe` validates the infrastructure workflow identity but
cannot issue a credential. Logs contain only fixed audit fields and never the
OIDC token, parent key, temporary key, session token, or request body.

Run checks and deployment with Node 22.12 or newer in the Node 22 line:

```powershell
npm ci
npm run check
npx wrangler deploy --env staging
npx wrangler deploy --env production
```

Direct Wrangler deployment is reserved for approved bootstrap or recovery. The
normal environment-scoped workflow uses staging and production Cloudflare
Workers Builds Deploy Hooks recorded in `../workers-builds.bootstrap.json`. Each hook can
trigger only its associated broker Worker and `main` branch; the account-scoped
Workers Scripts token remains inside Cloudflare and is never copied to GitHub.
The workflow waits until `/healthz` reports the exact reviewed commit and then
uses GitHub OIDC to exercise the non-issuing authorization probe.

The two broker hook URLs live only in the
`release-credential-infrastructure` GitHub environment. No public-download
Worker hook is stored there, and no broker hook is stored in
`download-worker-infrastructure`.
