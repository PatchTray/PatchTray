<p align="center">
  <img src="assets/repository-banner-3200x1120.png" alt="PatchTray, a visual VST3 host for live audio" width="760">
</p>

<p align="center">
  <a href="https://patchtray.io"><strong>Website</strong></a>
  ·
  <a href="https://github.com/PatchTray/PatchTray/releases/latest"><strong>Download</strong></a>
  ·
  <a href="https://patchtray.io/guides"><strong>Guides</strong></a>
  ·
  <a href="https://patchtray.io/support"><strong>Support</strong></a>
</p>

<p align="center">
  <a href="https://github.com/PatchTray/PatchTray/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/PatchTray/PatchTray?display_name=tag&sort=semver&color=ff6600"></a>
  <img alt="Platform: Windows" src="https://img.shields.io/badge/platform-Windows-55555f">
  <img alt="Plug-in format: VST3" src="https://img.shields.io/badge/plugin-VST3-55555f">
</p>

# PatchTray

PatchTray runs your VST3 effects on live audio, without a DAW. Sound comes in from your audio device, goes through the effects you place on a canvas, and goes back out. You can change the patch while it plays, then leave it running in the system tray.

**PatchTray is free and open source.** Versions after 0.5.7 have no limits and need no license key. The current download is 0.5.7. It still has the limits of the old Free edition: up to 4 VST3 nodes, 1 saved preset, and one input and one output.

<p align="center">
  <img src="assets/patchtray-canvas.png" alt="The PatchTray canvas. Cables run from a microphone through a compressor to headphones. Level meters and the plug-in list are on the left." width="900">
</p>

<p align="center"><sub>PatchTray 0.5.7 without its title bar. The audio device and the plug-ins are made up.</sub></p>

## What it does

- **Patch on a canvas.** Add inputs, effects and outputs, connect them with cables, and choose the channels of each one.
- **Use the effects you have.** PatchTray finds your VST3 plug-ins and opens their own windows. The controls you use most can sit right on the card.
- **Pick your audio system.** ASIO, Windows Audio (shared, exclusive or low latency) and DirectSound all work. So do VoiceMeeter Patch Inserts, but you don't need VoiceMeeter.
- **See what is going on.** Levels, processor load, latency and dropouts are on screen while you play.
- **Use MIDI.** Send it to your plug-ins, or let a controller change parameters, bypass and mute.
- **Keep your work.** A preset holds the patch and the settings of every plug-in. Undo, copy and paste work on the canvas, and you can change the keyboard shortcuts.
- **Let it run.** Send the window to the tray and the audio goes on.

PatchTray is made for effects. It does not load VST2 plug-ins, and VST instruments are not supported.

## Download

The current version, 0.5.7, is a beta.

1. Get `PatchTraySetup.exe` from the [latest release](https://github.com/PatchTray/PatchTray/releases/latest) and run it. It is digitally signed.
2. Open PatchTray. The first time, it helps you choose an audio device.
3. Turn your headphones down before you start the audio, then bring the level up slowly. A microphone near speakers can feed back.

The other files in a release are for special cases. `PatchTrayInstaller.exe` is a small program that downloads the newest version by itself. It doesn't work at the moment, because the list it reads has expired. The `.msi` is for installing PatchTray on many computers, and `SHA256SUMS.txt` is for checking a download. PatchTray itself uses the `.json` and `.sig` files, to find updates and to check what it downloads.

**Updates:** PatchTray looks for a new version by itself and tells you when there is one. It downloads and installs the update only when you agree, and it checks the signature before it installs anything.

New to this? [Build your first VST3 chain](https://patchtray.io/guides/build-your-first-vst3-chain) goes through it step by step.

## What you need

- Windows 10 or Windows 11, 64-bit, on an Intel or AMD processor
- an audio device with both an input and an output, such as an audio interface, through ASIO, Windows Audio or DirectSound
- one or more 64-bit VST3 effects

PatchTray 0.5.7 works with one device at a time.

## The next version

This repository has two apps in it.

- **The released app, 0.5.7,** is built with Tauri and React. Its code is in `src-tauri` and `src`.
- **The next version** is a rewrite with [Rune](https://github.com/anomalyco/rune), a framework for native apps in Rust. Its code is in `src-rune`, and it is at 0.6.0-alpha.1 here. There is no download of it yet, but you can [build it yourself](#build-it-yourself).

Both use the same audio engine (`src-cpp`) and much of the same Rust code, and both open the same presets.

<p align="center">
  <img src="docs/images/rune-editor.png" alt="The next version of PatchTray. A microphone is connected through a compressor to headphones." width="900">
</p>

<p align="center"><sub>The next version, also with made-up devices and plug-ins.</sub></p>

What is new in it:

- It draws its own window, without a web browser inside.
- Input and output can be two different Windows devices, such as a USB microphone and your headphones.
- An extra output sends a copy of the finished sound somewhere else, for example to your headphones while a call gets the main output.
- It shows you how to send your sound to a call, Discord or OBS through a virtual cable. You install the cable yourself.
- It comes with PatchTray Voice, a voice effect with noise reduction that runs on your own computer.
- It is made to work with the keyboard alone and with a screen reader.
- If Windows shuts down before you save, your changes are back the next time you start it.

It is an early version, and it uses the same presets folder as 0.5.7. Before you try it, quit 0.5.7 from the tray and copy that folder somewhere safe. [Existing installations and rollback](docs/rune.md#existing-installations-and-rollback) explains where it is and how to go back.

## Build it yourself

PatchTray builds on 64-bit Windows. You need:

- [Git](https://git-scm.com/downloads/win)
- Visual Studio 2022, or its Build Tools, with **Desktop development with C++**. This includes the Windows SDK.
- [Rust](https://rustup.rs) with the MSVC toolchain. The [checks on GitHub](.github/workflows/rune-windows.yml) name the version they use.
- [CMake](https://cmake.org/download/) 3.22 or newer, and [Ninja](https://ninja-build.org)
- [PowerShell](https://github.com/PowerShell/PowerShell/releases/latest) 7.4 or newer
- [Node.js](https://nodejs.org) 22, for the released app only

Open **x64 Native Tools Command Prompt for VS 2022** from the Start menu and enter `pwsh`. Then get the code. Put it in a folder with a short path, because some paths inside it get long.

```powershell
git clone https://github.com/PatchTray/PatchTray.git
cd PatchTray
$env:CMAKE_GENERATOR = 'Ninja'
```

The last line only applies to the window you are in, so enter it again in every new one.

The first build takes a while and needs the internet, because some parts are not in this repository:

- **JUCE 8.0.14**, with the VST3 SDK and the ASIO headers inside it. CMake downloads it from the [JUCE repository](https://github.com/juce-framework/JUCE). If you already have that version, set `PATCHTRAY_JUCE_DIR` to its folder.
- **RNNoise**, the noise reduction in PatchTray Voice. Only the next version needs it. The [Voice notes](src-voice/README.md#build) explain how to build offline or without it.

### Build the next version

```powershell
cargo build --release --locked
```

This makes `target\release\PatchTray.exe`, with `PatchTray Voice.vst3` next to it. Keep the two together: the app only offers the effect that was built with it.

[PatchTray for Windows in Rune](docs/rune.md) has the details. To make a portable ZIP or an installer, see [Packaging the native build](packaging/rune/README.md).

### Build the released app

```powershell
npm ci
npm run tauri -- dev
```

This opens the app and reloads the window when you change the code in `src`. To make an installer, run `npm run tauri -- build`. The `.msi` ends up in `src-tauri\target\release\bundle\msi`.

The limits of 0.5.7 are gone from the code in this repository, so your own build of either app has none.

## Find your way around

| Folder | What is in it |
| --- | --- |
| `src-cpp/` | The audio engine, in C++ with JUCE: devices, plug-ins and the live patch. Both apps use it. |
| `src-core/` | Rust code that both apps share |
| `src-tauri/` | The Rust side of the released app. The next version uses many of its modules too. |
| `src/`, `e2e/` | The window of the released app, in React and TypeScript, and its browser tests |
| `src-rune/` | The next version |
| `src-voice/` | [PatchTray Voice](src-voice/README.md), the effect that comes with the next version |
| `json_schema/` | The format of presets and settings |
| `testing/` | [Checks](testing/rune-checks/README.md) for the next version and the engine |
| `packaging/rune/` | What makes the portable ZIP and the installer of the next version |
| `installer/` | The setup program and the online installer of the released app |
| `infra/` | The Cloudflare Workers behind the downloads and the releases |
| `scripts/` | Tools for releases and third-party notices |
| `docs/` | Designs, plans and decisions. Start with the [index](docs/README.md). |
| `assets/` | The [logo, banner and pictures](assets/README.md), and the fonts |

## Help and contributing

- **Something is broken?** [Report a bug](https://github.com/PatchTray/PatchTray/issues/new?template=bug_report.yml).
- **Something is missing?** [Suggest a feature](https://github.com/PatchTray/PatchTray/issues/new?template=feature_request.yml).
- **You want to change the code?** [CONTRIBUTING.md](CONTRIBUTING.md) explains how to set up, test and send your change.
- **You found a security problem?** Please keep it out of public issues and follow [SECURITY.md](SECURITY.md).

Issues are public, so leave out keys, email addresses and other private details. For anything private, and for help with your own setup, use [PatchTray support](https://patchtray.io/support). The [privacy policy](https://patchtray.io/privacy) and the [terms](https://patchtray.io/terms) are on the website.

## License

PatchTray is free software under the [GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0). You may use, study, share and change it. If you pass it on, or let people use a changed version over a network, you have to give them the source code under the same license. PatchTray comes without any warranty.

The PatchTray name, logo and pictures are not part of that license. [Their page](assets/README.md) says how you may use them.

The software PatchTray is built on keeps its own licenses. JUCE is used under the AGPL-3.0, the ASIO SDK under the GPL-3.0 and the VST3 SDK under the MIT license. [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt) lists everything for the released app. For the next version, the list is [made for each build](packaging/rune/notices/README.md).

VST is a registered trademark of Steinberg Media Technologies GmbH.
