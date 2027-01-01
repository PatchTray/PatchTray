// Hardware-free tests for the independent Windows Audio route: a separately
// selected input and output device on different clocks
// (docs/independent-device-routing-spec.md).
//
//   01-10  IndependentInputBridge with synthetic clocks: conversion quality,
//          drift, gaps, stalls, live format changes, and bounds.
//   11-19  IndependentDuplexDevice / SplitDuplexSession lifecycle with two fake
//          one-directional JUCE devices.
//   20-25  Route identity, catalog rows, apply validation, rollback, telemetry.
//   26-28  Telemetry sampling while sessions close, reopen, and restart.
//   29-31  Keeping the selected sample rate across automatic reconnects.
//   32-37  Applies, automatic recovery, Stop, and telemetry on two threads.
//   38-39  Keeping the selected buffer size across automatic reconnects.
//   40     Fade-in when a session goes live.
//   41-44  Waiting for the input without blocking, and failing closed.
//   45     The patched wait in JUCE's capture loop after merged wake-ups.
//   46-48  Outage counting, and late, bursty, and drifting callbacks.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on.
// TestMain.cpp calls patchtray_run_independent_route_tests().

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <functional>
#include <iostream>
#include <memory>
#include <random>
#include <sstream>
#include <stdexcept>
#include <stop_token>
#include <string>
#include <thread>
#include <tuple>
#include <unordered_map>
#include <utility>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

// Access control is relaxed locally, as in ApplyResultTests.cpp, so the tests
// can drive the transaction without production test seams.
#define private public
#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#undef private

#include "FakeAudioDevice.h"
#include "JsonUtils.h"
#include "SafetyLimits.h"
#include "WindowsEndpointIdentity.h"
#include "../src/engine/AudioEngineImpl.h"
#include "../src/engine/AudioEngineSplitDuplex.h"
#include "../src/engine/IndependentDuplexDevice.h"
#include "../src/engine/IndependentInputBridge.h"

namespace patchtray::engine_device {
std::vector<DeviceDescriptor> independent_route_descriptors(
    const std::vector<EndpointIdentity>& endpoints,
    const std::vector<EndpointPair>& pairs,
    const std::unordered_map<std::string, juce::String>& capture_tokens,
    const std::unordered_map<std::string, juce::String>& render_tokens);
}  // namespace patchtray::engine_device

namespace {

using namespace std::chrono_literals;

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

using patchtray::BridgeConfigResult;
using patchtray::BridgeFormat;
using patchtray::BridgeKernel;
using patchtray::BridgeLatencyProfile;
using patchtray::DeviceBackend;
using patchtray::EndpointRoute;
using patchtray::IndependentDuplexDevice;
using patchtray::IndependentInputBridge;
using patchtray::IndependentRouteStats;
using patchtray::SplitDuplexOpenParams;
using patchtray::SplitDuplexSession;
using patchtray::SplitSessionSlot;
using Impl = patchtray::AudioEngine::Impl;

constexpr double kPi = 3.14159265358979323846;

BridgeFormat make_format(double capture_rate, int capture_block,
                         double render_rate, int render_block,
                         BridgeLatencyProfile profile =
                             BridgeLatencyProfile::balanced) {
    BridgeFormat format;
    format.capture_rate = capture_rate;
    format.capture_block = capture_block;
    format.render_rate = render_rate;
    format.render_block = render_block;
    format.profile = profile;
    return format;
}

// --- Two synthetic clocks around one mono bridge ---------------------------------

// Fires capture and render callbacks in the order two physical clocks would.
// A block arrives once its last frame has been captured. No real time passes.
class ClockSim {
public:
    IndependentRouteStats stats;
    IndependentInputBridge bridge{stats};
    bool capture_enabled = true;
    bool render_enabled = true;
    std::vector<float>* record = nullptr;
    double max_fill_error_ms = 0.0;

    ClockSim(const BridgeFormat& format, double tone_hz, double capture_ppm = 0.0,
             double render_ppm = 0.0)
        : format_(format),
          tone_(tone_hz),
          capture_clock_(format.capture_rate * (1.0 + capture_ppm * 1.0e-6)),
          render_clock_(format.render_rate * (1.0 + render_ppm * 1.0e-6)),
          input_(static_cast<std::size_t>(format.capture_block)),
          output_(static_cast<std::size_t>(format.render_block)) {
        PT_REQUIRE(bridge.prepare(format, 1) == BridgeConfigResult::ok);
    }

    void run_until(double seconds) {
        for (;;) {
            const double capture_time =
                static_cast<double>(captures_ + 1) *
                static_cast<double>(format_.capture_block) / capture_clock_;
            const double render_time =
                (static_cast<double>(renders_) + 0.5) *
                static_cast<double>(format_.render_block) / render_clock_;
            if (std::min(capture_time, render_time) > seconds) return;
            if (capture_time <= render_time) {
                ++captures_;
                capture(capture_time);
            } else {
                ++renders_;
                if (render_enabled) render(render_time);
            }
        }
    }

    // Tone frequency at the output in cycles per rendered frame.
    [[nodiscard]] double output_frequency() const {
        return tone_ / format_.capture_rate *
               (format_.capture_rate / format_.render_rate) *
               (1.0 + stats.correction_ppm.load() * 1.0e-6);
    }

    [[nodiscard]] double fill_error_ms() const {
        return (stats.fill_frames.load() - stats.target_frames.load()) /
               format_.capture_rate * 1000.0;
    }

private:
    static std::uint64_t to_us(double seconds) {
        return static_cast<std::uint64_t>((seconds + 5.0) * 1.0e6);
    }

    void capture(double time) {
        for (std::size_t i = 0; i < input_.size(); ++i) {
            const double frame = static_cast<double>(captured_frames_ + i);
            input_[i] = static_cast<float>(
                0.5 * std::sin(2.0 * kPi * tone_ * frame / format_.capture_rate));
        }
        captured_frames_ += input_.size();
        if (!capture_enabled) return;
        const float* channels[] = {input_.data()};
        bridge.push(channels, 1, format_.capture_block, to_us(time));
    }

    void render(double time) {
        float* channels[] = {output_.data()};
        bridge.pull(channels, format_.render_block, to_us(time));
        if (stats.running.load()) {
            max_fill_error_ms =
                std::max(max_fill_error_ms, std::abs(fill_error_ms()));
        }
        if (record != nullptr) {
            record->insert(record->end(), output_.begin(), output_.end());
        }
    }

    BridgeFormat format_;
    double tone_;
    double capture_clock_;
    double render_clock_;
    std::uint64_t captures_ = 0;
    std::uint64_t renders_ = 0;
    std::uint64_t captured_frames_ = 0;
    std::vector<float> input_;
    std::vector<float> output_;
};

// Power left after removing the best-fitting tone, relative to that tone.
double residual_db(const std::vector<float>& samples, double cycles_per_frame) {
    double cc = 0.0, ss = 0.0, cs = 0.0, xc = 0.0, xs = 0.0;
    const auto angle = [&](std::size_t i) {
        return 2.0 * kPi * cycles_per_frame * static_cast<double>(i);
    };
    for (std::size_t i = 0; i < samples.size(); ++i) {
        const double c = std::cos(angle(i));
        const double s = std::sin(angle(i));
        cc += c * c;
        ss += s * s;
        cs += c * s;
        xc += samples[i] * c;
        xs += samples[i] * s;
    }
    const double determinant = cc * ss - cs * cs;
    const double a = (xc * ss - xs * cs) / determinant;
    const double b = (xs * cc - xc * cs) / determinant;
    double residual = 0.0;
    double signal = 0.0;
    for (std::size_t i = 0; i < samples.size(); ++i) {
        const double fitted = a * std::cos(angle(i)) + b * std::sin(angle(i));
        residual += (samples[i] - fitted) * (samples[i] - fitted);
        signal += fitted * fitted;
    }
    return 10.0 * std::log10((residual + 1.0e-30) / (signal + 1.0e-30));
}

double rms_db(const std::vector<float>& samples) {
    double sum = 0.0;
    for (const float value : samples) {
        sum += static_cast<double>(value) * static_cast<double>(value);
    }
    return 10.0 * std::log10(sum / static_cast<double>(samples.size()) + 1.0e-30);
}

// --- 01-10: bridge -----------------------------------------------------------------

void test_01_kernel_has_unity_gain_in_every_phase() {
    for (const double ratio : {0.5, 1.0, 44'100.0 / 48'000.0, 2.0, 4.0}) {
        const BridgeKernel kernel(ratio);
        PT_REQUIRE(kernel.taps() % 4 == 0);
        PT_REQUIRE(kernel.half() == BridgeKernel::half_for_ratio(ratio));
        for (int phase = 0; phase <= BridgeKernel::kPhases; ++phase) {
            double sum = 0.0;
            for (int tap = 0; tap < kernel.taps(); ++tap) {
                sum += kernel.row(phase)[tap];
            }
            PT_REQUIRE(std::abs(sum - 1.0) < 1.0e-5);
        }
    }
    // Decimation needs proportionally longer support to stay band-limited.
    PT_REQUIRE(BridgeKernel(4.0).half() >= 4 * BridgeKernel(1.0).half());
}

void test_02_unsupported_formats_are_rejected_not_clamped() {
    IndependentRouteStats stats;
    IndependentInputBridge bridge(stats);
    const auto prepare = [&](double cr, int cb, double rr, int rb,
                             BridgeLatencyProfile profile =
                                 BridgeLatencyProfile::balanced) {
        return bridge.prepare(make_format(cr, cb, rr, rb, profile), 2);
    };
    PT_REQUIRE(prepare(0.0, 480, 48'000.0, 480) ==
               BridgeConfigResult::unsupported_format);
    PT_REQUIRE(prepare(48'000.0, 480, 768'000.0, 480) ==
               BridgeConfigResult::unsupported_format);
    PT_REQUIRE(prepare(48'000.0, 0, 48'000.0, 480) ==
               BridgeConfigResult::unsupported_format);
    PT_REQUIRE(prepare(48'000.0, 480, 48'000.0, 8'193) ==
               BridgeConfigResult::unsupported_format);
    PT_REQUIRE(bridge.prepare(make_format(48'000.0, 480, 48'000.0, 480), 0) ==
               BridgeConfigResult::unsupported_format);
    // 4096 + 4096 frames at 48 kHz already exceed the 100 ms bound.
    PT_REQUIRE(prepare(48'000.0, 4'096, 48'000.0, 4'096) ==
               BridgeConfigResult::buffer_limit);

    PT_REQUIRE(prepare(48'000.0, 480, 48'000.0, 480) == BridgeConfigResult::ok);
    const double balanced = bridge.target_seconds();
    PT_REQUIRE(prepare(48'000.0, 480, 48'000.0, 480,
                       BridgeLatencyProfile::safe) == BridgeConfigResult::ok);
    PT_REQUIRE(balanced > 0.020 && balanced < 0.030);
    PT_REQUIRE(bridge.target_seconds() > 0.040);

    // An unprepared bridge is silent rather than undefined.
    IndependentInputBridge idle(stats);
    std::vector<float> block(64, 1.0f);
    float* output[] = {block.data()};
    const float* input[] = {block.data()};
    idle.push(input, 1, 64, 0);
    idle.pull(output, 64, 0);
}

void test_03_equal_clocks_are_transparent() {
    ClockSim sim(make_format(48'000.0, 480, 48'000.0, 480), 997.0);
    sim.run_until(2.0);
    std::vector<float> output;
    sim.record = &output;
    sim.run_until(3.0);
    PT_REQUIRE(sim.stats.prime_count.load() == 1);
    PT_REQUIRE(sim.stats.discontinuity_count() == 0);
    PT_REQUIRE(std::abs(sim.stats.correction_ppm.load()) < 1.0);
    const double residual = residual_db(output, sim.output_frequency());
    PT_REQUIRE_DETAIL(residual < -100.0, std::to_string(residual));
}

void test_04_rate_pairs_convert_cleanly() {
    struct Pair {
        double capture_rate;
        int capture_block;
        double render_rate;
        int render_block;
    };
    for (const auto& pair : {Pair{44'100.0, 441, 48'000.0, 480},
                             Pair{48'000.0, 480, 44'100.0, 441},
                             Pair{96'000.0, 960, 48'000.0, 480},
                             Pair{48'000.0, 480, 96'000.0, 960},
                             Pair{16'000.0, 160, 48'000.0, 480},
                             Pair{48'000.0, 480, 48'000.0, 1'056},
                             Pair{48'000.0, 480, 48'000.0, 144}}) {
        ClockSim sim(make_format(pair.capture_rate, pair.capture_block,
                                 pair.render_rate, pair.render_block),
                     997.0);
        sim.run_until(1.0);
        std::vector<float> output;
        sim.record = &output;
        sim.run_until(1.5);
        const auto label = std::to_string(pair.capture_rate) + " -> " +
                           std::to_string(pair.render_rate) + " / " +
                           std::to_string(pair.render_block);
        PT_REQUIRE_DETAIL(sim.stats.prime_count.load() == 1, label);
        PT_REQUIRE_DETAIL(sim.stats.discontinuity_count() == 0, label);
        const double residual = residual_db(output, sim.output_frequency());
        PT_REQUIRE_DETAIL(residual < -80.0,
                          label + ": " + std::to_string(residual));
    }

    // A 30 kHz capture tone has no place in a 48 kHz graph. It must vanish
    // rather than fold down to 18 kHz.
    ClockSim alias(make_format(96'000.0, 960, 48'000.0, 480), 30'000.0);
    alias.run_until(1.0);
    std::vector<float> output;
    alias.record = &output;
    alias.run_until(1.5);
    PT_REQUIRE(alias.stats.running.load());
    PT_REQUIRE_DETAIL(rms_db(output) < -90.0, std::to_string(rms_db(output)));
}

void test_05_opposed_clock_drift_is_absorbed() {
    // Both endpoints report 48 kHz, but one crystal is fast and one is slow.
    for (const double ppm : {500.0, -500.0}) {
        ClockSim sim(make_format(48'000.0, 480, 48'000.0, 480), 997.0, ppm, -ppm);
        sim.run_until(40.0);
        const double expected =
            ((1.0 + ppm * 1.0e-6) / (1.0 - ppm * 1.0e-6) - 1.0) * 1.0e6;
        const double actual = sim.stats.correction_ppm.load();
        // The sign matters: a fast capture clock needs faster consumption.
        PT_REQUIRE_DETAIL(std::abs(actual - expected) < 10.0,
                          std::to_string(actual));
        PT_REQUIRE(sim.stats.prime_count.load() == 1);
        PT_REQUIRE(sim.stats.discontinuity_count() == 0);
        PT_REQUIRE_DETAIL(std::abs(sim.fill_error_ms()) < 0.2,
                          std::to_string(sim.fill_error_ms()));
        // Well inside the 5 ms scheduling margin even while converging.
        PT_REQUIRE_DETAIL(sim.max_fill_error_ms < 3.0,
                          std::to_string(sim.max_fill_error_ms));
    }
}

void test_06_capture_gap_is_silent_counted_once_and_recovers() {
    ClockSim sim(make_format(48'000.0, 480, 48'000.0, 480), 997.0);
    sim.run_until(1.0);
    sim.capture_enabled = false;
    sim.run_until(1.2);
    PT_REQUIRE(!sim.stats.running.load());
    PT_REQUIRE(sim.stats.underrun_count.load() == 1);
    std::vector<float> gap;
    sim.record = &gap;
    sim.run_until(1.5);
    PT_REQUIRE(std::all_of(gap.begin(), gap.end(),
                           [](float value) { return value == 0.0f; }));
    PT_REQUIRE(sim.stats.underrun_count.load() == 1);

    sim.record = nullptr;
    sim.capture_enabled = true;
    sim.run_until(2.0);
    std::vector<float> output;
    sim.record = &output;
    sim.run_until(2.5);
    PT_REQUIRE(sim.stats.running.load());
    PT_REQUIRE(sim.stats.prime_count.load() == 2);
    PT_REQUIRE(sim.stats.underrun_count.load() == 1);
    PT_REQUIRE(residual_db(output, sim.output_frequency()) < -80.0);
}

void test_07_render_stall_never_accumulates_latency() {
    // Short stall: the ring still holds the audio, but it is now too old.
    ClockSim brief(make_format(48'000.0, 480, 48'000.0, 480), 997.0);
    brief.run_until(1.0);
    brief.render_enabled = false;
    brief.run_until(1.1);
    brief.render_enabled = true;
    brief.run_until(2.0);
    PT_REQUIRE(brief.stats.recenter_count.load() == 1);
    PT_REQUIRE(brief.stats.overflow_count.load() == 0);
    PT_REQUIRE(brief.stats.prime_count.load() == 2);
    PT_REQUIRE(std::abs(brief.fill_error_ms()) < 0.5);

    // Long stall: the bounded ring fills and new blocks are dropped.
    ClockSim longer(make_format(48'000.0, 480, 48'000.0, 480), 997.0);
    longer.run_until(1.0);
    longer.render_enabled = false;
    longer.run_until(2.0);
    PT_REQUIRE(longer.stats.overflow_count.load() == 1);
    longer.render_enabled = true;
    longer.run_until(3.0);
    PT_REQUIRE(longer.stats.running.load());
    PT_REQUIRE(longer.stats.prime_count.load() == 2);
    PT_REQUIRE(std::abs(longer.fill_error_ms()) < 0.5);
}

void test_08_live_format_change_never_replays_old_audio() {
    IndependentRouteStats stats;
    IndependentInputBridge bridge(stats);
    PT_REQUIRE(bridge.prepare(make_format(48'000.0, 480, 48'000.0, 480), 1) ==
               BridgeConfigResult::ok);
    std::uint64_t now = 1'000'000;
    std::vector<float> output(480);
    float* outputs[] = {output.data()};
    const auto step = [&](float value, int frames) {
        const std::vector<float> block(static_cast<std::size_t>(frames), value);
        const float* inputs[] = {block.data()};
        now += 5'000;
        bridge.push(inputs, 1, frames, now);
        now += 5'000;
        bridge.pull(outputs, 480, now);
    };
    for (int i = 0; i < 20; ++i) step(0.5f, 480);
    PT_REQUIRE(stats.running.load());
    PT_REQUIRE(std::abs(output.back() - 0.5f) < 1.0e-4f);

    // The capture endpoint moves to 44.1 kHz and now delivers another signal.
    PT_REQUIRE(bridge.reconfigure(make_format(44'100.0, 441, 48'000.0, 480)) ==
               BridgeConfigResult::ok);
    PT_REQUIRE(stats.capture_rate_hz.load() == 44'100.0);
    for (int i = 0; i < 20; ++i) {
        step(-0.25f, 441);
        for (const float value : output) PT_REQUIRE(value <= 1.0e-5f);
    }
    PT_REQUIRE(stats.running.load());
    PT_REQUIRE(stats.prime_count.load() == 2);
    PT_REQUIRE(std::abs(output.back() + 0.25f) < 1.0e-4f);
}

void test_09_live_changes_are_bounded_by_the_allocation() {
    IndependentRouteStats stats;
    IndependentInputBridge bridge(stats);
    const auto base = make_format(48'000.0, 480, 48'000.0, 480);
    PT_REQUIRE(bridge.reconfigure(base) == BridgeConfigResult::capacity_exceeded);
    PT_REQUIRE(bridge.prepare(base, 1) == BridgeConfigResult::ok);
    PT_REQUIRE(bridge.reconfigure(make_format(384'000.0, 3'840, 48'000.0, 480,
                                              BridgeLatencyProfile::safe)) ==
               BridgeConfigResult::capacity_exceeded);
    // A refused change leaves the published format alone.
    PT_REQUIRE(bridge.format() == base);

    for (std::size_t i = 1; i < patchtray::bridge_limits::kMaximumEpochs; ++i) {
        PT_REQUIRE(bridge.reconfigure(base) == BridgeConfigResult::ok);
    }
    PT_REQUIRE(bridge.reconfigure(base) == BridgeConfigResult::capacity_exceeded);
}

void test_10_channels_stay_separate_and_missing_ones_are_silent() {
    IndependentRouteStats stats;
    IndependentInputBridge bridge(stats);
    PT_REQUIRE(bridge.prepare(make_format(48'000.0, 480, 48'000.0, 480), 3) ==
               BridgeConfigResult::ok);
    const std::vector<float> left(480, 0.5f);
    const std::vector<float> right(480, -0.25f);
    const float* inputs[] = {left.data(), right.data()};
    std::array<std::vector<float>, 3> output;
    for (auto& channel : output) channel.assign(480, 1.0f);
    float* outputs[] = {output[0].data(), output[1].data(), output[2].data()};
    std::uint64_t now = 1'000'000;
    for (int i = 0; i < 20; ++i) {
        bridge.push(inputs, 2, 480, now += 5'000);
        bridge.pull(outputs, 480, now += 5'000);
    }
    PT_REQUIRE(std::abs(output[0].back() - 0.5f) < 1.0e-4f);
    PT_REQUIRE(std::abs(output[1].back() + 0.25f) < 1.0e-4f);
    PT_REQUIRE(output[2].back() == 0.0f);
}

// --- Fake one-directional devices -------------------------------------------------------

struct EndpointConfig {
    double rate = 48'000.0;
    int block = 480;
    int channels = 2;
    int latency = 600;
    bool fail_create = false;
    bool fail_open = false;
    bool fail_start = false;
    bool fault_start = false;
    double refused_rate = 0.0;  // advertised, but open() rejects it
};

class EndpointType;

// Models a JUCE WASAPI shared device opened in one direction only.
class EndpointDevice final : public juce::AudioIODevice {
public:
    EndpointDevice(EndpointType& owner, const EndpointConfig& config,
                   bool is_input, const juce::String& name)
        : juce::AudioIODevice(name, "Windows Audio"),
          owner_(owner),
          config_(config),
          is_input_(is_input) {}
    ~EndpointDevice() override;

    double requested_rate = -1.0;
    int requested_buffer = -1;
    int xruns = 0;

    // One callback with a constant input value.
    void pump(float value = 0.0f) {
        if (!playing_) return;
        const auto frames = static_cast<std::size_t>(config_.block);
        std::vector<std::vector<float>> data(
            static_cast<std::size_t>(config_.channels),
            std::vector<float>(frames, value));
        std::vector<const float*> reads;
        std::vector<float*> writes;
        for (auto& channel : data) {
            reads.push_back(channel.data());
            writes.push_back(channel.data());
        }
        callback_->audioDeviceIOCallbackWithContext(
            is_input_ ? reads.data() : nullptr, is_input_ ? config_.channels : 0,
            is_input_ ? nullptr : writes.data(),
            is_input_ ? 0 : config_.channels, config_.block, {});
    }

    // JUCE reopens a device in place when its endpoint format changes: the same
    // callback object sees stopped(), then aboutToStart() at the new format.
    void restart(double rate, int block, int channels) {
        auto* callback = callback_;
        stop();
        config_.rate = rate;
        config_.block = block;
        config_.channels = channels;
        rate_ = rate;
        start(callback);
    }

    juce::StringArray getOutputChannelNames() override { return names(!is_input_); }
    juce::StringArray getInputChannelNames() override { return names(is_input_); }
    juce::Array<double> getAvailableSampleRates() override {
        return {44'100.0, 48'000.0};
    }
    juce::Array<int> getAvailableBufferSizes() override { return {config_.block}; }
    int getDefaultBufferSize() override { return config_.block; }
    juce::String open(const juce::BigInteger& inputs,
                      const juce::BigInteger& outputs, double rate,
                      int buffer) override {
        requested_rate = rate;
        requested_buffer = buffer;
        requested_ = is_input_ ? inputs : outputs;
        if (config_.fail_open) return "fake endpoint refused";
        if (rate > 0.0 && rate == config_.refused_rate) return "fake rate refused";
        rate_ = rate > 0.0 ? rate : config_.rate;
        open_ = true;
        return {};
    }
    void close() override {
        stop();
        open_ = false;
    }
    bool isOpen() override { return open_; }
    void start(juce::AudioIODeviceCallback* callback) override {
        if (!open_ || config_.fail_start) return;
#if defined(_WIN32)
        if (config_.fault_start) RaiseException(0xE0000003u, 0, 0, nullptr);
#else
        if (config_.fault_start) return;
#endif
        callback->audioDeviceAboutToStart(this);
        callback_ = callback;
        playing_ = true;
    }
    void stop() override {
        if (!std::exchange(playing_, false)) return;
        callback_->audioDeviceStopped();
    }
    bool isPlaying() override { return playing_; }
    juce::String getLastError() override { return {}; }
    int getCurrentBufferSizeSamples() override { return config_.block; }
    double getCurrentSampleRate() override { return rate_; }
    int getCurrentBitDepth() override { return 32; }
    juce::BigInteger getActiveOutputChannels() const override {
        return is_input_ ? juce::BigInteger{} : active();
    }
    juce::BigInteger getActiveInputChannels() const override {
        return is_input_ ? active() : juce::BigInteger{};
    }
    int getOutputLatencyInSamples() override {
        return is_input_ ? 0 : config_.latency;
    }
    int getInputLatencyInSamples() override {
        return is_input_ ? config_.latency : 0;
    }
    int getXRunCount() const noexcept override { return is_input_ ? xruns : -1; }

private:
    // Like JUCE, silently drops requested channels the endpoint does not have.
    [[nodiscard]] juce::BigInteger active() const {
        juce::BigInteger mask;
        for (int channel = 0; channel < config_.channels; ++channel) {
            if (requested_[channel]) mask.setBit(channel);
        }
        return mask;
    }
    [[nodiscard]] juce::StringArray names(bool present) const {
        juce::StringArray out;
        for (int channel = 0; present && channel < config_.channels; ++channel) {
            out.add("Channel " + juce::String(channel + 1));
        }
        return out;
    }

    EndpointType& owner_;
    EndpointConfig config_;
    bool is_input_;
    double rate_ = 0.0;
    bool open_ = false;
    bool playing_ = false;
    juce::BigInteger requested_;
    juce::AudioIODeviceCallback* callback_ = nullptr;
};

class EndpointType final : public juce::AudioIODeviceType {
public:
    explicit EndpointType(const juce::String& name = "Windows Audio")
        : juce::AudioIODeviceType(name) {}

    EndpointConfig capture_config;
    EndpointConfig render_config;
    EndpointDevice* capture = nullptr;  // non-owning; null once destroyed
    EndpointDevice* render = nullptr;
    std::vector<std::pair<juce::String, juce::String>> created;  // out, in
    int live_devices = 0;

    void scanForDevices() override {}
    juce::StringArray getDeviceNames(bool input) const override {
        return {input ? "Mic" : "Headphones"};
    }
    int getDefaultDeviceIndex(bool) const override { return 0; }
    int getIndexOfDevice(juce::AudioIODevice*, bool) const override { return 0; }
    bool hasSeparateInputsAndOutputs() const override { return true; }
    juce::AudioIODevice* createDevice(const juce::String& output,
                                      const juce::String& input) override {
        created.emplace_back(output, input);
        const bool is_input = input.isNotEmpty();
        const auto& config = is_input ? capture_config : render_config;
        if (config.fail_create) return nullptr;
        auto* device =
            new EndpointDevice(*this, config, is_input, is_input ? input : output);
        (is_input ? capture : render) = device;
        ++live_devices;
        return device;
    }
};

EndpointDevice::~EndpointDevice() {
    if (owner_.capture == this) owner_.capture = nullptr;
    if (owner_.render == this) owner_.render = nullptr;
    --owner_.live_devices;
}

class RecordingCallback final : public juce::AudioIODeviceCallback {
public:
    int starts = 0;
    int stops = 0;
    int blocks = 0;
    int inputs = -1;
    int outputs = -1;
    double start_rate = 0.0;
    int start_block = 0;
    float last_input = 0.0f;
    bool input_missing = false;
    juce::AudioIODevice* device = nullptr;

    void audioDeviceAboutToStart(juce::AudioIODevice* started) override {
        ++starts;
        device = started;
        start_rate = started->getCurrentSampleRate();
        start_block = started->getCurrentBufferSizeSamples();
    }
    void audioDeviceStopped() override { ++stops; }
    void audioDeviceIOCallbackWithContext(
        const float* const* input, int input_channels, float* const*,
        int output_channels, int frames,
        const juce::AudioIODeviceCallbackContext&) override {
        ++blocks;
        inputs = input_channels;
        outputs = output_channels;
        input_missing = input_channels < 1 || input[0] == nullptr;
        last_input = input_missing ? 0.0f : input[0][frames - 1];
    }
};

SplitDuplexOpenParams independent_params(EndpointType& type) {
    SplitDuplexOpenParams params;
    params.device_type = &type;
    params.capture_device_name = "Mic";
    params.render_device_name = "Headphones";
    params.independent = true;
    return params;
}

// Fills the bridge past its target, then renders one block. The 10 ms fade-in
// ends with that block, so its last frame carries the full input value. One
// block always fits, however long the test process is descheduled in between.
void pump_route(EndpointType& type, float value, int captures = 6) {
    for (int i = 0; i < captures; ++i) type.capture->pump(value);
    type.render->pump();
}

// --- 11-19: composite device and session ------------------------------------------------

void test_11_opens_two_exact_one_directional_devices() {
    EndpointType type;
    type.capture_config.rate = 44'100.0;
    type.capture_config.block = 441;
    type.capture_config.channels = 1;  // mono USB microphone
    RecordingCallback callback;
    SplitDuplexSession session(callback);
    auto params = independent_params(type);
    params.sample_rate = 48'000.0;
    PT_REQUIRE_DETAIL(session.open(params), session.last_error().toStdString());
    PT_REQUIRE(session.is_independent());

    PT_REQUIRE(type.created.size() == 2);
    PT_REQUIRE(type.created[0].first == "Headphones");
    PT_REQUIRE(type.created[0].second.isEmpty());
    PT_REQUIRE(type.created[1].first.isEmpty());
    PT_REQUIRE(type.created[1].second == "Mic");
    // The requested rate belongs to the output; the input stays native.
    PT_REQUIRE(type.render->requested_rate == 48'000.0);
    PT_REQUIRE(type.capture->requested_rate == 0.0);
    PT_REQUIRE(type.capture->requested_buffer == 0);

    PT_REQUIRE(session.sample_rate() == 48'000.0);
    PT_REQUIRE(session.block_frames() == 480);
    PT_REQUIRE(session.active_input_channels().countNumberOfSetBits() == 1);
    PT_REQUIRE(session.active_output_channels().countNumberOfSetBits() == 2);
    PT_REQUIRE(session.route_stats().capture_rate_hz.load() == 44'100.0);
    // Reported input latency includes the bridge (over 20 ms at 48 kHz).
    PT_REQUIRE(session.input_latency_samples() > 960);
    // JUCE may be rebuilding the capture device, so its counter is published by
    // the capture callback and never read directly.
    PT_REQUIRE(session.start());
    type.capture->xruns = 3;
    PT_REQUIRE(session.device_xrun_count() == 0);
    type.capture->pump();
    PT_REQUIRE(session.device_xrun_count() == 3);

    session.close();
    PT_REQUIRE(type.live_devices == 0);
    PT_REQUIRE(!session.is_independent());
}

void test_12_engine_sees_one_device_and_one_callback() {
    EndpointType type;
    RecordingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(independent_params(type)));
    PT_REQUIRE(callback.starts == 0);
    PT_REQUIRE(session.start());
    PT_REQUIRE(session.is_playing());
    PT_REQUIRE(callback.starts == 1);
    PT_REQUIRE(callback.device != type.capture && callback.device != type.render);
    PT_REQUIRE(callback.start_rate == 48'000.0 && callback.start_block == 480);

    // Capture callbacks never run the engine.
    PT_REQUIRE(session.awaiting_input());
    for (int i = 0; i < 6; ++i) type.capture->pump(0.5f);
    PT_REQUIRE(callback.blocks == 0);
    type.render->pump();
    PT_REQUIRE(callback.blocks == 1);
    PT_REQUIRE(callback.inputs == 2 && callback.outputs == 2);
    PT_REQUIRE_DETAIL(std::abs(callback.last_input - 0.5f) < 1.0e-3f,
                      std::to_string(callback.last_input));
    PT_REQUIRE(!session.awaiting_input());

    session.close();
    PT_REQUIRE(callback.stops == 1);
    PT_REQUIRE(!session.is_playing());
    PT_REQUIRE(type.live_devices == 0);
}

void test_13_any_endpoint_failure_closes_both() {
    struct Case {
        const char* role;
        std::function<void(EndpointType&)> arrange;
        bool opens;
    };
    const std::vector<Case> cases{
        {"input", [](auto& t) { t.capture_config.fail_create = true; }, false},
        {"output", [](auto& t) { t.render_config.fail_create = true; }, false},
        {"input", [](auto& t) { t.capture_config.fail_open = true; }, false},
        {"output", [](auto& t) { t.render_config.fail_open = true; }, false},
        {"input", [](auto& t) { t.capture_config.channels = 0; }, false},
        {"input", [](auto& t) { t.capture_config.fail_start = true; }, true},
        {"output", [](auto& t) { t.render_config.fail_start = true; }, true},
        {"input", [](auto& t) { t.capture_config.fault_start = true; }, true},
        {"output", [](auto& t) { t.render_config.fault_start = true; }, true},
    };
    for (std::size_t index = 0; index < cases.size(); ++index) {
        const auto& item = cases[index];
        const auto label = "case " + std::to_string(index);
        EndpointType type;
        item.arrange(type);
        RecordingCallback callback;
        SplitDuplexSession session(callback);
        PT_REQUIRE_DETAIL(session.open(independent_params(type)) == item.opens,
                          label);
        if (item.opens) PT_REQUIRE_DETAIL(!session.start(), label);
        PT_REQUIRE_DETAIL(session.last_error().startsWith(item.role),
                          label + ": " + session.last_error().toStdString());
        PT_REQUIRE_DETAIL(!session.route_format_rejected(), label);
        PT_REQUIRE_DETAIL(!session.is_playing(), label);
        PT_REQUIRE_DETAIL(callback.blocks == 0, label);
        session.close();
        PT_REQUIRE_DETAIL(type.live_devices == 0, label);
        // No attempt with another device or as a paired duplex device.
        for (const auto& [output, input] : type.created) {
            PT_REQUIRE_DETAIL((output == "Headphones" && input.isEmpty()) ||
                                  (output.isEmpty() && input == "Mic"),
                              label);
        }
        PT_REQUIRE_DETAIL(type.created.size() <= 2, label);
    }
}

void test_14_uncombinable_formats_are_not_retryable() {
    EndpointType type;
    type.capture_config.block = 8'192;
    RecordingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(!session.open(independent_params(type)));
    PT_REQUIRE(session.route_format_rejected());
    PT_REQUIRE(type.live_devices == 0);
}

void test_15_silent_input_device_is_reported() {
    EndpointType type;
    IndependentRouteStats stats;
    RecordingCallback callback;  // outlives the device that calls it
    juce::String error;
    auto device = IndependentDuplexDevice::create(
        type, "Mic", "Headphones", BridgeLatencyProfile::balanced, stats, error);
    PT_REQUIRE(device != nullptr);
    juce::BigInteger stereo;
    stereo.setRange(0, 2, true);
    PT_REQUIRE(device->open(stereo, stereo, 0.0, 0).isEmpty());
    device->start(&callback);
    PT_REQUIRE(device->isPlaying());
    // Age the last capture callback instead of sleeping.
    stats.last_capture_ms.fetch_sub(IndependentDuplexDevice::kCaptureTimeoutMs +
                                    50);
    PT_REQUIRE(type.capture->isPlaying() && type.render->isPlaying());
    PT_REQUIRE(!device->isPlaying());
    type.capture->pump();
    PT_REQUIRE(device->isPlaying());
    type.render->stop();
    PT_REQUIRE(!device->isPlaying());
    PT_REQUIRE(callback.stops == 1);
}

void test_16_input_restart_at_a_new_rate_keeps_the_session() {
    EndpointType type;
    RecordingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(independent_params(type)));
    PT_REQUIRE(session.start());
    pump_route(type, 0.5f);
    PT_REQUIRE(callback.last_input > 0.4f);

    type.capture->restart(44'100.0, 441, 2);
    PT_REQUIRE(session.is_playing());
    PT_REQUIRE(session.route_stats().capture_restart_count.load() == 1);
    PT_REQUIRE(session.route_stats().capture_rate_hz.load() == 44'100.0);
    // The output keeps running, so the engine is not restarted.
    PT_REQUIRE(callback.starts == 1 && callback.stops == 0);
    type.render->pump();
    PT_REQUIRE(callback.last_input == 0.0f);
    pump_route(type, -0.25f);
    PT_REQUIRE_DETAIL(std::abs(callback.last_input + 0.25f) < 1.0e-3f,
                      std::to_string(callback.last_input));
    session.close();
}

void test_17_input_channel_change_forces_a_reopen() {
    EndpointType type;
    RecordingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(independent_params(type)));
    PT_REQUIRE(session.start());
    pump_route(type, 0.5f);
    // The graph was compiled for two inputs. Continuing would misroute audio.
    type.capture->restart(48'000.0, 480, 1);
    PT_REQUIRE(!session.is_playing());
    pump_route(type, 0.5f);
    PT_REQUIRE(callback.input_missing);
    session.close();
    PT_REQUIRE(type.live_devices == 0);
}

void test_18_output_restart_uses_the_normal_engine_lifecycle() {
    EndpointType type;
    RecordingCallback callback;
    SplitDuplexSession session(callback);
    PT_REQUIRE(session.open(independent_params(type)));
    PT_REQUIRE(session.start());
    pump_route(type, 0.5f);
    type.render->restart(96'000.0, 960, 2);
    PT_REQUIRE(callback.stops == 1 && callback.starts == 2);
    PT_REQUIRE(callback.start_rate == 96'000.0 && callback.start_block == 960);
    PT_REQUIRE(session.route_stats().render_rate_hz.load() == 96'000.0);
    PT_REQUIRE(session.is_playing());
    pump_route(type, 0.25f, 8);
    PT_REQUIRE_DETAIL(std::abs(callback.last_input - 0.25f) < 1.0e-3f,
                      std::to_string(callback.last_input));
    session.close();
}

void test_19_paired_sessions_are_unchanged() {
    EndpointType type;
    RecordingCallback callback;
    SplitDuplexSession session(callback);
    auto params = independent_params(type);
    params.independent = false;
    // The fake is one-directional, so a paired open cannot succeed. What matters
    // is that it made one combined request and never fell back to two devices.
    PT_REQUIRE(!session.open(params));
    PT_REQUIRE(type.created.size() == 1);
    PT_REQUIRE(type.created[0].first == "Headphones");
    PT_REQUIRE(type.created[0].second == "Mic");
    PT_REQUIRE(!session.is_independent());
    PT_REQUIRE(!session.awaiting_input());
}

// --- 20-25: identity, catalog, transaction, telemetry ---------------------------------------

const std::string kMicId = "{0.0.1.00000000}.{mic}";
const std::string kPhonesId = "{0.0.0.00000000}.{phones}";
const std::string kSpeakersId = "{0.0.0.00000000}.{speakers}";

void test_20_route_identity_is_stable_and_fail_closed() {
    using patchtray::classify_endpoint_route;
    using patchtray::independent_route_container_id;
    const auto id = independent_route_container_id(kMicId, kPhonesId);
    PT_REQUIRE(id.rfind("independent-route-v1:sha256:", 0) == 0);
    PT_REQUIRE(id == independent_route_container_id(kMicId, kPhonesId));
    PT_REQUIRE(id != independent_route_container_id(kPhonesId, kMicId));
    PT_REQUIRE(id != independent_route_container_id(kMicId, kSpeakersId));
    // Length-prefixed fields: moving a character between IDs changes the hash.
    PT_REQUIRE(independent_route_container_id("ab", "c") !=
               independent_route_container_id("a", "bc"));
    // It can never pass the same-container check of the paired path.
    PT_REQUIRE(patchtray::normalize_guid_string(id).empty());

    constexpr auto shared = DeviceBackend::wasapi_shared;
    PT_REQUIRE(classify_endpoint_route(shared, kMicId, kPhonesId, id) ==
               EndpointRoute::independent);
    PT_REQUIRE(classify_endpoint_route(shared, kMicId, kSpeakersId, id) ==
               EndpointRoute::invalid);
    PT_REQUIRE(classify_endpoint_route(shared, "", kPhonesId, id) ==
               EndpointRoute::invalid);
    PT_REQUIRE(classify_endpoint_route(shared, kMicId, kPhonesId,
                                       "independent-route-v1:") ==
               EndpointRoute::invalid);
    for (const auto backend :
         {DeviceBackend::wasapi_exclusive, DeviceBackend::wasapi_low_latency,
          DeviceBackend::direct_sound}) {
        PT_REQUIRE(classify_endpoint_route(backend, kMicId, kPhonesId, id) ==
                   EndpointRoute::invalid);
    }
    PT_REQUIRE(classify_endpoint_route(
                   shared, kMicId, kPhonesId,
                   "{33333333-3333-3333-3333-333333333333}") ==
               EndpointRoute::paired);
    PT_REQUIRE(classify_endpoint_route(DeviceBackend::asio, "", "", "") ==
               EndpointRoute::paired);
}

void test_21_catalog_offers_every_cross_container_pair_once() {
    const auto endpoint = [](const char* id, bool capture, const char* name,
                             const char* container) {
        patchtray::EndpointIdentity out;
        out.endpoint_id = id;
        out.direction = capture ? patchtray::EndpointDirection::capture
                                : patchtray::EndpointDirection::render;
        out.friendly_name = name;
        out.container_id = container;
        return out;
    };
    const char* headset = "{11111111-1111-1111-1111-111111111111}";
    const std::vector<patchtray::EndpointIdentity> endpoints{
        endpoint("mic", true, "USB Mic",
                 "{22222222-2222-2222-2222-222222222222}"),
        endpoint("headset-in", true, "Headset Mic", headset),
        endpoint("headset-out", false, "Headset", headset),
        // No container at all: still selectable by endpoint identity.
        endpoint("speakers", false, "Speakers", ""),
        endpoint("unresolved", false, "Unresolved", ""),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    const std::unordered_map<std::string, juce::String> capture_tokens{
        {"mic", "USB Mic"}, {"headset-in", "Headset Mic"}};
    const std::unordered_map<std::string, juce::String> render_tokens{
        {"headset-out", "Headset"}, {"speakers", "Speakers (2)"}};
    const auto rows = patchtray::engine_device::independent_route_descriptors(
        endpoints, pairs, capture_tokens, render_tokens);

    std::vector<std::string> found;
    for (const auto& row : rows) {
        found.push_back(row.input_endpoint_id + ">" + row.output_endpoint_id);
        PT_REQUIRE(row.backend == DeviceBackend::wasapi_shared);
        PT_REQUIRE(row.juce_type_name == "Windows Audio");
        PT_REQUIRE(row.duplex && row.unavailable_reason.empty());
        PT_REQUIRE(patchtray::classify_endpoint_route(
                       row.backend, row.input_endpoint_id,
                       row.output_endpoint_id, row.container_id) ==
                   EndpointRoute::independent);
        // The ID Rust computes from the same five fields.
        PT_REQUIRE(row.catalog_id ==
                   patchtray::split_catalog_id(
                       "wasapi_shared", "Windows Audio", row.input_endpoint_id,
                       row.output_endpoint_id, row.container_id));
    }
    // The headset pair is already offered as a real same-container device.
    const std::vector<std::string> expected{"mic>headset-out", "mic>speakers",
                                            "headset-in>speakers"};
    PT_REQUIRE(found == expected);
    PT_REQUIRE(rows[1].display_name == "USB Mic + Speakers");
    PT_REQUIRE(rows[1].output_endpoint_name == "Speakers (2)");

    const auto json = juce::JSON::parse(
        juce::String(patchtray::device_catalog_json(7, rows)));
    const auto* list = json["descriptors"].getArray();
    PT_REQUIRE(list != nullptr && list->size() == 3);
    PT_REQUIRE((*list)[0]["container_id"].toString().toStdString() ==
               rows[0].container_id);
    PT_REQUIRE(static_cast<bool>((*list)[0]["duplex"]));
}

struct RouteRequest {
    std::string input = kMicId;
    std::string output = kPhonesId;
    std::string container =
        patchtray::independent_route_container_id(kMicId, kPhonesId);
    std::string backend = "wasapi_shared";
    std::string type_name = "Windows Audio";
    std::string profile = "null";  // raw JSON
    std::string rate = "null";     // raw JSON
    std::string buffer = "null";   // raw JSON
    bool auto_reconnect = true;
};

std::string apply_payload(const RouteRequest& request) {
    return R"({"device":{"backend":")" + request.backend +
           R"(","juce_type_name":")" + request.type_name +
           R"(","display_name":"Mic + )" + request.output +
           R"(","input_endpoint_id":")" + request.input +
           R"(","output_endpoint_id":")" + request.output +
           R"(","container_id":")" + request.container +
           R"(","auto_reconnect":)" +
           (request.auto_reconnect ? "true" : "false") +
           R"(,"sample_rate_hz":)" + request.rate +
           R"(,"buffer_size_samples":)" + request.buffer +
           R"(,"latency_profile":)" + request.profile +
           R"(},"graph":{"nodes":[)"
           R"({"id":"in","type":"input","num_inputs":0,"num_outputs":2},)"
           R"({"id":"out","type":"output","num_inputs":2,"num_outputs":0}],)"
           R"("connections":[{"source":"in","target":"out",)"
           R"("source_channel":0,"target_channel":0}]}})";
}

std::unique_ptr<SplitDuplexSession> started_route(
    EndpointType& type, juce::AudioIODeviceCallback& callback);

bool applied(const patchtray::ApplyResult& result) {
    return result.status == patchtray::ApplyResultStatus::applied;
}

bool contains(const std::vector<patchtray::Event>& events, std::uint32_t kind,
              const std::string& text) {
    return std::any_of(events.begin(), events.end(), [&](const auto& event) {
        return event.kind == kind &&
               event.message.find(text) != std::string::npos;
    });
}

struct ApplyHarness {
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    Impl& impl = *engine.impl_;
    std::vector<Impl::DeviceOpenParams> opens;
    std::string failing_output;
    std::function<void()> on_open;  // runs inside every open that succeeds
    std::vector<patchtray::ApplyResult> results;
    std::uint64_t next_request = 1;

    ApplyHarness() {
        impl.test_open_hook = [this](const Impl::DeviceOpenParams& params,
                                     std::uint64_t) -> Impl::DeviceOpenOutcome {
            opens.push_back(params);
            // Like the production open, which closes the old session first.
            impl.split_session.reset();
            if (!failing_output.empty() &&
                params.output_endpoint_id == failing_output) {
                return Impl::DeviceOpenOutcome::failure(
                    patchtray::device_error_code::kInputStreamStalled,
                    "fake stalled input", true);
            }
            if (on_open) on_open();
            return Impl::DeviceOpenOutcome::ok();
        };
    }
    ~ApplyHarness() { impl.test_open_hook = nullptr; }
    ApplyHarness(const ApplyHarness&) = delete;
    ApplyHarness& operator=(const ApplyHarness&) = delete;

    // Every open starts this fake route. Its input stays silent until the test
    // pumps it. `type` must outlive the harness.
    void use_route(EndpointType& type) {
        on_open = [this, &type] {
            impl.split_session = started_route(type, impl.audio_callback);
            impl.split_open_state_pending = true;
        };
    }

    std::uint64_t submit(const RouteRequest& request) {
        const auto id = next_request++;
        impl.apply_audio_session(
            id, apply_payload(request),
            static_cast<std::uint32_t>(patchtray::safety_limits::kGraphNodes));
        return id;
    }

    // Results polled so far for this request. Anything but 0 or 1 is a bug.
    int result_count(std::uint64_t id) {
        patchtray::ApplyResult result;
        while (engine.poll_apply_result(result)) results.push_back(result);
        return static_cast<int>(std::count_if(
            results.begin(), results.end(),
            [id](const auto& item) { return item.request_id == id; }));
    }

    // Runs the message loop until `done` or for two seconds.
    static bool pump_until(const std::function<bool()>& done) {
        const auto deadline = std::chrono::steady_clock::now() + 2000ms;
        while (!done()) {
            if (std::chrono::steady_clock::now() >= deadline) return false;
#if defined(_WIN32)
            MSG message{};
            while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
#endif
            std::this_thread::sleep_for(1ms);
        }
        return true;
    }

    patchtray::ApplyResult wait(std::uint64_t id) {
        PT_REQUIRE(pump_until([&] { return result_count(id) > 0; }));
        PT_REQUIRE(result_count(id) == 1);
        return *std::find_if(
            results.begin(), results.end(),
            [id](const auto& item) { return item.request_id == id; });
    }

    patchtray::ApplyResult apply(const RouteRequest& request) {
        return wait(submit(request));
    }

    // Applies a route opened through use_route() and gives it audio.
    void go_live(EndpointType& type, const RouteRequest& request) {
        const auto id = submit(request);
        pump_route(type, 0.5f);
        const auto result = wait(id);
        PT_REQUIRE_DETAIL(applied(result), result.error_message);
        PT_REQUIRE(impl.audio_callback.session_ready());
    }

    std::vector<patchtray::Event> drain_events() {
        std::vector<patchtray::Event> events;
        patchtray::Event event;
        while (engine.poll_event(event)) events.push_back(event);
        return events;
    }

    // What the user does when pressing Stop: the control thread closes.
    void stop_from_control_thread() {
        std::thread([this] { impl.close_device(); }).join();
    }

    void make_recovery_due() {
        impl.reconnect_armed = true;
        impl.reconnect_at = std::chrono::steady_clock::now() - 1s;
    }
};

void test_22_apply_rejects_mismatched_routes_before_touching_audio() {
    ApplyHarness h;
    RouteRequest valid;
    PT_REQUIRE(h.apply(valid).status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(h.opens.size() == 1);
    PT_REQUIRE(h.opens[0].container_id == valid.container);
    PT_REQUIRE(h.opens[0].latency_profile == BridgeLatencyProfile::balanced);

    std::vector<RouteRequest> rejected(5);
    rejected[0].output = kSpeakersId;  // the ID belongs to another output
    rejected[1].backend = "wasapi_exclusive";
    rejected[1].type_name = "Windows Audio (Exclusive Mode)";
    rejected[2].container = "";
    rejected[3].profile = R"("fastest")";
    // Paired sessions have no bridge, so the profile would be a silent no-op.
    rejected[4].container = "{33333333-3333-3333-3333-333333333333}";
    rejected[4].profile = R"("safe")";
    for (std::size_t i = 0; i < rejected.size(); ++i) {
        const auto result = h.apply(rejected[i]);
        const auto label = "case " + std::to_string(i) + ": " +
                           result.error_message;
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::failed,
                          label);
        PT_REQUIRE_DETAIL(result.error_code ==
                              patchtray::device_error_code::kInvalidRequest,
                          label);
        // The running session was never closed, muted, or replaced.
        PT_REQUIRE_DETAIL(result.active_session_available, label);
        PT_REQUIRE_DETAIL(!result.rollback_attempted, label);
        PT_REQUIRE_DETAIL(h.opens.size() == 1, label);
        PT_REQUIRE_DETAIL(h.impl.audio_callback.session_ready(), label);
    }
}

void test_23_only_a_real_change_reopens_the_route() {
    ApplyHarness h;
    RouteRequest request;
    PT_REQUIRE(h.apply(request).status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(h.apply(request).status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(h.opens.size() == 1);
    request.profile = R"("safe")";
    PT_REQUIRE(h.apply(request).status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(h.opens.size() == 2);
    PT_REQUIRE(h.opens[1].latency_profile == BridgeLatencyProfile::safe);
    PT_REQUIRE(h.impl.reconnect_device_identity.latency_profile ==
               BridgeLatencyProfile::safe);
    // Automatic recovery keeps the exact route and its buffering.
    const auto recovery =
        Impl::recovery_open_params(h.impl.reconnect_device_identity);
    PT_REQUIRE(recovery.container_id == request.container);
    PT_REQUIRE(recovery.input_endpoint_id == request.input);
    PT_REQUIRE(recovery.output_endpoint_id == request.output);
    PT_REQUIRE(recovery.latency_profile == BridgeLatencyProfile::safe);
}

void test_24_failed_route_rolls_back_to_the_previous_route() {
    ApplyHarness h;
    RouteRequest first;
    first.profile = R"("safe")";
    PT_REQUIRE(h.apply(first).status == patchtray::ApplyResultStatus::applied);

    RouteRequest second;
    second.output = kSpeakersId;
    second.container =
        patchtray::independent_route_container_id(kMicId, kSpeakersId);
    h.failing_output = kSpeakersId;
    const auto result = h.apply(second);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.error_code ==
               patchtray::device_error_code::kInputStreamStalled);
    PT_REQUIRE(result.rollback_attempted && result.rollback_succeeded);
    PT_REQUIRE(result.active_session_available);
    PT_REQUIRE(h.opens.size() == 3);
    PT_REQUIRE(h.opens[1].output_endpoint_id == kSpeakersId);
    PT_REQUIRE(h.opens[2].output_endpoint_id == kPhonesId);
    PT_REQUIRE(h.opens[2].container_id == first.container);
    PT_REQUIRE(h.opens[2].latency_profile == BridgeLatencyProfile::safe);
    PT_REQUIRE(h.impl.active_device_identity.output_endpoint_id == kPhonesId);
    PT_REQUIRE(h.impl.audio_callback.session_ready());
}

void test_25_telemetry_and_advisories() {
    // Five interruptions inside ten seconds warn once per session generation.
    patchtray::RouteInstabilityMonitor monitor;
    PT_REQUIRE(!monitor.observe(1, 0, 1'000));
    PT_REQUIRE(!monitor.observe(1, 4, 5'000));
    PT_REQUIRE(monitor.observe(1, 5, 6'000));
    PT_REQUIRE(!monitor.observe(1, 9, 7'000));
    PT_REQUIRE(!monitor.observe(2, 9, 8'000));
    PT_REQUIRE(monitor.observe(2, 14, 9'000));
    // The same number spread over a long time is not an instability.
    patchtray::RouteInstabilityMonitor slow;
    for (std::uint64_t i = 0; i < 20; ++i) {
        PT_REQUIRE(!slow.observe(1, i, 1'000 + i * 6'000));
    }

    EndpointType type;  // outlives the engine and its session
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    auto session = std::make_unique<SplitDuplexSession>(impl.audio_callback);
    PT_REQUIRE(session->open(independent_params(type)));
    PT_REQUIRE(session->start());
    impl.split_session = std::move(session);
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.audio_callback.set_session_ready(true);
    impl.reconnect_device_identity.backend = DeviceBackend::wasapi_shared;
    impl.reconnect_device_identity.display_name = "Mic + Headphones";
    impl.reconnect_device_identity.auto_reconnect = true;

    const auto find_event = [&](std::uint32_t kind, const std::string& text) {
        std::string found;
        patchtray::Event event;
        while (engine.poll_event(event)) {
            if (event.kind == kind &&
                event.message.find(text) != std::string::npos) {
                found = event.message;
            }
        }
        return found;
    };

    pump_route(type, 0.5f);
    impl.publish_telemetry();
    const auto telemetry = juce::JSON::parse(
        juce::String(find_event(patchtray::EVENT_TELEMETRY, "")));
    const auto route = telemetry["route"];
    PT_REQUIRE(route.isObject());
    PT_REQUIRE(route["state"].toString() == "running");
    PT_REQUIRE(static_cast<double>(route["capture_rate_hz"]) == 48'000.0);
    PT_REQUIRE(static_cast<double>(route["render_rate_hz"]) == 48'000.0);
    PT_REQUIRE(static_cast<int>(route["prime_count"]) == 1);
    PT_REQUIRE(static_cast<int>(route["underrun_count"]) == 0);
    PT_REQUIRE(static_cast<double>(route["target_ms"]) > 20.0);
    PT_REQUIRE(impl.audio_callback.session_ready());

    // The microphone goes away while the headphones keep playing. The watchdog
    // mutes, names the input, and arms exact-identity recovery.
    std::this_thread::sleep_for(std::chrono::milliseconds(
        IndependentDuplexDevice::kCaptureTimeoutMs + 50));
    type.render->pump();
    impl.publish_telemetry();
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(impl.reconnect_armed);
    const auto state = find_event(patchtray::EVENT_DEVICE_STATE, "Disconnected");
    PT_REQUIRE_DETAIL(state.find("audio input stopped") != std::string::npos,
                      state);

    impl.split_session.reset();
    impl.audio_callback_registered.store(false, std::memory_order_release);
    impl.reconnect_armed = false;
    impl.reconnect_device_identity = {};
}

// --- 26-28: telemetry sampling ----------------------------------------------------------

// Samples the slot from inside audioDeviceStopped(), the point where a driver
// can block for seconds.
class SamplingCallback final : public juce::AudioIODeviceCallback {
public:
    const SplitSessionSlot* slot = nullptr;
    int stops = 0;
    bool visible_while_closing = false;

    void audioDeviceAboutToStart(juce::AudioIODevice*) override {}
    void audioDeviceStopped() override {
        ++stops;
        // Another thread, as in production. It must get an answer although the
        // close has not finished.
        std::thread([this] {
            if (slot->sample().present) visible_while_closing = true;
        }).join();
    }
    void audioDeviceIOCallbackWithContext(
        const float* const*, int, float* const*, int, int,
        const juce::AudioIODeviceCallbackContext&) override {}
};

std::unique_ptr<SplitDuplexSession> started_route(
    EndpointType& type, juce::AudioIODeviceCallback& callback) {
    auto session = std::make_unique<SplitDuplexSession>(callback);
    PT_REQUIRE(session->open(independent_params(type)));
    PT_REQUIRE(session->start());
    return session;
}

void test_26_a_closing_session_is_hidden_and_never_blocks_telemetry() {
    EndpointType first;
    EndpointType second;
    SamplingCallback callback;
    SplitSessionSlot slot;
    callback.slot = &slot;
    PT_REQUIRE(slot == nullptr && !slot);
    PT_REQUIRE(!slot.sample().present && slot.sample().device_xruns == -1);

    slot = started_route(first, callback);
    PT_REQUIRE(slot != nullptr && slot->is_independent());
    const auto running = slot.sample();
    PT_REQUIRE(running.present && running.open && running.playing);
    PT_REQUIRE(running.route.active);
    PT_REQUIRE(running.route.capture_rate == 48'000.0);

    slot.reset();
    PT_REQUIRE(callback.stops == 1);
    PT_REQUIRE(!callback.visible_while_closing);
    PT_REQUIRE(first.live_devices == 0);
    PT_REQUIRE(!slot.sample().present);

    // Replacing a session closes the old one, and only the old one.
    slot = started_route(first, callback);
    slot = started_route(second, callback);
    PT_REQUIRE(callback.stops == 2);
    PT_REQUIRE(first.live_devices == 0 && second.live_devices == 2);
    PT_REQUIRE(slot.sample().playing);
    slot.reset();
    slot.reset();
    PT_REQUIRE(callback.stops == 3 && second.live_devices == 0);
}

void test_27_telemetry_runs_while_sessions_close_and_reopen() {
    EndpointType type;
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    std::atomic<int> ticks{0};
    std::atomic<int> torn{0};
    // The control thread's real tick, plus a check on each sample.
    std::jthread control([&](std::stop_token stop) {
        while (!stop.stop_requested()) {
            const auto sample = impl.split_session.sample();
            if (sample.present != sample.open ||
                sample.present != sample.route.active ||
                (sample.present && sample.route.capture_rate != 48'000.0)) {
                torn.fetch_add(1);
            }
            impl.publish_telemetry();
            ticks.fetch_add(1);
        }
    });
    const auto deadline = std::chrono::steady_clock::now() + 20s;
    constexpr int kCycles = 40;
    for (int cycle = 0; cycle < kCycles; ++cycle) {
        impl.split_session = started_route(type, impl.audio_callback);
        pump_route(type, 0.5f);
        // Let at least one tick overlap this session.
        const int seen = ticks.load();
        while (ticks.load() == seen &&
               std::chrono::steady_clock::now() < deadline) {
            std::this_thread::yield();
        }
        impl.split_session.reset();
        PT_REQUIRE(type.live_devices == 0);
        patchtray::Event event;
        while (engine.poll_event(event)) {}
    }
    control.request_stop();
    control.join();
    PT_REQUIRE_DETAIL(torn.load() == 0, std::to_string(torn.load()));
    PT_REQUIRE(ticks.load() >= kCycles);
}

void test_28_device_values_are_published_by_the_device_callback() {
    // Paired session: the counter is only picked up by the audio callback, so a
    // JUCE rebuild of the device can never race with telemetry.
    patchtray_test::FakeType paired_type;
    RecordingCallback paired_callback;
    EndpointType type;
    RecordingCallback callback;
    SplitSessionSlot slot;  // destroyed before everything it calls into
    {
        auto session = std::make_unique<SplitDuplexSession>(paired_callback);
        SplitDuplexOpenParams params;
        params.device_type = &paired_type;
        params.capture_device_name = "Capture Token";
        params.render_device_name = "Render Token";
        PT_REQUIRE(session->open(params));
        PT_REQUIRE(session->start());
        slot = std::move(session);
    }
    auto* device = paired_type.last_created;
    PT_REQUIRE(device != nullptr);
    // The engine still sees the real device and every notification once.
    PT_REQUIRE(paired_callback.device == device && paired_callback.starts == 1);
    auto sample = slot.sample();
    PT_REQUIRE(sample.input_latency == 10 && sample.output_latency == 20);
    PT_REQUIRE(sample.device_xruns == 0 && !sample.route.active);
    device->increment_device_xrun_count(4);
    PT_REQUIRE(slot.sample().device_xruns == 0);
    device->pump_one_block(2, 2, 144);
    PT_REQUIRE(paired_callback.blocks == 1);
    PT_REQUIRE(slot.sample().device_xruns == 4);
    slot.reset();
    PT_REQUIRE(paired_callback.stops == 1);

    // Independent route: a microphone that restarts at another format updates
    // its latency although the output, and so the engine, keeps running.
    slot = started_route(type, callback);
    pump_route(type, 0.5f);
    const auto before = slot.sample();
    PT_REQUIRE(before.input_latency == slot->input_latency_samples());
    type.capture->restart(16'000.0, 160, 2);
    type.capture->xruns = 7;
    pump_route(type, 0.5f);
    const auto after = slot.sample();
    PT_REQUIRE(callback.starts == 1);
    PT_REQUIRE(after.route.capture_restarts == 1);
    PT_REQUIRE(after.route.capture_rate == 16'000.0);
    PT_REQUIRE(after.input_latency > before.input_latency);
    PT_REQUIRE(after.input_latency == slot->input_latency_samples());
    PT_REQUIRE(after.device_xruns == 7);
    slot.reset();
}

// --- 29-31: selected sample rate across reconnects ----------------------------------------

void test_29_preferred_rate_is_used_only_when_the_device_accepts_it() {
    struct Case {
        double strict;
        double preferred;
        double refused;
        bool opens;
        double requested;  // what the output endpoint was last asked for
        double runs_at;
    };
    // The fake output offers 44.1 and 48 kHz and defaults to 48 kHz.
    const std::vector<Case> cases{
        {0.0, 44'100.0, 0.0, true, 44'100.0, 44'100.0},
        {0.0, 96'000.0, 0.0, true, 0.0, 48'000.0},        // not offered
        {0.0, 44'100.0, 44'100.0, true, 0.0, 48'000.0},   // offered, refused
        {48'000.0, 44'100.0, 0.0, true, 48'000.0, 48'000.0},
        // A strict request is still never replaced by another rate.
        {44'100.0, 0.0, 44'100.0, false, 44'100.0, 0.0},
    };
    for (std::size_t i = 0; i < cases.size(); ++i) {
        const auto& item = cases[i];
        const auto label = "case " + std::to_string(i);
        EndpointType type;
        type.render_config.refused_rate = item.refused;
        RecordingCallback callback;
        SplitDuplexSession session(callback);
        auto params = independent_params(type);
        params.sample_rate = item.strict;
        params.preferred_sample_rate = item.preferred;
        PT_REQUIRE_DETAIL(session.open(params) == item.opens, label);
        PT_REQUIRE_DETAIL(type.created.size() == 2, label);
        if (!item.opens) {
            PT_REQUIRE_DETAIL(type.live_devices == 0, label);
            continue;
        }
        PT_REQUIRE_DETAIL(type.render->requested_rate == item.requested, label);
        PT_REQUIRE_DETAIL(type.capture->requested_rate == 0.0, label);
        PT_REQUIRE_DETAIL(session.sample_rate() == item.runs_at, label);
        PT_REQUIRE_DETAIL(session.start() && session.is_playing(), label);
        PT_REQUIRE_DETAIL(callback.start_rate == item.runs_at, label);
    }

    // The same rule for a paired device, which offers 44.1, 48, and 96 kHz.
    const auto paired_request = [](double preferred, bool refuse, int opens) {
        patchtray_test::FakeType type;
        type.config.fail_open_by_format[{96'000, 144}] = refuse;
        RecordingCallback callback;
        SplitDuplexSession session(callback);
        SplitDuplexOpenParams params;
        params.device_type = &type;
        params.capture_device_name = "Capture Token";
        params.render_device_name = "Render Token";
        params.preferred_sample_rate = preferred;
        PT_REQUIRE(session.open(params));
        PT_REQUIRE(type.create_call_count == 1);
        PT_REQUIRE(type.last_created->open_call_count == opens);
        return type.last_created->last_open_rate;
    };
    PT_REQUIRE(paired_request(96'000.0, false, 1) == 96'000.0);
    PT_REQUIRE(paired_request(96'000.0, true, 2) == 0.0);
    PT_REQUIRE(paired_request(88'200.0, false, 1) == 0.0);
}

void test_30_recovery_remembers_the_selected_format() {
    Impl::DeviceOpenParams selected;
    selected.backend = DeviceBackend::wasapi_shared;
    selected.sample_rate = 44'100.0;
    selected.buffer_size = 480;
    auto recovery = Impl::recovery_open_params(selected);
    PT_REQUIRE(recovery.sample_rate == 0.0 && recovery.buffer_size == 0);
    PT_REQUIRE(recovery.preferred_sample_rate == 44'100.0);
    PT_REQUIRE(recovery.preferred_buffer_size == 480);

    // Not available: the session runs at the default and the wish survives any
    // number of further attempts.
    auto fallback = recovery;
    PT_REQUIRE(!Impl::settle_preferred_format(fallback, 48'000.0, 144));
    PT_REQUIRE(fallback.sample_rate == 0.0 && fallback.buffer_size == 0);
    fallback = Impl::recovery_open_params(fallback);
    PT_REQUIRE(fallback.preferred_sample_rate == 44'100.0);
    PT_REQUIRE(fallback.preferred_buffer_size == 480);

    // Only the rate is back. The buffer size stays a wish.
    PT_REQUIRE(!Impl::settle_preferred_format(fallback, 44'100.0, 144));
    PT_REQUIRE(fallback.sample_rate == 44'100.0 && fallback.buffer_size == 0);
    PT_REQUIRE(fallback.preferred_sample_rate == 0.0);
    PT_REQUIRE(fallback.preferred_buffer_size == 480);
    fallback = Impl::recovery_open_params(fallback);

    // Available again: identical to the configuration the user applied.
    PT_REQUIRE(Impl::settle_preferred_format(fallback, 44'100.0, 480));
    PT_REQUIRE(fallback.sample_rate == 44'100.0 && fallback.buffer_size == 480);
    PT_REQUIRE(fallback.preferred_sample_rate == 0.0);
    PT_REQUIRE(fallback.preferred_buffer_size == 0);

    // "Device default" stays the default.
    selected.sample_rate = 0.0;
    selected.buffer_size = 0;
    recovery = Impl::recovery_open_params(selected);
    PT_REQUIRE(recovery.preferred_sample_rate == 0.0);
    PT_REQUIRE(recovery.preferred_buffer_size == 0);
    PT_REQUIRE(Impl::settle_preferred_format(recovery, 48'000.0, 144));
    PT_REQUIRE(recovery.sample_rate == 0.0 && recovery.buffer_size == 0);

    // An ASIO driver owns its format; recovery keeps adopting the live one and
    // only remembers the selection. HeadphoneMonitorTests 45 and 46 open one.
    selected.backend = DeviceBackend::asio;
    selected.sample_rate = 44'100.0;
    selected.buffer_size = 480;
    recovery = Impl::recovery_open_params(selected);
    PT_REQUIRE(recovery.sample_rate == 0.0 && recovery.buffer_size == 0);
    PT_REQUIRE(recovery.preferred_sample_rate == 44'100.0);
    PT_REQUIRE(recovery.preferred_buffer_size == 480);
}

void test_31_reconnect_and_settings_agree_on_the_selected_rate() {
    ApplyHarness h;
    RouteRequest request;
    request.rate = "44100";
    PT_REQUIRE(h.apply(request).status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(h.opens.size() == 1 && h.opens[0].sample_rate == 44'100.0);

    // The hook leaves the preference unsettled, like a device that came back
    // without the selected rate.
    h.impl.post_device_open(h.impl.reconnect_device_identity);
    PT_REQUIRE(h.opens.size() == 2);
    PT_REQUIRE(h.opens[1].sample_rate == 0.0);
    PT_REQUIRE(h.opens[1].preferred_sample_rate == 44'100.0);
    PT_REQUIRE(h.opens[1].container_id == request.container);
    PT_REQUIRE(h.impl.reconnect_device_identity.sample_rate == 44'100.0);

    // The notice names the selected rate and the one in use.
    const auto notice = [&h] {
        patchtray::Event event;
        while (h.engine.poll_event(event)) {}
        h.impl.emit_format_change_notice(48'000.0, 480, 1);
        std::string message;
        while (h.engine.poll_event(event)) message = event.message;
        return message;
    };
    const auto explained = notice();
    PT_REQUIRE_DETAIL(explained.find("reconfigure at 48000 Hz") !=
                          std::string::npos, explained);
    PT_REQUIRE_DETAIL(explained.find("selected 44100 Hz was not available") !=
                          std::string::npos, explained);

    // Applying the same settings retries the rate strictly instead of being
    // mistaken for "nothing changed".
    PT_REQUIRE(h.apply(request).status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(h.opens.size() == 3 && h.opens[2].sample_rate == 44'100.0);
    PT_REQUIRE(h.opens[2].preferred_sample_rate == 0.0);
    PT_REQUIRE(notice().find("selected") == std::string::npos);

    // Choosing the default while running without the rate drops the old wish.
    h.impl.post_device_open(h.impl.reconnect_device_identity);
    request.rate = "null";
    PT_REQUIRE(h.apply(request).status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(h.opens.size() == 5);
    PT_REQUIRE(h.impl.reconnect_device_identity.sample_rate == 0.0);
    PT_REQUIRE(h.impl.reconnect_device_identity.preferred_sample_rate == 0.0);
}

// --- 32-37: apply, recovery, Stop, and telemetry -----------------------------------------

void test_32_recovery_never_touches_an_apply_in_flight() {
    ApplyHarness h;
    auto& impl = h.impl;
    RouteRequest first;
    RouteRequest second;
    second.profile = R"("safe")";
    PT_REQUIRE(applied(h.apply(first)));

    // In every step of the next graph build: a driver error, an arriving device,
    // an overdue reopen, and a telemetry tick. Counted, because a failed
    // requirement must not throw through the graph builder.
    int stages = 0;
    int violations = 0;
    impl.graph_build_stage_for_test = [&](std::uint64_t, const char*) {
        ++stages;
        const auto generation = impl.session_generation.load();
        const auto opens = h.opens.size();
        impl.audio_callback.audioDeviceError("fake driver fault");
        impl.device_list_changed.store(true);
        h.make_recovery_due();
        impl.publish_telemetry();
        impl.post_device_open(impl.reconnect_device_identity);
        if (!impl.apply_in_flight() || impl.device_switch_busy() ||
            impl.audio_callback.session_ready() || h.opens.size() != opens ||
            impl.session_generation.load() != generation) {
            ++violations;
        }
    };
    const auto result = h.apply(second);
    impl.graph_build_stage_for_test = nullptr;
    PT_REQUIRE_DETAIL(stages > 1 && violations == 0,
                      std::to_string(violations) + " of " +
                          std::to_string(stages));
    PT_REQUIRE(applied(result));
    PT_REQUIRE(h.opens.size() == 2);
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(!impl.apply_in_flight());
    PT_REQUIRE(!impl.reconnect_armed);
    PT_REQUIRE(impl.reconnect_device_identity.latency_profile ==
               BridgeLatencyProfile::safe);

    // Nothing was lost. The next tick sees the fault (this harness has no
    // running device either) and recovery then reopens the new route.
    PT_REQUIRE(impl.audio_callback.device_error_.load());
    PT_REQUIRE(impl.device_list_changed.load());
    h.drain_events();
    impl.publish_telemetry();
    PT_REQUIRE(!impl.audio_callback.session_ready() && impl.reconnect_armed);
    PT_REQUIRE(contains(h.drain_events(), patchtray::EVENT_DEVICE_STATE,
                        "Disconnected"));
    PT_REQUIRE(h.opens.size() == 2);
    h.make_recovery_due();
    impl.publish_telemetry();
    PT_REQUIRE(h.opens.size() == 3);
    PT_REQUIRE(h.opens[2].reconnect_attempt);
    PT_REQUIRE(h.opens[2].latency_profile == BridgeLatencyProfile::safe);
    PT_REQUIRE(!impl.device_switch_busy());

    // Failure and replacement release the protection as well.
    RouteRequest broken;
    broken.output = kSpeakersId;
    broken.container =
        patchtray::independent_route_container_id(kMicId, kSpeakersId);
    h.failing_output = kSpeakersId;
    PT_REQUIRE(h.apply(broken).status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(!impl.apply_in_flight());
    const auto older = h.submit(first);
    PT_REQUIRE(impl.apply_in_flight());
    const auto newer = h.submit(second);
    PT_REQUIRE(h.wait(older).status == patchtray::ApplyResultStatus::superseded);
    PT_REQUIRE(applied(h.wait(newer)));
    PT_REQUIRE(!impl.apply_in_flight());
}

void test_33_stop_mutes_at_once_and_beats_older_work() {
    EndpointType type;
    ApplyHarness h;
    h.use_route(type);
    auto& impl = h.impl;
    const RouteRequest request;
    h.go_live(type, request);
    const auto generation = impl.session_generation.load();
    const auto stream = impl.audio_callback.start_generation();

    h.stop_from_control_thread();
    // The message thread has not closed the device yet, but it is silent.
    PT_REQUIRE(impl.split_session != nullptr);
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(impl.reconnect_device_identity.backend == DeviceBackend::unknown);
    // Work posted before the stop runs now and must not undo it.
    impl.finalize_reconnect_open_on_message_thread(generation);
    impl.finalize_callback_resume_on_message_thread(generation, stream);
    PT_REQUIRE(!impl.make_session_live_if_current(generation, stream));
    pump_route(type, 0.5f);
    impl.publish_telemetry();
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(h.opens.size() == 1);
    PT_REQUIRE(h.pump_until([&] { return type.live_devices == 0; }));

    // The same while an apply is building its graph.
    bool stopped = false;
    impl.graph_build_stage_for_test = [&](std::uint64_t, const char*) {
        if (!std::exchange(stopped, true)) h.stop_from_control_thread();
    };
    const auto id = h.submit(request);
    pump_route(type, 0.5f);
    const auto result = h.wait(id);
    impl.graph_build_stage_for_test = nullptr;
    PT_REQUIRE(stopped);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::superseded);
    PT_REQUIRE(h.pump_until([&] { return type.live_devices == 0; }));
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(!impl.apply_in_flight());
    PT_REQUIRE(impl.reconnect_device_identity.backend == DeviceBackend::unknown);
}

void test_34_a_restart_between_two_ticks_is_resumed() {
    EndpointType type;
    ApplyHarness h;
    h.use_route(type);
    auto& callback = h.impl.audio_callback;
    h.go_live(type, {});
    pump_route(type, 0.5f);
    h.impl.publish_telemetry();
    PT_REQUIRE(callback.session_ready() && !h.impl.reconnect_armed);

    // Stopped and running again before telemetry looks: healthy, but muted.
    type.render->restart(48'000.0, 480, 2);
    PT_REQUIRE(!callback.session_ready());
    pump_route(type, 0.5f);
    h.impl.publish_telemetry();
    PT_REQUIRE(callback.session_ready());
    PT_REQUIRE(callback.live_start_generation() == callback.start_generation());
    PT_REQUIRE(h.opens.size() == 1);

    // Without a committed session there is nothing to resume.
    type.render->restart(48'000.0, 480, 2);
    h.impl.clear_reconnect_target();
    pump_route(type, 0.5f);
    h.impl.publish_telemetry();
    PT_REQUIRE(!callback.session_ready());
}

void test_35_only_the_prepared_stream_goes_live() {
    patchtray_test::FakeDevice device(patchtray_test::FakeDeviceConfig{});
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& callback = engine.impl_->audio_callback;
    device.start(&callback);
    const auto first = callback.start_generation();
    PT_REQUIRE(callback.make_session_live(first) && callback.session_ready());
    device.stop();
    PT_REQUIRE(!callback.session_ready());
    PT_REQUIRE(!callback.make_session_live(first) && !callback.session_ready());
    device.start(&callback);
    PT_REQUIRE(!callback.make_session_live(first) && !callback.session_ready());

    // A stop that races with the unmute always ends muted.
    for (int round = 0; round < 100; ++round) {
        const auto stream = callback.start_generation();
        std::thread unmute([&callback, stream] {
            for (int i = 0; i < 200; ++i) callback.make_session_live(stream);
        });
        device.stop();
        unmute.join();
        PT_REQUIRE_DETAIL(!callback.session_ready(), std::to_string(round));
        device.start(&callback);
    }
    device.stop();
}

void test_36_direct_device_values_come_from_its_own_callback() {
    patchtray_test::FakeDevice device(patchtray_test::FakeDeviceConfig{});
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    auto& callback = impl.audio_callback;
    PT_REQUIRE(!callback.device_playing() && callback.device_xruns() == -1);
    device.start(&callback);
    impl.audio_callback_registered.store(true, std::memory_order_release);
    PT_REQUIRE(callback.make_session_live(callback.start_generation()));
    PT_REQUIRE(callback.device_playing() && callback.device_xruns() == 0);

    // The driver's counter is read by the driver's thread only.
    device.increment_device_xrun_count(4);
    PT_REQUIRE(callback.device_xruns() == 0);
    device.pump_one_block(2, 2, 144);
    PT_REQUIRE(callback.device_xruns() == 4);
    impl.publish_telemetry();
    int reported = -2;
    patchtray::Event event;
    while (engine.poll_event(event)) {
        if (event.kind != patchtray::EVENT_TELEMETRY) continue;
        reported = static_cast<int>(juce::JSON::parse(
            juce::String(event.message))["device_xrun_count"]);
    }
    PT_REQUIRE_DETAIL(reported == 4, std::to_string(reported));

    device.stop();
    PT_REQUIRE(!callback.device_playing() && callback.device_xruns() == -1);
    impl.audio_callback_registered.store(false, std::memory_order_release);
}

void test_37_telemetry_never_sees_half_a_reconnect_target() {
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    // Long enough that every copy allocates.
    const auto target = [](char mark) {
        Impl::DeviceOpenParams out;
        out.backend = DeviceBackend::wasapi_shared;
        out.display_name = std::string(200, mark);
        out.input_endpoint_id = std::string(300, mark);
        out.output_endpoint_id = std::string(400, mark);
        out.container_id = std::string(500, mark);
        out.input_channels = std::vector<int>(64, mark);
        return out;
    };
    const auto a = target('a');
    const auto b = target('b');
    const auto matches = [](const Impl::DeviceOpenParams& seen,
                            const Impl::DeviceOpenParams& expected) {
        return seen.display_name == expected.display_name &&
               seen.input_endpoint_id == expected.input_endpoint_id &&
               seen.output_endpoint_id == expected.output_endpoint_id &&
               seen.container_id == expected.container_id &&
               seen.input_channels == expected.input_channels;
    };
    impl.commit_reconnect_target(a);
    std::atomic<int> ticks{0};
    std::atomic<int> torn{0};
    std::jthread control([&](std::stop_token stop) {
        while (!stop.stop_requested()) {
            impl.publish_telemetry();
            // This thread owns the copy that the whole tick worked with.
            if (!matches(impl.telemetry_identity, a) &&
                !matches(impl.telemetry_identity, b)) {
                torn.fetch_add(1);
            }
            ticks.fetch_add(1);
        }
    });
    const auto deadline = std::chrono::steady_clock::now() + 20s;
    while (ticks.load() < 500 && std::chrono::steady_clock::now() < deadline) {
        impl.commit_reconnect_target(b);
        impl.commit_reconnect_target(a);
    }
    control.request_stop();
    control.join();
    PT_REQUIRE_DETAIL(torn.load() == 0, std::to_string(torn.load()));
    PT_REQUIRE(ticks.load() >= 500);
}

// --- 38-39: selected buffer size across reconnects ----------------------------------------

void test_38_preferred_buffer_follows_the_same_rule_as_the_rate() {
    using Format = patchtray::ExclusiveCadenceFormatKey;
    struct Case {
        double rate;
        int buffer;
        std::vector<Format> refused;
        int opens;
        double last_rate;  // what the device was last asked for; 0 = default
        int last_buffer;
    };
    // The fake offers 44.1, 48, and 96 kHz with 128, 144, 256, and 480 samples.
    // Its default is 48 kHz with 144 samples.
    const Format both{96'000, 256};
    const Format rate_only{96'000, 144};
    const Format buffer_only{48'000, 256};
    const std::vector<Case> cases{
        {0.0, 256, {}, 1, 0.0, 256},
        {0.0, 333, {}, 1, 0.0, 0},             // not offered
        {0.0, 256, {buffer_only}, 2, 0.0, 0},  // offered, refused
        {96'000.0, 256, {}, 1, 96'000.0, 256},
        // Refused together: keep the rate, else the buffer, else neither.
        {96'000.0, 256, {both}, 2, 96'000.0, 0},
        {96'000.0, 256, {both, rate_only}, 3, 0.0, 256},
        {96'000.0, 256, {both, rate_only, buffer_only}, 4, 0.0, 0},
    };
    for (std::size_t i = 0; i < cases.size(); ++i) {
        const auto& item = cases[i];
        const auto label = "case " + std::to_string(i);
        patchtray_test::FakeType type;
        for (const auto& format : item.refused) {
            type.config.fail_open_by_format[format] = true;
        }
        RecordingCallback callback;
        SplitDuplexSession session(callback);
        SplitDuplexOpenParams params;
        params.device_type = &type;
        params.capture_device_name = "Capture Token";
        params.render_device_name = "Render Token";
        params.preferred_sample_rate = item.rate;
        params.preferred_buffer_size = item.buffer;
        PT_REQUIRE_DETAIL(session.open(params), label);
        PT_REQUIRE_DETAIL(type.create_call_count == 1, label);
        PT_REQUIRE_DETAIL(type.last_created->open_call_count == item.opens,
                          label);
        PT_REQUIRE_DETAIL(type.last_created->last_open_rate == item.last_rate,
                          label);
        PT_REQUIRE_DETAIL(
            type.last_created->last_open_buffer == item.last_buffer, label);
        PT_REQUIRE_DETAIL(session.start() && session.is_playing(), label);
    }

    // A strict request is still never replaced by another size.
    {
        patchtray_test::FakeType type;
        type.config.fail_open_by_format[buffer_only] = true;
        RecordingCallback callback;
        SplitDuplexSession session(callback);
        SplitDuplexOpenParams params;
        params.device_type = &type;
        params.capture_device_name = "Capture Token";
        params.render_device_name = "Render Token";
        params.buffer_size = 256;
        PT_REQUIRE(!session.open(params));
        PT_REQUIRE(type.create_call_count == 1);
    }

    // An independent route asks its output device, which offers only 480 here.
    for (const auto& [preferred, requested] :
         {std::pair{480, 480}, std::pair{256, 0}}) {
        EndpointType type;
        RecordingCallback callback;
        SplitDuplexSession session(callback);
        auto params = independent_params(type);
        params.preferred_buffer_size = preferred;
        PT_REQUIRE(session.open(params));
        PT_REQUIRE_DETAIL(type.render->requested_buffer == requested,
                          std::to_string(preferred));
    }
}

void test_39_reconnect_and_settings_agree_on_the_selected_buffer() {
    ApplyHarness h;
    RouteRequest request;
    request.rate = "44100";
    request.buffer = "256";
    PT_REQUIRE(applied(h.apply(request)));
    PT_REQUIRE(h.opens.size() == 1 && h.opens[0].buffer_size == 256);

    // The hook leaves both preferences unsettled.
    h.impl.post_device_open(h.impl.reconnect_device_identity);
    PT_REQUIRE(h.opens.size() == 2);
    PT_REQUIRE(h.opens[1].buffer_size == 0);
    PT_REQUIRE(h.opens[1].preferred_buffer_size == 256);
    h.drain_events();
    h.impl.emit_format_change_notice(48'000.0, 480, 1);
    PT_REQUIRE(contains(h.drain_events(), patchtray::EVENT_DEVICE_STATE,
                        "selected 44100 Hz / 256 samples was not available"));
    // Only what is missing is named.
    h.impl.emit_format_change_notice(44'100.0, 480, 1);
    PT_REQUIRE(contains(h.drain_events(), patchtray::EVENT_DEVICE_STATE,
                        "selected 256 samples was not available"));

    // Applying the same settings retries strictly.
    PT_REQUIRE(applied(h.apply(request)));
    PT_REQUIRE(h.opens.size() == 3 && h.opens[2].buffer_size == 256);
    PT_REQUIRE(h.opens[2].preferred_buffer_size == 0);

    // Choosing the default drops the old wish and keeps the rate.
    h.impl.post_device_open(h.impl.reconnect_device_identity);
    request.buffer = "null";
    PT_REQUIRE(applied(h.apply(request)));
    PT_REQUIRE(h.opens.size() == 5);
    PT_REQUIRE(h.impl.reconnect_device_identity.buffer_size == 0);
    PT_REQUIRE(h.impl.reconnect_device_identity.preferred_buffer_size == 0);
    PT_REQUIRE(h.impl.reconnect_device_identity.sample_rate == 44'100.0);
}

// --- 40: fade-in ----------------------------------------------------------------------------

void test_40_going_live_fades_in_exactly_once() {
    for (const double rate : {48'000.0, 96'000.0}) {
        patchtray_test::FakeDeviceConfig config;
        config.actual_rate = rate;
        patchtray_test::FakeDevice device(config);
        patchtray::AudioEngine engine{
            patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& callback = engine.impl_->audio_callback;
        callback.set_graph_snapshot(nullptr);  // plain input-to-output bypass
        const int length = static_cast<int>(rate / 50.0);  // 20 ms

        // One block of constant 0.5 input; returns the left output.
        const auto block = [&callback](int frames) {
            const auto size = static_cast<std::size_t>(frames);
            const std::vector<float> input(size, 0.5f);
            std::vector<float> left(size, 9.0f);
            std::vector<float> right(size, 9.0f);
            const float* inputs[] = {input.data(), input.data()};
            float* outputs[] = {left.data(), right.data()};
            callback.audioDeviceIOCallbackWithContext(inputs, 2, outputs, 2,
                                                      frames, {});
            PT_REQUIRE(left == right);
            return left;
        };
        const auto follows_ramp = [length](const std::vector<float>& samples,
                                           int position) {
            for (std::size_t i = 0; i < samples.size(); ++i) {
                const int at = position + static_cast<int>(i);
                if (at >= length) {
                    // Bit-exact: the ramp leaves later samples alone.
                    if (samples[i] != 0.5f) return false;
                } else if (std::abs(samples[i] -
                                    0.5f * static_cast<float>(at) /
                                        static_cast<float>(length)) > 1.0e-6f) {
                    return false;
                }
            }
            return true;
        };

        device.start(&callback);
        PT_REQUIRE(callback.make_session_live(callback.start_generation()));
        const int half = length / 2;
        const auto first = block(half);
        PT_REQUIRE(first[0] == 0.0f);
        PT_REQUIRE(follows_ramp(first, 0));
        PT_REQUIRE(follows_ramp(block(half), half));
        PT_REQUIRE(follows_ramp(block(half), length));

        // The output never went silent, so there is nothing to fade.
        callback.set_session_ready(false);
        callback.set_session_ready(true);
        PT_REQUIRE(follows_ramp(block(half), length));

        // After a muted block it did. The ramp may also end inside a block.
        callback.set_session_ready(false);
        const auto muted = block(half);
        PT_REQUIRE(std::all_of(muted.begin(), muted.end(),
                               [](float value) { return value == 0.0f; }));
        callback.set_session_ready(true);
        PT_REQUIRE(follows_ramp(block(length + half), 0));
        PT_REQUIRE(follows_ramp(block(half), length));

        // A reconnect starts a new stream.
        device.stop();
        device.start(&callback);
        PT_REQUIRE(callback.make_session_live(callback.start_generation()));
        PT_REQUIRE(follows_ramp(block(length + half), 0));
        device.stop();
    }
}

// --- 41-44: waiting for the input, failing closed --------------------------------------------

void test_41_apply_waits_for_input_without_blocking() {
    const auto now = [] { return std::chrono::steady_clock::now(); };
    {
        EndpointType type;
        ApplyHarness h;
        h.use_route(type);
        auto& impl = h.impl;
        const auto id = h.submit({});
        // submit() has returned although the microphone is still silent.
        PT_REQUIRE(impl.pending_input_check != nullptr);
        PT_REQUIRE(impl.input_check_timer.running());
        impl.service_input_check(now());
        PT_REQUIRE(impl.pending_input_check != nullptr);
        PT_REQUIRE(impl.apply_in_flight() && h.result_count(id) == 0);
        PT_REQUIRE(!contains(h.drain_events(), patchtray::EVENT_DEVICE_STATE,
                             "Running"));

        pump_route(type, 0.5f);
        impl.service_input_check(now());
        PT_REQUIRE(impl.pending_input_check == nullptr);
        PT_REQUIRE(!impl.input_check_timer.running());
        PT_REQUIRE(contains(h.drain_events(), patchtray::EVENT_DEVICE_STATE,
                            "Running"));
        PT_REQUIRE(applied(h.wait(id)));
        PT_REQUIRE(impl.audio_callback.session_ready());

        // The next route never delivers. It is closed and the previous one
        // comes back, although that one is not waited for again.
        RouteRequest second;
        second.profile = R"("safe")";
        const auto silent = h.submit(second);
        PT_REQUIRE(!impl.audio_callback.session_ready());
        impl.service_input_check(now() + 1min);
        const auto result = h.wait(silent);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(result.error_code ==
                   patchtray::device_error_code::kInputStreamStalled);
        PT_REQUIRE_DETAIL(result.error_message.find("delivered no audio") !=
                              std::string::npos, result.error_message);
        PT_REQUIRE(result.rollback_attempted && result.rollback_succeeded);
        PT_REQUIRE(result.active_session_available);
        PT_REQUIRE(h.opens.size() == 3);
        PT_REQUIRE(h.opens[2].latency_profile == BridgeLatencyProfile::balanced);
        PT_REQUIRE(type.live_devices == 2);
        PT_REQUIRE(impl.audio_callback.session_ready());
        PT_REQUIRE(contains(h.drain_events(), patchtray::EVENT_DEVICE_STATE,
                            patchtray::device_error_code::kInputStreamStalled));
    }
    {
        // Nothing to go back to: no device stays open.
        EndpointType type;
        ApplyHarness h;
        h.use_route(type);
        const auto id = h.submit({});
        h.impl.service_input_check(now() + 1min);
        const auto result = h.wait(id);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(!result.rollback_attempted);
        PT_REQUIRE(!result.active_session_available);
        PT_REQUIRE(type.live_devices == 0);
        PT_REQUIRE(!h.impl.audio_callback.session_ready());
        PT_REQUIRE(h.impl.reconnect_device_identity.backend ==
                   DeviceBackend::unknown);
    }
}

void test_42_waiting_for_input_can_be_cancelled_replaced_or_stopped() {
    EndpointType type;
    ApplyHarness h;
    h.use_route(type);
    auto& impl = h.impl;
    const RouteRequest first;
    RouteRequest second;
    second.profile = R"("safe")";
    h.go_live(type, first);

    const auto cancelled = h.submit(second);
    PT_REQUIRE(impl.pending_input_check != nullptr);
    impl.pending_input_check->transaction->cancel_requested.store(true);
    impl.service_input_check(std::chrono::steady_clock::now());
    const auto result = h.wait(cancelled);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kApplyCancelled);
    PT_REQUIRE(result.rollback_succeeded);
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(impl.active_device_identity.latency_profile ==
               BridgeLatencyProfile::balanced);

    // A newer apply ends the older wait at once and then waits itself.
    const auto older = h.submit(second);
    const auto newer = h.submit(first);
    PT_REQUIRE(h.result_count(older) == 1);
    PT_REQUIRE(h.wait(older).status == patchtray::ApplyResultStatus::superseded);
    PT_REQUIRE(impl.pending_input_check != nullptr);
    pump_route(type, 0.5f);
    PT_REQUIRE(applied(h.wait(newer)));
    PT_REQUIRE(type.live_devices == 2);

    // Stop. Audio that arrives afterwards changes nothing.
    const auto stopped = h.submit(second);
    PT_REQUIRE(impl.pending_input_check != nullptr);
    h.stop_from_control_thread();
    pump_route(type, 0.5f);
    impl.service_input_check(std::chrono::steady_clock::now());
    PT_REQUIRE(h.wait(stopped).status ==
               patchtray::ApplyResultStatus::superseded);
    PT_REQUIRE(h.pump_until([&] { return type.live_devices == 0; }));
    PT_REQUIRE(impl.pending_input_check == nullptr);
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(impl.reconnect_device_identity.backend == DeviceBackend::unknown);
    for (const auto id : {cancelled, older, newer, stopped}) {
        PT_REQUIRE(h.result_count(id) == 1);
    }
}

void test_43_recovery_waits_for_input_and_keeps_retrying() {
    EndpointType type;
    ApplyHarness h;
    h.use_route(type);
    auto& impl = h.impl;
    const RouteRequest request;
    h.go_live(type, request);

    type.render->stop();
    impl.publish_telemetry();
    PT_REQUIRE(!impl.audio_callback.session_ready() && impl.reconnect_armed);
    h.make_recovery_due();
    impl.publish_telemetry();
    PT_REQUIRE(h.opens.size() == 2);
    PT_REQUIRE(impl.pending_input_check != nullptr && impl.device_switch_busy());
    PT_REQUIRE(!impl.audio_callback.session_ready());
    // Ticks leave the unfinished open alone.
    h.make_recovery_due();
    impl.publish_telemetry();
    PT_REQUIRE(h.opens.size() == 2);

    // Still silent: closed, reported as a diagnostic, and tried again later.
    h.drain_events();
    impl.service_input_check(std::chrono::steady_clock::now() + 1min);
    PT_REQUIRE(type.live_devices == 0 && !impl.device_switch_busy());
    const auto events = h.drain_events();
    PT_REQUIRE(contains(events, patchtray::EVENT_STATUS,
                        "reconnect attempt failed"));
    PT_REQUIRE(!contains(events, patchtray::EVENT_DEVICE_STATE, ""));
    h.make_recovery_due();
    impl.publish_telemetry();
    PT_REQUIRE(h.opens.size() == 3);
    PT_REQUIRE(h.opens[2].container_id == request.container);
    pump_route(type, 0.5f);
    impl.service_input_check(std::chrono::steady_clock::now());
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(!impl.device_switch_busy());
}

void test_44_an_exception_during_an_apply_closes_the_session() {
    ApplyHarness h;
    auto& impl = h.impl;
    PT_REQUIRE(applied(h.apply({})));
    h.on_open = [] { throw std::runtime_error("fake driver exception"); };
    RouteRequest second;
    second.profile = R"("safe")";
    std::uint64_t id = 0;
    std::thread([&] { id = h.submit(second); }).join();
    // Accepted: muted and protected before the message thread has done anything.
    PT_REQUIRE(h.opens.size() == 1);
    PT_REQUIRE(!impl.audio_callback.session_ready() && impl.apply_in_flight());
    h.drain_events();

    const auto result = h.wait(id);
    PT_REQUIRE(h.opens.size() == 2);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kNativeApplyException);
    PT_REQUIRE_DETAIL(result.error_message.find("fake driver exception") !=
                          std::string::npos, result.error_message);
    PT_REQUIRE(!result.active_session_available);
    PT_REQUIRE(!impl.apply_in_flight());
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(impl.reconnect_device_identity.backend == DeviceBackend::unknown);
    PT_REQUIRE(contains(h.drain_events(), patchtray::EVENT_DEVICE_STATE,
                        "Stopped"));
}

// --- 45-48: stalls, bursts, and late callbacks -------------------------------------------

// JUCE's capture-only loop in synthetic time, around the same source that is
// built into JUCE (src/juce/WasapiCaptureWait.inl). Every input sample holds the
// time at which it was captured, so the real delay can be read from the output.
class CaptureLoopSim {
public:
    IndependentRouteStats stats;
    IndependentInputBridge bridge{stats};
    // The capture thread does not run in these periods (start, length).
    std::vector<std::pair<double, double>> stalls;
    double delay_ms = 0.0;      // of the latest uninterrupted output
    double max_delay_ms = 0.0;
    int longest_burst = 0;      // callbacks in a row without waiting

    explicit CaptureLoopSim(bool patched) : patched_(patched) {
        PT_REQUIRE(bridge.prepare(make_format(kRate, kBlock, kRate, kBlock), 1) ==
                   BridgeConfigResult::ok);
    }

    void run_until(double seconds) {
        auto* const inputDevice = this;
        const int bufferSize = kBlock;
        while (now_ < seconds) {
            if (patched_) {
#include "../src/juce/WasapiCaptureWait.inl"
            } else {
                // As shipped in JUCE 8.0.14.
                if (WaitForSingleObject(inputDevice->clientEvent, 1000) ==
                    WAIT_TIMEOUT) {
                    break;
                }
                inputDevice->handleDeviceBuffer();
                if (inputDevice->getNumSamplesInReservoir() < bufferSize) continue;
            }
            callback();
        }
    }

private:
    static constexpr double kRate = 48'000.0;
    static constexpr int kBlock = 480;
    static constexpr double kPeriod = kBlock / kRate;
    static constexpr int kReservoirFrames = 2'048;       // JUCE's for this format
    static constexpr std::size_t kWindowsPackets = 2;    // a 1,056-frame buffer

    // --- The names that the patched source uses --------------------------------
    static constexpr int clientEvent = 0;

    // Sets the clock to the time at which the thread runs again.
    unsigned long WaitForSingleObject(int, int) {
        burst_ = 0;
        if (!signaled_) advance_to(static_cast<double>(packets_ + 1) * kPeriod);
        for (const auto& [start, length] : stalls) {
            if (now_ >= start && now_ < start + length) advance_to(start + length);
        }
        signaled_ = false;
        return WAIT_OBJECT_0;
    }
    void handleDeviceBuffer() {
        while (!windows_.empty() &&
               getNumSamplesInReservoir() + kBlock <= kReservoirFrames) {
            reservoir_.push_back(windows_.front());
            windows_.erase(windows_.begin());
        }
    }
    [[nodiscard]] int getNumSamplesInReservoir() const {
        return static_cast<int>(reservoir_.size()) * kBlock;
    }

    // --- Windows and the other endpoint -----------------------------------------
    void advance_to(double time) {
        for (;;) {
            const double packet = static_cast<double>(packets_ + 1) * kPeriod;
            const double render = (static_cast<double>(renders_) + 0.35) * kPeriod;
            const double next = std::min(packet, render);
            if (next > time + 1.0e-9) break;
            now_ = next;
            if (packet <= render) {
                if (windows_.size() < kWindowsPackets) windows_.push_back(packets_);
                ++packets_;
                signaled_ = true;
            } else {
                ++renders_;
                pull();
            }
        }
        now_ = time;
    }
    [[nodiscard]] std::uint64_t clock_us() const {
        return static_cast<std::uint64_t>((now_ + 5.0) * 1.0e6);
    }
    void callback() {
        longest_burst = std::max(longest_burst, ++burst_);
        std::array<float, kBlock> block{};
        const auto first = reservoir_.front() * kBlock;
        reservoir_.erase(reservoir_.begin());
        for (std::size_t i = 0; i < block.size(); ++i) {
            block[i] = static_cast<float>(static_cast<double>(first + i) / kRate);
        }
        const float* channels[] = {block.data()};
        bridge.push(channels, 1, kBlock, clock_us());
    }
    void pull() {
        std::array<float, kBlock> block{};
        float* channels[] = {block.data()};
        bridge.pull(channels, kBlock, clock_us());
        const auto primes = stats.prime_count.load();
        // Skip the fade-in and the converter's first samples after a gap.
        settled_ = stats.running.load() && primes == primes_ ? settled_ + 1 : 0;
        primes_ = primes;
        if (settled_ < 4) return;
        delay_ms = (now_ - static_cast<double>(block.front())) * 1000.0;
        max_delay_ms = std::max(max_delay_ms, delay_ms);
    }

    const bool patched_;
    double now_ = 0.0;
    bool signaled_ = false;
    int burst_ = 0;
    int settled_ = 0;
    std::uint64_t packets_ = 0;
    std::uint64_t renders_ = 0;
    std::uint64_t primes_ = 0;
    std::vector<std::uint64_t> windows_;    // packet numbers
    std::vector<std::uint64_t> reservoir_;
};

void test_45_merged_wakeups_leave_no_hidden_delay() {
    CaptureLoopSim calm(true);
    calm.run_until(5.0);
    const double normal = calm.delay_ms;
    PT_REQUIRE_DETAIL(normal > 15.0 && normal < 35.0, std::to_string(normal));
    PT_REQUIRE(calm.longest_burst == 1);
    PT_REQUIRE(calm.stats.discontinuity_count() == 0);

    // JUCE's own loop keeps one more block after every such stall. If this ever
    // fails, the model or JUCE has changed and the patch needs another look.
    CaptureLoopSim shipped(false);
    shipped.stalls = {{2.0051, 0.025}, {12.0051, 0.025}};
    shipped.run_until(12.0);
    PT_REQUIRE_DETAIL(shipped.delay_ms > normal + 9.0,
                      std::to_string(shipped.delay_ms));
    shipped.run_until(22.0);
    PT_REQUIRE_DETAIL(shipped.delay_ms > normal + 18.0,
                      std::to_string(shipped.delay_ms));

    for (const double length : {0.012, 0.025, 0.045, 0.120}) {
        for (const double phase : {0.0001, 0.0051, 0.0099}) {
            CaptureLoopSim sim(true);
            const auto label = std::to_string(length) + " s at " +
                               std::to_string(phase);
            for (int i = 0; i < 3; ++i) {
                const double start = 2.0 + 12.0 * i + phase;
                sim.stalls = {{start, length}};
                sim.run_until(start + 11.5);
                PT_REQUIRE_DETAIL(std::abs(sim.delay_ms - normal) < 1.0,
                                  label + ": " + std::to_string(sim.delay_ms) +
                                      " vs " + std::to_string(normal));
            }
            // No more than one gap per stall, and never more callbacks in a row
            // than JUCE's reservoir holds.
            PT_REQUIRE_DETAIL(sim.stats.underrun_count.load() <= 3, label);
            PT_REQUIRE_DETAIL(sim.stats.underrun_count.load() ==
                                  sim.stats.discontinuity_count(), label);
            // A 12 ms stall right after a packet merges nothing.
            PT_REQUIRE_DETAIL(sim.longest_burst >= (length > 0.020 ? 2 : 1) &&
                                  sim.longest_burst <= 4,
                              label + ": " + std::to_string(sim.longest_burst));
        }
    }

    // A minute of random stalls, then rest.
    for (const unsigned seed : {1u, 2u, 3u}) {
        std::mt19937 random(seed);
        std::uniform_real_distribution<double> pause(0.05, 1.5);
        std::uniform_real_distribution<double> length(0.001, 0.060);
        CaptureLoopSim sim(true);
        for (double time = 1.0; time < 60.0; time += pause(random)) {
            sim.stalls.emplace_back(time, length(random));
            time += sim.stalls.back().second;
        }
        sim.run_until(75.0);
        const auto label = "seed " + std::to_string(seed) + ": ";
        PT_REQUIRE_DETAIL(std::abs(sim.delay_ms - normal) < 1.0,
                          label + std::to_string(sim.delay_ms));
        PT_REQUIRE_DETAIL(sim.max_delay_ms < normal + 20.0,
                          label + std::to_string(sim.max_delay_ms));
    }
}

void test_46_an_outage_counts_once() {
    IndependentRouteStats stats;
    IndependentInputBridge bridge(stats);
    PT_REQUIRE(bridge.prepare(make_format(48'000.0, 480, 48'000.0, 480), 1) ==
               BridgeConfigResult::ok);
    std::vector<float> input(480, 0.5f);
    std::vector<float> output(480);
    const float* reads[] = {input.data()};
    float* writes[] = {output.data()};
    patchtray::RouteInstabilityMonitor advisory;
    std::uint64_t now_ms = 0;
    bool reported = false;
    const auto run = [&](int blocks, bool rendering) {
        for (int i = 0; i < blocks; ++i) {
            now_ms += 10;
            bridge.push(reads, 1, 480, now_ms * 1'000);
            if (rendering) bridge.pull(writes, 480, now_ms * 1'000 + 3'000);
            reported |= advisory.observe(1, stats.discontinuity_count(), now_ms);
        }
    };
    run(100, true);
    PT_REQUIRE(stats.running.load() && stats.discontinuity_count() == 0);

    // The output restarts for five seconds. Hundreds of blocks are dropped.
    run(500, false);
    PT_REQUIRE(stats.overflow_count.load() == 1);
    PT_REQUIRE(bridge.reconfigure(make_format(48'000.0, 480, 48'000.0, 480)) ==
               BridgeConfigResult::ok);
    run(10, false);
    PT_REQUIRE(stats.overflow_count.load() == 1);
    run(100, true);
    PT_REQUIRE(stats.running.load());
    PT_REQUIRE(output.back() > 0.49f);
    PT_REQUIRE(stats.discontinuity_count() == 1);
    PT_REQUIRE(!reported);

    // Without a new stream the reader learns of the gap from the drop count.
    for (std::uint64_t outage = 2; outage <= 4; ++outage) {
        run(100, false);
        PT_REQUIRE(stats.overflow_count.load() == outage);
        run(100, true);
        PT_REQUIRE(stats.running.load() && output.back() > 0.49f);
        PT_REQUIRE(stats.discontinuity_count() == outage);
    }
    PT_REQUIRE(!reported);
    // An outage every second still raises the advisory.
    for (int i = 0; i < 20 && !reported; ++i) {
        run(80, false);
        run(20, true);
    }
    PT_REQUIRE(reported);
}

// Two clocks whose callbacks can each run late, by seconds. A late callback
// never overtakes the one before it.
struct LateCallbacks {
    std::function<double()> producer = [] { return 0.0; };
    std::function<double()> consumer = [] { return 0.0; };
    double producer_ppm = 0.0;
    double phase = 0.5;  // of the consumer, in periods
    // Every callback is on time until then. A stream that starts in a late
    // callback starts with less margin, which is not what these tests measure.
    double punctual_until = 1.0;
    // Receives the due time of a callback before its lateness is asked for.
    double* clock = nullptr;

    void run(IndependentInputBridge& bridge, double seconds) const {
        const auto& format = bridge.format();
        const double producer_period =
            format.capture_block /
            (format.capture_rate * (1.0 + producer_ppm * 1.0e-6));
        const double consumer_period = format.render_block / format.render_rate;
        std::vector<float> input(static_cast<std::size_t>(format.capture_block),
                                 0.5f);
        std::vector<float> output(static_cast<std::size_t>(format.render_block));
        const float* reads[] = {input.data()};
        float* writes[] = {output.data()};
        const auto to_us = [](double time) {
            return static_cast<std::uint64_t>((time + 5.0) * 1.0e6);
        };
        const auto next = [&](double previous, double due,
                              const std::function<double()>& late) {
            if (clock != nullptr) *clock = due;
            const double lateness = due < punctual_until ? 0.0 : late();
            return std::max(previous, due + lateness);
        };
        std::uint64_t pushes = 0;
        std::uint64_t pulls = 0;
        double push_time = next(0.0, producer_period, producer);
        double pull_time = next(0.0, phase * consumer_period, consumer);
        while (std::min(push_time, pull_time) < seconds) {
            if (push_time <= pull_time) {
                bridge.push(reads, 1, format.capture_block, to_us(push_time));
                ++pushes;
                push_time = next(push_time,
                                 static_cast<double>(pushes + 1) * producer_period,
                                 producer);
            } else {
                bridge.pull(writes, format.render_block, to_us(pull_time));
                ++pulls;
                pull_time = next(pull_time,
                                 (static_cast<double>(pulls) + phase) *
                                     consumer_period,
                                 consumer);
            }
        }
    }
};

double fill_error_ms(const IndependentRouteStats& stats) {
    return (stats.fill_frames.load() - stats.target_frames.load()) /
           stats.capture_rate_hz.load() * 1000.0;
}

void test_47_the_headphone_copy_tolerates_plugin_run_time() {
    std::mt19937 random(4711);
    const auto between = [&](double low, double high) {
        return std::uniform_real_distribution<double>(low, high)(random);
    };
    const auto spikes = [&] {
        return between(0.0, 1.0) < 0.05 ? between(0.007, 0.009) : 0.001;
    };
    const auto gaps = [](const BridgeFormat& format, const LateCallbacks& late,
                         double seconds) {
        IndependentRouteStats stats;
        IndependentInputBridge bridge(stats);
        PT_REQUIRE(bridge.prepare(format, 1) == BridgeConfigResult::ok);
        late.run(bridge, seconds);
        PT_REQUIRE(stats.prime_count.load() >= 1);
        return stats.discontinuity_count();
    };

    // The main route keeps its delay. Its input is pushed before any plug-in
    // runs, so it does not need the larger margin.
    const auto target_ms = [](BridgeLatencyProfile profile) {
        IndependentRouteStats stats;
        IndependentInputBridge bridge(stats);
        PT_REQUIRE(bridge.prepare(make_format(48'000.0, 480, 48'000.0, 480,
                                              profile), 1) ==
                   BridgeConfigResult::ok);
        return bridge.target_seconds() * 1000.0;
    };
    const double balanced = target_ms(BridgeLatencyProfile::balanced);
    PT_REQUIRE_DETAIL(std::abs(balanced - 25.77) < 0.01, std::to_string(balanced));
    PT_REQUIRE(std::abs(target_ms(BridgeLatencyProfile::mirror) - balanced - 5.0) <
               0.01);
    PT_REQUIRE(target_ms(BridgeLatencyProfile::safe) >
               target_ms(BridgeLatencyProfile::mirror) + 9.0);

    // Why the copy needs more: the same load interrupts the smaller target.
    // Different clocks move the callbacks through every phase.
    LateCallbacks spiky;
    spiky.producer = spikes;
    spiky.producer_ppm = 500.0;
    PT_REQUIRE(gaps(make_format(48'000.0, 480, 48'000.0, 480), spiky, 20.0) > 3);

    const std::vector<std::pair<std::string, LateCallbacks>> loads{
        {"spikes", spiky},
        {"varying", {[&] { return between(0.0005, 0.008); }}},
        {"producer +-5 ms", {[&] { return between(0.0, 0.010); }}},
        {"headphones +-5 ms", {[] { return 0.001; },
                               [&] { return between(0.0, 0.010); }}},
        {"spikes and late headphones",
         {spikes, [&] { return between(0.0, 1.0) < 0.02 ? 0.006 : 0.0; }}},
    };
    for (const auto& [name, load] : loads) {
        for (const auto& [rate, block, phones_rate, phones_block] :
             {std::tuple{48'000.0, 480, 48'000.0, 480},
              std::tuple{44'100.0, 441, 48'000.0, 480},
              std::tuple{48'000.0, 480, 44'100.0, 441}}) {
            for (const double ppm : {-300.0, 300.0}) {
                LateCallbacks late = load;
                late.producer_ppm = ppm;
                late.phase = between(0.0, 1.0);
                const auto count =
                    gaps(make_format(rate, block, phones_rate, phones_block,
                                     BridgeLatencyProfile::mirror),
                         late, 15.0);
                PT_REQUIRE_DETAIL(count == 0,
                                  name + " " + std::to_string(rate) + " -> " +
                                      std::to_string(phones_rate) + ": " +
                                      std::to_string(count));
            }
        }
    }

    // Past the margin of the default, the safe buffer still holds.
    LateCallbacks heavy;
    heavy.producer_ppm = 500.0;
    heavy.producer = [&] { return between(0.0, 1.0) < 0.05 ? 0.015 : 0.001; };
    heavy.consumer = [&] { return between(0.0, 0.004); };
    PT_REQUIRE(gaps(make_format(48'000.0, 480, 48'000.0, 480,
                                BridgeLatencyProfile::safe), heavy, 20.0) == 0);
}

void test_48_bursts_and_drift_never_accumulate_delay() {
    std::mt19937 random(99);
    const auto between = [&](double low, double high) {
        return std::uniform_real_distribution<double>(low, high)(random);
    };
    for (const auto profile :
         {BridgeLatencyProfile::balanced, BridgeLatencyProfile::mirror}) {
        for (const auto& [rate, block, phones_rate, phones_block] :
             {std::tuple{44'100.0, 441, 48'000.0, 480},
              std::tuple{48'000.0, 480, 44'100.0, 441}}) {
            const auto label = std::to_string(rate) + " -> " +
                               std::to_string(phones_rate);
            const auto format =
                make_format(rate, block, phones_rate, phones_block, profile);

            // The producer stops for 35 ms every two seconds and then delivers
            // everything at once, for 20 seconds.
            {
                IndependentRouteStats stats;
                IndependentInputBridge bridge(stats);
                PT_REQUIRE(bridge.prepare(format, 1) == BridgeConfigResult::ok);
                double now = 0.0;
                LateCallbacks late;
                late.clock = &now;
                late.producer = [&] {
                    const double in_cycle = std::fmod(now, 2.0);
                    return now > 1.0 && now < 21.0 && in_cycle < 0.035
                               ? 0.035 - in_cycle
                               : 0.0;
                };
                // A block that waited looks newer than it is, so a burst puts
                // the servo off by up to half a block. It then settles slowly
                // enough to stay inaudible.
                late.run(bridge, 26.0);
                PT_REQUIRE_DETAIL(std::abs(fill_error_ms(stats)) < 5.0,
                                  label + ": " +
                                      std::to_string(fill_error_ms(stats)));
                // The same callbacks from the start, until long after the bursts.
                IndependentRouteStats settled;
                IndependentInputBridge longer(settled);
                PT_REQUIRE(longer.prepare(format, 1) == BridgeConfigResult::ok);
                late.run(longer, 52.0);
                PT_REQUIRE_DETAIL(std::abs(fill_error_ms(settled)) < 0.3,
                                  label + ": " +
                                      std::to_string(fill_error_ms(settled)));
                const auto count = stats.underrun_count.load();
                PT_REQUIRE_DETAIL(count >= 1 && count <= 11,
                                  label + ": " + std::to_string(count));
                PT_REQUIRE_DETAIL(stats.discontinuity_count() == count, label);
                PT_REQUIRE_DETAIL(settled.discontinuity_count() == count, label);
            }

            // Opposed clocks while every block is late by a different amount.
            if (profile != BridgeLatencyProfile::mirror) continue;
            for (const double ppm : {-900.0, 900.0}) {
                IndependentRouteStats stats;
                IndependentInputBridge bridge(stats);
                PT_REQUIRE(bridge.prepare(format, 1) == BridgeConfigResult::ok);
                LateCallbacks late;
                late.producer_ppm = ppm;
                late.producer = [&] { return between(0.0, 0.008); };
                late.run(bridge, 60.0);
                PT_REQUIRE_DETAIL(stats.discontinuity_count() == 0,
                                  label + ": " +
                                      std::to_string(stats.discontinuity_count()));
                // It wanders a little with the lateness, far from audible.
                PT_REQUIRE_DETAIL(
                    std::abs(stats.correction_ppm.load() - ppm) < 300.0,
                    label + ": " + std::to_string(stats.correction_ppm.load()));
            }
        }
    }
}

struct NamedTest {
    const char* name;
    void (*function)();
};

// --- 49-52: a lost session without automatic reconnect ----------------------------------

constexpr const char* kReconnectOff = "Automatic reconnect is off";

std::vector<juce::var> device_states(const std::vector<patchtray::Event>& events) {
    std::vector<juce::var> states;
    for (const auto& event : events) {
        if (event.kind == patchtray::EVENT_DEVICE_STATE) {
            states.push_back(juce::JSON::parse(juce::String(event.message)));
        }
    }
    return states;
}

// Requires that these events report exactly one device state: the loss.
juce::var only_loss(const std::vector<patchtray::Event>& events,
                    const std::string& label) {
    const auto states = device_states(events);
    PT_REQUIRE_DETAIL(states.size() == 1,
                      label + ": " + std::to_string(states.size()) + " states");
    PT_REQUIRE_DETAIL(states[0]["status"].toString() == "Disconnected", label);
    return states[0];
}

void stall(Impl& impl) {
    impl.audio_callback.last_callback_time_ms_.store(
        static_cast<std::uint64_t>(juce::Time::currentTimeMillis()) - 1'000,
        std::memory_order_release);
}

void test_49_without_reconnect_a_loss_is_reported_once_and_stays_muted() {
    struct Loss {
        const char* name;
        const char* text;
        std::function<void(Impl&, EndpointType&)> happen;
    };
    const std::vector<Loss> losses{
        {"output unplugged", "Audio device stopped",
         [](Impl&, EndpointType& type) { type.render->stop(); }},
        {"input unplugged", "Audio input stopped",
         [](Impl&, EndpointType& type) {
             std::this_thread::sleep_for(std::chrono::milliseconds(
                 IndependentDuplexDevice::kCaptureTimeoutMs + 50));
             type.render->pump();
         }},
        {"driver error", "Audio device stopped",
         [](Impl& impl, EndpointType&) {
             impl.audio_callback.audioDeviceError("fake driver fault");
         }},
        {"callback stalled", "Audio device stopped",
         [](Impl& impl, EndpointType&) { stall(impl); }},
        // Healthy again by the next tick, but the stream was interrupted.
        {"restart between two ticks", "Audio device stopped",
         [](Impl&, EndpointType& type) {
             type.render->restart(48'000.0, 480, 2);
             pump_route(type, 0.5f);
         }},
    };
    for (std::size_t i = 0; i < losses.size(); ++i) {
        const std::string label = losses[i].name;
        EndpointType type;
        ApplyHarness h;
        h.use_route(type);
        auto& impl = h.impl;
        RouteRequest request;
        request.auto_reconnect = false;
        h.go_live(type, request);
        pump_route(type, 0.5f);
        impl.publish_telemetry();
        PT_REQUIRE_DETAIL(impl.audio_callback.session_ready(), label);
        h.drain_events();
        const auto generation = impl.session_generation.load();

        losses[i].happen(impl, type);
        impl.publish_telemetry();
        PT_REQUIRE_DETAIL(!impl.audio_callback.session_ready(), label);
        const auto state = only_loss(h.drain_events(), label);
        const auto message = state["error_message"].toString().toStdString();
        PT_REQUIRE_DETAIL(message.find(losses[i].text) == 0, message);
        PT_REQUIRE_DETAIL(message.find(kReconnectOff) != std::string::npos,
                          message);
        PT_REQUIRE_DETAIL(state["retry_delay_ms"].isVoid(), label);
        PT_REQUIRE_DETAIL(
            state["output_endpoint_id"].toString().toStdString() == kPhonesId,
            label);

        // The device comes back, its driver restarts the stream, and every
        // retry would be due. Nothing may reopen, resume, or report again.
        type.render->restart(48'000.0, 480, 2);
        for (int tick = 0; tick < 5; ++tick) {
            pump_route(type, 0.5f);
            impl.device_list_changed.store(true);
            impl.reconnect_at = std::chrono::steady_clock::now() - 1min;
            impl.reconnect_resume_finalize_at = {};
            impl.publish_telemetry();
            PT_REQUIRE_DETAIL(!impl.audio_callback.session_ready(), label);
        }
        const auto later = h.drain_events();
        PT_REQUIRE_DETAIL(device_states(later).empty(), label);
        PT_REQUIRE_DETAIL(!contains(later, patchtray::EVENT_STATUS, "reconnect"),
                          label);
        PT_REQUIRE_DETAIL(h.opens.size() == 1, label);
        PT_REQUIRE_DETAIL(impl.session_generation.load() == generation, label);

        // The user decides: Stop and start the same route, or switch directly.
        if (i % 2 == 0) {
            h.stop_from_control_thread();
            PT_REQUIRE(h.pump_until([&] { return type.live_devices == 0; }));
            impl.publish_telemetry();
            const auto stopped = device_states(h.drain_events());
            PT_REQUIRE_DETAIL(stopped.size() == 1 &&
                                  stopped[0]["status"].toString() == "Stopped",
                              label);
        } else {
            request.profile = R"("safe")";
        }
        h.go_live(type, request);
        PT_REQUIRE_DETAIL(h.opens.size() == 2, label);
        pump_route(type, 0.5f);
        impl.publish_telemetry();
        PT_REQUIRE_DETAIL(impl.audio_callback.session_ready(), label);
        PT_REQUIRE_DETAIL(!contains(h.drain_events(),
                                    patchtray::EVENT_DEVICE_STATE,
                                    "Disconnected"), label);

        // The new session's own loss is a new event.
        type.render->stop();
        impl.publish_telemetry();
        impl.publish_telemetry();
        only_loss(h.drain_events(), label);
        PT_REQUIRE_DETAIL(h.opens.size() == 2, label);
    }
}

void test_50_closing_on_purpose_is_never_a_loss() {
    for (const bool reconnect : {false, true}) {
        const std::string label = reconnect ? "reconnect on" : "reconnect off";
        EndpointType type;
        ApplyHarness h;
        h.use_route(type);
        auto& impl = h.impl;
        RouteRequest request;
        request.auto_reconnect = reconnect;
        h.go_live(type, request);
        h.drain_events();

        // A switch stops the old stream. No tick in between may report that.
        int stages = 0;
        impl.graph_build_stage_for_test = [&](std::uint64_t, const char*) {
            ++stages;
            impl.publish_telemetry();
        };
        request.profile = R"("safe")";
        h.go_live(type, request);
        impl.graph_build_stage_for_test = nullptr;
        pump_route(type, 0.5f);
        impl.publish_telemetry();
        PT_REQUIRE_DETAIL(stages > 0 && impl.audio_callback.session_ready(),
                          label);
        PT_REQUIRE_DETAIL(!contains(h.drain_events(),
                                    patchtray::EVENT_DEVICE_STATE,
                                    "Disconnected"), label);

        // The device disappears while an apply owns it. The apply finishes, and
        // the first tick afterwards reports the loss, once.
        bool unplugged = false;
        impl.graph_build_stage_for_test = [&](std::uint64_t, const char*) {
            if (!std::exchange(unplugged, true)) type.render->stop();
            impl.publish_telemetry();
        };
        request.profile = "null";
        const auto id = h.submit(request);
        pump_route(type, 0.5f);
        PT_REQUIRE_DETAIL(applied(h.wait(id)), label);
        impl.graph_build_stage_for_test = nullptr;
        PT_REQUIRE_DETAIL(unplugged && !impl.audio_callback.session_ready(),
                          label);
        PT_REQUIRE_DETAIL(!contains(h.drain_events(),
                                    patchtray::EVENT_DEVICE_STATE,
                                    "Disconnected"), label);
        impl.publish_telemetry();
        impl.publish_telemetry();
        const auto state = only_loss(h.drain_events(), label);
        PT_REQUIRE_DETAIL(state["retry_delay_ms"].isVoid() == !reconnect, label);

        // Stop: muted at once, closed later. The ticks in between stay quiet.
        h.stop_from_control_thread();
        impl.publish_telemetry();
        PT_REQUIRE_DETAIL(device_states(h.drain_events()).empty(), label);
        PT_REQUIRE(h.pump_until([&] { return type.live_devices == 0; }));
        impl.publish_telemetry();
        const auto stopped = device_states(h.drain_events());
        PT_REQUIRE_DETAIL(stopped.size() == 1 &&
                              stopped[0]["status"].toString() == "Stopped",
                          label);
    }
}

void test_51_a_lost_session_never_reports_running() {
    EndpointType type;
    ApplyHarness h;
    h.use_route(type);
    auto& impl = h.impl;
    RouteRequest request;
    request.auto_reconnect = false;
    h.go_live(type, request);
    pump_route(type, 0.5f);

    // A muted route whose driver restarted it may still lose its input often.
    h.drain_events();
    type.render->restart(48'000.0, 480, 2);
    pump_route(type, 0.5f);
    impl.publish_telemetry();
    only_loss(h.drain_events(), "restart");
    const auto discontinuities = [&] {
        return impl.split_session.sample().route.discontinuities();
    };
    const auto before = discontinuities();
    for (int gap = 0; gap < 8; ++gap) {
        for (int i = 0; i < 12; ++i) type.render->pump();
        pump_route(type, 0.5f);
        impl.publish_telemetry();
    }
    PT_REQUIRE_DETAIL(discontinuities() >= before + 5,
                      std::to_string(discontinuities() - before));
    PT_REQUIRE(device_states(h.drain_events()).empty());

    // A stalled exclusive stream looks like bad cadence, which is an advisory
    // about a running session.
    impl.reconnect_device_identity.backend = DeviceBackend::wasapi_exclusive;
    impl.publish_telemetry();
    const auto window_ms = patchtray::exclusive_cadence_window_ms(
        patchtray::kExclusiveCadenceHealthConfig, 48'000.0, 480);
    for (int i = 0; i < 10 && !impl.exclusive_cadence_health.fault_active; ++i) {
        impl.exclusive_cadence_health.baseline_wall_ms =
            static_cast<std::uint64_t>(juce::Time::currentTimeMillis()) -
            window_ms;
        impl.publish_telemetry();
    }
    PT_REQUIRE(impl.exclusive_cadence_health.fault_active);
    PT_REQUIRE(device_states(h.drain_events()).empty());
    PT_REQUIRE(!impl.audio_callback.session_ready());
}

void test_52_the_voicemeeter_engine_only_affects_its_own_driver() {
    const auto set_engine = [](Impl& impl, bool stopped) {
        impl.set_voicemeeter_engine_state(
            stopped ? R"({"observability":"disconnected"})"
                    : R"({"observability":"connected"})");
    };
    for (const bool reconnect : {false, true}) {
        const std::string label = reconnect ? "reconnect on" : "reconnect off";
        EndpointType type;
        ApplyHarness h;
        h.use_route(type);
        RouteRequest request;
        request.auto_reconnect = reconnect;
        h.go_live(type, request);
        h.drain_events();
        set_engine(h.impl, true);
        pump_route(type, 0.5f);
        h.impl.publish_telemetry();
        PT_REQUIRE_DETAIL(h.impl.audio_callback.session_ready(), label);
        PT_REQUIRE_DETAIL(device_states(h.drain_events()).empty(), label);
    }

    for (const char* name : {"Focusrite USB ASIO",
                             "Voicemeeter Potato Insert Virtual ASIO"}) {
        const bool insert = std::string(name) != "Focusrite USB ASIO";
        patchtray_test::FakeDevice device(patchtray_test::FakeDeviceConfig{});
        patchtray::AudioEngine engine{
            patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        const auto tick = [&] {
            device.pump_one_block(2, 2, 144);
            impl.publish_telemetry();
            std::vector<patchtray::Event> events;
            patchtray::Event event;
            while (engine.poll_event(event)) events.push_back(event);
            return events;
        };
        device.start(&impl.audio_callback);
        impl.audio_callback_registered.store(true, std::memory_order_release);
        Impl::DeviceOpenParams identity;
        identity.backend = DeviceBackend::asio;
        identity.juce_type_name = "ASIO";
        identity.display_name = name;
        impl.commit_reconnect_target(identity);
        PT_REQUIRE(impl.audio_callback.make_session_live(
            impl.audio_callback.start_generation()));
        PT_REQUIRE(device_states(tick()).empty());

        set_engine(impl, true);
        const auto events = tick();
        PT_REQUIRE_DETAIL(impl.audio_callback.session_ready() == !insert, name);
        if (insert) {
            const auto state = only_loss(events, name);
            PT_REQUIRE(state["error_code"].toString() == "V17");
            PT_REQUIRE(state["error_message"].toString().endsWith(
                "then start audio again."));
        } else {
            PT_REQUIRE_DETAIL(device_states(events).empty(), name);
        }

        // The engine returns while the Insert driver never stopped calling back.
        set_engine(impl, false);
        const auto generation = impl.session_generation.load();
        for (int i = 0; i < 5; ++i) {
            impl.reconnect_resume_finalize_at = {};
            PT_REQUIRE_DETAIL(device_states(tick()).empty(), name);
            impl.reconnect_at = std::chrono::steady_clock::now() - 1min;
        }
        PT_REQUIRE_DETAIL(impl.audio_callback.session_ready() == !insert, name);
        PT_REQUIRE_DETAIL(impl.session_generation.load() == generation, name);

        device.stop();
        impl.audio_callback_registered.store(false, std::memory_order_release);
        impl.clear_reconnect_target();
    }
}

// --- 53-56: applies on a lost session ---------------------------------------------------

int count_losses(const std::vector<patchtray::Event>& events) {
    int losses = 0;
    for (const auto& state : device_states(events)) {
        if (state["status"].toString() == "Disconnected") ++losses;
    }
    return losses;
}

void test_53_the_reconnect_preference_changes_without_a_reopen() {
    for (const bool reconnect : {false, true}) {
        const std::string label = reconnect ? "off to on" : "on to off";
        EndpointType type;
        ApplyHarness h;
        h.use_route(type);
        auto& impl = h.impl;
        RouteRequest request;
        request.auto_reconnect = !reconnect;
        h.go_live(type, request);
        const auto stream = impl.audio_callback.start_generation();

        // Not confirmed: the running session keeps its own preference.
        request.auto_reconnect = reconnect;
        impl.graph_build_stage_for_test = [&](std::uint64_t request_id,
                                              const char*) {
            impl.request_apply_cancellation(request_id);
        };
        const auto id = h.submit(request);
        PT_REQUIRE_DETAIL(h.wait(id).status ==
                              patchtray::ApplyResultStatus::failed, label);
        impl.graph_build_stage_for_test = nullptr;
        PT_REQUIRE_DETAIL(impl.audio_callback.session_ready(), label);
        PT_REQUIRE_DETAIL(impl.active_device_identity.auto_reconnect ==
                              !reconnect, label);
        PT_REQUIRE_DETAIL(impl.reconnect_device_identity.auto_reconnect ==
                              !reconnect, label);

        // Confirmed: the same stream keeps running under the new preference,
        // and a later graph edit keeps both.
        for (int edit = 0; edit < 2; ++edit) {
            pump_route(type, 0.5f);
            PT_REQUIRE_DETAIL(applied(h.apply(request)), label);
            PT_REQUIRE_DETAIL(impl.audio_callback.session_ready(), label);
            PT_REQUIRE_DETAIL(impl.active_device_identity.auto_reconnect ==
                                  reconnect, label);
            PT_REQUIRE_DETAIL(impl.reconnect_device_identity.auto_reconnect ==
                                  reconnect, label);
        }
        PT_REQUIRE_DETAIL(h.opens.size() == 1, label);
        PT_REQUIRE_DETAIL(impl.audio_callback.start_generation() == stream,
                          label);

        // The very next loss follows it.
        h.drain_events();
        type.render->stop();
        impl.publish_telemetry();
        const auto state = only_loss(h.drain_events(), label);
        PT_REQUIRE_DETAIL(
            (state["error_message"].toString().toStdString().find(
                 kReconnectOff) == std::string::npos) == reconnect, label);
        impl.reconnect_at = std::chrono::steady_clock::now() - 1min;
        impl.publish_telemetry();
        PT_REQUIRE_DETAIL(h.opens.size() == (reconnect ? 2u : 1u), label);
    }
}

void test_54_an_unconfirmed_apply_never_resumes_a_lost_session() {
    enum class End { cancelled_early, cancelled_in_graph, switch_fails,
                     switch_cancelled };
    struct Loss {
        const char* name;
        bool reported;
        std::function<void(Impl&, EndpointType&)> happen;
    };
    const auto restart = [](Impl&, EndpointType& type) {
        type.render->restart(48'000.0, 480, 2);
    };
    const auto fault = [](Impl& impl, EndpointType&) {
        impl.audio_callback.audioDeviceError("fake driver fault");
    };
    // Every one of them leaves a stream that plays again.
    const std::vector<Loss> losses{{"reported restart", true, restart},
                                   {"unreported restart", false, restart},
                                   {"reported fault", true, fault},
                                   {"unreported fault", false, fault}};
    for (const auto& loss : losses) {
        for (const auto end : {End::cancelled_early, End::cancelled_in_graph,
                               End::switch_fails, End::switch_cancelled}) {
            const std::string label =
                std::string(loss.name) + ", end " +
                std::to_string(static_cast<int>(end));
            EndpointType type;
            ApplyHarness h;
            h.use_route(type);
            auto& impl = h.impl;
            RouteRequest request;
            request.auto_reconnect = false;
            h.go_live(type, request);
            pump_route(type, 0.5f);
            impl.publish_telemetry();
            h.drain_events();
            loss.happen(impl, type);
            pump_route(type, 0.5f);
            if (loss.reported) impl.publish_telemetry();

            if (end == End::switch_fails || end == End::switch_cancelled) {
                request.output = kSpeakersId;
                request.container = patchtray::independent_route_container_id(
                    kMicId, kSpeakersId);
            }
            if (end == End::switch_fails) h.failing_output = kSpeakersId;
            std::uint64_t id = 0;
            if (end == End::cancelled_early) {
                // Accepted, but the message thread has not started on it.
                std::thread([&] { id = h.submit(request); }).join();
                impl.request_apply_cancellation(id);
            } else {
                if (end != End::switch_fails) {
                    impl.graph_build_stage_for_test =
                        [&](std::uint64_t request_id, const char*) {
                            impl.request_apply_cancellation(request_id);
                        };
                }
                id = h.submit(request);
                if (type.live_devices > 0) pump_route(type, 0.5f);
            }
            const auto result = h.wait(id);
            impl.graph_build_stage_for_test = nullptr;
            PT_REQUIRE_DETAIL(
                result.status == patchtray::ApplyResultStatus::failed, label);
            PT_REQUIRE_DETAIL(!result.rollback_attempted, label);
            PT_REQUIRE_DETAIL(!impl.audio_callback.session_ready(), label);

            // Either the lost session is still there, muted, or nothing is. The
            // old route was never opened again behind the user's back.
            const bool open = impl.audio_callback_registered.load();
            PT_REQUIRE_DETAIL(result.active_session_available == open, label);
            PT_REQUIRE_DETAIL(type.live_devices == (open ? 2 : 0), label);
            PT_REQUIRE_DETAIL((impl.reconnect_device_identity.backend ==
                               DeviceBackend::unknown) == !open, label);
            PT_REQUIRE_DETAIL(end != End::cancelled_early || open, label);
            const auto opens = h.opens.size();
            PT_REQUIRE_DETAIL(opens <= 2, label);
            if (end == End::switch_fails || end == End::switch_cancelled) {
                PT_REQUIRE_DETAIL(!open && opens == 2 &&
                                      h.opens[1].output_endpoint_id ==
                                          kSpeakersId, label);
            }

            for (int tick = 0; tick < 4; ++tick) {
                if (open) pump_route(type, 0.5f);
                impl.reconnect_at = std::chrono::steady_clock::now() - 1min;
                impl.device_list_changed.store(true);
                impl.publish_telemetry();
                PT_REQUIRE_DETAIL(!impl.audio_callback.session_ready(), label);
            }
            PT_REQUIRE_DETAIL(h.opens.size() == opens, label);
            const int reported = count_losses(h.drain_events());
            PT_REQUIRE_DETAIL(reported == (loss.reported || open ? 1 : 0),
                              label + ": " + std::to_string(reported));
        }
    }

    // An uninterrupted session still comes back when its switch fails.
    EndpointType type;
    ApplyHarness h;
    h.use_route(type);
    RouteRequest request;
    request.auto_reconnect = false;
    h.go_live(type, request);
    pump_route(type, 0.5f);
    request.output = kSpeakersId;
    request.container =
        patchtray::independent_route_container_id(kMicId, kSpeakersId);
    h.failing_output = kSpeakersId;
    const auto result = h.apply(request);
    PT_REQUIRE(result.rollback_succeeded && result.active_session_available);
    PT_REQUIRE(h.opens.size() == 3 &&
               h.opens[2].output_endpoint_id == kPhonesId);
    PT_REQUIRE(h.impl.audio_callback.session_ready());
    PT_REQUIRE(!h.impl.reconnect_device_identity.auto_reconnect);
}

void test_55_a_lost_route_is_really_reopened_once() {
    enum class Stream { stopped, stalled, restarted };
    struct Case {
        const char* name;
        bool before;  // automatic reconnect of the running session
        bool after;   // and of the request
        bool reported;
        Stream stream;
        bool reopens;
    };
    for (const auto& item : {
             Case{"off, stopped", false, false, true, Stream::stopped, true},
             Case{"off, stalled", false, false, true, Stream::stalled, true},
             Case{"off, restarted", false, false, true, Stream::restarted, true},
             Case{"off, stopped, unreported", false, false, false,
                  Stream::stopped, true},
             Case{"off to on, stopped", false, true, true, Stream::stopped, true},
             Case{"on to off, stopped", true, false, true, Stream::stopped, true},
             Case{"on to off, stalled", true, false, true, Stream::stalled, true},
             // The user applied to a stream that plays: nothing to repair.
             Case{"off, restarted, unreported", false, false, false,
                  Stream::restarted, false},
             // Recovery owns this one and keeps retrying, as before.
             Case{"on, stopped", true, true, true, Stream::stopped, false}}) {
        const std::string label = item.name;
        EndpointType type;
        ApplyHarness h;
        h.use_route(type);
        auto& impl = h.impl;
        RouteRequest request;
        request.auto_reconnect = item.before;
        h.go_live(type, request);
        pump_route(type, 0.5f);
        if (item.stream == Stream::stopped) type.render->stop();
        if (item.stream == Stream::stalled) stall(impl);
        if (item.stream == Stream::restarted) {
            type.render->restart(48'000.0, 480, 2);
        }
        if (item.reported) impl.publish_telemetry();
        h.drain_events();

        // A second apply replaces the first one while that is still waiting for
        // the input. It keeps the device that was opened a moment ago.
        request.auto_reconnect = item.after;
        const auto first = h.submit(request);
        const auto second = h.submit(request);
        if (item.reopens) {
            PT_REQUIRE_DETAIL(h.opens.size() == 2, label);
            PT_REQUIRE_DETAIL(!impl.audio_callback.session_ready(), label);
        }
        pump_route(type, 0.5f);
        PT_REQUIRE_DETAIL(applied(h.wait(second)), label);
        PT_REQUIRE_DETAIL(h.wait(first).status !=
                              patchtray::ApplyResultStatus::failed, label);
        PT_REQUIRE_DETAIL(h.opens.size() == (item.reopens ? 2u : 1u), label);
        PT_REQUIRE_DETAIL(type.live_devices == 2, label);
        PT_REQUIRE_DETAIL(!h.opens.back().reconnect_attempt, label);
        if (item.reopens || item.stream == Stream::restarted) {
            pump_route(type, 0.5f);
            impl.publish_telemetry();
            PT_REQUIRE_DETAIL(impl.audio_callback.session_ready(), label);
            const auto events = h.drain_events();
            PT_REQUIRE_DETAIL(count_losses(events) == 0, label);
            PT_REQUIRE_DETAIL(contains(events, patchtray::EVENT_DEVICE_STATE,
                                       "Running") == item.reopens, label);
            // Graph edits on the live session never open anything.
            PT_REQUIRE_DETAIL(applied(h.apply(request)), label);
            PT_REQUIRE_DETAIL(h.opens.size() == (item.reopens ? 2u : 1u), label);
        } else {
            impl.publish_telemetry();
            const auto events = h.drain_events();
            PT_REQUIRE_DETAIL(count_losses(events) == 1, label);
            PT_REQUIRE_DETAIL(device_states(events).back()["status"].toString() ==
                                  "Disconnected", label);
            impl.reconnect_at = std::chrono::steady_clock::now() - 1min;
            impl.publish_telemetry();
            PT_REQUIRE_DETAIL(h.opens.size() == 2 &&
                                  h.opens[1].reconnect_attempt, label);
        }
    }
}

void test_56_a_failed_reopen_of_a_lost_route_leaves_nothing_open() {
    EndpointType type;
    ApplyHarness h;
    h.use_route(type);
    auto& impl = h.impl;
    RouteRequest request;
    request.auto_reconnect = false;
    h.go_live(type, request);
    type.render->stop();
    impl.publish_telemetry();
    only_loss([&] {
        auto events = h.drain_events();
        std::erase_if(events, [](const auto& event) {
            return event.message.find("Running") != std::string::npos;
        });
        return events;
    }(), "loss");

    // Still unplugged. One attempt, no second one as a "rollback".
    h.failing_output = kPhonesId;
    const auto result = h.apply(request);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(!result.active_session_available && !result.rollback_attempted);
    PT_REQUIRE(h.opens.size() == 2 && type.live_devices == 0);
    PT_REQUIRE(impl.reconnect_device_identity.backend == DeviceBackend::unknown);
    impl.publish_telemetry();
    PT_REQUIRE(device_states(h.drain_events()).empty());

    // Plugged in again: a new start is an ordinary start.
    h.failing_output.clear();
    h.go_live(type, request);
    PT_REQUIRE(h.opens.size() == 3);
}

void test_57_an_asio_session_follows_the_same_rules() {
    patchtray_test::FakeDevice device(patchtray_test::FakeDeviceConfig{});
    ApplyHarness h;
    auto& impl = h.impl;
    h.on_open = [&] {
        device.stop();
        device.start(&impl.audio_callback);
    };
    RouteRequest request;
    request.backend = "asio";
    request.type_name = "ASIO";
    request.input = request.output = request.container = "";
    request.auto_reconnect = true;
    const auto tick = [&] {
        device.pump_one_block(2, 2, 144);
        impl.publish_telemetry();
    };
    const auto started = h.apply(request);
    PT_REQUIRE_DETAIL(applied(started), started.error_message);
    request.auto_reconnect = false;
    PT_REQUIRE(applied(h.apply(request)) && h.opens.size() == 1);
    tick();
    PT_REQUIRE(impl.audio_callback.session_ready());
    h.drain_events();

    // The driver resets itself. Its stream plays again, but stays muted.
    device.stop();
    device.start(&impl.audio_callback);
    tick();
    tick();
    only_loss(h.drain_events(), "asio");
    std::uint64_t id = 0;
    std::thread([&] { id = h.submit(request); }).join();
    impl.request_apply_cancellation(id);
    PT_REQUIRE(h.wait(id).status == patchtray::ApplyResultStatus::failed);
    tick();
    PT_REQUIRE(!impl.audio_callback.session_ready() && h.opens.size() == 1);

    PT_REQUIRE(applied(h.apply(request)) && h.opens.size() == 2);
    tick();
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(count_losses(h.drain_events()) == 0);
    h.stop_from_control_thread();
    PT_REQUIRE(h.pump_until(
        [&] { return !impl.audio_callback_registered.load(); }));
    device.stop();
}

// --- 58-61: a known virtual cable, which must never hear itself -----------------

const std::string kCableInId = "{0.0.0.00000000}.{cable-in}";
const std::string kCableOutId = "{0.0.1.00000000}.{cable-out}";
const std::string kSoftwareContainer = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";

// A USB microphone and headphones, and both ends of a virtual cable.
std::vector<patchtray::EndpointIdentity> endpoints_with_a_cable() {
    const auto endpoint = [](const std::string& id, bool capture,
                             const char* name, const std::string& container,
                             const char* parent) {
        patchtray::EndpointIdentity out;
        out.endpoint_id = id;
        out.direction = capture ? patchtray::EndpointDirection::capture
                                : patchtray::EndpointDirection::render;
        out.friendly_name = name;
        out.container_id = container;
        out.device_parent = parent;
        out.virtual_cable = std::string(parent) == "ROOT\\MEDIA\\0000";
        return out;
    };
    return {
        endpoint(kMicId, true, "Mic", "{22222222-2222-2222-2222-222222222222}",
                 "USB\\MIC\\1"),
        endpoint(kCableOutId, true, "CABLE Output", kSoftwareContainer,
                 "ROOT\\MEDIA\\0000"),
        endpoint(kPhonesId, false, "Headphones",
                 "{33333333-3333-3333-3333-333333333333}", "USB\\PHONES\\1"),
        endpoint(kCableInId, false, "CABLE Input", kSoftwareContainer,
                 "ROOT\\MEDIA\\0000"),
    };
}

RouteRequest independent_request(const std::string& input,
                                 const std::string& output) {
    RouteRequest request;
    request.input = input;
    request.output = output;
    request.container = patchtray::independent_route_container_id(input, output);
    return request;
}

void test_58_catalog_shows_the_cable_loop_but_never_offers_it() {
    const auto endpoints = endpoints_with_a_cable();
    const auto rows = patchtray::engine_device::independent_route_descriptors(
        endpoints, patchtray::pair_endpoints_by_container(endpoints),
        {{kMicId, "Mic"}, {kCableOutId, "CABLE Output"}},
        {{kPhonesId, "Headphones"}, {kCableInId, "CABLE Input"}});
    PT_REQUIRE(rows.size() == 4);
    for (const auto& row : rows) {
        const bool from = row.input_endpoint_id == kCableOutId;
        const bool to = row.output_endpoint_id == kCableInId;
        PT_REQUIRE(row.input_virtual_cable == from);
        PT_REQUIRE(row.output_virtual_cable == to);
        PT_REQUIRE(row.duplex == !(from && to));
        PT_REQUIRE(row.unavailable_reason ==
                   (from && to ? "virtual_cable_loop" : ""));
        // The app takes the name of the other end from here.
        PT_REQUIRE(row.input_endpoint_name == (from ? "CABLE Output" : "Mic"));
        PT_REQUIRE(row.output_endpoint_name ==
                   (to ? "CABLE Input" : "Headphones"));
        PT_REQUIRE(row.container_id == patchtray::independent_route_container_id(
                                           row.input_endpoint_id,
                                           row.output_endpoint_id));
    }
}

void test_59_the_cable_loop_is_refused_before_a_device_opens() {
    using patchtray::device_error_code::kVirtualCableLoop;
    // As the catalog of today names it, and as one device, which an earlier
    // version could have saved.
    const auto loop = independent_request(kCableOutId, kCableInId);
    auto saved_pair = loop;
    saved_pair.container = kSoftwareContainer;

    for (const auto& request : {loop, saved_pair}) {
        ApplyHarness h;
        auto endpoints = endpoints_with_a_cable();
        h.impl.test_endpoint_scan_hook = [&endpoints] {
            return patchtray::EndpointScanResult{endpoints, true, {}};
        };
        // Nothing runs yet.
        auto result = h.apply(request);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == kVirtualCableLoop, result.error_code);
        PT_REQUIRE(!result.error_message.empty());
        PT_REQUIRE(!result.active_session_available && h.opens.empty());

        // Each end is fine with another device.
        PT_REQUIRE(applied(h.apply(independent_request(kCableOutId, kPhonesId))));
        PT_REQUIRE(applied(h.apply(independent_request(kMicId, kCableInId))));
        PT_REQUIRE(h.opens.size() == 2);

        // What is playing goes on, and is not opened again.
        result = h.apply(request);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == kVirtualCableLoop, result.error_code);
        PT_REQUIRE(result.active_session_available && !result.rollback_attempted);
        PT_REQUIRE(h.opens.size() == 2);
        PT_REQUIRE(h.impl.audio_callback.session_ready());
        PT_REQUIRE(h.impl.active_device_identity.input_endpoint_id == kMicId);
        PT_REQUIRE(h.impl.reconnect_device_identity.input_endpoint_id == kMicId);

        // Without the device those IDs mean nothing. The open decides.
        for (auto& endpoint : endpoints) endpoint.virtual_cable = false;
        PT_REQUIRE(applied(h.apply(request)) && h.opens.size() == 3);
    }
}

void test_60_every_open_refuses_the_cable_loop() {
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    // The only device type, so that no real one is ever listed.
    auto fake = std::make_unique<EndpointType>();
    auto& type = *fake;
    impl.device_manager.addAudioDeviceType(std::move(fake));
    impl.test_endpoint_scan_hook = [] {
        return patchtray::EndpointScanResult{endpoints_with_a_cable(), true,
                                             {}};
    };
    const auto params_for = [](const RouteRequest& request) {
        Impl::DeviceOpenParams params;
        params.backend = DeviceBackend::wasapi_shared;
        params.juce_type_name = "Windows Audio";
        params.input_endpoint_id = request.input;
        params.output_endpoint_id = request.output;
        params.container_id = request.container;
        return params;
    };
    const auto loop = independent_request(kCableOutId, kCableInId);
    auto saved_pair = loop;
    saved_pair.container = kSoftwareContainer;
    for (const auto& request : {loop, saved_pair}) {
        for (const bool reconnect : {false, true}) {
            auto params = params_for(request);
            params.reconnect_attempt = reconnect;
            const auto outcome =
                impl.open_device_on_message_thread(params, reconnect ? 0 : 1);
            PT_REQUIRE(!outcome.success && !outcome.recoverable);
            PT_REQUIRE_DETAIL(outcome.error_code ==
                                  patchtray::device_error_code::kVirtualCableLoop,
                              outcome.error_code);
        }
    }
    PT_REQUIRE(type.created.empty());
    PT_REQUIRE(!impl.audio_callback_registered.load());

    // The same check lets every other route through.
    const auto fine =
        impl.resolve_split_open_target(params_for(independent_request(
            kMicId, kPhonesId)));
    PT_REQUIRE_DETAIL(fine.outcome.success, fine.outcome.error_message);

    // A probe opens devices too.
    patchtray::DeviceDescriptor row;
    row.backend = DeviceBackend::wasapi_shared;
    row.juce_type_name = "Windows Audio";
    row.input_endpoint_id = loop.input;
    row.output_endpoint_id = loop.output;
    row.container_id = loop.container;
    patchtray::Event event;
    while (engine.poll_event(event)) {
    }
    impl.probe_device_on_message_thread(row,
                                        impl.probe_request_generation.load());
    bool refused = false;
    while (engine.poll_event(event)) {
        if (event.kind != patchtray::EVENT_DEVICE_CAPABILITIES) continue;
        const auto json = juce::JSON::parse(juce::String(event.message));
        refused = json["error"].toString() == "virtual_cable_loop";
    }
    PT_REQUIRE(refused && type.created.empty());
}

// The other three systems that name Windows endpoints. They have no separate
// routes: an earlier version listed the two ends there as one device.
void test_61_the_loop_is_refused_in_every_system_that_names_endpoints() {
    using patchtray::device_error_code::kVirtualCableLoop;
    struct System {
        const char* wire;
        const char* type_name;
        DeviceBackend backend;
    };
    const std::array<System, 3> systems{{
        {"wasapi_exclusive", "Windows Audio (Exclusive Mode)",
         DeviceBackend::wasapi_exclusive},
        {"wasapi_low_latency", "Windows Audio (Low Latency Mode)",
         DeviceBackend::wasapi_low_latency},
        {"direct_sound", "DirectSound", DeviceBackend::direct_sound},
    }};
    for (const auto& system : systems) {
        const std::string name = system.wire;
        RouteRequest loop;
        loop.input = kCableOutId;
        loop.output = kCableInId;
        loop.container = kSoftwareContainer;
        loop.backend = system.wire;
        loop.type_name = system.type_name;
        RouteRequest other = loop;
        other.input = kMicId;
        other.output = kPhonesId;
        other.container = "{22222222-2222-2222-2222-222222222222}";

        ApplyHarness h;
        auto endpoints = endpoints_with_a_cable();
        h.impl.test_endpoint_scan_hook = [&endpoints] {
            return patchtray::EndpointScanResult{endpoints, true, {}};
        };
        // Nothing runs yet.
        auto result = h.apply(loop);
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::failed,
                          name);
        PT_REQUIRE_DETAIL(result.error_code == kVirtualCableLoop,
                          name + ": " + result.error_code);
        PT_REQUIRE_DETAIL(!result.active_session_available && h.opens.empty(),
                          name);

        // What is playing goes on, and is not opened again.
        result = h.apply(other);
        PT_REQUIRE_DETAIL(applied(result), name + ": " + result.error_code +
                                               " " + result.error_message);
        PT_REQUIRE_DETAIL(h.opens.size() == 1, name);
        result = h.apply(loop);
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::failed,
                          name);
        PT_REQUIRE_DETAIL(result.error_code == kVirtualCableLoop,
                          name + ": " + result.error_code);
        PT_REQUIRE_DETAIL(
            result.active_session_available && !result.rollback_attempted, name);
        PT_REQUIRE_DETAIL(h.opens.size() == 1, name);
        PT_REQUIRE_DETAIL(h.impl.audio_callback.session_ready(), name);
        PT_REQUIRE_DETAIL(
            h.impl.active_device_identity.input_endpoint_id == kMicId, name);
    }

    // The open itself. These are the only device types, so that no real one is
    // ever listed.
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    std::vector<EndpointType*> types;
    for (const auto& system : systems) {
        auto fake = std::make_unique<EndpointType>(system.type_name);
        types.push_back(fake.get());
        impl.device_manager.addAudioDeviceType(std::move(fake));
    }
    impl.test_endpoint_scan_hook = [] {
        return patchtray::EndpointScanResult{endpoints_with_a_cable(), true,
                                             {}};
    };
    for (const auto& system : systems) {
        const std::string name = system.wire;
        for (const bool reconnect : {false, true}) {
            Impl::DeviceOpenParams params;
            params.backend = system.backend;
            params.juce_type_name = system.type_name;
            params.input_endpoint_id = kCableOutId;
            params.output_endpoint_id = kCableInId;
            params.container_id = kSoftwareContainer;
            params.reconnect_attempt = reconnect;
            PT_REQUIRE_DETAIL(impl.route_is_virtual_cable_loop(params), name);
            const auto outcome =
                impl.open_device_on_message_thread(params, reconnect ? 0 : 1);
            PT_REQUIRE_DETAIL(!outcome.success && !outcome.recoverable, name);
            PT_REQUIRE_DETAIL(outcome.error_code == kVirtualCableLoop,
                              name + ": " + outcome.error_code);
        }
    }
    for (const auto* type : types) PT_REQUIRE(type->created.empty());
    PT_REQUIRE(!impl.audio_callback_registered.load());
}

}  // namespace

int patchtray_run_independent_route_tests() {
    const std::array<NamedTest, 61> tests{{
        {"01 kernel has unity gain in every phase",
         test_01_kernel_has_unity_gain_in_every_phase},
        {"02 unsupported formats are rejected, not clamped",
         test_02_unsupported_formats_are_rejected_not_clamped},
        {"03 equal clocks are transparent", test_03_equal_clocks_are_transparent},
        {"04 rate pairs convert cleanly", test_04_rate_pairs_convert_cleanly},
        {"05 opposed clock drift is absorbed",
         test_05_opposed_clock_drift_is_absorbed},
        {"06 capture gap is silent, counted once, and recovers",
         test_06_capture_gap_is_silent_counted_once_and_recovers},
        {"07 render stall never accumulates latency",
         test_07_render_stall_never_accumulates_latency},
        {"08 live format change never replays old audio",
         test_08_live_format_change_never_replays_old_audio},
        {"09 live changes are bounded by the allocation",
         test_09_live_changes_are_bounded_by_the_allocation},
        {"10 channels stay separate and missing ones are silent",
         test_10_channels_stay_separate_and_missing_ones_are_silent},
        {"11 opens two exact one-directional devices",
         test_11_opens_two_exact_one_directional_devices},
        {"12 engine sees one device and one callback",
         test_12_engine_sees_one_device_and_one_callback},
        {"13 any endpoint failure closes both",
         test_13_any_endpoint_failure_closes_both},
        {"14 uncombinable formats are not retryable",
         test_14_uncombinable_formats_are_not_retryable},
        {"15 silent input device is reported",
         test_15_silent_input_device_is_reported},
        {"16 input restart at a new rate keeps the session",
         test_16_input_restart_at_a_new_rate_keeps_the_session},
        {"17 input channel change forces a reopen",
         test_17_input_channel_change_forces_a_reopen},
        {"18 output restart uses the normal engine lifecycle",
         test_18_output_restart_uses_the_normal_engine_lifecycle},
        {"19 paired sessions are unchanged", test_19_paired_sessions_are_unchanged},
        {"20 route identity is stable and fail-closed",
         test_20_route_identity_is_stable_and_fail_closed},
        {"21 catalog offers every cross-container pair once",
         test_21_catalog_offers_every_cross_container_pair_once},
        {"22 apply rejects mismatched routes before touching audio",
         test_22_apply_rejects_mismatched_routes_before_touching_audio},
        {"23 only a real change reopens the route",
         test_23_only_a_real_change_reopens_the_route},
        {"24 failed route rolls back to the previous route",
         test_24_failed_route_rolls_back_to_the_previous_route},
        {"25 telemetry and advisories", test_25_telemetry_and_advisories},
        {"26 a closing session is hidden and never blocks telemetry",
         test_26_a_closing_session_is_hidden_and_never_blocks_telemetry},
        {"27 telemetry runs while sessions close and reopen",
         test_27_telemetry_runs_while_sessions_close_and_reopen},
        {"28 device values are published by the device callback",
         test_28_device_values_are_published_by_the_device_callback},
        {"29 preferred rate is used only when the device accepts it",
         test_29_preferred_rate_is_used_only_when_the_device_accepts_it},
        {"30 recovery remembers the selected format",
         test_30_recovery_remembers_the_selected_format},
        {"31 reconnect and settings agree on the selected rate",
         test_31_reconnect_and_settings_agree_on_the_selected_rate},
        {"32 recovery never touches an apply in flight",
         test_32_recovery_never_touches_an_apply_in_flight},
        {"33 stop mutes at once and beats older work",
         test_33_stop_mutes_at_once_and_beats_older_work},
        {"34 a restart between two ticks is resumed",
         test_34_a_restart_between_two_ticks_is_resumed},
        {"35 only the prepared stream goes live",
         test_35_only_the_prepared_stream_goes_live},
        {"36 direct device values come from its own callback",
         test_36_direct_device_values_come_from_its_own_callback},
        {"37 telemetry never sees half a reconnect target",
         test_37_telemetry_never_sees_half_a_reconnect_target},
        {"38 preferred buffer follows the same rule as the rate",
         test_38_preferred_buffer_follows_the_same_rule_as_the_rate},
        {"39 reconnect and settings agree on the selected buffer",
         test_39_reconnect_and_settings_agree_on_the_selected_buffer},
        {"40 going live fades in exactly once",
         test_40_going_live_fades_in_exactly_once},
        {"41 apply waits for input without blocking",
         test_41_apply_waits_for_input_without_blocking},
        {"42 waiting for input can be cancelled, replaced, or stopped",
         test_42_waiting_for_input_can_be_cancelled_replaced_or_stopped},
        {"43 recovery waits for input and keeps retrying",
         test_43_recovery_waits_for_input_and_keeps_retrying},
        {"44 an exception during an apply closes the session",
         test_44_an_exception_during_an_apply_closes_the_session},
        {"45 merged wake-ups leave no hidden delay",
         test_45_merged_wakeups_leave_no_hidden_delay},
        {"46 an outage counts once", test_46_an_outage_counts_once},
        {"47 the headphone copy tolerates plug-in run time",
         test_47_the_headphone_copy_tolerates_plugin_run_time},
        {"48 bursts and drift never accumulate delay",
         test_48_bursts_and_drift_never_accumulate_delay},
        {"49 without reconnect a loss is reported once and stays muted",
         test_49_without_reconnect_a_loss_is_reported_once_and_stays_muted},
        {"50 closing on purpose is never a loss",
         test_50_closing_on_purpose_is_never_a_loss},
        {"51 a lost session never reports running",
         test_51_a_lost_session_never_reports_running},
        {"52 the VoiceMeeter engine only affects its own driver",
         test_52_the_voicemeeter_engine_only_affects_its_own_driver},
        {"53 the reconnect preference changes without a reopen",
         test_53_the_reconnect_preference_changes_without_a_reopen},
        {"54 an unconfirmed apply never resumes a lost session",
         test_54_an_unconfirmed_apply_never_resumes_a_lost_session},
        {"55 a lost route is really reopened once",
         test_55_a_lost_route_is_really_reopened_once},
        {"56 a failed reopen of a lost route leaves nothing open",
         test_56_a_failed_reopen_of_a_lost_route_leaves_nothing_open},
        {"57 an ASIO session follows the same rules",
         test_57_an_asio_session_follows_the_same_rules},
        {"58 the catalog shows the cable loop but never offers it",
         test_58_catalog_shows_the_cable_loop_but_never_offers_it},
        {"59 the cable loop is refused before a device opens",
         test_59_the_cable_loop_is_refused_before_a_device_opens},
        {"60 every open refuses the cable loop",
         test_60_every_open_refuses_the_cable_loop},
        {"61 the loop is refused in every system that names endpoints",
         test_61_the_loop_is_refused_in_every_system_that_names_endpoints},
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
              << " independent route cases: " << passed << " passed, " << failed
              << " failed\n";
    return failed == 0 ? 0 : 1;
}
