# Security policy

## Report a security problem

Please don't open a public issue or pull request for a suspected security or privacy problem.

Report it privately by email to [support@patchtray.io](mailto:support@patchtray.io), with the word **security** in the subject. Include:

- the PatchTray version, or the commit if you built it yourself
- what the problem lets somebody do
- safe steps to reproduce it
- logs or screenshots that help, with secrets and personal data removed

Don't send license keys, recovery codes, payment details, passwords or another person's data. Please allow time to investigate before you make an unresolved report public.

## Supported versions

Security fixes come with the newest [public release](https://github.com/PatchTray/PatchTray/releases/latest). Update to it before you report a problem that may already be fixed.

The next version in `src-rune` has not been released yet. Reports about the newest code on `main` are welcome too.

## What is covered

The source code is public, so you can read it, build it and test it on your own computer. Reports about any of this are welcome:

- both apps and the audio engine, including how they open presets, settings and plug-ins
- PatchTray Voice
- the installers and the updates, including how signatures are checked
- the download and release services in `infra/`, and the release tools in `scripts/` and `.github/workflows/`
- a password, key or token in the code or its history. Say where it is, and don't send the secret itself.

Problems with [patchtray.io](https://patchtray.io) and its other services go the same way, even though their code is not in this repository.

Test on your own computer and with your own data. Please don't disturb the live services or try to reach data that is not yours.

## What is not covered

- **Plug-ins and audio drivers from others.** Tell the people who make them. A VST3 plug-in is a program that runs inside PatchTray with the rights of your Windows account, so only install plug-ins you trust.
- **Libraries that PatchTray uses**, such as JUCE or Rune, when the problem is in the library itself. Tell that project first. If PatchTray needs an update because of it, tell us too.
