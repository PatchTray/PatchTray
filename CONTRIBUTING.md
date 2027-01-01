# Contributing to PatchTray

Thank you for helping. Bug reports, ideas, better docs and code are all welcome.

Two things don't belong in public issues. For help with your own setup or anything private, use [PatchTray support](https://patchtray.io/support). For a security problem, follow [SECURITY.md](SECURITY.md).

## Report a problem

1. Update to the [latest release](https://github.com/PatchTray/PatchTray/releases/latest) and see if the problem is still there.
2. Restart PatchTray, and the audio device, driver or mixer you use with it. Then try once more.
3. Search the [open and closed issues](https://github.com/PatchTray/PatchTray/issues?q=is%3Aissue) for the same problem.
4. Fill in the [bug report form](https://github.com/PatchTray/PatchTray/issues/new?template=bug_report.yml).

The most useful part is a short list of steps that makes the problem happen again. Say what you expected and what happened instead. The versions of PatchTray, Windows, your audio driver and the plug-in help a lot too.

Screenshots and short recordings are welcome. Cut logs down to the part that matters.

### Keep private things private

Issues and pull requests are public. Never put any of these in them, and check your screenshots, recordings, logs and preset files too:

- license keys, serial numbers and recovery codes, for PatchTray or for plug-ins
- email addresses, payment details, passwords and access tokens
- raw device identifiers and IP addresses
- personal information about someone else

A preset can contain folder names from your computer, such as your Windows user name.

## Propose a change

A small fix can go straight to a pull request. For anything bigger, please [suggest it](https://github.com/PatchTray/PatchTray/issues/new?template=feature_request.yml) first. That covers new features, new dependencies, and changes to the audio engine or to the format of presets and settings. It saves you from building something that does not fit.

There are two apps in this repository, and most new work goes into the next version in `src-rune`. The [README](README.md#the-next-version) explains the difference.

## Set up

[Build it yourself](README.md#build-it-yourself) lists the tools and the commands for both apps.

Your own build uses the same presets as an installed PatchTray. Before you start it, quit the installed one from the tray and copy `%APPDATA%\io.patchtray.desktop` somewhere safe.

## Test your change

Run the checks for the part you changed, from the top folder of the repository in PowerShell 7.4 or newer:

| You changed | Run |
| --- | --- |
| `src-rune`, `src-core`, `src-cpp`, `src-voice`, `src-tauri/src` or `json_schema` | `./testing/rune-checks/verify.ps1` |
| `packaging/rune` | `./packaging/rune/test-package.ps1` |
| `src-tauri` | `cargo test --manifest-path src-tauri/Cargo.toml` |
| `src` or `e2e` | `npx tsc --noEmit`, `npm run test:unit`, then `npx vite build` and `npm run e2e` |
| `scripts` | `node --test scripts/release/*.test.mjs scripts/licenses/*.test.mjs` |
| `infra/downloads` or `infra/release-credentials` | `npm ci` and `npm run check` in that folder |

- `verify.ps1` builds a lot and takes a while. It uses simulated devices, plays no sound and never opens the app. To run a part of it, add for example `-Check Rust`. [Its guide](testing/rune-checks/README.md) explains every part.
- For the web parts, run `npm ci` once. The browser tests also need `npx playwright install chromium`.
- Three browser tests in `low-zoom-accessibility.spec.ts` fail on `main` today. A few others only fail now and then, so run a failed test again before you look for the cause.
- If you changed how the window of the next version draws or behaves, the [window test](testing/rune-window/README.md) opens it out of sight and checks it there.

These tests use no real audio hardware. If your change affects sound or devices, try it with a real device too, starting at a low volume.

## What makes a good change

- **It is small.** One topic per pull request, without unrelated clean-up.
- **It is tested.** Add a test that fails without your change, or adapt one.
- **It keeps old work safe.** Presets and settings from earlier versions still open. If you change their format, update `json_schema/` as well. The `$schema` address inside those files always stays the same. So do the parameter IDs, ranges and defaults of PatchTray Voice, because they are part of saved presets.
- **Everyone can use it.** It works with the keyboard and a screen reader, and color is never the only sign of a state. [PRODUCT.md](PRODUCT.md) describes how PatchTray should look and feel.
- **The words are plain.** That goes for the app and the docs. If something behaves differently now, change the docs in the same pull request.

### Rules for the audio thread

The audio thread has a few milliseconds for each block of sound. If it is late once, people hear it. Code that runs there must not:

- allocate or free memory, which includes growing a vector and building a string
- take a lock or wait for another thread
- write a log, read or write a file, or parse JSON
- look for devices, or load, open or close a plug-in
- do work without a fixed upper limit

Do all of that on another thread. Prepare the new state there, check it, and hand it over in one step. If something goes wrong, the sound that was playing goes on as before.

Queues and buffers have a fixed size, and a rule for when they are full. The limits of the engine are in [`SafetyLimits.h`](src-cpp/include/SafetyLimits.h). The [device plan](docs/general-device-io-plan.md#7-edge-case-catalog-and-ordering) and the [mixer design](docs/direct-mixer-mode-spec.md#14-threading-and-real-time-rules) go into more detail.

### New dependencies

Ask first, and say what the dependency is for. Its license has to be compatible with the [AGPL-3.0](LICENSE), and it has to appear in the third-party notices.

After a change to the npm packages or to the crates of the released app, run `npm run generate:licenses`. It needs [cargo-about](https://github.com/EmbarkStudios/cargo-about) for the crates. The notices of the next version are [made for each build](packaging/rune/notices/README.md).

## Send a pull request

1. Fork the repository and make a branch from `main`.
2. Make your change and run the checks above.
3. Open a pull request against `main`. Say what changes, why, and how you tested it. For audio changes, name the device, driver and plug-in.

GitHub then runs the automatic checks. For your first pull request, a maintainer may have to start them.

PatchTray is open source under the [AGPL-3.0](LICENSE). By sending a contribution, you agree to publish it under that license, and you confirm that you are allowed to. If part of it was made by someone else, such as code, a font or a picture, say where it comes from and which license it has.

## Be kind

Be specific, patient and respectful, and keep to the topic. Harassment, spam, piracy, sharing credentials and publishing private information are not acceptable.
