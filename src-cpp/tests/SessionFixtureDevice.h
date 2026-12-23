#pragma once

// TEST ONLY. Built only with -DPATCHTRAY_SESSION_FIXTURE=ON (default OFF).
//
// Replaces the operating system's audio hardware with one microphone and two
// outputs that exist only in memory, so that a session test can run the complete
// production engine without opening, listing or changing anything on the user's
// machine. CMake also compiles this build without JUCE's WASAPI, DirectSound,
// ASIO and MIDI backends: there is no real device code left to reach by mistake.
//
// Only the endpoint scan and the JUCE device type are replaced. The catalog,
// probe, apply, validation, bridges, graph, plug-ins, meters and teardown are
// production code.
//
// Endpoints   Fixture Microphone (PatchTray Session Fixture)   container A
//             Fixture Speakers (PatchTray Session Fixture)     container A
//             Fixture Cable (PatchTray Cable)                  container B
// Catalog     three rows, all "wasapi_shared" ("Windows Audio"), in this order:
//               duplex        microphone and speakers, one shared clock
//               render_only   cable
//               duplex        "<microphone> + <cable>", an independent route
// Opening     microphone and speakers together, or any endpoint on its own.
//             Microphone and cable as one device is refused, because they do not
//             share a container; the engine has to join them with its bridge.
// Format      2 channels per endpoint, 48000 Hz, 256 samples; nothing else. As
//             with a real shared-mode device, another rate fails to open and
//             another buffer size is ignored, which the engine then rejects.
// Latency     256 samples in, 512 samples out
// Microphone  750 Hz sine, identical on both channels. Four whole cycles per
//             block, so every block is the same:
//               peak 0.25       (-12.04 dBFS)
//               RMS  0.1767767  (-15.05 dBFS)
//             A bridge resamples it, which can miss the crest of the sine by
//             about 0.1 percent. Allow 1 percent behind an independent route or
//             the headphone monitor.
// Output      kept in memory and overwritten by the next block; never played
// Clock       one thread per open device, all paced against the steady clock
// Xruns       always 0; -1 (not supported) for a device without an input
// MIDI        no inputs
//
// SINK TRACE. Set PATCHTRAY_TEST_SINK_TRACE to a file path to record what each
// output device received. Without it nothing is recorded. The file is appended
// to, one JSON object per line:
//
//   {"run":1,"sink":"cable","unix_ms":1766440000123,"peak_l":0.250000,"peak_r":0.250000}
//
//   run      counts recorded streams in this process, from 1. Each start of an
//            output device is a new run.
//   sink     "speakers" or "cable"
//   unix_ms  when the summary ended
//   peak_*   largest absolute sample since the previous summary of the run, or
//            null if a sample was NaN or infinite. Unused channels are 0.
//
// A summary covers 16 blocks (85.3 ms); the last one of a run may be shorter. A
// run is written in one piece when its device stops, so close the session before
// reading the file. Runs that overlap in time are not interleaved: group by
// "run", or sort by "unix_ms". A run keeps its first 8192 summaries (11.6
// minutes) and reports on stderr if it had to drop any.

#include <juce_audio_devices/juce_audio_devices.h>

namespace patchtray {

// Makes the fixture the only device type `manager` has. Call it before the
// manager is first used, because JUCE adds its own types only to an empty list.
void install_session_fixture(juce::AudioDeviceManager& manager);

}  // namespace patchtray
