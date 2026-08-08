# Claude Main-Monitor Audio Crackle Investigation

**Status:** Resolved after updating the NVIDIA driver from 610.74 to 610.88 and
restarting Windows. The failure was outside PatchTray's DSP path; no PatchTray
scheduling workaround is approved or required.

**Investigation date:** 2026-08-08

## Summary

PatchTray audio routed through VoiceMeeter Potato Insert ASIO became crackly
when any window entered the native maximized state on the primary display.
Instrumented runs show that PatchTray completes its DSP work comfortably within
the audio deadline, but the ASIO callback is delivered late and in bursts
during the failure.

Claude was the first reproducible trigger, not the cause. Brave and Notepad
reproduced the same callback starvation when truly maximized on the primary
display. The same windows remained clean when tiled to cover the display without
the native maximized state or when maximized on the secondary display.

Changing refresh rate, disabling Chromium DirectComposition, pausing Komorebi,
and disabling HDR did not provide a durable fix. Updating the NVIDIA driver from
610.74 to 610.88 and restarting Windows removed the failure; Claude and the
generic maximized-window controls are now clean. This identifies the NVIDIA/
Windows primary-display presentation stack as the resolved causal boundary,
although the driver update plus restart does not distinguish a fixed driver bug
from stale driver state cleared by the restart.

Direct VoiceMeeter audio remains clean because it does not require PatchTray to
complete the Insert client round trip before each VoiceMeeter engine deadline.

## Test environment

- Windows 11
- VoiceMeeter Potato Insert Virtual ASIO
- 48 kHz sample rate
- 256-sample buffer, giving an expected callback period of 5.33 ms
- NVIDIA GeForce RTX 4080 SUPER, failing driver 610.74 (32.0.16.1074)
- Resolved driver 610.88 after a Windows restart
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
| NVIDIA 610.88 after restart, Claude maximized on primary | Clean |

PatchTray's own focus, visibility, and minimized state are therefore not the
controlling variables. Generic window occlusion is also insufficient; the
pre-update failure required the native maximized presentation state on the
primary display.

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

### Ruled out: generic PatchTray occlusion or power throttling

Tiled windows can cover PatchTray without causing crackling, while native
maximize reproduced with Notepad, Brave, and Claude on the primary display.
PatchTray can remain minimized while the result changes solely according to the
display and native maximize state. A PatchTray process-wide timer-resolution or
execution-speed override is therefore not justified by the evidence.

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

1. Native maximized-window presentation on the primary display.
2. The Windows/NVIDIA display stack while running driver 610.74 or its retained
   runtime state.
3. VoiceMeeter Insert ASIO's client callback pacing or signaling.

The approximately 15.6 ms batching resembles a 64 Hz timing boundary. The
application, refresh-rate, tiling-manager, and HDR controls show that generic
Windows timer throttling or one application renderer cannot explain the
failure. The most likely mechanism is a display-presentation/driver stall that
causes VoiceMeeter's client callbacks to arrive in three-block bursts.

The successful 610.88 update and restart is the only durable mitigation
observed. Because those two operations occurred together, this investigation
does not claim whether 610.88 contains a specific fix or the restart cleared a
bad 610.74 display-driver state.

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

## Verification completed

- Native CTest passed, including 18 deterministic arrival/MMCSS cases.
- Rust tests passed: 234 passed, 5 ignored.
- Production Cargo/native Windows linking passed.
- `git diff --check` passed.
- Instrumented live runs reproduced the failure and the clean controls.
- NVIDIA 610.88 plus a Windows restart removed the crackling with Claude
  maximized on the primary display.

## Recommended action if the failure returns

1. Record the exact NVIDIA driver version and whether the failure survives a
   restart before changing other display settings.
2. Capture clean and crackling intervals with LatencyMon or WPR/WPA.
   - Inspect `nvlddmkm.sys` and `dxgkrnl.sys` ISR/DPC time.
   - Measure the ASIO callback thread's ready-to-running latency.
3. Compare a clean boot on the last known-good driver with the failing driver
   to separate a driver regression from accumulated runtime state.
4. Test larger VoiceMeeter buffers, such as 512 or 1024 samples, only as a
   latency-increasing workaround.

Do not add PatchTray process priority, watchdog, metering, or timer-resolution
policy changes without new evidence that connects one of those mechanisms to
the monitor-specific trigger.

## Resolution and fallback workarounds

- Current resolution: NVIDIA driver 610.88 plus a Windows restart.
- If it returns, keep natively maximized windows on the secondary display or
  use a tiled full-display layout (`IsZoomed == false`).
- If acceptable, increase the VoiceMeeter buffer to trade latency for more
  tolerance of delayed Insert callbacks; this masks rather than fixes the
  scheduling failure.

## Document maintenance

Update this report if the issue recurs on 610.88 or a later driver, or when an
ETW/LatencyMon trace identifies the delaying system component. Keep the driver
update and restart described as one combined mitigation unless a controlled
driver/restart comparison separates them.

## References

- [Electron `app.disableHardwareAcceleration`](https://www.electronjs.org/docs/latest/api/app#appdisablehardwareacceleration)
- [Microsoft Multimedia Class Scheduler Service](https://learn.microsoft.com/windows/win32/procthread/multimedia-class-scheduler-service)
- [Microsoft hardware-accelerated GPU scheduling](https://devblogs.microsoft.com/directx/hardware-accelerated-gpu-scheduling/)
- [Microsoft multiplane overlay support](https://learn.microsoft.com/windows-hardware/drivers/display/multiplane-overlay-support)
- [LatencyMon](https://www.resplendence.com/latencymon)
- [Claude Desktop visible-window GPU load report](https://github.com/anthropics/claude-code/issues/67928)
- [Claude Desktop high-refresh Windows performance report](https://github.com/anthropics/claude-code/issues/26302)
