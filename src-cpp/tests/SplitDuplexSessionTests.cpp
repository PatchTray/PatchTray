// Hardware-free tests for the one-full-duplex-device split session surface
// (WIN-10 structural refactor: the old two-device + FIFO design is gone). A
// fake juce::AudioIODeviceType hands out a fake juce::AudioIODevice that records
// every createDevice/open/start/stop/close call, and a counting
// juce::AudioIODeviceCallback observes the lifecycle the session drives. No
// audio hardware is required. The fake device types live in FakeAudioDevice.h
// (shared with ExclusiveCadenceProbeTests.cpp) and now route start()/stop()
// through the session's SEH guards; the lifecycle failures asserted below are
// the non-faulting logical paths (a structured driver fault additionally
// leaves the session fully closed — covered by the cadence probe suite).
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on, so
// it receives the same include dirs and compile definitions as production
// sources. TestMain.cpp calls patchtray_run_split_duplex_session_tests().

#include <array>
#include <cstdint>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>

#include "../src/engine/AudioEngineSplitDuplex.h"

#include "FakeAudioDevice.h"

namespace {

class TestFailure final : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

[[noreturn]] void fail(const char* expression, const char* file, int line,
                       const std::string& detail = {}) {
    std::ostringstream message;
    message << file << ':' << line << ": requirement failed: " << expression;
    if (!detail.empty()) message << " (" << detail << ')';
    throw TestFailure(message.str());
}

#define PT_REQUIRE(expression) \
    do { if (!(expression)) fail(#expression, __FILE__, __LINE__); } while (false)

#define PT_REQUIRE_DETAIL(expression, detail) \
    do { if (!(expression)) fail(#expression, __FILE__, __LINE__, (detail)); } while (false)

using patchtray::SplitDuplexOpenParams;
using patchtray::SplitDuplexSession;
using patchtray_test::CountingCallback;
using patchtray_test::FakeDevice;
using patchtray_test::FakeDeviceConfig;
using patchtray_test::FakeType;

SplitDuplexOpenParams make_params(juce::AudioIODeviceType* type,
                                  double rate = 48000.0, int buffer = 144,
                                  int in_ch = 2, int out_ch = 2) {
    SplitDuplexOpenParams params;
    params.device_type = type;
    params.capture_device_name = "Capture Token";
    params.render_device_name = "Render Token";
    params.capture_channels = in_ch;
    params.render_channels = out_ch;
    params.sample_rate = rate;
    params.buffer_size = buffer;
    return params;
}

// --- 01: one combined createDevice with exact render/capture tokens ------------
void test_01_one_combined_create_device() {
    FakeType type;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(make_params(&type)));
    // ONE combined device creation, render name as output, capture name as input.
    PT_REQUIRE(type.create_call_count == 1);
    PT_REQUIRE(type.last_output_name == "Render Token");
    PT_REQUIRE(type.last_input_name == "Capture Token");
    PT_REQUIRE(session.is_open());
    session.close();
    PT_REQUIRE(!session.is_open());
}

// --- 02: both masks + rate/buffer forwarded in one open ------------------------
void test_02_masks_and_format_forwarded_in_one_open() {
    FakeType type;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(make_params(&type, 48000.0, 144, 2, 4)));
    FakeDevice* device = type.last_created;
    PT_REQUIRE(device != nullptr);
    PT_REQUIRE(device->open_call_count == 1);  // ONE open call
    PT_REQUIRE(device->last_open_rate == 48000.0);
    PT_REQUIRE(device->last_open_buffer == 144);
    juce::BigInteger expect_in;   // 2 capture channels -> bits 0..1
    expect_in.setRange(0, 2, true);
    juce::BigInteger expect_out;  // 4 render channels -> bits 0..3
    expect_out.setRange(0, 4, true);
    PT_REQUIRE(device->last_open_in_mask == expect_in);
    PT_REQUIRE(device->last_open_out_mask == expect_out);
    session.close();
}

// --- 03: 0.0/0 forwarded unchanged; fake-selected actuals exposed --------------
void test_03_zero_request_forwarded_and_actuals_exposed() {
    FakeType type;
    type.config.actual_rate = 44100.0;
    type.config.actual_buffer = 256;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(make_params(&type, 0.0, 0)));
    FakeDevice* device = type.last_created;
    PT_REQUIRE(device != nullptr);
    // The session passes 0.0/0 straight through (JUCE selects the combined default).
    PT_REQUIRE(device->last_open_rate == 0.0);
    PT_REQUIRE(device->last_open_buffer == 0);
    // The fake-selected actuals are what the session getters expose.
    PT_REQUIRE(session.sample_rate() == 44100.0);
    PT_REQUIRE(session.block_frames() == 256);
    session.close();
}

// --- 04: one aboutToStart, duplex both directions, one stopped on close --------
void test_04_lifecycle_and_duplex_callback() {
    FakeType type;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(make_params(&type)));
    PT_REQUIRE(session.start());
    FakeDevice* device = type.last_created;
    PT_REQUIRE(device != nullptr);
    PT_REQUIRE(callback.about_to_start_count == 1);  // exactly one aboutToStart
    PT_REQUIRE(callback.last_start_device == device);
    // One duplex block carries BOTH directions in the single callback.
    device->pump_one_block(2, 2, 144);
    PT_REQUIRE(callback.io_count == 1);
    PT_REQUIRE(callback.last_num_in == 2);
    PT_REQUIRE(callback.last_num_out == 2);
    session.close();
    PT_REQUIRE(callback.stopped_count == 1);  // exactly one stopped on close
    PT_REQUIRE(!session.is_playing());
}

// --- 05: actual format/latency/mask getters ------------------------------------
void test_05_actual_format_latency_mask_getters() {
    FakeType type;
    type.config.actual_rate = 96000.0;
    type.config.actual_buffer = 512;
    type.config.actual_in_ch = 2;
    type.config.actual_out_ch = 6;
    type.config.in_latency = 111;
    type.config.out_latency = 222;
    type.config.initial_device_xrun_count = 3;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(make_params(&type)));
    PT_REQUIRE(session.is_open());
    PT_REQUIRE(!session.is_playing());  // opened but not started
    PT_REQUIRE(session.sample_rate() == 96000.0);
    PT_REQUIRE(session.block_frames() == 512);
    PT_REQUIRE(session.input_latency_samples() == 111);
    PT_REQUIRE(session.output_latency_samples() == 222);
    PT_REQUIRE(session.device_xrun_count() == 3);
    type.last_created->increment_device_xrun_count();
    PT_REQUIRE(session.device_xrun_count() == 4);
    PT_REQUIRE(session.active_input_channels().countNumberOfSetBits() == 2);
    PT_REQUIRE(session.active_output_channels().countNumberOfSetBits() == 6);
    session.close();
    PT_REQUIRE(session.device_xrun_count() == -1);
}

// --- 06: creation failure -> closed + error + no start -------------------------
void test_06_creation_failure() {
    FakeType type;
    type.fail_create = true;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(!session.open(make_params(&type)));
    PT_REQUIRE(type.create_call_count == 1);
    PT_REQUIRE(!session.is_open());
    PT_REQUIRE(session.last_error().isNotEmpty());
    // No device to start: start() fails safely without touching a callback.
    PT_REQUIRE(!session.start());
    PT_REQUIRE(!session.is_playing());
    PT_REQUIRE(callback.about_to_start_count == 0);
}

// --- 07: open failure -> closed/reset + no start -------------------------------
void test_07_open_failure() {
    FakeType type;
    type.config.fail_open = true;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(!session.open(make_params(&type)));
    PT_REQUIRE(!session.is_open());
    PT_REQUIRE(session.last_error().isNotEmpty());
    // The created device was reset: getters report nothing and start() is safe.
    PT_REQUIRE(session.sample_rate() == 0.0);
    PT_REQUIRE(session.block_frames() == 0);
    PT_REQUIRE(session.active_input_channels().countNumberOfSetBits() == 0);
    PT_REQUIRE(session.active_output_channels().countNumberOfSetBits() == 0);
    PT_REQUIRE(!session.start());
    PT_REQUIRE(callback.about_to_start_count == 0);
    // Recovery: a subsequent good open works (the session fully reset).
    type.config.fail_open = false;
    PT_REQUIRE(session.open(make_params(&type)));
    PT_REQUIRE(session.is_open());
    session.close();
}

// --- 08: start/isPlaying failure -> reported + safe close ----------------------
void test_08_start_failure() {
    FakeType type;
    type.config.fail_start = true;
    CountingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(make_params(&type)));
    PT_REQUIRE(session.is_open());
    PT_REQUIRE(!session.start());  // device does not report playing
    PT_REQUIRE(session.last_error().isNotEmpty());
    PT_REQUIRE(!session.is_playing());
    PT_REQUIRE(callback.about_to_start_count == 0);
    // A failed start still closes safely.
    session.close();
    PT_REQUIRE(!session.is_open());
}

struct NamedTest {
    const char* name;
    void (*function)();
};

}  // namespace

int patchtray_run_split_duplex_session_tests() {
    const std::array<NamedTest, 8> tests{{
        {"01 one combined createDevice with exact render/capture tokens",
         test_01_one_combined_create_device},
        {"02 both masks + rate/buffer forwarded in one open",
         test_02_masks_and_format_forwarded_in_one_open},
        {"03 0.0/0 forwarded unchanged; fake-selected actuals exposed",
         test_03_zero_request_forwarded_and_actuals_exposed},
        {"04 one aboutToStart, duplex both directions, one stopped on close",
         test_04_lifecycle_and_duplex_callback},
        {"05 actual format/latency/mask getters",
         test_05_actual_format_latency_mask_getters},
        {"06 creation failure -> closed + error + no start",
         test_06_creation_failure},
        {"07 open failure -> closed/reset + no start",
         test_07_open_failure},
        {"08 start/isPlaying failure -> reported + safe close",
         test_08_start_failure},
    }};

    int passed = 0;
    int failed = 0;
    for (const auto& test : tests) {
        std::cout << "[ RUN      ] " << test.name << '\n';
        try {
            test.function();
            ++passed;
            std::cout << "[       OK ] " << test.name << '\n';
        } catch (const TestFailure& error) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name << "\n  "
                      << error.what() << '\n';
        } catch (const std::exception& error) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name
                      << "\n  unexpected exception: " << error.what() << '\n';
        } catch (...) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name
                      << "\n  unexpected non-standard exception\n";
        }
    }
    std::cout << "[==========] " << tests.size()
              << " split duplex session cases: " << passed << " passed, "
              << failed << " failed\n";
    return failed == 0 ? 0 : 1;
}
