# Engine round trip

Native audit cases 50, 52, 55 and 56 in `src-cpp/tests/NativeTests.cpp` run the test gain plug-in
through PatchTray's own graph and device callback. They are off by default and print `SKIPPED`.

## Run it

Build the fixture with `run.ps1` and the native tests with `PATCHTRAY_BUILD_TESTS=ON`, then:

```powershell
$env:PATCHTRAY_TEST_GAIN_VST3 = '<fixture build>\fixtures\flat\PatchTrayTestGain.vst3'
& '<engine test build>\patchtray_engine_tests.exe'
Remove-Item Env:PATCHTRAY_TEST_GAIN_VST3
```

The path must be absolute and must name the single file, not the bundle. There is no test filter, so
the whole suite runs. A skipped case still exits 0: check that the audit summary says `0 skipped`.

To confirm which process loaded the plug-in, also set `PATCHTRAY_FIXTURE_TRACE` to a new file. Every
line should name `patchtray_engine_tests.exe`.

## What it checks

Every sample must match exactly, on both channels, including a short final block.

Case 50, state and bypass:

- A new document starts at the plug-in's default gain.
- A saved document restores its gain into a new instance. The same document applied as a live edit
  keeps the running instance and its unsaved gain.
- Bypass passes the input through. The bypass flag and the gain behind it survive saving and
  reopening, and turning bypass off brings the gain back.
- A document with no state, or an empty one, opens at the default gain even when it reuses the node
  ID and path of a running plug-in.

Case 52, saving right after a change:

- A gain changed while the plug-in is bypassed, or while audio is stopped, is in the saved document
  and comes back on reopening.
- The same holds while the callback runs, with each save directly after the change.

Case 55, reloading right after a change: the new instance has the changed gain, whether the plug-in
was bypassed, stopped or running.

Case 56, exporting the standalone plug-in's state while the callback runs: the export has the last
change.

A VST3 receives a parameter change only when it is processed, so reading its state must first deliver
the ones still waiting. The engine waits for the next callback, then sends one zero-length block to
each plug-in the callback skips. Cases 51, 53 and 54 need no fixture and always run. They check that
this never enters a plug-in that has faulted or that the callback may be using, including when the
stream stalls or a callback is stuck.

## Isolation

No audio device is opened, and the cases write no settings or presets. Before loading the file they
check the name and look for the fixture's own strings, so the variable cannot point the suite at an
installed plug-in. The plug-in runs inside the test process, so a crash in it ends the run.

## Not covered

- Real devices, preset files on disk, the plug-in picker, editor windows and licensing.
- Third-party plug-ins. These cases show that the test plug-in accepts a zero-length block, not that
  every plug-in does.
- Standalone changes made while audio is stopped. The export leaves them out, because only the
  callback knows whether that plug-in has faulted.
