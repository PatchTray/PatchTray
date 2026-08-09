# Claude Main-Monitor Audio Crackle Investigation

**Status:** Resolved in PatchTray. Windows 11 was allowed to ignore the
process's multimedia timer-resolution request while PatchTray was fully
occluded, minimized, or hidden. PatchTray now explicitly opts out of that
occlusion policy before starting Tauri or the audio engine.

**Investigation date:** 2026-08-08

## Summary

PatchTray audio routed through VoiceMeeter Potato Insert ASIO became crackly
when PatchTray's only window was fully occluded on Windows 11. A maximized
window on the primary display was the original reliable way to produce that
state. Instrumented runs show that PatchTray completes its DSP work comfortably
within the audio deadline, but the ASIO callback is delivered late and in
roughly 15.6 ms bursts during the failure.

Claude was the first reproducible trigger, not the cause. Brave and Notepad
reproduced the same callback starvation when truly maximized over PatchTray on
the primary display. PatchTray remained clean while focused/on top or visible
on the secondary display. An unrelated overlay did not restore clean audio
while PatchTray remained occluded, ruling out a generic maximized-window or
composition-mode transition as the complete cause.

Changing refresh rate, disabling Chromium DirectComposition, pausing Komorebi,
and disabling HDR did not provide a durable fix. Updating the NVIDIA driver and
restarting Windows removed the failure only temporarily.

The decisive control was Windows' process power-throttling policy. JUCE already
requests a 1 ms multimedia timer period. With PatchTray hidden, the default
policy produced 312 late callbacks in 5 seconds. Applying
`PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION` in the control mask with the
corresponding state bit cleared reduced the same test to one late callback in
5 seconds. A release build containing that startup policy subsequently produced
one late callback across 2,127 callbacks in a 10-second hidden-window test.

Direct VoiceMeeter audio remains clean because it does not require PatchTray to
complete the Insert client round trip before each VoiceMeeter engine deadline.

## Test environment

- Windows 11
- VoiceMeeter Potato Insert Virtual ASIO
- 48 kHz sample rate
- 256-sample buffer, giving an expected callback period of 5.33 ms
- NVIDIA GeForce RTX 4080 SUPER, failing driver 610.74 (32.0.16.1074)
- NVIDIA 610.88 after a Windows restart (temporary mitigation only)
- Main display path reported as 3440x1440 at 240 Hz
- Hardware-accelerated GPU scheduling enabled
- Active LG ULTRAGEAR+ and AOC Q27G1WG4 displays
- Parsec Virtual Display Adapter installed
- Claude Desktop 1.26832.0 using Electron 42.7.0

## Reproduction matrix

| Scenario | Result |
| --- | --- |
| Window tiled to cover the primary display (`IsZoomed == false`) | Clean |
| Claude natively maximized on the secondary display | Clean |
| Claude natively maximized on the primary display | Crackles on 610.74 |
| Brave natively maximized on the primary display | Crackles on 610.74 |
| Notepad natively maximized on the primary display | Crackles on 610.74 |
| Brave with Chromium DirectComposition disabled | Still crackles on 610.74 |
| Primary display temporarily changed from 240 Hz to 120 Hz | Still crackles |
| Komorebi paused | Still crackles |
| HDR disabled | Still crackles in the final user control |
| Audio monitored directly through VoiceMeeter | Clean |
| NVIDIA 610.88 after restart, Claude maximized on primary | Initially clean; failure returned the next day |
| PatchTray focused/on top of maximized Claude | Clean |
| PatchTray visible on the secondary display | Clean |
| PatchTray hidden, maximized control held foreground | About 60-65 late callbacks/second |
| PatchTray occluded with an unrelated overlay visible | Still about 60 late callbacks/second |
| Hidden with timer-resolution policy applied externally | One late callback in 5 seconds |
| Hidden with the policy integrated in the release build | One late callback in 10 seconds (2,127 callbacks) |

PatchTray's visibility is the controlling variable. Native maximize on the
primary display mattered because it fully occluded PatchTray; keeping any part
of PatchTray visible on another display prevented Windows from applying the
same occlusion treatment.

## Telemetry evidence

The investigation added start-to-start callback arrival measurements in
addition to the existing callback execution-time telemetry.

### Normal operation

- Callback spacing remains near the expected 5.33 ms period.
- Observed maximum gaps are generally about 8-9 ms.
- The late-arrival counter remains nearly unchanged.

### Crackling operation

- Callback gaps repeatedly increase to approximately 14-16.5 ms.
- A prior run observed a maximum gap of approximately 20.4 ms.
- The late-arrival counter grows by approximately 64 callbacks per second.
- Late callbacks are followed by catch-up callbacks only about 34-70 us apart.
- The late-arrival growth starts and stops with Claude's maximize/restore state
  on the main display.

### DSP remains healthy

- Average callback CPU use remains approximately 5-12%.
- Callback headroom remains approximately 4.7-5.1 ms.
- The DSP xrun counter does not increase during the crackling intervals.
- No device stop, watchdog, reconnect, or stream-error transition occurs.
- The VoiceMeeter Insert driver reports native device xruns as unsupported.

This combination means that PatchTray executes each callback quickly once it
is called, but the callback starts too late for VoiceMeeter's Insert return
buffer deadline. Existing execution-duration xruns cannot detect that failure;
the arrival tracker is the decisive signal.

## Findings by hypothesis

### Ruled out: PatchTray DSP or plug-in overload

Execution time and headroom remain healthy throughout the failure. The crackle
does not correlate with graph work, metering cost, or hosted plug-in load.

### Ruled out: missing MMCSS registration

An opt-in call to `AvSetMmThreadCharacteristicsW(L"Pro Audio", ...)` returned
Win32 error 1552, `ERROR_THREAD_ALREADY_IN_TASK`. The VoiceMeeter ASIO callback
thread was already participating in an MMCSS task. Enabling the additional
PatchTray request did not change the crackling or late-arrival rate.

### Confirmed: Windows 11 occlusion timer policy

Microsoft documents that Windows 11 may stop honoring high-resolution timer
requests for a fully occluded, minimized, hidden, and non-audible
window-owning process. VoiceMeeter Insert is an ASIO path outside the Windows
Audio session stack, so PatchTray is not guaranteed to receive the audible-
process exemption.

JUCE already calls `timeBeginPeriod(1)` for the process. PatchTray does not need
a second timer request. The production fix explicitly controls only
`PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION` and clears that state bit,
which tells Windows to continue honoring JUCE's existing and future requests.
The isolated policy control and the integrated release build both removed the
occlusion-dependent 15.6 ms callback bursts.

### Ruled out: PatchTray frontend or event-pump pressure

The failure persists while PatchTray is minimized, when its ephemeral frontend
telemetry, meter, and MIDI activity forwarding is suppressed. Native telemetry
continues independently and records the same late callback pattern.

### Ruled out: reconnect-watchdog amplification

The largest observed callback gap is far below the 250 ms health threshold.
No disconnect, mute, reopen, or reconnect sequence occurs during this issue.

### Ruled out: Claude- or Chromium-specific rendering

Launching Claude with `--disable-gpu --disable-gpu-compositing` did not remove
the issue. Brave reproduced the failure, including with Chromium
DirectComposition disabled, and native Notepad reproduced it as well. The
application rendering engine is therefore not the controlling variable.

## Resolved causal boundary

The evidence isolates the failure to an interaction among:

1. Windows 11 classifying PatchTray as fully occluded and not detectably
   audible.
2. Windows no longer guaranteeing PatchTray's requested multimedia timer
   resolution in that state.
3. VoiceMeeter Insert ASIO's callback pacing depending on the effective timer
   resolution of its client process.

The approximately 15.6 ms batching matches the default Windows timer quantum.
The callback thread remains in MMCSS and PatchTray's DSP remains healthy, so a
priority boost, watchdog change, or DSP optimization does not address this
failure. NVIDIA presentation behavior helped make full occlusion reproducible
on the primary display but was not the durable causal boundary: the problem
returned after the driver update, and the Windows process-policy control fixes
the failing state without changing the display driver.

## Investigation instrumentation

The working implementation used these native surfaces:

- `src-cpp/include/CallbackArrivalTracker.h` - lock-free callback arrival gap
  classification.
- `src-cpp/src/AudioEngineCallback.cpp` - callback-entry measurement and
  optional MMCSS probe.
- `src-cpp/src/engine/AudioEngineTelemetry.cpp` - additive arrival and probe
  telemetry plus one-second stderr diagnostics.
- `src-cpp/include/WindowsRtBoost.h` and
  `src-cpp/src/engine/WindowsRtBoost.cpp` - default-off MMCSS experiment and
  correct `ERROR_THREAD_ALREADY_IN_TASK` classification.
- `src-cpp/tests/ArrivalDiagnosticsTests.cpp` - deterministic arrival and MMCSS
  status coverage.

The arrival diagnostics have continuing value because VoiceMeeter does not
provide a native xrun signal for this client-side starvation. The MMCSS probe
is not a fix and should remain default-off or be removed before release unless
it serves another supported diagnostic use case.

The production fix adds these Rust surfaces:

- `src-tauri/src/windows_audio_policy.rs` - narrowly scoped Windows process
  policy, startup diagnostic, and contract/API tests.
- `src-tauri/src/lib.rs` - applies the policy before constructing the Tauri
  runtime or audio engine. A policy error is logged but does not prevent the
  app from starting.

The policy does not change the process priority class, EcoQoS execution-speed
state, MMCSS membership, or individual thread priorities. Keeping multimedia
timer requests effective while hidden has a power-efficiency cost, but that is
an intentional requirement for a real-time audio application whose ASIO work
continues with no visible window.

## Verification completed

- Native CTest passed, including 18 deterministic arrival/MMCSS cases.
- Rust tests passed: 236 passed, 5 ignored.
- Production Cargo/native Windows linking passed.
- `git diff --check` passed.
- Instrumented live runs reproduced the failure and the clean controls.
- The policy-only control reduced the hidden-window result from 312 late
  callbacks in 5 seconds to one.
- The rebuilt release executable logged the requested policy masks and, while
  hidden behind a natively maximized foreground Notepad window, recorded one
  late callback over 2,127 callbacks in 10 seconds. The foreground control had
  zero focus misses.

## Recommended action if the failure returns

1. Confirm startup logged `windows audio timer policy applied` rather than a
   Win32 error.
2. Capture clean and crackling intervals with WPR/WPA, including the ASIO
   callback thread's ready-to-running latency and process power/QoS state.
3. Record Windows build, CPU/platform power mode, audio driver, buffer size,
   and whether the process is fully occluded.
4. Test a larger VoiceMeeter buffer only as a temporary, latency-increasing
   workaround.

Do not add process priority, watchdog, metering, or a duplicate
`timeBeginPeriod` call without evidence of a separate failure. JUCE owns the
timer-period request; PatchTray owns only the Windows 11 occlusion exception.

## Resolution and fallback workarounds

- Current resolution: apply the timer-resolution occlusion policy at PatchTray
  process startup.
- On builds without the fix, keep PatchTray at least partially visible or on a
  secondary display.
- If acceptable, increase the VoiceMeeter buffer to trade latency for more
  tolerance of delayed Insert callbacks; this masks rather than fixes the
  scheduling failure.

## Document maintenance

Update this report if the issue recurs in a build containing the process-policy
fix. Preserve the startup policy diagnostic and callback-arrival telemetry so a
future report can distinguish policy rejection from an unrelated real-time
audio failure.

## References

- [Electron `app.disableHardwareAcceleration`](https://www.electronjs.org/docs/latest/api/app#appdisablehardwareacceleration)
- [Microsoft Multimedia Class Scheduler Service](https://learn.microsoft.com/windows/win32/procthread/multimedia-class-scheduler-service)
- [Microsoft `timeBeginPeriod`](https://learn.microsoft.com/windows/win32/api/timeapi/nf-timeapi-timebeginperiod)
- [Microsoft `SetProcessInformation`](https://learn.microsoft.com/windows/win32/api/processthreadsapi/nf-processthreadsapi-setprocessinformation)
- [Microsoft Quality of Service](https://learn.microsoft.com/windows/win32/procthread/quality-of-service)
- [Microsoft hardware-accelerated GPU scheduling](https://devblogs.microsoft.com/directx/hardware-accelerated-gpu-scheduling/)
- [Microsoft multiplane overlay support](https://learn.microsoft.com/windows-hardware/drivers/display/multiplane-overlay-support)
- [LatencyMon](https://www.resplendence.com/latencymon)
- [Claude Desktop visible-window GPU load report](https://github.com/anthropics/claude-code/issues/67928)
- [Claude Desktop high-refresh Windows performance report](https://github.com/anthropics/claude-code/issues/26302)
