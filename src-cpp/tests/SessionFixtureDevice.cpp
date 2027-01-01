// The in-memory audio devices described in SessionFixtureDevice.h. TEST ONLY.

#include "SessionFixtureDevice.h"

#include "AudioEngine.h"
#include "WindowsEndpointIdentity.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <limits>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

#if !PATCHTRAY_SESSION_FIXTURE
#error "SessionFixtureDevice.cpp belongs only to a PATCHTRAY_SESSION_FIXTURE build"
#endif
#if JUCE_WASAPI || JUCE_DIRECTSOUND || JUCE_ASIO || JUCE_JACK || \
    JUCE_USE_WINRT_MIDI || JUCE_USE_WINDOWS_MIDI_SERVICES ||     \
    !JUCE_FORCE_WINRT_MIDI
#error "The session fixture must be built without real audio and MIDI backends"
#endif

namespace patchtray {
namespace {

constexpr int kChannels = 2;
constexpr int kBlockFrames = 256;
constexpr double kSampleRate = 48000.0;
constexpr int kInputLatency = 256;
constexpr int kOutputLatency = 512;

constexpr double kAmplitude = 0.25;
constexpr int kCycleFrames = 64;  // 750 Hz
static_assert(kBlockFrames % kCycleFrames == 0);

constexpr const char* kTraceVariable = "PATCHTRAY_TEST_SINK_TRACE";
constexpr int kBlocksPerSummary = 16;
constexpr std::size_t kMaximumSummaries = 8192;

struct FixtureEndpoint {
    EndpointDirection direction;
    const char* id;
    const char* container;
    const char* name;
    const char* sink;  // name in the trace; outputs only
};

// IDs have the same form as real ones, but no real device has these GUIDs. The
// speakers come before the cable, which makes them the default output.
constexpr const char* kFixtureContainer =
    "{5E551013-0000-4F1C-8000-70617463687A}";
constexpr const char* kCableContainer =
    "{5E551013-0004-4F1C-8000-70617463687A}";
constexpr std::array<FixtureEndpoint, 3> kEndpoints{{
    {EndpointDirection::capture,
     "{0.0.1.00000000}.{5e551013-0001-4f1c-8000-70617463687a}",
     kFixtureContainer, "Fixture Microphone (PatchTray Session Fixture)", ""},
    {EndpointDirection::render,
     "{0.0.0.00000000}.{5e551013-0002-4f1c-8000-70617463687a}",
     kFixtureContainer, "Fixture Speakers (PatchTray Session Fixture)",
     "speakers"},
    {EndpointDirection::render,
     "{0.0.0.00000000}.{5e551013-0003-4f1c-8000-70617463687a}",
     kCableContainer, "Fixture Cable (PatchTray Cable)", "cable"},
}};

const FixtureEndpoint* find_endpoint(EndpointDirection direction,
                                     const juce::String& name) {
    for (const auto& endpoint : kEndpoints) {
        if (endpoint.direction == direction && name == endpoint.name) {
            return &endpoint;
        }
    }
    return nullptr;
}

const char* type_name() noexcept {
    return device_backend_juce_type_name(DeviceBackend::wasapi_shared);
}

// Records what one output device receives. begin() and finish() belong to the
// message thread and run while the device thread does not. add_block() belongs to
// the device thread, and neither allocates nor touches the file.
class SinkTrace {
public:
    void begin() {
        path_ = juce::SystemStats::getEnvironmentVariable(kTraceVariable, {});
        if (path_.isEmpty()) return;
        static std::atomic<int> runs{0};
        run_ = runs.fetch_add(1, std::memory_order_relaxed) + 1;
        summaries_.clear();
        summaries_.reserve(kMaximumSummaries);
        dropped_ = 0;
        peaks_ = {};
        blocks_ = 0;
    }

    void add_block(const float* const* output, int channels) noexcept {
        if (path_.isEmpty()) return;
        for (int channel = 0; channel < channels; ++channel) {
            float& peak = peaks_[static_cast<std::size_t>(channel)];
            for (int frame = 0; frame < kBlockFrames; ++frame) {
                const float sample = output[channel][frame];
                peak = std::isfinite(sample)
                           ? std::max(peak, std::abs(sample))
                           : std::numeric_limits<float>::infinity();
            }
        }
        if (++blocks_ == kBlocksPerSummary) end_summary();
    }

    void finish(const char* sink) {
        if (path_.isEmpty()) return;
        if (blocks_ > 0) end_summary();
        std::string text;
        for (const auto& summary : summaries_) {
            text += "{\"run\":" + std::to_string(run_) + ",\"sink\":\"" + sink +
                    "\",\"unix_ms\":" + std::to_string(summary.unix_ms) +
                    ",\"peak_l\":" + json_number(summary.peaks[0]) +
                    ",\"peak_r\":" + json_number(summary.peaks[1]) + "}\n";
        }
        static std::mutex file_mutex;
        const std::lock_guard<std::mutex> lock(file_mutex);
        std::ofstream file(std::filesystem::path(path_.toWideCharPointer()),
                           std::ios::app | std::ios::binary);
        file << text;
        file.close();
        if (!file || dropped_ > 0) {
            std::fprintf(stderr,
                         "session fixture: sink trace run %d (%s) %s, %zu "
                         "summaries dropped\n",
                         run_, sink, file ? "is incomplete" : "was not written",
                         dropped_);
        }
    }

private:
    struct Summary {
        std::int64_t unix_ms;
        std::array<float, kChannels> peaks;
    };

    void end_summary() noexcept {
        if (summaries_.size() < kMaximumSummaries) {
            const auto now = std::chrono::system_clock::now().time_since_epoch();
            summaries_.push_back(
                {std::chrono::duration_cast<std::chrono::milliseconds>(now)
                     .count(),
                 peaks_});
        } else {
            ++dropped_;
        }
        peaks_ = {};
        blocks_ = 0;
    }

    static std::string json_number(float value) {
        if (!std::isfinite(value)) return "null";
        std::array<char, 64> text{};
        std::snprintf(text.data(), text.size(), "%.6f",
                      static_cast<double>(value));
        return text.data();
    }

    juce::String path_;  // empty: not recording
    int run_ = 0;
    std::vector<Summary> summaries_;
    std::size_t dropped_ = 0;
    std::array<float, kChannels> peaks_{};
    int blocks_ = 0;
};

// One JUCE device with an output, an input, or both.
class FixtureDevice final : public juce::AudioIODevice, private juce::Thread {
public:
    FixtureDevice(const FixtureEndpoint* output, const FixtureEndpoint* input)
        : juce::AudioIODevice(output != nullptr ? output->name : input->name,
                              type_name()),
          juce::Thread("PatchTray session fixture"),
          output_(output),
          input_(input),
          // Keeps its precision when the test's window is hidden, unlike Sleep,
          // and does not change the system timer resolution.
          timer_(CreateWaitableTimerExW(nullptr, nullptr,
                                        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                                        TIMER_ALL_ACCESS)) {
        for (int frame = 0; frame < kBlockFrames; ++frame) {
            microphone_[static_cast<std::size_t>(frame)] =
                static_cast<float>(
                    kAmplitude * std::sin(juce::MathConstants<double>::twoPi *
                                          frame / kCycleFrames));
        }
    }

    ~FixtureDevice() override {
        close();
        if (timer_ != nullptr) CloseHandle(timer_);
    }

    const FixtureEndpoint* endpoint(bool as_input) const noexcept {
        return as_input ? input_ : output_;
    }

    juce::StringArray getInputChannelNames() override {
        if (input_ == nullptr) return {};
        return {"Input channel 1", "Input channel 2"};
    }
    juce::StringArray getOutputChannelNames() override {
        if (output_ == nullptr) return {};
        return {"Output channel 1", "Output channel 2"};
    }
    juce::Array<double> getAvailableSampleRates() override {
        return {kSampleRate};
    }
    juce::Array<int> getAvailableBufferSizes() override {
        return {kBlockFrames};
    }
    int getDefaultBufferSize() override { return kBlockFrames; }

    juce::String open(const juce::BigInteger& inputs,
                      const juce::BigInteger& outputs, double sample_rate,
                      int /*buffer_size*/) override {
        close();
        last_error_ = {};
        if (timer_ == nullptr) {
            last_error_ = "the session fixture needs a high-resolution timer";
        } else if (sample_rate > 0.0 && sample_rate != kSampleRate) {
            last_error_ = "the session fixture runs only at 48000 Hz";
        } else {
            active_inputs_ =
                inputs.getBitRange(0, input_ != nullptr ? kChannels : 0);
            active_outputs_ =
                outputs.getBitRange(0, output_ != nullptr ? kChannels : 0);
            open_ = true;
        }
        return last_error_;
    }

    void close() override {
        stop();
        open_ = false;
    }

    bool isOpen() override { return open_; }

    void start(juce::AudioIODeviceCallback* callback) override {
        if (!open_ || callback_ != nullptr || callback == nullptr) return;
        callback->audioDeviceAboutToStart(this);
        callback_ = callback;
        if (output_ != nullptr) trace_.begin();
        playing_.store(true, std::memory_order_release);
        if (!startThread(Priority::high)) stop();
    }

    // Waits for the block being processed, as a real device does.
    void stop() override {
        if (callback_ == nullptr) return;
        playing_.store(false, std::memory_order_release);
        stopThread(-1);
        std::exchange(callback_, nullptr)->audioDeviceStopped();
        if (output_ != nullptr) trace_.finish(output_->sink);
    }

    // The control thread asks this while the message thread starts and stops.
    bool isPlaying() override {
        return playing_.load(std::memory_order_acquire);
    }

    juce::String getLastError() override { return last_error_; }
    int getCurrentBufferSizeSamples() override { return kBlockFrames; }
    double getCurrentSampleRate() override { return kSampleRate; }
    int getCurrentBitDepth() override { return 32; }
    juce::BigInteger getActiveInputChannels() const override {
        return active_inputs_;
    }
    juce::BigInteger getActiveOutputChannels() const override {
        return active_outputs_;
    }
    int getInputLatencyInSamples() override {
        return input_ != nullptr ? kInputLatency : 0;
    }
    int getOutputLatencyInSamples() override {
        return output_ != nullptr ? kOutputLatency : 0;
    }
    // JUCE counts WASAPI xruns on the input side only.
    int getXRunCount() const noexcept override {
        return input_ != nullptr ? 0 : -1;
    }

private:
    using Clock = std::chrono::steady_clock;

    void run() override {
        constexpr auto period = std::chrono::duration_cast<Clock::duration>(
            std::chrono::duration<double>(kBlockFrames / kSampleRate));
        constexpr auto longest_backlog = std::chrono::milliseconds(100);

        // JUCE passes only the active channels, without gaps.
        const int inputs = active_inputs_.countNumberOfSetBits();
        const int outputs = active_outputs_.countNumberOfSetBits();
        const std::array<const float*, kChannels> in{microphone_.data(),
                                                     microphone_.data()};
        const std::array<float*, kChannels> out{sink_[0].data(),
                                                sink_[1].data()};
        auto due = Clock::now();
        while (!threadShouldExit()) {
            callback_->audioDeviceIOCallbackWithContext(
                in.data(), inputs, out.data(), outputs, kBlockFrames, {});
            if (outputs > 0) trace_.add_block(out.data(), outputs);
            due += period;
            const auto now = Clock::now();
            // Catch up after a short delay, but do not replay a long one.
            if (now - due > longest_backlog) due = now;
            wait_for(due - now);
        }
    }

    void wait_for(Clock::duration delay) noexcept {
        using Ticks = std::chrono::duration<LONGLONG, std::ratio<1, 10'000'000>>;
        LARGE_INTEGER relative;
        relative.QuadPart = -std::chrono::duration_cast<Ticks>(delay).count();
        if (relative.QuadPart >= 0) return;
        SetWaitableTimer(timer_, &relative, 0, nullptr, nullptr, FALSE);
        // Bounded, so that a failed call above cannot block stop().
        WaitForSingleObject(timer_, 100);
    }

    const FixtureEndpoint* const output_;  // null: capture only
    const FixtureEndpoint* const input_;   // null: playback only
    HANDLE timer_;
    juce::BigInteger active_inputs_;
    juce::BigInteger active_outputs_;
    juce::String last_error_;
    juce::AudioIODeviceCallback* callback_ = nullptr;
    bool open_ = false;
    std::atomic<bool> playing_{false};
    SinkTrace trace_;
    std::array<float, kBlockFrames> microphone_{};
    std::array<std::array<float, kBlockFrames>, kChannels> sink_{};
};

class FixtureType final : public juce::AudioIODeviceType {
public:
    FixtureType() : juce::AudioIODeviceType(type_name()) {}

    void scanForDevices() override {}
    juce::StringArray getDeviceNames(bool want_input) const override {
        juce::StringArray names;
        for (const auto& endpoint : kEndpoints) {
            if ((endpoint.direction == EndpointDirection::capture) ==
                want_input) {
                names.add(endpoint.name);
            }
        }
        return names;
    }
    int getDefaultDeviceIndex(bool) const override { return 0; }
    int getIndexOfDevice(juce::AudioIODevice* device,
                         bool as_input) const override {
        const auto* fixture = dynamic_cast<const FixtureDevice*>(device);
        const auto* endpoint =
            fixture != nullptr ? fixture->endpoint(as_input) : nullptr;
        return endpoint != nullptr
                   ? getDeviceNames(as_input).indexOf(endpoint->name)
                   : -1;
    }
    bool hasSeparateInputsAndOutputs() const override { return true; }

    // An empty name leaves out that side, as in JUCE's own WASAPI type.
    juce::AudioIODevice* createDevice(const juce::String& output_name,
                                      const juce::String& input_name) override {
        const auto* output =
            find_endpoint(EndpointDirection::render, output_name);
        const auto* input =
            find_endpoint(EndpointDirection::capture, input_name);
        const bool unknown = (output == nullptr && output_name.isNotEmpty()) ||
                             (input == nullptr && input_name.isNotEmpty());
        if (unknown || (output == nullptr && input == nullptr)) return nullptr;
        if (output != nullptr && input != nullptr &&
            std::string_view(output->container) != input->container) {
            return nullptr;
        }
        return new FixtureDevice(output, input);
    }
};

}  // namespace

void install_session_fixture(juce::AudioDeviceManager& manager) {
    // JUCE_FORCE_WINRT_MIDI without WinRT leaves JUCE no MIDI backend. Stop here
    // if a JUCE update ever changes that.
    if (juce::ump::Endpoints::getInstance()->getBackend().has_value()) {
        throw std::runtime_error("the session fixture found a real MIDI backend");
    }
    manager.addAudioDeviceType(std::make_unique<FixtureType>());
}

// Replaces the Core Audio scan in WindowsEndpointIdentity.cpp.
EndpointScanResult scan_active_endpoints() {
    EndpointScanResult result;
    for (const auto& endpoint : kEndpoints) {
        EndpointIdentity identity;
        identity.endpoint_id = endpoint.id;
        identity.direction = endpoint.direction;
        identity.friendly_name = endpoint.name;
        identity.container_id = endpoint.container;
        identity.mix_format_channels = kChannels;
        result.endpoints.push_back(std::move(identity));
    }
    result.ok = true;
    return result;
}

}  // namespace patchtray
