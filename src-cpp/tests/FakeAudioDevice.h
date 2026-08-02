#pragma once

// Test-only fake JUCE device types shared by SplitDuplexSessionTests.cpp and
// the legacy cadence-qualification compatibility tests.
// A fake juce::AudioIODeviceType hands out a fake juce::AudioIODevice that
// records every createDevice/open/start/stop/close call, reports a
// configurable negotiated format, and can pump deterministic callbacks
// through any registered juce::AudioIODeviceCallback via virtual time — no
// audio hardware and no real-time sleeps.
//
// Per-format behavior maps are keyed by the REQUESTED format the session
// passes to open(), so one fake type can serve a whole candidate matrix:
// cadence_ratio_by_format scales the delivered callback rate (1.0 = on-rate,
// 0.906 = the Scarlett defect), fail_open_by_format / fail_start_by_format
// refuse specific pairs, and actual_format_by_requested_format makes open()
// succeed but negotiate a different rate/block (format-mismatch path).

#include <chrono>
#include <cmath>
#include <cstdint>
#include <map>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>

#include "../src/engine/AudioEngineCadenceProbe.h"

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

namespace patchtray_test {

class FakeType;

struct FakeDeviceConfig {
    bool fail_open = false;
    bool fail_start = false;
    // Raise a structured exception inside start()/stop() to exercise the
    // SEH guards (Windows). On other platforms these degrade to a plain
    // fail_start / fail_stop so the lifecycle assertions still hold.
    bool fault_start = false;
    bool fault_stop = false;
    double actual_rate = 48000.0;
    int actual_buffer = 144;
    int actual_in_ch = 2;
    int actual_out_ch = 2;
    int in_latency = 10;
    int out_latency = 20;
    // JUCE returns -1 when a backend has no native xrun counter. The fake
    // models WASAPI by default, where the counter starts at zero and grows
    // when the driver reports a capture discontinuity.
    bool supports_device_xrun_count = true;
    int initial_device_xrun_count = 0;

    // Per-requested-format behavior (key = {requested rate, requested
    // buffer}). Absent entries fall back to the scalar fields above.
    std::map<patchtray::ExclusiveCadenceFormatKey, double>
        cadence_ratio_by_format;
    std::map<patchtray::ExclusiveCadenceFormatKey, bool> fail_open_by_format;
    std::map<patchtray::ExclusiveCadenceFormatKey, bool> fail_start_by_format;
    std::map<patchtray::ExclusiveCadenceFormatKey,
             patchtray::ExclusiveCadenceFormatKey>
        actual_format_by_requested_format;
};

// Records the arguments JUCE would receive and reports configurable "actual"
// format/latency/masks, decoupling what the session REQUESTS from what the
// device REPORTS (exactly the seam the production code validates against).
class FakeDevice final : public juce::AudioIODevice {
public:
    explicit FakeDevice(const FakeDeviceConfig& config)
        : juce::AudioIODevice("Fake Device", "Fake"),
          config_(config),
          negotiated_rate_(config.actual_rate),
          negotiated_buffer_(config.actual_buffer),
          device_xrun_count_(config.initial_device_xrun_count) {}
    ~FakeDevice() override;

    // Non-owning back-pointer set by FakeType::createDevice; lets open()
    // consume the type's transient-failure counters, which must persist
    // across device instances (every retry creates a NEW device).
    FakeType* owner = nullptr;

    // --- recorded calls ---
    int open_call_count = 0;
    int start_call_count = 0;
    int stop_call_count = 0;
    int close_call_count = 0;
    juce::BigInteger last_open_in_mask;
    juce::BigInteger last_open_out_mask;
    double last_open_rate = -1.0;
    int last_open_buffer = -1;
    juce::AudioIODeviceCallback* last_callback = nullptr;

    // Test helper: drive one duplex block through the registered callback so
    // observers see both directions arrive in ONE callback.
    void pump_one_block(int in_ch, int out_ch, int frames) {
        if (last_callback == nullptr) return;
        std::vector<std::vector<float>> in_planes(
            static_cast<std::size_t>(in_ch),
            std::vector<float>(static_cast<std::size_t>(frames), 0.0f));
        std::vector<std::vector<float>> out_planes(
            static_cast<std::size_t>(out_ch),
            std::vector<float>(static_cast<std::size_t>(frames), 0.0f));
        std::vector<const float*> in_ptrs(static_cast<std::size_t>(in_ch), nullptr);
        std::vector<float*> out_ptrs(static_cast<std::size_t>(out_ch), nullptr);
        for (int ch = 0; ch < in_ch; ++ch) {
            in_ptrs[static_cast<std::size_t>(ch)] =
                in_planes[static_cast<std::size_t>(ch)].data();
        }
        for (int ch = 0; ch < out_ch; ++ch) {
            out_ptrs[static_cast<std::size_t>(ch)] =
                out_planes[static_cast<std::size_t>(ch)].data();
        }
        juce::AudioIODeviceCallbackContext context;
        last_callback->audioDeviceIOCallbackWithContext(
            in_ptrs.data(), in_ch, out_ptrs.data(), out_ch, frames, context);
    }

    // Deterministic cadence pump for the legacy qualification test suite:
    // delivers floor(elapsed_s * requested_rate / requested_buffer * ratio +
    // carried remainder) callbacks synchronously, preserving the fractional
    // remainder between advances. Never sleeps on real time.
    void advance_virtual_time(std::chrono::nanoseconds elapsed) {
        if (!playing_ || last_callback == nullptr) return;
        const double seconds =
            std::chrono::duration<double>(elapsed).count();
        const double rate =
            last_open_rate > 0.0 ? last_open_rate : negotiated_rate_;
        const double buffer = last_open_buffer > 0
                                  ? static_cast<double>(last_open_buffer)
                                  : static_cast<double>(negotiated_buffer_);
        if (seconds <= 0.0 || rate <= 0.0 || buffer <= 0.0) return;
        const patchtray::ExclusiveCadenceFormatKey key{
            static_cast<std::uint32_t>(std::llround(
                last_open_rate > 0.0 ? last_open_rate : negotiated_rate_)),
            static_cast<std::uint32_t>(
                last_open_buffer > 0 ? last_open_buffer : negotiated_buffer_)};
        double ratio = 1.0;
        if (const auto it = config_.cadence_ratio_by_format.find(key);
            it != config_.cadence_ratio_by_format.end()) {
            ratio = it->second;
        }
        fractional_remainder_ += seconds * rate / buffer * ratio;
        const auto whole = static_cast<std::uint64_t>(fractional_remainder_);
        fractional_remainder_ -= static_cast<double>(whole);
        for (std::uint64_t i = 0; i < whole; ++i) {
            pump_one_block(config_.actual_in_ch, config_.actual_out_ch,
                           negotiated_buffer_);
        }
    }

    // Simulate a driver-initiated stop mid-measurement (no callback
    // notification race: the probe polls isPlaying()).
    void simulate_external_stop() { playing_ = false; }

    // Change the delivered cadence ratio mid-run (models hardware that is
    // on-rate for its first second and only then settles into a deficit).
    void set_cadence_ratio(const patchtray::ExclusiveCadenceFormatKey& key,
                           double ratio) {
        config_.cadence_ratio_by_format[key] = ratio;
    }

    // Simulate the native device's cumulative discontinuity counter.
    void set_device_xrun_count(int count) { device_xrun_count_ = count; }
    void increment_device_xrun_count(int delta = 1) {
        device_xrun_count_ += delta;
    }

    // --- juce::AudioIODevice ---
    juce::StringArray getOutputChannelNames() override {
        juce::StringArray names;
        for (int ch = 0; ch < config_.actual_out_ch; ++ch) {
            names.add("Out " + juce::String(ch + 1));
        }
        return names;
    }
    juce::StringArray getInputChannelNames() override {
        juce::StringArray names;
        for (int ch = 0; ch < config_.actual_in_ch; ++ch) {
            names.add("In " + juce::String(ch + 1));
        }
        return names;
    }
    juce::Array<double> getAvailableSampleRates() override {
        return {44100.0, 48000.0, 96000.0};
    }
    juce::Array<int> getAvailableBufferSizes() override {
        return {128, 144, 256, 480};
    }
    int getDefaultBufferSize() override { return 480; }

    juce::String open(const juce::BigInteger& inputChannels,
                      const juce::BigInteger& outputChannels, double sampleRate,
                      int bufferSizeSamples) override {
        ++open_call_count;
        last_open_in_mask = inputChannels;
        last_open_out_mask = outputChannels;
        last_open_rate = sampleRate;
        last_open_buffer = bufferSizeSamples;
        const patchtray::ExclusiveCadenceFormatKey requested{
            static_cast<std::uint32_t>(std::llround(
                sampleRate > 0.0 ? sampleRate : config_.actual_rate)),
            static_cast<std::uint32_t>(
                bufferSizeSamples > 0 ? bufferSizeSamples
                                      : config_.actual_buffer)};
        if (config_.fail_open) {
            open_ = false;
            return "fake open failure";
        }
        if (const auto it = config_.fail_open_by_format.find(requested);
            it != config_.fail_open_by_format.end() && it->second) {
            open_ = false;
            return "fake per-format open failure";
        }
        // Transient failure: fail the first N opens of this format, then
        // succeed — models an exclusive endpoint still releasing after the
        // previous close (the retry-backoff seam). The counter lives on the
        // type because every retry creates a fresh device instance.
        if (consume_transient_open_failure(requested)) {
            open_ = false;
            return "fake transient open failure";
        }
        // A successful open may still negotiate a different rate/block —
        // the format-mismatch seam.
        if (const auto it =
                config_.actual_format_by_requested_format.find(requested);
            it != config_.actual_format_by_requested_format.end()) {
            negotiated_rate_ =
                static_cast<double>(it->second.sample_rate_hz);
            negotiated_buffer_ =
                static_cast<int>(it->second.buffer_size_samples);
        }
        open_ = true;
        return {};
    }
    void close() override {
        ++close_call_count;
        open_ = false;
        playing_ = false;
    }
    bool isOpen() override { return open_; }

    void start(juce::AudioIODeviceCallback* callback) override {
        ++start_call_count;
        last_callback = callback;
#if defined(_WIN32)
        if (config_.fault_start) {
            // A structured exception the SEH guard in SplitDuplexSession must
            // catch; under /EHsc no C++ handler would ever see this.
            RaiseException(0xE0000001u, 0, 0, nullptr);
        }
#else
        if (config_.fault_start) {
            playing_ = false;
            return;
        }
#endif
        const patchtray::ExclusiveCadenceFormatKey requested{
            static_cast<std::uint32_t>(std::llround(
                last_open_rate > 0.0 ? last_open_rate : config_.actual_rate)),
            static_cast<std::uint32_t>(
                last_open_buffer > 0 ? last_open_buffer
                                     : config_.actual_buffer)};
        if (config_.fail_start) {
            playing_ = false;
            return;
        }
        if (const auto it = config_.fail_start_by_format.find(requested);
            it != config_.fail_start_by_format.end() && it->second) {
            playing_ = false;
            return;
        }
        playing_ = true;
        if (callback != nullptr) {
            callback->audioDeviceAboutToStart(this);
        }
    }
    void stop() override {
        ++stop_call_count;
#if defined(_WIN32)
        if (config_.fault_stop) {
            RaiseException(0xE0000002u, 0, 0, nullptr);
        }
#endif
        if (playing_ && last_callback != nullptr) {
            last_callback->audioDeviceStopped();
        }
        playing_ = false;
    }
    bool isPlaying() override { return playing_; }
    juce::String getLastError() override { return {}; }

    int getCurrentBufferSizeSamples() override { return negotiated_buffer_; }
    double getCurrentSampleRate() override { return negotiated_rate_; }
    int getCurrentBitDepth() override { return 32; }
    juce::BigInteger getActiveOutputChannels() const override {
        juce::BigInteger mask;
        mask.setRange(0, config_.actual_out_ch, true);
        return mask;
    }
    juce::BigInteger getActiveInputChannels() const override {
        juce::BigInteger mask;
        mask.setRange(0, config_.actual_in_ch, true);
        return mask;
    }
    int getOutputLatencyInSamples() override { return config_.out_latency; }
    int getInputLatencyInSamples() override { return config_.in_latency; }
    int getXRunCount() const noexcept override {
        return config_.supports_device_xrun_count ? device_xrun_count_ : -1;
    }

private:
    // Defined below, after FakeType is complete (it consumes the type's
    // transient-failure counter). Returns true when this open must fail.
    bool consume_transient_open_failure(
        const patchtray::ExclusiveCadenceFormatKey& requested);

    FakeDeviceConfig config_;
    double negotiated_rate_;
    int negotiated_buffer_;
    int device_xrun_count_;
    double fractional_remainder_ = 0.0;
    bool open_ = false;
    bool playing_ = false;
};

// --- Fake device type ----------------------------------------------------------

class FakeType final : public juce::AudioIODeviceType {
public:
    FakeType() : juce::AudioIODeviceType("Fake") {}

    FakeDeviceConfig config;
    bool fail_create = false;
    int create_call_count = 0;
    juce::String last_output_name;
    juce::String last_input_name;
    FakeDevice* last_created = nullptr;  // non-owning observer; session owns it
    int last_destroyed_close_call_count = 0;

    // Transient open failures per requested format: the first N opens fail,
    // then the format opens cleanly. Persists across device instances
    // (each retry creates a new FakeDevice), so it lives on the type.
    std::map<patchtray::ExclusiveCadenceFormatKey, int>
        remaining_open_failures_by_format;

    void scanForDevices() override {}
    juce::StringArray getDeviceNames(bool) const override {
        return {"Render Token", "Capture Token"};
    }
    int getDefaultDeviceIndex(bool) const override { return 0; }
    int getIndexOfDevice(juce::AudioIODevice*, bool) const override { return 0; }
    bool hasSeparateInputsAndOutputs() const override { return true; }
    juce::AudioIODevice* createDevice(const juce::String& outputDeviceName,
                                      const juce::String& inputDeviceName) override {
        ++create_call_count;
        last_output_name = outputDeviceName;
        last_input_name = inputDeviceName;
        if (fail_create) {
            return nullptr;
        }
        auto* device = new FakeDevice(config);
        device->owner = this;
        last_created = device;
        return device;
    }
};

inline FakeDevice::~FakeDevice() {
    if (owner != nullptr) {
        owner->last_destroyed_close_call_count = close_call_count;
        if (owner->last_created == this) owner->last_created = nullptr;
    }
}

inline bool FakeDevice::consume_transient_open_failure(
    const patchtray::ExclusiveCadenceFormatKey& requested) {
    if (owner == nullptr) return false;
    auto it = owner->remaining_open_failures_by_format.find(requested);
    if (it != owner->remaining_open_failures_by_format.end() &&
        it->second > 0) {
        --it->second;
        return true;
    }
    return false;
}

// --- Counting lifecycle callback -------------------------------------------------

class CountingCallback final : public juce::AudioIODeviceCallback {
public:
    int about_to_start_count = 0;
    int stopped_count = 0;
    int io_count = 0;
    int last_num_in = -1;
    int last_num_out = -1;
    juce::AudioIODevice* last_start_device = nullptr;

    void audioDeviceAboutToStart(juce::AudioIODevice* device) override {
        ++about_to_start_count;
        last_start_device = device;
    }
    void audioDeviceStopped() override { ++stopped_count; }
    void audioDeviceIOCallbackWithContext(const float* const*, int numInputChannels,
                                          float* const*, int numOutputChannels,
                                          int,
                                          const juce::AudioIODeviceCallbackContext&) override {
        ++io_count;
        last_num_in = numInputChannels;
        last_num_out = numOutputChannels;
    }
};

}  // namespace patchtray_test
