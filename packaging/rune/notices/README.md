# Notices for the native build

`generate-notices.ps1` writes the third-party notices for the Rune build of PatchTray on Windows x64. Pass the result to `package.ps1 -Notices`. It runs in Windows PowerShell 5.1 and PowerShell 7, and it builds and downloads nothing.

```powershell
.\packaging\rune\notices\generate-notices.ps1 -OutputPath <file.txt> -JuceDir <JUCE checkout>
```

Run it after `cargo build --release --locked`, with the same `CARGO_HOME`, `CARGO_TARGET_DIR` and toolchain. The output is about 0.5 MB; do not commit it.

| Parameter | Meaning | Default |
| --- | --- | --- |
| `-OutputPath` | UTF-8 text file to write | Required |
| `-JuceDir` | JUCE checkout used for the build | `PATCHTRAY_JUCE_DIR` |
| `-NativeBuildDir` | Audio engine build folder with `.ninja_deps` | Newest complete one in the cargo target folder |
| `-Force` | Replace an existing file | Off |

## Where the contents come from

| Part | Source |
| --- | --- |
| Rust crates | `cargo tree` for `x86_64-pc-windows-msvc` with default features; license files from the cargo cache |
| Rune | Its `LICENSE`, `THIRD_PARTY_NOTICES.md` and the license files in its crates |
| JUCE libraries | The list in JUCE's `LICENSE.md`, reduced to what the build's dependency log shows was compiled |
| `PatchTray Voice.vst3` | Voice objects in the same log, the MIT VST3 SDK inside JUCE and, when built in, the RNNoise sources and Little arrays |
| PatchTray's change to JUCE | `src-cpp/src/juce`, when `src-cpp/CMakeLists.txt` applies it |
| AccessKit, kurbo, Chromium, Unicode, CLDR and Microsoft shaping data | `upstream`, because Rune or JUCE ships no copy of these license files |
| Rust standard library | `COPYRIGHT-library.html` in the toolchain |

Where a component offers several licenses, all the texts it ships are included. For RNNoise, we use BSD-3-Clause for the library and weights together under the [upstream clarification](https://github.com/xiph/rnnoise/issues/284#issuecomment-7873150126).

## Voice AI

Generate notices from the native build used for the release. The script compares the RNNoise files in the Ninja log with [the checked inventory](../../../src-voice/cmake/RNNoise.sha256), verifies each digest and includes the upstream license, file notices and model identity. It rejects files that differ from the inventory. The model-free build has no RNNoise entry. An SDK checkout alone cannot identify the built effect.

The RNNoise entry credits the data sources identified upstream. The [training data discussion](https://github.com/xiph/rnnoise/issues/287) does not identify every input used for this checkpoint.

## Upstream license files

`upstream` holds unmodified license files. `upstream/sources.json` records each file's address, pinned commit or date, SHA-256 and git blob id, and why that version was chosen. The script stops if a file differs. `upstream/.gitattributes` keeps git from changing line endings.

To replace a file, download it from the pinned address in its project, then update `sources.json`.

## Existing licensing decisions

The script repeats these from the project and does not check or change them:

- JUCE is used under the commercial JUCE 8 license, according to `src/data/licenses.curated.json`. The notices show this on a line that starts with `PatchTray:`.
- No decision is recorded for ASIO. Its license offers the Steinberg ASIO License or the GPLv3. To record one, add an entry with `ASIO` in its name and the statement in `note` to `src/data/licenses.curated.json`; the notices then quote it.

Voice uses only the MIT-licensed VST3 SDK from the JUCE checkout. The script warns if the build log shows anything else from that checkout in Voice.

## Warnings

Warnings name facts that a person must check. They do not stop the script, and they are also in the `Review` property of the result. The ones that start with `Project decision:` concern the section above.

## Open items

- `licenses.curated.json` credits JUCE to PACE Anti-Piracy Inc.; the JUCE 8.0.14 sources say Raw Material Software Limited. The notices use the sources.
- Rune names neither the kurbo version it adapted nor an exact CLDR release. `sources.json` says how the versions here were chosen.
- In December 2026 Rune replaced its copies of winit, wgpu, naga, parley, usvg and resvg with its own code. It does not say whether parts were kept, so the notices do not either.

## Upkeep

Facts checked by hand are at the top of the script. It warns when the version of Rune or JUCE is no longer the one that was checked. Then recheck Rune's bundled fonts, images, adapted code and Unicode data, the list of JUCE libraries, and `upstream`.
## Not covered

- The Microsoft Visual C++ runtime DLLs that `package.ps1 -RuntimeDir` adds. The notices only say that they are Microsoft components.
- NSIS, which provides the code of the installer itself.
- The older Tauri edition, which has its own `THIRD_PARTY_NOTICES.txt`.
