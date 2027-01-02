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

PatchTray runs your VST3 effects on live audio, without a DAW. Sound comes in from your microphone or audio interface, goes through the effects you place on a canvas, and goes back out. You can change the patch while it plays, then leave it running in the system tray.

**PatchTray is free and open source.** It has no limits and needs no license key. The code here is the next release, 0.6. The current [download](#download) is still the one before it, 0.5.7.

<p align="center">
  <img src="docs/images/rune-editor.png" alt="The PatchTray window. A microphone is connected through a compressor to headphones." width="900">
</p>

<p align="center"><sub>The devices and plug-ins in this picture are made up.</sub></p>

## What it does

- **Patch on a canvas.** Add inputs, effects and outputs, connect them with cables, and choose the channels of each one.
- **Use the effects you have.** PatchTray finds your VST3 plug-ins and opens their own windows. The controls you use most can sit right on the card.
- **Start with a voice effect.** PatchTray Voice is included. It reduces noise, evens out your level, and runs on your own computer.
- **Combine devices.** Input and output can be two different Windows devices, such as a USB microphone and your headphones. An extra output sends a copy of the finished sound somewhere else.
- **Send your sound to other apps.** PatchTray shows you how to use it in a call, Discord or OBS through a virtual cable. You install the cable yourself.
- **Pick your audio system.** ASIO, Windows Audio (shared, exclusive or low latency) and DirectSound all work. So do VoiceMeeter Patch Inserts, but you don't need VoiceMeeter.
- **See what is going on.** Levels, processor load, latency and dropouts are on screen while you play.
- **Use MIDI.** Send it to your plug-ins, or let a controller change parameters, bypass and mute.
- **Keep your work.** A preset holds the patch and the settings of every plug-in. If Windows shuts down before you save, your changes are back the next time you start PatchTray.
- **Work your way.** Everything works with the keyboard alone and is made for screen readers too. You can change the shortcuts.
- **Let it run.** Send the window to the tray and the audio goes on.

PatchTray is made for effects. It does not load VST2 plug-ins, and VST instruments are not supported.

## Download

Version 0.6 has not been released yet. You can [build it yourself](#build-it-yourself), or use 0.5.7 until then:

1. Get `PatchTraySetup.exe` from the [latest release](https://github.com/PatchTray/PatchTray/releases/latest) and run it. It is digitally signed.
2. Open PatchTray. The first time, it helps you choose an audio device.
3. Turn your headphones down before you start the audio, then bring the level up slowly. A microphone near speakers can feed back.

Version 0.5.7 is an older app with a different window. It works with one audio device at a time and has no PatchTray Voice. It also still has the limits of the old Free edition: up to 4 VST3 nodes, 1 saved preset, and one input and one output.

**Updates:** 0.5.7 looks for a new version by itself and tells you when there is one. From 0.6 on, PatchTray only looks when you ask it to, or regularly if you switch that on. No version downloads an update before you agree, and each one checks the signature of what it has downloaded.

New to this? [Build your first VST3 chain](https://patchtray.io/guides/build-your-first-vst3-chain) goes through it step by step.

### Coming from 0.5.7

Version 0.6 opens the same presets and takes over your settings. It is an early version, so quit 0.5.7 from the tray and copy the presets folder somewhere safe before you try it. [Existing installations and rollback](docs/rune.md#existing-installations-and-rollback) explains where the folder is and how to go back.

## What you need

- Windows 10 or Windows 11, 64-bit, on an Intel or AMD processor
- an input and an output, such as an audio interface, or a microphone and headphones
- 64-bit VST3 effects, if you want more than PatchTray Voice

## Build it yourself

PatchTray builds on 64-bit Windows. You need:

- [Git](https://git-scm.com/downloads/win)
- Visual Studio 2022 or newer, or its Build Tools, with **Desktop development with C++**. This includes the Windows SDK.
- [Rust](https://rustup.rs) with the MSVC toolchain. The [checks on GitHub](.github/workflows/checks.yml) name the version they use.
- [CMake](https://cmake.org/download/) 3.22 or newer, and [Ninja](https://ninja-build.org)
- [PowerShell](https://github.com/PowerShell/PowerShell/releases/latest) 7.4 or newer

Open the **x64 Native Tools Command Prompt** of Visual Studio from the Start menu and enter `pwsh`. Then get the code. Put it in a folder with a short path, because some paths inside it get long.

```powershell
git clone https://github.com/PatchTray/PatchTray.git
cd PatchTray
$env:CMAKE_GENERATOR = 'Ninja'
cargo build --release --locked
```

This makes `target\release\PatchTray.exe`, with `PatchTray Voice.vst3` next to it. Keep the two together: PatchTray only offers the effect that was built with it. The line with `CMAKE_GENERATOR` only applies to the window you are in, so enter it again in every new one.

The first build takes a while and needs the internet, because some parts are not in this repository:

- **JUCE 8.0.14**, with the VST3 SDK and the ASIO headers inside it. CMake downloads it from the [JUCE repository](https://github.com/juce-framework/JUCE). If you already have that version, set `PATCHTRAY_JUCE_DIR` to its folder.
- **RNNoise**, the noise reduction in PatchTray Voice. The [Voice notes](src-voice/README.md#build) explain how to build offline or without it.

[PatchTray for Windows](docs/rune.md) has the details. To make a portable ZIP or an installer, see [Packaging](packaging/rune/README.md).

## Find your way around

| Folder | What is in it |
| --- | --- |
| `src-rune/` | The app, in Rust. Its window is made with [Rune](https://github.com/anomalyco/rune), a framework for native apps. |
| `src-core/` | The Rust code between the app and the engine: presets, settings, MIDI controls and the rules for a patch |
| `src-cpp/` | The audio engine, in C++ with [JUCE](https://juce.com): devices, plug-ins and the live patch |
| `src-voice/` | [PatchTray Voice](src-voice/README.md), the included effect |
| `json_schema/` | The format of presets and settings |
| `testing/` | [Checks](testing/rune-checks/README.md) for the app and the engine |
| `packaging/rune/` | What makes the [portable ZIP, the installer](packaging/rune/README.md) and the files of a release |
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

The software PatchTray is built on keeps its own licenses. JUCE is used under the AGPL-3.0, the ASIO SDK under the GPL-3.0 and the VST3 SDK under the MIT license. The full list is in `THIRD_PARTY_NOTICES.txt` next to the program. It is [made for each build](packaging/rune/notices/README.md).

VST is a registered trademark of Steinberg Media Technologies GmbH.
