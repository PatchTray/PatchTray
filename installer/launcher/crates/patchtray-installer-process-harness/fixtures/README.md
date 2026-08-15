# Phase 1 Capability-Gate Fixtures

These fixed feed fixtures were generated with `tauri-cli 2.11.4` solely for the
process harness. The feed and invalid-Authenticode updater private keys were
created in `installer/launcher/target/phase1-fixture-gen`, used to sign the
committed manifests/test bytes, and permanently deleted. Only public keys and
detached signatures remain.

`invalid-auth.json` describes the production-signed benign sentinel with DOS
header byte 32 flipped, then updater-signed by the harness-only public key. This
preserves a safe executable shape while making WinTrust reject it. The other
manifests change the named property from `sentinel-manifest.json`; the `.sig`
files are the Base64 tokens emitted by `tauri signer sign`.

The integration driver is one serial test process. It redirects `HKCU` only
inside synchronous RAII scopes, immediately restores the predefined key, and
deletes its unique registry root. This isolates the production rollback store
without adding a production constructor or allowing concurrent registry use.
