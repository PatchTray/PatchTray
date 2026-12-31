# PatchTray for Windows in Rune

This preview runs on 64-bit Windows 10 and 11. The app is a Rune desktop executable linked to the existing JUCE engine. There is no WebView or JavaScript runtime in the native package. The names and levels in the [editor screenshot](images/rune-editor.png) come from a repeatable test scene. The package includes one optional VST3 effect.

## Getting started

1. Save any work in the earlier version and **quit it from the notification area**. Only one version should use the presets and audio devices at a time.
2. For the portable ZIP, extract the entire archive to a writable folder and start `PatchTray.exe`. For setup, use the per-user installer. Both use the same Windows profile. Moving the portable copy also moves its executable, so check **Start PatchTray with Windows** after a move. It is in **Settings**, on the **Preferences** tab.
3. Turn down your headphones. On a new profile **Setup** opens by itself. Later the same choices are in **Settings**, on the **Audio device** tab, which the device names after `drv` at the bottom also open. **Setup** shows the inputs and outputs of **Windows Audio**. Another audio system, the sample rate and the buffer size are behind **audio system and format** below them, or in a very low window behind the sliders at the top. A new profile can suggest the current Windows defaults when both endpoints match the catalog. The flags in the lists show what is selected. Where the two lists do not fit on screen together, a line above the buttons has the chosen input and output, and each of them leads to its list. Review it before starting. Selecting a device can probe its capabilities. **Edit offline** skips streaming.
4. Choose **Start audio** and then **Start at low gain**. The starter patch sends one input to the available output channels. Use the controls at the bottom right to bring the sound up. Headphones reduce the risk of a microphone feeding back through speakers.
5. Choose an effect from the plug-in library on the left, under **VST3 plugins**. If the library is hidden, **Plug-ins** at the left edge shows it. Select an existing node to place an effect after it or select a cable to modify only that branch. You can also drag an effect onto the board or the middle of a cable. **Ctrl+S** saves the patch and plug-in state. Use a separate backup for the existing preset before overwriting it.
6. **Stop audio** ends the stream. The close button can hide the app and leave audio running. To exit, use **Quit** at the end of the **Preferences** tab or **Exit** in the tray menu.

You can start without an account. Free includes one saved preset, one input node, one output node and up to four VST3 effects. PatchTray Voice uses one effect slot. Extra output mirrors the processed signal without adding a node. If you use an existing Pro license, open the **License & Pro tiers** tab of **Settings** to check its status. The word `free` or `pro` beside the name at the top opens it too.

### Try PatchTray Voice

Select **PatchTray Voice** at the top of the plug-in library. It has no separate installer or editor. Start audio to adjust its controls on the card or in the inspector.

**AI noise reduction is on by default** in new instances of the AI build. It runs locally and starts at 75%. Try it for fans and typing. Lower **AI amount** if speech sounds too processed. Presets from before this feature keep their original sound with AI off. Keep a copy before saving new AI settings if you also use an older version of Voice.

**To opt out**, select Voice, turn off **AI noise reduction** in the inspector, then press **Apply AI change** or restart audio. Applying briefly interrupts audio. Save your preset to keep that choice. AI adds 30 ms at 48 kHz and about 33 ms at 44.1 or 96 kHz. At other rates Voice runs without AI. Bypass and Mix preserve the current delay. For immediate monitoring, listen before Voice and keep the two paths on separate outputs.

Start with **Low cut** for rumble. If quiet syllables disappear, turn **Gate** down. Use **Compress** to reduce peaks, **Presence** to change clarity, **Mix** to blend the result with your input and **Output** to match the original level. To compare, bypass the effect with `on` at the top of its card.

The starter patch passes audio through unchanged until you add an effect. Voice counts as one plug-in and goes through the same isolated checks as other VST3s. Keep `PatchTray Voice.vst3` and `PatchTray.exe` from the same build together. Presets saved with the included effect follow it when you move or update the package. Your other plug-ins stay at their original paths.

![PatchTray Voice between Mic 1 and Main Output. Its six knobs appear on the card, with larger sliders in the inspector.](images/rune-voice.png)

This test session uses simulated devices. The plug-in card shows its six controls. Select the card for larger sliders in the inspector. The inspector shows the settings of the selected card or cable, and **Ctrl+I** opens and closes it. If a selection should not open it, turn off **Open the inspector when something is selected** in **Settings**, on the **Preferences** tab.

## Device support

| Main route | Input and output | Optional extra output |
| --- | --- | --- |
| Windows Audio (shared) | Independently selected Windows endpoints, including endpoints with different device clocks | A distinct Windows shared playback endpoint |
| ASIO | One installed duplex driver, with its own channel layout and clock | A separate Windows shared playback endpoint, subject to driver compatibility |
| VoiceMeeter Insert | Existing ASIO Insert workflow with strip diagnostics when available | Use the mixer's own monitoring |
| Windows low latency, exclusive or DirectSound | A compatible paired input and output from the same device | Unavailable |

The extra output mirrors one routed mono or stereo output **after** plug-ins and master gain. It has an independent level from −60 to 0 dB, mute and optional extra buffering. Dual mono copies both channels from the selected mono source. The choice of device is remembered. Every new copy needs an explicit start at −24 dB or quieter. Changes that invalidate the source, a stopped main stream or a driver reset can end the copy. Check the status and restart it deliberately.

For a call or stream, install a virtual cable separately. Select its **playback** end as the main output and put headphones on **Extra output**, which opens from the top of the window. With VB-CABLE, that means CABLE Input in PatchTray and CABLE Output as the microphone in the calling app. Turn off duplicate monitoring in the receiving app. On an ASIO interface you can reverse the roles, keeping ASIO as the main route and sending the copy to the cable. The main ASIO outputs are still live. Avoid opening the same interface again through Windows. Some drivers cannot share it.

The app and its installer supply no virtual driver, leave Windows defaults alone and do not change other apps' settings. Cross-backend selection for every input and output and a dedicated mixer are outside this preview. The [independent routing design](independent-device-routing-spec.md) describes a broader scope.

### Virtual cables

To let Discord, OBS or a call record what PatchTray puts out, install a virtual cable. The app knows one of them: **VB-CABLE** by VB-Audio, from [www.vb-cable.com](https://www.vb-cable.com). It is donationware, and PatchTray neither contains nor installs it. Restart Windows after installing it.

VB-CABLE was not installed where this was written. What follows was tested with made-up device lists only. One of them has the names and the grouping of the endpoints from a PC that had VB-CABLE.

A cable has two ends. PatchTray plays into one of them, CABLE Input, and other programs record from the other, CABLE Output. The app shows them as two devices and never as one:

- **Send to other apps**, above the outputs of **Windows Audio** in the setup and on the **Audio device** tab, opens the steps: the cable, the output of PatchTray, what to pick as the microphone in the other app, and how to hear yourself. **Select** in the second step makes the playback end the output and keeps your input. If your input is the recording end of the cable itself, it takes the Windows default input instead, or else the first one in the list, and the help of the button says which. Audio does not start by itself. Without a cable, the first step says where to get one, with a button that opens the address in your browser, and has a button to look for it again.
- In the lists of the **Windows Audio** route and of **Extra output**, the playback end has the flag `other apps` and the recording end has the flag `cable`. While the playback end is the chosen output, its row also names what the other apps record. These are the names that Windows gives now, so they change if you rename an end. If the other end is disabled or missing, the flag is `cable`, and the first step says which end is missing. A screen reader and the help of a row have a sentence on what the end is for.
- To keep hearing yourself, put your headphones on **Extra output**. The fourth step says whether it is on, and opens it while audio runs with the cable as the output. While something on the page is chosen and not applied yet it does not, because that would be lost, and the help of the button says what it waits for. It also works the other way round, with the headphones as the main output and the copy going to the cable. The fourth step names the main output then, and the second one says if the copy is muted and opens it.
- **Back** leads to the devices again, where **Start audio** or **Apply changes** is the next press.
- Both ends in one route would be a loop that howls. When one is in use, the other stays in the list as `unavailable`. Pressing it chooses nothing and says why above the buttons at the bottom. This holds for the main output and for the extra output, whichever end was chosen first. If saved settings contain the loop, audio does not start, and the message says what to change. The engine refuses it as well, before it closes a running session or opens any device.
- Neither end is ever filled in as a Windows default, even if Windows has made it one.
- On an ASIO route, send the **Extra output** to the cable.

The app recognizes a cable by the hardware ID of its driver and never by a name, so you can rename both ends. The IDs are in `kVirtualCableHardwareIds` in [`WindowsEndpointIdentity.h`](../src-cpp/include/WindowsEndpointIdentity.h). A further cable takes one line there and one test. The ID of VB-CABLE, `VBAudioVACWDM`, comes from driver databases and has not been checked on a PC yet. To check it, install VB-CABLE, start the app from a Command Prompt with `PatchTray.exe 2> scan.log` and look for `endpoint scan:` in that file. The lines of both ends have to say `virtual_cable=1`. They also print the hardware IDs that Windows gave.

Other cables, such as VB-Audio's A, B, C, D and Hi-Fi cables or those of other vendors, are not in that table. The app shows the two ends of such a cable as a matched pair, so choosing it for both sides is possible and howls. If the main input and the extra output have the names of one cable, there is only a warning.

An ASIO driver does not say which Windows device it uses. If one records from a cable, the app cannot see that loop, and it cannot see one through another program or through **Listen to this device** in Windows either.

PatchTray once had a virtual microphone driver of its own. It was dropped before release, and the app no longer looks for that device.

### Recovery and latency

- Devices are matched by endpoint ID or ASIO driver identity. If a channel layout changes, inspect the proposed channel mapping before continuing. A familiar device name alone cannot restore a previous Windows route.
- The app remembers levels for up to eight confirmed device and channel layouts. An unfamiliar hardware route starts quietly. VoiceMeeter Insert retains the mixer's own gain staging.
- **Reconnect these devices automatically** applies to the main route. **Stop audio** cancels recovery. If a headset is unavailable, reconnect it and choose **Rescan** on the **Audio device** tab, or switch to another route. The copy has its own status and must be started again.
- A buffer that is too small can cause dropouts. Try a larger one, **Extra buffering** where available, or wired headphones. Device and DSP timing counters help distinguish scheduling issues from an overloaded chain. The displayed latency (`rtl` at the bottom) is an estimate. Bluetooth transport and audio software downstream can add delay.
- **Extra output** can fail if its device is unavailable, a requested channel is inactive or a block is too large. The copy has a separate output clock. Unplugging it should leave the primary route intact.
- If a Windows device or ASIO driver reconnects at a different sample rate or buffer size, patch edits keep the current devices and the running format. Open the **Audio device** tab of **Settings** to apply another device or to request the saved format again. Changing the channels that a patch uses can reopen the stream and briefly interrupt the sound.

### Protect a patch

PatchTray cannot ask about unsaved changes when Windows shuts down, restarts or signs you out. It keeps them on this PC instead, with the plug-in settings as they are at that moment. After the next start the patch is back, still unsaved, and a message says so. Save it, or open another preset and choose to discard the changes.

If another program changes the open preset on disk, PatchTray asks before replacing it. **Cancel** keeps both the file and the unsaved patch in the editor. Copy the file somewhere safe before choosing **Replace** if you need both versions.

Before switching to another preset, PatchTray closes open plug-in windows. If one does not close, your patch stays open. Close the window and try again, or stop audio first. If you edit the patch while the next preset is loading, PatchTray can ask about unsaved changes again. Your earlier choice to discard does not cover the new edits.

If PatchTray cannot read the current plug-in settings, **Save last known settings** can still preserve the layout, cables and MIDI assignments. This can happen when a driver stalls while stopping or an effect stops responding. Recent changes in the plug-in window may be missing. The patch stays open and marked unsaved so you can retry. Wait until the audio has stopped and the button at the top reads **Start audio** before starting another route.

**Delete**, **Cut**, **Copy**, **Duplicate** and an **Undo** that takes an effect away need those settings as well. If PatchTray cannot read them, **Continue anyway** uses the last known ones. A copy, or an effect that **Undo** brings back later, may then lack recent changes. An effect with more than 8 MB of settings always leads to this question.

Mute and bypass act on the running audio at once, also while another edit waits for a device or could not be applied.

**Clear patch** leaves one input and one output with no cable between them. **New patch** puts a cable there, except while audio is running, because the unprocessed sound would go out at once.

Removing a muted effect leaves its path disconnected, so the unprocessed sound does not reach the output through it. **Undo** brings the effect back, still muted. You can also connect a new cable. Removing a single effect that is not muted joins the cables on either side where their channels match.

## Keyboard and accessibility

Use **F6** and **Shift+F6** between panes, **Tab** between controls, and **Enter** or **Space** to activate a control. **Shift+F10** opens an item's menu. In **Routing**, which opens at the left edge, start a cable on a source and choose a destination. **Escape** cancels an unfinished cable. To interrupt a patch that is still opening while audio is live, choose **Cancel and stop audio**. A question takes no clicks for the length of a double-click after it appears, and the second click of a pair only acts on the control that took the first. Keys work at once. Only where the program has moved the keyboard focus by itself, or something new has come to stand where it was, **Enter** and **Space** wait as long as a click does.

Use arrows to adjust the focused control. On gain readouts **Page Up** and **Page Down** change 3 dB, and **Home** takes the level down to −60 dB. The master output can go above unity, so raise it gradually. A level climbs by at most 3 dB in a tenth of a second, however fast you turn it up, and goes down at once. The interface size, stronger borders and graphics acceleration are on the **Preferences** tab of **Settings**, and the keyboard commands on the **Keyboard** tab. The graphics option takes effect after quitting and reopening. The host exposes controls through Windows UI Automation. Vendor VST3 editor accessibility depends on the vendor. The inspector and parameter pages are alternatives. Select a card for the inspector, or press **Ctrl+I** where a selection does not open it. Choose `cfg` on the card to edit its pages. With several cards selected, **Ctrl+B** bypasses all of their effects in one step and **Ctrl+Shift+M** mutes them. Once all of them are switched, the same keys switch them back.

## What the quick guide said

The quick guide used to be a page. These are its entries, with the default keys. Now the guide runs on the window: `guide` at the bottom, **F1**, or **quick guide** at the end of the **Preferences** tab. It puts a frame around one control at a time, with a line on what to do with it, and goes on when you have done that. **Escape** drops a selection first, and then it leaves the guide, as `exit` does. It goes on from there the next time, and where there is room for it the button reads `resume guide` until then.

The card never covers the control that it is about, a message with its answers, or whatever has the keyboard focus. It moves out of the way in the same frame in which focus moves. Where there is no other place for it, it goes, and it stays away while focus stays in that part of the window. The strip at the bottom has the guide then, with `skip step` and `exit` side by side, or behind the number of the step in a window that is too narrow for both. Where the control of a step is hidden, the frame is around what leads to it, and the card names that after `// first`. While audio starts or PatchTray waits for a device there is no frame, and the card says what it waits for.

The fifth step leads to the ways to let other apps hear you. The Windows low latency, exclusive and DirectSound systems and a VoiceMeeter Insert route have none, so the guide has four steps there. To compare in the third step takes sound, so while audio is stopped that step leads to the button that starts it. An effect counts in the second and the third step if sound goes through it on the way from an input to an output. The third step also takes that nothing on that way is muted, and leads to the mute first. During the second step `[ + ]` puts an effect into a path from an input to an output, whatever is selected. Without any such path it does what it always does, the step does not count that, and the card says `// no signal path`.

A new profile is offered the guide with the first start of audio, also if the setup ended without one. The first answer settles it: to begin the guide, also with F1 or from Preferences, or to turn the offer down. Without an answer the offer comes back after every start of the program, again with the first start of audio. Settings that were there before, or that came from an earlier release, get no offer. In the smallest window a full strip has room for the `!` of a warning or an update, but not for the offer as well. The offer is announced when it comes up, or when the dialog or the menu over it closes. `tutorial.guide` in the settings has the pending offer and the step where the guide goes on. An entry there that cannot be read counts as none, and the other settings stay as they are. The steps that 0.5.x noted in `tutorial.current_step` were others, so that number is kept and not used.

**Choose a route.** Open the Audio device tab of the settings, or choose the device names at the bottom. Windows Audio lets you use a microphone and a different pair of headphones. Choose ASIO for an interface with its own driver or for VoiceMeeter Insert.

**Monitor safely.** Keep the volume low. A microphone near speakers can feed back. New hardware routes start at −24 dB or lower. Use the output controls beside the meters to raise the level gradually.

**Use a microphone in another app.** Choose Send to other apps above the outputs and follow the steps. In the other app, select the recording end of the virtual cable as the microphone. For VB-CABLE that is CABLE Output.

**Hear your own mix.** Start a Windows Audio route. Open Extra output, choose your headphones and start the copy. Volume and mute there only affect the copy. Start it again after stopping or changing your main devices.

**Send ASIO audio to a call.** Keep your ASIO interface as the main route. Open Extra output, select a separate Windows playback device such as CABLE Input and start the copy. Raise its level gradually. Use the cable’s recording end in your call. VoiceMeeter Insert routes use VoiceMeeter’s own monitor controls.

**Try an effect.** Select PatchTray Voice in the library. The [Voice controls](#try-patchtray-voice) include the AI opt-out in builds with noise reduction. Low cut reduces rumble. Gate quiets gaps in speech. Compress evens out loud syllables. Use Mix to blend, or bypass to compare.

**Edit the route.** Choose a plug-in to insert it in the path. Select a node to insert after it, or a cable to change only that branch. You can also drag a plug-in to the middle of a cable or place it on empty canvas.

**Patch by hand.** Drag from a right socket to the next node. Or open Routing, start a cable and select its destination. Select the middle of a cable to edit its channels or disconnect it. The inspector shows the settings of what you select. Ctrl+I opens and closes it. If a selection should not open it, change that on the Preferences tab.

**Use the keyboard.** F6 switches panes. Shift+F6 goes back. Tab moves between controls. Use arrows to browse a list, move a focused node or adjust a slider. Enter or Space selects. Shift+F10 opens an item’s menu. Escape cancels a cable or MIDI learn, closes a dialog or drops a selection. Ctrl+S saves a preset.

**Recover a device.** Stop audio cancels automatic recovery. Choose Rescan on the Audio device tab after reconnecting a headset. The saved route never switches to a different device with the same name.

## Existing installations and rollback

Both distributions use the current user's PatchTray data. The ZIP keeps its configuration in the Windows profile even when you move the application folder.

| Location | Contents |
| --- | --- |
| `%APPDATA%\io.patchtray.desktop\settings.rune.json` | Devices, interface preferences, key bindings, folders and active preset of this version |
| `%APPDATA%\io.patchtray.desktop\settings.json` | The same for 0.5.x and the first Rune previews. This version reads it once and never writes it |
| `%APPDATA%\io.patchtray.desktop\settings.pre-rune.json` | Copy of the 0.5.x settings, made when this version took them over |
| `%APPDATA%\io.patchtray.desktop\presets\` | Preset JSON, plug-in state and per-preset MIDI assignments |
| `%LOCALAPPDATA%\io.patchtray.desktop\` | Local license, quarantine, crash files, window placement, session marker and the unsaved changes that a Windows shutdown interrupted |

Before upgrading, make a private copy of the roaming folder. Never share the license file. Older presets are read in memory. Explicitly saving writes the current preset format. The settings backup does **not** back up the presets.

The first launch imports the settings of 0.5.x or of an earlier Rune preview into `settings.rune.json`. After that the two files are independent. Changes in one version do not appear in the other, and an older version cannot drop preferences it does not know. A settings file that is unreadable or from a future version blocks saving to prevent data loss. If `settings.rune.json` is damaged, PatchTray keeps a copy and starts with defaults. It does not return to the older settings by itself. To import `settings.json` again, quit PatchTray and rename `settings.rune.json`.

The first launch after migrating older settings requires manual audio start. **Start PatchTray with Windows** and **Start audio with my saved preset when PatchTray opens** are separate preferences. Start and save a connected patch before enabling automatic audio. A previous interruption or a missing or changed route pauses automatic start. Unsaved changes that a Windows shutdown interrupted start with the preset only if exactly this patch was playing then. If it was not, the start is paused, and you can look at the patch first. A blocked plug-in is listed in **Settings**, on the **Plug-ins** tab under **Blocked files**. One whose file is missing is not listed there, but the error names it. Open the patch offline to repair it.

Windows has one startup entry for PatchTray, whichever version it opens. If it opens another copy, such as 0.5.x, this version leaves it alone and says so after importing the settings. To switch, choose **Start this copy instead** in **Settings**, on the **Preferences** tab under **Windows**. The offer stays there for as long as the entry opens another copy. An entry that is turned off in Windows stays off until you turn on **Start PatchTray with Windows**. If you keep both versions, turning startup on in the older one points the entry back to it.

To roll back, quit the Rune app from the tray and start the previous executable. Its `settings.json` is as that version last left it. Check its startup setting and device selection. If you saved presets in the Rune app, first restore the `presets` folder from your copy. If you used a Rune preview that still wrote `settings.json`, copy `settings.pre-rune.json` over it while both apps are closed to get the original settings back. Uninstalling the preview retains the profile, including `settings.rune.json` for a later return. Do not run both editions together.

## Building and testing

Use a short checkout path on Windows x64, Git, Visual Studio 2022 C++ tools with a Windows SDK, the Rust MSVC toolchain, CMake and Ninja. CI pins Rust in [rune-windows.yml](../.github/workflows/rune-windows.yml). The root Cargo package pins Rune by Git revision. CMake fetches JUCE 8.0.14, or uses a matching local checkout from `PATCHTRAY_JUCE_DIR`.

```powershell
# From an x64 MSVC developer shell at the repository root
$env:CMAKE_GENERATOR = 'Ninja'
cargo build --locked --release
./testing/rune-checks/verify.ps1
```

Use PowerShell 7.4 or later for [the full test harness](../testing/rune-checks/README.md). For isolated UI inspection, rebuild the debug binary with the inspection feature after the session check. Set the path below to your Cargo target directory if you override it.

```powershell
cargo build --locked --features inspection
$exe = '.\target\debug\PatchTray.exe'
./testing/rune-window/run.ps1 -PatchTrayExe $exe -RequireUia -StartHidden
./testing/rune-window/run.ps1 -PatchTrayExe $exe -RequireUia -CpuOnly
./testing/rune-window/run.ps1 -PatchTrayExe $exe -EndSession
& $exe --scene editor --size 1280x768 --scale 1 --snap editor.png --tree editor.json
```

The test-only scene and desktop paths never start the production host. The [private desktop test](../testing/rune-window/README.md) verifies live accessibility values, the window lifecycle and the answer to a Windows shutdown. The separate `--check-engine` mode reads the machine's device catalog without starting a stream. The [VST3 harness](../testing/rune-vst3/README.md) builds a local test plug-in and exercises accepted and rejected files. No test requires a paid account.

A window of a test (`Runtime<State>`) takes 70 KiB, and the thread of a test has 2 MiB of stack. Do not put windows into an array to `map` or to loop over them: without optimization that puts many copies of them on the stack, and a stack that is over ends the whole run. Return what the test compares. No test takes more than 1.4 MiB now, and a run with `RUST_MIN_STACK=1572864` ends at one that does and names it. The application has 1 MiB for its window, and `src-rune/ui/tests/stack.rs` keeps a fifth of that free in every scene and after every command. A debug build draws what is in a `memo` anew where the released app copies what it has kept, so a test for that calls `rt.set_paint_keep_copies(true)`.

For UI timings, run `cargo run --release --locked --features inspection -- --benchmark-ui`. The result covers headless meter updates, layout and display-list work. Each case discards 20 warm-up frames and measures 240 frames. It excludes GPU presentation, physical audio latency and vendor plug-in cost. **Rebuild with default features after benchmarking** before packaging.

### Scenes

A scene is one state of the app with fixed names and levels. It opens no window, device, engine or connection and reads nothing from your profile. The list is in [scenes.rs](../src-rune/scenes.rs), and the newer scenes are set up in [src-rune/scenes](../src-rune/scenes).

`--scene` with `--snap` writes a picture and with `--tree` the elements as JSON. `--size` is in points, so a window of 533 × 400 pixels at 150 % is `--size 355x267 --scale 1.5`. `--list-scenes` prints every name.

The dashes of live cables and the squares of a loader move with the clock. Add `--prefer reduce-motion` to compare pictures: two of the same scene and size are then the same. The keys of cards and cables in the JSON still differ from run to run.

| Scene | What it shows |
| --- | --- |
| **Main window** | |
| `empty` | New profile: starter patch, no plug-ins, audio stopped |
| `first-use` | Devices chosen, only the included effect in the library |
| `presets` | `first-use` with the presets view, and no preset yet |
| `editor` | Live patch with one plug-in and the library |
| `inspect` | `editor` with the input selected in the inspector |
| `effect` | `editor` with the plug-in selected in the inspector |
| `selected` | `effect` when a selection does not open the inspector |
| `routing` | `editor` with the routing view in the sidebar |
| `midi` | `editor` with the MIDI view and no mappings |
| `large` | `inspect` at an interface size of 150 % |
| `clipped` | Sidebar closed: clipped levels, dropouts, insert warning and update in the status bar |
| `clipped-sidebar` | Clipped levels, dropouts and full telemetry in the sidebar |
| `long-error` | An error that needs `more` |
| `midi-error` | The same beside the MIDI view, whose `all notes off` it leaves in sight |
| `settings-offer` | Message after importing older settings, with the way to the startup preferences |
| `stop-unconfirmed` | The driver has not confirmed that audio stopped |
| `collapsed` | `editor` with the sidebar closed |
| `scan` | Library during the first scan |
| `library-blocked` | Library with a plug-in blocked by the user, one that crashed, and the options of the first |
| `cards` | A bypassed, a muted and a delaying plug-in |
| `latency` | One plug-in card with its latency in samples |
| `editor-open` | One plug-in card whose own window is open, with `[ gui ]` in green |
| `failed-live` | An added plug-in did not load, and the route without it plays on |
| `blocked-live` | A plug-in that was blocked while it plays, until the next apply |
| `failed` | Card of a plug-in whose file is gone, after a failed start |
| `blocked` | Card of a plug-in that crashed and is blocked |
| `stopped-plugin` | A plug-in that stopped working while audio goes on |
| `lost` | The device was disconnected |
| `knobs` | Cards with one, three and six parameters at 100 % |
| `zoom-200` | A card with a control of every kind at 200 %, the most the canvas has. 1600x1000 shows the whole card, 1280x768 all of its controls, and 355x267 one of its dials |
| `zoom-147` | The same at 147 %, where the controls end between two pixels |
| `zoom-75` | The same at 75 %, the least at which a card has its controls |
| `long-names` | A very long plug-in name and long parameter names, on the card and in the inspector |
| `dozen` | Patch of twelve cards drawn small, with the minimap |
| `cable` | A cable that is being drawn from the input |
| **Quick guide** | |
| `coach-offer` | The strip after the first start of audio, with the offer of the guide |
| `coach-offer-full` | The offer beside everything else that the strip can have to say. 355x267 has the `!` of the warning in its place |
| `coach-start` | Step 1, the button that starts the audio |
| `coach-add` | Step 2, the library with only the included effect |
| `coach-add-search` | The same with a search that matches nothing, which has the frame then |
| `coach-add-below` | The same after thirty effects that are blocked, so it has to be scrolled to |
| `coach-add-page` | The same after forty, so it is on the next page and that button has the frame |
| `coach-add-beside` | The same with an effect beside the signal path |
| `coach-add-apart` | The same without any cable, so there is no path and nothing to frame |
| `coach-add-error` | The same with an error on screen. At 355x267 there is no room for the card, and the strip has the guide alone |
| `coach-compare` | Step 3, the bypass on the card of that effect |
| `coach-compare-off` | The same after the first press, with the effect off |
| `coach-compare-muted` | The same with the effect muted, which leads to the mute first |
| `coach-compare-lost` | The same while PatchTray waits for a device: there is nothing to press |
| `coach-compare-stopped` | Step 3 without sound, which leads to the start first |
| `coach-save` | Step 4, the button that saves the preset |
| `coach-save-named` | The same for a preset that has a name and was changed |
| `coach-save-insert` | Step 4 of four, on a VoiceMeeter Insert route |
| `coach-share` | Step 5, the devices in the strip |
| `coach-share-list` | The same after that press, with the frame around the second one |
| `coach-share-asio` | Step 5 on an ASIO route, the extra output |
| `coach-missing` | Step 3 after the effect was removed: there is nothing to frame |
| `coach-dialog` | Step 4 with the dialog that it opens over it |
| `coach-complete` | The end |
| `coach-left` | After somebody has left the guide at step 5, with the way back |
| **Menus** | |
| `menu-preset` | Preset menu |
| `menu-save` | Menu of the save button. A window as small as 355x267 has no such button |
| `menu-card` | Menu of a plug-in card |
| `menu-card-long` | The same with a long name, which its heading has in full |
| `menu-canvas` | Menu of the canvas |
| `menu-plugins` | Menu of the canvas with its list of plug-ins open |
| `menu-review` | `review` menu of the status bar. Only narrow windows have it, such as 533x400. Wider ones show the separate flags, and 355x267 shows neither |
| `menu-guide` | `coach-add-error` with the menu of the guide in the strip, at 355x267. Wider windows show the card |
| `menu-library` | Menu of a plug-in in the library |
| `menu-cable` | Menu of a cable, with the sidebar closed. At 355x267 the cables are too small to have one |
| **MIDI controls** | |
| `mappings` | MIDI view with a mapping that waits for pickup, one with its controller offline and one switched off |
| `midi-idle` | MIDI page of the settings with nothing going on |
| `midi-page` | The same with the controllers and mappings of `mappings` |
| `learn-picker` | Choosing what to control, in the settings |
| `learn-listening` | The bar at the foot of the window while it waits for a control. The knob it is for is outlined |
| `learn-ended` | The bar after nobody moved a control in time |
| `learn-sources` | Too many controllers, so some have to be chosen, in the settings |
| `learn-found` | The bar with the control that was found |
| `learn-refused` | The bar with a control that could not be used yet |
| `learn-taken` | The bar with a question: replace the mapping that already uses this control |
| `mapping` | Settings of one mapping |
| `mapping-retarget` | Choosing another target for a mapping |
| `mapping-remove` | Question: remove a mapping |
| **Settings** | |
| `preferences` | Preferences |
| `folders` | Page of the plug-ins with two folders, one with a long path |
| `blocked-files` | Blocked plug-ins, one with a long path |
| `blocked-none` | No plug-in is blocked |
| `account` | License page of the free edition |
| `account-pro` | Active Pro license |
| `account-lapsed` | Pro license that was offline for too long |
| `account-managed` | The same, managed by an administrator |
| `account-managed-pro` | Active Pro license managed by an administrator |
| `account-working` | A key is being activated |
| `account-error` | The license service could not be reached |
| `account-recover` | Recovery by email |
| `account-code` | Recovery with the code from the email |
| `account-deactivate` | Question: deactivate this device |
| `update-idle` | Updates, not checked yet |
| `update-checking` | Checking |
| `update-none` | No release for this edition |
| `update-current` | Up to date |
| `updates` | An update is available |
| `update-downloading` | Downloading |
| `update-ready` | Verified and ready to save |
| `update-saving` | Saving |
| `update-saved` | The installer was saved |
| `update-failed` | The check failed |
| `shortcuts` | Keyboard shortcuts as they are at first |
| `shortcuts-changed` | Shortcuts that the user changed, and a command without one |
| `shortcut-recording` | Waiting for a new shortcut |
| `shortcut-conflict` | The shortcut that was pressed belongs to another command |
| `shortcuts-reset` | Question: reset all shortcuts |
| `about` | About and diagnostics |
| `notices` | Third-party notices |
| **Devices and extra output** | |
| `setup` | First setup with nothing chosen |
| `welcome` | First setup with the Windows defaults suggested |
| `studio` | First setup with long lists of devices |
| `setup-details` | First setup with the audio system and the format opened |
| `setup-error`, `devices-error` | The driver did not respond |
| `setup-scanning`, `devices-scanning` | Looking for devices |
| `setup-empty`, `devices-empty` | No devices |
| `setup-no-match`, `devices-no-match` | A search that matches nothing. The chosen devices stay in the lists |
| `setup-asio`, `devices-asio` | ASIO with a driver chosen |
| `devices` | Devices page with a pair chosen |
| `devices-inserts` | Warning about VoiceMeeter Insert |
| `channels` | Channels that have to be matched to the device |
| `channels-blocked` | The device has too few channels for the patch |
| `headphones` | Extra output before a copy starts |
| `monitoring` | Extra output with a running copy |
| `asio-copy` | Extra output beside an ASIO driver, with a long list |
| `copy-error` | The copy could not start |
| `copy-unconfirmed` | The copy did not confirm that it stopped |
| `virtual-cable-setup` | First setup with VB-CABLE installed and not chosen |
| `virtual-cable-output` | The same with VB-CABLE as the output. Its recording end cannot be the input |
| `virtual-cable-refused` | The same after that end was pressed, with the reason |
| `virtual-cable-failed` | The same after the check of the devices has failed since. The failure takes the place of the reason |
| `virtual-cable-input` | Devices page with its recording end as the input. Its playback end cannot be the output |
| `virtual-cable-alone` | Devices page with its playback end as the output, while its recording end is missing |
| `virtual-cable-loop` | Audio did not start, because the saved devices are its two ends |
| `virtual-cable-copy` | Extra output with VB-CABLE chosen |
| `virtual-cable-copy-loop` | Extra output that cannot be VB-CABLE, because the main input records it |
| `virtual-cable-copy-refused` | The same after VB-CABLE was pressed, with the reason |
| `virtual-cable-copied` | Devices page while the copy goes to VB-CABLE |
| `other-apps-no-cable` | The steps to send to other apps, without a cable |
| `other-apps` | The same with VB-CABLE, which is not chosen yet |
| `other-apps-chosen` | The same with VB-CABLE as the output |
| `other-apps-running` | The same while audio runs, and the extra output is off |
| `other-apps-heard` | The same with the headphones on the extra output |
| `other-apps-muted` | The same with the extra output going to VB-CABLE, and muted |
| `other-apps-end-missing` | The same while the recording end of VB-CABLE is missing |
| **Other dialogs** | |
| `boot` | The engine is still opening |
| `first-start` | The first start, after its animation |
| `pages` | Parameter pages of a plug-in with many parameters |
| `pages-live` | Parameter pages of a live plug-in with the fifth slot selected |
| `save` | Save as |
| `file-changed` | The preset file changed outside PatchTray |
| `file-unreadable` | The preset file could not be read, with a long name and reason |
| `opening-patch` | Another preset is opening while the live patch plays |
| `rename` | Rename the preset |
| `rename-node` | Rename a card |
| `delete` | Question: delete the preset |
| `block` | Question: block the plug-in of a card that plays |
| `replace` | Question: replace another preset |
| `quit` | Question: unsaved changes on quitting |
| `discard` | Question: unsaved changes on opening another preset |
| `partial-save` | Question: save without the current plug-in settings |
| `partial-edit` | Question: remove or copy an effect without them |
| `open-offline` | A preset could not start: open it offline |
| `start` | Question before audio starts |

A scene cannot scroll. To see the end of `preferences`, replay a script:

```powershell
'[{"t": 0.02, "type": "scroll", "key": "dialog-scroll", "dy": -2000}]' | Set-Content scroll.json
& $exe --scene preferences --size 1280x768 --scale 1 --script scroll.json --at 1 --snap preferences.png
```

A menu opens only when something is pressed. The menu scenes lay the window out at `--size` and press there, so give the size as `--size 1280x768` and not in another form.

### Native components

- [The Rust shell](../src-rune/main.rs) starts Rune. [Application state](../src-rune/app.rs) owns editing, preferences, async work and guarded session changes. [The window shell](../src-rune/shell.rs) owns the tray, startup and single-instance behavior.
- [Shared controls](../src-core/controls.rs) and [the event pump](../src-core/event_pump.rs) serve both editions. The native app reuses the settings, licensing, graph policy, MIDI, plug-in preflight and bridge modules in `src-tauri/src`. Its executable has no Tauri dependency.
- [PatchTray Voice](../src-voice) is a mono and stereo VST3 built against the SDK in the pinned JUCE checkout. It is bundled locally and never installed into a shared plug-in folder.
- [JUCE](../src-cpp) owns the callbacks, VST3 instances and published graphs. Shared endpoints on separate clocks use a bounded buffer and a drift-correcting resampler. The main render callback drives the graph. A separate post-gain tap feeds the optional copy. The Windows capture wait change is applied to a private JUCE build copy.
- Plug-ins are probed separately before first use. Plug-ins processing live audio run in the app process. A later bug in a plug-in can still crash the host.
- [The updater](../packaging/rune/updates/README.md) checks manually by default. Quiet checks are optional. Downloading and saving require user actions. The updater never runs setup. Diagnostics are local and omit paths, device names and license details.

### Presses

A double click, a quick finger or a list that moves can put a press on something nobody has read, and the sound is live. A key can do the same: it acts on what has focus by the time it comes. One rule in [steady.rs](../src-rune/app/steady.rs) covers the whole window. It has two parts:

- **The pointer waits for whatever comes up under it.** A dialog, a question or anything else that comes to lie there or changes there takes no press for the time of a double click, whoever brought it and by what. The time starts when it can be seen. A click is aimed with the eyes at what was there when the hand started. A pointer that goes to something that is there already does not wait, but all of a question does.
- **A key waits only for what a result did.** Everything else is the person's own. Nothing that somebody does with a key, the pointer or assistive technology has to say so, and no key waits because something has not.

A result is everything that comes in otherwise: an event of the engine or of a device, what a worker gives back, MIDI, and a time that is over. All of them come through one door, `State::result` in [door.rs](../src-rune/app/door.rs):

- A worker has a `Reply` from `State::reply`, and no other way back into the window. `State::handle` is a `Door`, which gives out nothing else.
- `State::poll` lets in the rest once in a frame, in `poll_results`. If somebody has done something in the same frame, that is drawn first, and the results come one frame later.

The door looks at what the next key or press would act on before the result is handled and after it: what lies on top, which patch the commands are for, what is selected in it, and whether the button for the audio ends it or starts it (`State::acts`). When that is drawn, `steady` looks at the control that has focus and at what that stands for. What is another thing by then takes nothing for the time of a double click, and no other key waits:

- The control that has focus: Enter and Space, Delete and Backspace, the keys that move a value, and the shortcuts for what has focus or is selected. Tab, F6, Escape and text in a field pass.
- The audio, if the button would start it now and ended it before, or the other way round: Enter and Space on the button, and the shortcut. To cancel, to stop and to try that again are one thing.
- Another patch: every shortcut that changes the patch, Paste among them, and the one that starts the audio.

In one frame the result wins. If it comes before the key and changes what that is for, the key waits. A press between a result that puts something else on top and the frame that draws it does nothing.

All of these waits are over as soon as the person aims anew, in a later frame than the one that drew the result (`Guard::aimed`). That is a press that counts, or Tab, F6 or an arrow that takes focus to another control. So Delete right after a click on a card of the new patch deletes it, and Enter starts the audio for somebody who has just gone to the button. A key that leaves focus where it is ends nothing, and neither does a screen reader. None of these waits is for the pointer.

A result follows nobody about. It knows how often somebody had pressed something when they asked for it. If they have done so since, it does its work and leaves focus and what is selected alone, unless it has taken away what had focus.

Which patch a card, a cable or a row is of is a part of what it stands for. Each patch that is opened has a number, `Editor::patch`. It closes the menus and the dialogs that were about the one before. After that, focus is on the control that asked for the patch, or on the strip at the bottom where a press does nothing. It is never on a card or a cable.

These go for what the person did as well:

- The second press of a double click acts only on the control that had the first. Whatever the first one brought, moved or uncovered under the pointer takes no press until a double click is over.
- A key that is held repeats only on the control where it went down. Anywhere else it does nothing until it is pressed again.
- When the page of a dialog moves by itself, all of it takes no press for that time, from a mouse or a finger. It does so when a failure covers what the keyboard is on (`gives_way` in `ui/dialogs.rs`), while the focus ring shows and no pointer or wheel was used within the time of a double click, and when a message goes and there is less to scroll. It also does so to keep the keyboard's control in sight after the window changed its size (`follows` in `ui/dialogs/follow.rs`), and in the extra output when the copy ends under the keyboard or the chosen device leaves the list (`ui/dialogs/headphones.rs`).
- In the frame that turns the button for the audio round, whoever did that, the button acts only as it read when the frame began (`Steady::audio_stops`). So Enter twice in one frame does not start the audio and cancel it again. This is the one rule that goes for screen readers too, which never wait otherwise. The shortcut turns the audio round each time.
- A press that does not count moves no focus and drags nothing until the button is up, whatever comes to lie there. What is dragged in a patch is over when another patch comes.

`State::key_first` hears every key before anything else does, also while nothing has focus. `ui::view` hands the finished window to `steady::guard`, which asks whether a press counts before every handler of the pointer. **A new control has to do nothing for it, and neither has a new handler.** A new worker takes its way back from `State::reply`, and what a time ends goes into `poll_results`. There are seven marks for controls that are not what they look like:

| In the code | Where it is needed |
| --- | --- |
| `steady::inside(…)` | Around controls that a `memo` holds, inside the memo. `guard` cannot look into one. The list of plug-ins in the canvas menu does this. The controls in it need keys of their own, and only one such `memo` can be on screen at a time |
| `.data(steady::Once)` | On a control where a double click means one press. A row of the library adds one effect. `Start audio` in the inspector starts once, although it keeps its words while the start waits |
| `.data(steady::Answers)` | On what holds the answers of a dialog. If one of them changes by itself, all of them wait. `foot()` in `ui/dialogs.rs` has it |
| `.data(steady::StandIn)` | On what lies under the pointer in place of the control that was pressed last, because that has moved away. The board does this for the second click on a card |
| `.data(steady::For::the(…))` | On what stands for a thing: the file of a plug-in, the ID of an endpoint, a card of this patch. With another thing in its place it is another control, whatever it reads. A mark within another one adds to it. What only lies over a card, as its buttons and jacks do, is beside it on the board, so `patch` in `ui/board.rs` marks each part |
| `.data(steady::Measures)` | On what reads a level, a count, a percentage or a time. Its numbers can change, and it is still the same control |
| `.data(steady::Does("stop"))` | On a control whose words change by themselves while it still does the same, if that is always safe to do. `[ cancel ]`, `[ stop audio ]` and `[ retry stop ]` in the header are one control this way, and the button over a patch that opens is another. `[ start audio ]` has no mark, so a press that was meant to stop never starts, and the other way round |

The rule knows a control by the keys around it, by what it stands `For` and by its words. A control with other words is another one and waits, also where only a number is different, unless it `Measures` something, can be dragged or double clicked, or says what it `Does`. Give the rows of a list keys of their own, so that a row that moves up is not taken for the one that was there. The tests in `src-rune/ui/tests/presses.rs` go through every control of the window and name one that the rule does not reach. Those in `src-rune/ui/tests/next.rs` press the next key after everything that somebody can do, every menu included, and compare what it did with somebody who has waited. Those in `src-rune/ui/tests/results.rs` and `keys.rs` let results come, and press every control of a patch as another one takes its place.

What a test does in `Runtime::update` is the person's own, as everything is. A result goes through `State::comes` there, or through `State::comes_late` if somebody has asked for it. A test that only arranges a state moves focus with `steady.tab_to`, as if somebody had gone there.

A button that starts the audio calls `State::start_audio`, and one that stops it `State::stop_audio`. Neither can do the other, whatever happened since it was drawn. `toggle_audio` is only for the key. All three go by `State::started`, and the button in the header reads what it says.

Two keys belong to the rule. `controls-…` is an empty element that mounts again whenever the window has other controls, and `shield` lies over what takes no press for the moment, as where a press has just closed a dialog. Neither can be seen or read aloud. Leave them out when a test compares all keys of the window. In `app::wake`, 22 (`CONTROLS`) tells when new controls are on screen, 23 (`HELD`) when a wait is over, and 24 (`RESULT`) brings the results that were put off for a frame.

`STRAY` in `steady.rs` is how far the pointer can stray between the two presses, 8 points. The length of the wait is not set here: it is the double-click time of Windows. A test that presses something right after it came up has to let that time pass first, as with `rt.frame(0.6)`.

### Before wider distribution

Use the [packaging guide](../packaging/rune/README.md) and [notice generator](../packaging/rune/notices/README.md). Include the correct x64 Visual C++ runtime and review the recorded JUCE and ASIO licensing choices. Local preview packages are unsigned. Signing, publishing and a live update rollout are separate release operations.

Complete a physical listening and unplug test with real microphones, headphones and a virtual cable. Test ASIO driver panel changes, monitor loss and recovery, a vendor editor, a MIDI controller, Narrator and a fresh install and uninstall on a disposable PC. Verify account activation against the intended environment before release. Automated tests simulate hardware and do not establish these results.
