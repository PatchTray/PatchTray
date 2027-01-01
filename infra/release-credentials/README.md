# PatchTray release credential broker

This Worker exchanges a narrowly allowlisted GitHub Actions OIDC identity for
locally signed, short-lived R2 S3 credentials. It is isolated from the public
download Worker and has no download route or R2 binding.

The broker validates GitHub's signature, issuer, audience, temporal claims,
repository name, immutable organization and repository IDs, environment, calling
workflow, reusable workflow, event, ref type, and ref. It accepts both forms of
GitHub's `sub` claim for `PatchTray/PatchTray`: names only, and names with the
numeric IDs, which repositories created, renamed, or transferred after July 15,
2026 carry. The dedicated immutable ID claims are always required.

Every issued credential is bound to one bucket, exact reviewed paths, exactly
`PutObject`, `HeadObject`, and `GetObject`, and the role TTL recorded in the
Phase 0 trust policy. List, delete, copy, and multipart actions are absent.

## Who gets credentials

Only two kinds of run get credentials, and only from the production broker:

| Claim | App release | Feed refresh |
| --- | --- | --- |
| `event_name` | `push` | `schedule` or `workflow_dispatch` |
| `ref`, `ref_type` | `refs/tags/vX.Y.Z`, `tag` | `refs/heads/main`, `branch` |
| `workflow_ref` | `beta-release.yml` at that tag | `refresh-installer-feed.yml` on `main` |
| `job_workflow_ref` | `publish-installer-r2-reusable.yml` at that tag | `refresh-installer-feed-reusable.yml` on `main` |
| `environment` | `production-downloads` | `production-downloads` |
| Roles | `release-objects`, `channel-promotion`, `promotion-record` | `feed-refresh-objects`, `channel-promotion`, `promotion-record` |

Renaming the repository, one of these workflow files, or the environment needs a
matching broker deploy. Until then, publishing stops with `403`.

The repository is public: anyone can fork it, open a pull request, or call its
reusable workflows from a repository of their own. GitHub signs a token for any
run that is allowed to ask for one, with the audience that run chooses, so a
valid signature and audience are not enough. This is what stops the other runs:

| Run | Stopped by |
| --- | --- |
| In a fork, or in another repository that calls the reusable workflows | `repository`, `repository_id`, `repository_owner_id`, `sub` |
| For a pull request | `event_name`, `ref` |
| Started by an issue, a comment, or another workflow | `event_name` |
| A manual run of a release | `event_name` |
| On another branch, or on a tag that is not a stable version | `ref`, `ref_type` |
| Another workflow of this repository that calls the reusable ones | `workflow_ref` |
| Another job of the same release run | `environment`, `job_workflow_ref` |
| With a token meant for another service or for staging | `aud` |
| With a token more than five minutes old | `iat`, `exp` |

The broker ignores the visibility of the repository, because the numeric IDs
identify it either way. A token works more than once within its five minutes, since
a promotion opens two sessions with one token. Reusing it never gives more than its
own run could get.

## Worker secrets

Set these four secrets independently on both staging and production. Each parent
R2 token must be Object Read & Write and scoped to only its named bucket:

```text
R2_RELEASES_ACCESS_KEY_ID
R2_RELEASES_SECRET_ACCESS_KEY
R2_CHANNELS_ACCESS_KEY_ID
R2_CHANNELS_SECRET_ACCESS_KEY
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
/v1/authorization-probe` validates the infrastructure workflow identity,
`deploy-release-credentials.yml` on `main` in the `release-credential-infrastructure`
environment, but cannot issue a credential. Logs contain only fixed audit fields
and never the OIDC token, parent key, temporary key, session token, or request body.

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
