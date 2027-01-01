# Rune window test on Windows

Opens PatchTray's real Win32 window with fake scenes and checks that it draws, resizes, hides, shows
and closes. The window is on a private desktop, so it never appears on yours.

The code is in [`src-rune/window_probe.rs`](../../src-rune/window_probe.rs) and is only compiled on
Windows with the `inspection` feature. The shipping build does not contain it.

## Run it

Needs PowerShell 7 and a `PatchTray.exe` built with `--features inspection`. The script builds
nothing.

```powershell
./testing/rune-window/run.ps1 -PatchTrayExe <PatchTray.exe>

# Also fail if the GPU renderer never drew
./testing/rune-window/run.ps1 -PatchTrayExe <PatchTray.exe> -RequireGpu

# Read the accessibility tree using a Windows UI Automation client
./testing/rune-window/run.ps1 -PatchTrayExe <PatchTray.exe> -RequireUia

# Verify the software renderer on the same desktop
./testing/rune-window/run.ps1 -PatchTrayExe <PatchTray.exe> -CpuOnly -RequireUia

# Also check background setup and wake handling before the editor opens
./testing/rune-window/run.ps1 -PatchTrayExe <PatchTray.exe> -StartHidden

# Leave as at a Windows shutdown, with the window open, instead of by quitting
./testing/rune-window/run.ps1 -PatchTrayExe <PatchTray.exe> -EndSession
```

It prints one line, `PASS {...}` or `FAIL {...}`, with the details as JSON.

| Exit code | Meaning |
| --- | --- |
| 0 | Passed |
| 1 | Failed |
| 2 | Wrong arguments |
| 3 | Timed out: after 60 seconds in the child, or 75 seconds in the parent |

`renderer` in the output is `gpu` or `cpu`. Rune draws on the CPU until the GPU is ready, and stays
there on a machine without a usable one. Without `-RequireGpu` that still passes.

## What it checks

1. The first frame of the `editor` scene is drawn and presented, and the window is on the private
   desktop.
2. The title bar, workspace, board and status bar fit the window size that Windows reports.
3. A GPU frame with at least one draw call is presented, or the CPU fallback is reported.
4. The `devices` scene shows the settings with the **Audio device** tab, centered over their backdrop.
5. Resizing to 860 x 560 lays the dialog out again.
6. Hiding keeps the window, and showing it draws the editor again.
7. Closing runs `on_close` once and removes the editor from view. With the event loop still running, the editor can be reopened. Rune may keep the window and its GPU resources cached.
8. Quit runs `on_quit` and asynchronous cleanup once each, then returns from Rune.

With `-EndSession`, the last step is the end of a Windows session instead. The test sends
`WM_QUERYENDSESSION` and `WM_ENDSESSION` to its own window only, so your session goes on. Both have
to be answered within five seconds each, or Windows would say that PatchTray holds up the shutdown.
Rune then returns without the cleanup, and `session_end_ms` in the output is the time it took.

With `-RequireUia`, a read-only client on the private desktop checks named buttons, sliders,
numeric ranges and live value changes, the titles and states of the MIDI panel, the settings
dialog and its modal scope, then the editor after the window is reopened. Nothing may be named
with the brackets, slashes and dashes that are only drawn. The result must contain
`"checked":true` under `uia`, and lists under `heard` what UI Automation says about some elements.
The client never sets a value or moves focus. This check does not run Narrator.

It also opens the menu of the canvas and checks its name, its place and five of its commands with
their shortcuts and states, and that the buttons behind it cannot be reached. Then it closes the
menu and checks the editor again.

The probe shows three [scenes](../../docs/rune.md#scenes) by name: `editor`, `midi` and `devices`. It
does not open the others. The tests of `cargo test --features inspection` go over every scene,
without a window.

## How it stays out of the way

- **Private desktop:** the parent creates it without the right to switch to it. The child checks that
  it is on that desktop, and that the desktop gets no input, before it creates a window. If either
  step fails, the test fails. It never falls back to your desktop.
- **Contained process:** a job limits the child to one process and ends it with the test. The job
  also blocks the clipboard, display settings and system settings. Windows can refuse those extra
  limits when the test already runs in another job. The output then says `"ui_limits":false`.
- **No app start-up:** the child does not run PatchTray's setup, single-instance shell, tray icon,
  audio engine, plug-ins, license check, presets or updates.
- **Temporary files:** `APPDATA`, `LOCALAPPDATA`, `TEMP` and `TMP` point to a temporary folder that
  is deleted afterwards. GPU drivers may still use their own shader caches.
- **No input or capture:** it sends no keys or clicks, takes no screenshots and does not move the
  focus or pointer.

## Not covered

- What the pixels look like. The test knows that frames were drawn and presented, not that they are
  correct.
- Real input, focus, dragging, snapping, several monitors, and moving between display scales.
- The tray icon, single instance, saved window position and everything else in the normal start-up.
