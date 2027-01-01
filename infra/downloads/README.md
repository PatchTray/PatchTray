# PatchTray download Worker

This Worker is the reviewed, read-only public surface for PatchTray installer
objects. It is an allowlist over three private R2 buckets, not a general R2
proxy. Production and staging have distinct Worker names, Custom Domains, and
bucket bindings.

`stable/v1.json` in the channels bucket selects the current installer feed. The
Worker follows it only if its `source_repository` is `PatchTray/PatchTray` or
`PatchTray/PatchTray-Source`, the name this repository had before it was renamed.
Any other value answers `503`.

## Fixed infrastructure

| Environment | Worker | Domain |
| --- | --- | --- |
| Staging | `patchtray-downloads-staging` | `download-staging.patchtray.io` |
| Production | `patchtray-downloads-production` | `download.patchtray.io` |

`CANONICAL_LAUNCHER_KEY` selects the launcher that `/PatchTrayInstaller.exe`
serves. It only changes with a new generation of the launcher, which has to be
frozen, signed, uploaded, and reviewed first. Ordinary releases leave it alone.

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
with the recorded unmatched watch path, so apart from the pushes that record warns
about, only the hooks in the `download-worker-infrastructure` environment activate
these Workers. Neither hook is present in the broker infrastructure environment.
The Worker contains no secrets.
