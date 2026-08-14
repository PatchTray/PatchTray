# PatchTray download Worker

This Worker is the reviewed, read-only public surface for PatchTray installer
objects. It is an allowlist over three private R2 buckets, not a general R2
proxy. Production and staging have distinct Worker names, Custom Domains, and
bucket bindings.

## Fixed infrastructure

| Environment | Worker | Domain |
| --- | --- | --- |
| Staging | `patchtray-downloads-staging` | `download-staging.patchtray.io` |
| Production | `patchtray-downloads-production` | `download.patchtray.io` |

The production launcher mapping intentionally remains unpublished until the
Phase 1 launcher has been frozen, signed, uploaded, and reviewed. Updating
`CANONICAL_LAUNCHER_KEY` is a one-time launcher-generation ceremony, not part of
ordinary releases.

The expected retention configuration is recorded in
`bucket-locks.production.json`. Compare it to the Cloudflare dashboard before a
production deploy; a Worker deploy does not create or weaken bucket locks.

## Commands

Run from this directory with Node 22.12 or newer in the Node 22 line:

```powershell
npm ci
npm run check
npx wrangler deploy --env staging
npx wrangler deploy --env production
```

The environment-scoped infrastructure workflow validates both environments,
then invokes separate Cloudflare Workers Builds Deploy Hooks for staging and
production. A
Deploy Hook is bound to one Worker and branch; GitHub never receives the
account-scoped Workers Scripts token. The active response is accepted only when
`X-PatchTray-Deployment-Commit` matches the reviewed GitHub commit.

The reviewed Workers Builds settings are recorded in
`../workers-builds.bootstrap.json`. Automatic push deployments are suppressed
with the recorded unmatched watch path, so only the hooks in the
`download-worker-infrastructure` environment activate these Workers. Neither
hook is present in the broker infrastructure environment. The Worker contains
no secrets.
