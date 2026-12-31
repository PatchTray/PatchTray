// Hardware-free tests for the optional headphone copy of the main output
// (HeadphoneMonitor.h).
//
//   01-02  JSON interface and event limits.
//   03-05  The tap in the main callback: exact copy, untouched main output, and
//          detaching while the callback runs.
//   06-09  HeadphoneMonitor: rates, channel mapping, ramps, broken samples.
//   10-15  Commands through the engine: default off, validation, updates in
//          place, reopening, failures, and event limits.
//   16-21  Route lifecycle: graph edits, device switch, Stop, stale commands,
//          main restarts, and headphone loss or format change.
//   22-25  Independent main route, a suspended main callback, all threads at
//          once, and shutdown while both devices run.
//   26-28  Closing without a click: the device plays the fade before it stops,
//          and a slow or stopped device never holds the message thread for long.
//   29-39  An ASIO main route, opened by the production code on a fake driver:
//          its name in the command, formats, sparse channels, refusals, driver
//          resets, unannounced changes, updates, lifecycle, and shutdown.
//   40-44  The ASIO main route itself: only the saved driver is ever loaded or
//          heard, whatever JUCE would fall back to, and its loss is reported.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on.
// TestMain.cpp calls patchtray_run_headphone_monitor_tests().

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <functional>
#include <iostream>
#include <limits>
#include <map>
#include <memory>
#include <mutex>
#include <random>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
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
// can drive the engine without production test seams.
#define private public
#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#include "../src/engine/HeadphoneMonitor.h"
#undef private

#include "SafetyLimits.h"
#include "WindowsEndpointIdentity.h"
#include "../src/engine/AudioEngineImpl.h"
#include "../src/engine/AudioEngineSplitDuplex.h"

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

using patchtray::HeadphoneMonitor;
using patchtray::HeadphoneMonitorRequest;
using patchtray::HeadphoneMonitorState;
using patchtray::PostFaderTap;
using patchtray::SplitDuplexOpenParams;
using patchtray::SplitDuplexSession;
using Impl = patchtray::AudioEngine::Impl;
using Health = HeadphoneMonitor::Health;
using Block = std::vector<std::vector<float>>;

constexpr double kPi = 3.14159265358979323846;
constexpr float kUnwritten = 99.0f;

const std::string kMicId = "{0.0.1.00000000}.{mic}";
const std::string kSpeakersId = "{0.0.0.00000000}.{speakers}";
const std::string kPhonesId = "{0.0.0.00000000}.{phones}";
const std::string kHeadsetId = "{0.0.0.00000000}.{headset}";
const std::string kAsioDriver = "Interface ASIO";
const std::string kOtherAsioDriver = "Other ASIO";

// --- Fake devices -------------------------------------------------------------------

struct DeviceConfig {
    double rate = 48'000.0;
    int block = 480;
    int channels = 2;
    int latency = 480;
    bool fail_create = false;
    bool fail_open = false;
    bool fail_start = false;
    bool fault_start = false;
};

// The part of a fake device that outlives it, so that a test thread can keep
// calling pump() while the engine closes and deletes the device.
struct Stream {
    DeviceConfig config;
    bool has_input = false;
    std::mutex mutex;  // like JUCE, stop() waits for a running callback
    juce::AudioIODeviceCallback* callback = nullptr;
    bool playing = false;
    bool open = false;
    double requested_rate = -1.0;
    juce::BigInteger inputs;
    juce::BigInteger outputs;
    // ASIO only: what the driver offers besides its current format, and who
    // keeps its own settings when an application asks for another one.
    std::vector<double> rates;
    std::vector<int> blocks;
    std::function<void(double, int)> store_format;
    Block in;   // set by the test
    Block out;  // result of the latest callback
    std::chrono::steady_clock::time_point stopped;  // when it last was

    void set_input(float value) {
        in.assign(2, std::vector<float>(static_cast<std::size_t>(config.block),
                                        value));
    }

    // One callback. Returns false when the stream is stopped.
    bool pump() {
        const std::lock_guard<std::mutex> lock(mutex);
        if (!playing) return false;
        const auto frames = static_cast<std::size_t>(config.block);
        const auto count =
            static_cast<std::size_t>(outputs.countNumberOfSetBits());
        out.assign(count, std::vector<float>(frames, kUnwritten));
        std::vector<const float*> reads;
        std::vector<float*> writes;
        if (has_input) {
            if (in.empty()) set_input(0.0f);
            for (auto& channel : in) reads.push_back(channel.data());
            reads.resize(static_cast<std::size_t>(inputs.countNumberOfSetBits()));
        }
        for (auto& channel : out) writes.push_back(channel.data());
        callback->audioDeviceIOCallbackWithContext(
            reads.data(), static_cast<int>(reads.size()), writes.data(),
            static_cast<int>(writes.size()), config.block, {});
        return true;
    }
};

class FakeDevice final : public juce::AudioIODevice {
public:
    FakeDevice(std::shared_ptr<Stream> stream, const juce::String& name,
               const juce::String& type_name = "Windows Audio")
        : juce::AudioIODevice(name, type_name), stream_(std::move(stream)) {}
    ~FakeDevice() override { close(); }

    juce::StringArray getOutputChannelNames() override {
        juce::StringArray names;
        for (int i = 0; i < stream_->config.channels; ++i) {
            names.add("Channel " + juce::String(i + 1));
        }
        return names;
    }
    juce::StringArray getInputChannelNames() override {
        return stream_->has_input ? juce::StringArray{"Left", "Right"}
                                  : juce::StringArray{};
    }
    juce::Array<double> getAvailableSampleRates() override {
        juce::Array<double> rates{stream_->config.rate};
        for (const double rate : stream_->rates) rates.addIfNotAlreadyThere(rate);
        return rates;
    }
    juce::Array<int> getAvailableBufferSizes() override {
        juce::Array<int> blocks{stream_->config.block};
        for (const int block : stream_->blocks) blocks.addIfNotAlreadyThere(block);
        return blocks;
    }
    int getDefaultBufferSize() override { return stream_->config.block; }
    juce::String open(const juce::BigInteger& inputs,
                      const juce::BigInteger& outputs, double rate,
                      int block) override {
        stream_->requested_rate = rate;
        if (stream_->config.fail_open) return "fake device refused";
        if (stream_->store_format &&
            (rate != stream_->config.rate || block != stream_->config.block)) {
            stream_->config.rate = rate;
            stream_->config.block = block;
            stream_->store_format(rate, block);
        }
        requested_ = outputs;
        stream_->inputs.clear();
        if (stream_->has_input) stream_->inputs.setRange(0, 2, true);
        if (getTypeName() == "ASIO") stream_->inputs &= inputs;
        update_mask();
        stream_->open = true;
        return {};
    }
    void close() override {
        stop();
        stream_->open = false;
    }
    bool isOpen() override { return stream_->open; }
    void start(juce::AudioIODeviceCallback* callback) override {
        if (!stream_->open || stream_->config.fail_start) return;
#if defined(_WIN32)
        if (stream_->config.fault_start) {
            RaiseException(0xE0000003u, 0, 0, nullptr);
        }
#else
        if (stream_->config.fault_start) return;
#endif
        callback->audioDeviceAboutToStart(this);
        const std::lock_guard<std::mutex> lock(stream_->mutex);
        stream_->callback = callback;
        stream_->playing = true;
    }
    void stop() override {
        {
            const std::lock_guard<std::mutex> lock(stream_->mutex);
            if (!std::exchange(stream_->playing, false)) return;
            stream_->stopped = std::chrono::steady_clock::now();
        }
        stream_->callback->audioDeviceStopped();
    }
    // JUCE reopens a device in place when its endpoint format changes.
    void restart(double rate, int block, int channels) {
        auto* callback = stream_->callback;
        stop();
        stream_->config.rate = rate;
        stream_->config.block = block;
        stream_->config.channels = channels;
        stream_->in.clear();
        update_mask();
        start(callback);
    }
    // JUCE starts an ASIO device again after a driver reset even if the driver
    // did not reopen. It is then closed, but says that it is playing.
    void restart_without_reopening() {
        auto* callback = stream_->callback;
        close();
        callback->audioDeviceAboutToStart(this);
        const std::lock_guard<std::mutex> lock(stream_->mutex);
        stream_->playing = true;
    }
    bool isPlaying() override {
        const std::lock_guard<std::mutex> lock(stream_->mutex);
        return stream_->playing;
    }
    juce::String getLastError() override { return {}; }
    int getCurrentBufferSizeSamples() override { return stream_->config.block; }
    double getCurrentSampleRate() override { return stream_->config.rate; }
    int getCurrentBitDepth() override { return 32; }
    juce::BigInteger getActiveOutputChannels() const override {
        return stream_->outputs;
    }
    juce::BigInteger getActiveInputChannels() const override {
        return stream_->inputs;
    }
    int getOutputLatencyInSamples() override { return stream_->config.latency; }
    int getInputLatencyInSamples() override { return 0; }

private:
    // Like JUCE, silently drops requested channels the endpoint does not have.
    void update_mask() {
        juce::BigInteger mask;
        for (int i = 0; i < stream_->config.channels; ++i) {
            if (requested_[i]) mask.setBit(i);
        }
        const std::lock_guard<std::mutex> lock(stream_->mutex);
        stream_->outputs = mask;
    }

    std::shared_ptr<Stream> stream_;
    juce::BigInteger requested_;
};

class FakeType final : public juce::AudioIODeviceType {
public:
    FakeType() : juce::AudioIODeviceType("Windows Audio") {}

    struct Endpoint {
        std::string id;
        std::string name;
    };
    std::vector<Endpoint> outputs{{kSpeakersId, "Speakers"},
                                  {kPhonesId, "Headphones"},
                                  {kHeadsetId, "Headset"}};
    std::map<std::string, DeviceConfig> configs;  // by output name
    // Latest stream and device per output name. The device pointer is valid
    // only while the engine keeps it.
    std::map<std::string, std::shared_ptr<Stream>> streams;
    std::map<std::string, FakeDevice*> devices;
    std::vector<std::string> created;  // output names
    // Endpoint IDs that are ends of a virtual cable, with its device path.
    std::map<std::string, std::string> cable_ends;
    std::function<void()> while_creating;

    // Windows reports that some endpoint came or went.
    void notify() { callDeviceChangeListeners(); }

    void scanForDevices() override {}
    juce::StringArray getDeviceNames(bool input) const override {
        juce::StringArray names;
        if (input) names.add("Mic");
        for (const auto& endpoint : outputs) {
            if (!input) names.add(endpoint.name);
        }
        return names;
    }
    int getDefaultDeviceIndex(bool) const override { return 0; }
    int getIndexOfDevice(juce::AudioIODevice*, bool) const override { return 0; }
    bool hasSeparateInputsAndOutputs() const override { return true; }
    juce::AudioIODevice* createDevice(const juce::String& output,
                                      const juce::String& input) override {
        const auto name = output.isEmpty() ? std::string("Mic")
                                           : output.toStdString();
        created.push_back(name);
        if (while_creating) while_creating();
        if (configs[name].fail_create) return nullptr;
        auto stream = std::make_shared<Stream>();
        stream->config = configs[name];
        stream->has_input = input.isNotEmpty();
        streams[name] = stream;
        auto* device = new FakeDevice(stream, name);
        devices[name] = device;
        return device;
    }

    [[nodiscard]] patchtray::EndpointScanResult scan() const {
        patchtray::EndpointScanResult result;
        result.ok = true;
        patchtray::EndpointIdentity mic;
        mic.endpoint_id = kMicId;
        mic.friendly_name = "Mic";
        mic.direction = patchtray::EndpointDirection::capture;
        result.endpoints.push_back(mic);
        for (const auto& output : outputs) {
            patchtray::EndpointIdentity endpoint;
            endpoint.endpoint_id = output.id;
            endpoint.friendly_name = output.name;
            endpoint.direction = patchtray::EndpointDirection::render;
            result.endpoints.push_back(endpoint);
        }
        for (auto& endpoint : result.endpoints) {
            const auto end = cable_ends.find(endpoint.endpoint_id);
            if (end == cable_ends.end()) continue;
            endpoint.virtual_cable = true;
            endpoint.device_parent = end->second;
        }
        return result;
    }
    [[nodiscard]] int created_count(const std::string& name) const {
        return static_cast<int>(
            std::count(created.begin(), created.end(), name));
    }
};

// One ASIO driver is one device with inputs and outputs.
class FakeAsioType final : public juce::AudioIODeviceType {
public:
    FakeAsioType() : juce::AudioIODeviceType("ASIO") { config.channels = 8; }

    // In the registry. Like JUCE, the type knows only what it scanned last.
    std::vector<std::string> installed{kOtherAsioDriver, kAsioDriver};
    // Also the settings in the driver's control panel. They outlive a device.
    DeviceConfig config;
    std::vector<double> rates;  // offered besides config.rate
    std::vector<int> blocks;    // offered besides config.block
    int format_changes = 0;     // made because the app asked for another format
    // The latest one. The device pointer is valid only while the engine keeps it.
    std::shared_ptr<Stream> stream;
    FakeDevice* device = nullptr;
    int created = 0;
    // Every driver that was ever loaded, in order. Creating one loads it.
    std::vector<std::pair<std::string, std::shared_ptr<Stream>>> loaded;
    std::string opens_as;  // the name that a new device reports instead

    void uninstall(const std::string& driver) {
        installed.erase(std::remove(installed.begin(), installed.end(), driver),
                        installed.end());
    }
    // JUCE sends this after every driver reset.
    void notify() { callDeviceChangeListeners(); }

    void scanForDevices() override {
        scanned_.clear();
        for (const auto& driver : installed) scanned_.add(driver);
    }
    juce::StringArray getDeviceNames(bool) const override { return scanned_; }
    int getDefaultDeviceIndex(bool) const override { return 0; }
    int getIndexOfDevice(juce::AudioIODevice* used, bool) const override {
        return used == nullptr ? -1 : getDeviceNames(false).indexOf(used->getName());
    }
    bool hasSeparateInputsAndOutputs() const override { return false; }
    juce::AudioIODevice* createDevice(const juce::String& output,
                                      const juce::String& input) override {
        const auto name = output.isEmpty() ? input : output;
        if (!scanned_.contains(name)) return nullptr;
        ++created;
        stream = std::make_shared<Stream>();
        stream->config = config;
        stream->has_input = true;
        stream->rates = rates;
        stream->blocks = blocks;
        stream->store_format = [this](double rate, int block) {
            config.rate = rate;
            config.block = block;
            ++format_changes;
        };
        loaded.emplace_back(name.toStdString(), stream);
        device = new FakeDevice(
            stream, opens_as.empty() ? name : juce::String(opens_as), "ASIO");
        return device;
    }

private:
    juce::StringArray scanned_;
};

// --- Requests and helpers --------------------------------------------------------------

struct Command {
    std::string output = kPhonesId;
    std::string main = kSpeakersId;
    std::string asio_driver;  // names the main route instead of `main`
    std::string sources = "[0,1]";
    std::string gain = "0";
    bool muted = false;
    bool safe = false;
    int token = 1;
    bool update_only = false;

    [[nodiscard]] std::string json() const {
        const auto flag = [](bool value) { return value ? "true" : "false"; };
        const auto main_route =
            asio_driver.empty() ? R"("primary_output_endpoint_id":")" + main
                                : R"("primary_asio_driver":")" + asio_driver;
        return R"({"enabled":true,"output_endpoint_id":")" + output + R"(",)" +
               main_route +
               R"(","source_channels":)" + sources + R"(,"gain_db":)" + gain +
               R"(,"muted":)" + flag(muted) + R"(,"safe_buffer":)" + flag(safe) +
               R"(,"update_only":)" + flag(update_only) +
               R"(,"token":")" + std::to_string(token) + R"("})";
    }
};

Command asio_command(int token = 1, const std::string& sources = "[0,1]") {
    Command command;
    command.asio_driver = kAsioDriver;
    command.token = token;
    command.sources = sources;
    return command;
}

std::string disable_json(int token) {
    return R"({"enabled":false,"token":")" + std::to_string(token) + R"("})";
}

HeadphoneMonitorRequest parsed(const Command& command) {
    HeadphoneMonitorRequest request;
    const auto problem =
        patchtray::parse_headphone_monitor_request(command.json(), request);
    PT_REQUIRE_DETAIL(problem.empty(), problem);
    return request;
}

float peak(const std::vector<float>& samples) {
    float highest = 0.0f;
    for (const float value : samples) highest = std::max(highest, std::abs(value));
    return highest;
}

bool all_equal(const std::vector<float>& samples, float value) {
    return std::all_of(samples.begin(), samples.end(),
                       [value](float sample) { return sample == value; });
}

bool close_to(float actual, float expected, float tolerance = 2.0e-3f) {
    return std::abs(actual - expected) <= tolerance;
}

// Largest step between neighbouring samples.
float roughness(const std::vector<float>& samples) {
    float largest = 0.0f;
    for (std::size_t i = 1; i < samples.size(); ++i) {
        largest = std::max(largest, std::abs(samples[i] - samples[i - 1]));
    }
    return largest;
}

int trailing_zeros(const std::vector<float>& samples) {
    const auto sound = std::find_if(samples.rbegin(), samples.rend(),
                                    [](float value) { return value != 0.0f; });
    return static_cast<int>(std::distance(samples.rbegin(), sound));
}

// Lets other threads run. Unlike sleeping, this keeps to the time given.
void pause(std::chrono::microseconds duration) {
    const auto end = std::chrono::steady_clock::now() + duration;
    while (std::chrono::steady_clock::now() < end) std::this_thread::yield();
}

double elapsed_ms(std::chrono::steady_clock::time_point start) {
    return std::chrono::duration<double, std::milli>(
               std::chrono::steady_clock::now() - start)
        .count();
}

// Runs the Win32 message loop until `done`, or until the time is up.
bool pump_until(const std::function<bool()>& done,
                std::chrono::milliseconds limit = 2s) {
    const auto deadline = std::chrono::steady_clock::now() + limit;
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

// Threads that repeat their work until this object is destroyed, so that a
// failed requirement cannot leave one running. Declare it after its data.
class RepeatingThreads {
public:
    ~RepeatingThreads() { join(); }
    void add(std::function<void()> work) {
        threads_.emplace_back([this, work = std::move(work)] {
            while (!done_) {
                work();
                std::this_thread::yield();
            }
        });
    }
    void join() {
        done_ = true;
        for (auto& thread : threads_) thread.join();
        threads_.clear();
    }

private:
    std::atomic<bool> done_{false};
    std::vector<std::thread> threads_;
};

// Feeds a HeadphoneMonitor without an engine.
struct MonitorRig {
    FakeType type;
    std::atomic<std::uint64_t> stop_epoch{0};
    std::unique_ptr<HeadphoneMonitor> monitor;
    double main_rate;
    int main_block;

    explicit MonitorRig(const Command& command, DeviceConfig phones = {},
                        double rate = 48'000.0, int block = 480)
        : main_rate(rate), main_block(block) {
        type.configs["Headphones"] = phones;
        monitor = std::make_unique<HeadphoneMonitor>(parsed(command), stop_epoch, 0);
        PT_REQUIRE_DETAIL(
            monitor->open(type, "Headphones", main_rate, main_block),
            monitor->last_error());
        PT_REQUIRE_DETAIL(monitor->start(), monitor->last_error());
    }

    Stream& phones() { return *type.streams.at("Headphones"); }

    // One main block with a constant value per channel; channel i of the block
    // is main output channel channels[i].
    void push(const std::vector<float>& values,
              const std::vector<int>& channels = {0, 1}) {
        Block block;
        std::vector<const float*> pointers;
        for (const float value : values) {
            block.emplace_back(static_cast<std::size_t>(main_block), value);
        }
        for (const auto& channel : block) pointers.push_back(channel.data());
        monitor->on_block(pointers.data(), channels.data(),
                          static_cast<int>(channels.size()), main_block);
    }

    void run(int blocks, const std::vector<float>& values,
             const std::vector<int>& channels = {0, 1}) {
        for (int i = 0; i < blocks; ++i) {
            push(values, channels);
            phones().pump();
        }
    }
};

// --- 01-02: JSON interface ----------------------------------------------------------------

void test_01_requests_are_parsed_strictly() {
    HeadphoneMonitorRequest request;
    const auto parse = [&](const std::string& json) {
        return patchtray::parse_headphone_monitor_request(json, request);
    };
    // The example from the interface description.
    PT_REQUIRE(parse(R"({"enabled":true,"output_endpoint_id":"a",)"
                     R"("primary_output_endpoint_id":"b","source_channels":[0,1],)"
                     R"("gain_db":-24.0,"muted":false,"safe_buffer":true,)"
                     R"("token":"18446744073709551615"})")
                   .empty());
    PT_REQUIRE(request.enabled && request.output_endpoint_id == "a" &&
               request.primary_output_endpoint_id == "b");
    PT_REQUIRE((request.source_channels == std::vector<int>{0, 1}));
    PT_REQUIRE(request.gain_db == -24.0 && !request.muted && request.safe_buffer);
    PT_REQUIRE(request.token == "18446744073709551615");

    PT_REQUIRE(parse(disable_json(7)).empty());
    PT_REQUIRE(!request.enabled && request.token == "7");

    const auto valid = Command{}.json();
    const auto replaced = [&](const std::string& from, const std::string& to) {
        auto json = valid;
        const auto at = json.find(from);
        PT_REQUIRE_DETAIL(at != std::string::npos, from);
        return json.replace(at, from.size(), to);
    };
    PT_REQUIRE(parse(valid).empty());
    const std::vector<std::string> invalid{
        "", "[]", "not json", "{}",
        replaced(R"("enabled":true)", R"("enabled":1)"),
        replaced(kPhonesId, ""),
        replaced(R"("output_endpoint_id":")" + kPhonesId + "\"",
                 R"("output_endpoint_id":5)"),
        replaced(R"("primary_output_endpoint_id")", R"("other")"),
        replaced(kPhonesId, std::string(2'000, 'x')),
        replaced("[0,1]", "[]"), replaced("[0,1]", "[0,1,2]"),
        replaced("[0,1]", "[-1]"), replaced("[0,1]", "[64]"),
        replaced("[0,1]", "[0.5]"), replaced("[0,1]", "[\"0\"]"),
        replaced("[0,1]", "0"),
        replaced(R"("gain_db":0)", R"("gain_db":0.1)"),
        replaced(R"("gain_db":0)", R"("gain_db":-60.1)"),
        replaced(R"("gain_db":0)", R"("gain_db":"0")"),
        replaced(R"("gain_db":0)", R"("gain_db":null)"),
        replaced(R"("muted":false)", R"("muted":null)"),
        replaced(R"("safe_buffer":false)", R"("other":false)"),
    };
    for (const auto& json : invalid) {
        PT_REQUIRE_DETAIL(!parse(json).empty(), json);
        PT_REQUIRE_DETAIL(!request.enabled, json);
    }
    // The token survives, so that the error can be matched to its command.
    PT_REQUIRE(!parse(replaced("[0,1]", "[]")).empty());
    PT_REQUIRE(request.token == "1");
    for (const char* token : {R"("")", R"("1a")", R"("-1")", "1",
                              R"("123456789012345678901")"}) {
        PT_REQUIRE(!parse(replaced(R"("token":"1")",
                                   std::string(R"("token":)") + token))
                        .empty());
        PT_REQUIRE(request.token.empty());
    }
}

void test_02_state_json_and_event_limits() {
    HeadphoneMonitorState state;
    state.status = patchtray::headphone_status::kRunning;
    state.token = "42";
    state.output_endpoint_id = kPhonesId;
    state.message = "K\xc3\xb6pfe \"left\"";
    state.sample_rate = 44'100;
    state.buffer_size = 441;
    state.latency_ms = 37.5;
    state.xruns = 3;
    const auto json = juce::JSON::parse(juce::String::fromUTF8(
        patchtray::headphone_monitor_state_json(state).c_str()));
    PT_REQUIRE(json["status"].toString() == "Running");
    PT_REQUIRE(json["token"].isString() && json["token"].toString() == "42");
    PT_REQUIRE(json["output_endpoint_id"].toString().toStdString() == kPhonesId);
    PT_REQUIRE(json["message"].toString().toStdString() == state.message);
    PT_REQUIRE(json["sample_rate"].isInt() && int(json["sample_rate"]) == 44'100);
    PT_REQUIRE(int(json["buffer_size"]) == 441);
    PT_REQUIRE(double(json["latency_ms"]) == 37.5);
    PT_REQUIRE(int(json["xruns"]) == 3);

    using patchtray::headphone_event_due;
    PT_REQUIRE(!headphone_event_due(state, state, 1h));
    auto next = state;
    next.token = "43";
    PT_REQUIRE(!headphone_event_due(state, next, 99ms));
    PT_REQUIRE(headphone_event_due(state, next, 100ms));
    next.status = patchtray::headphone_status::kDisconnected;
    PT_REQUIRE(headphone_event_due(state, next, 0ms));
    next = state;
    ++next.xruns;
    PT_REQUIRE(!headphone_event_due(state, next, 4'999ms));
    PT_REQUIRE(headphone_event_due(state, next, 5s));
    next = state;
    next.sample_rate = 48'000;
    PT_REQUIRE(headphone_event_due(state, next, 0ms));
}

// --- 03-05: tap in the main callback ----------------------------------------------------------

// Owns one engine callback without an engine.
struct CallbackRig {
    patchtray::TelemetryFIFO<512> telemetry;
    patchtray::IOMeterFIFO<64> meters;
    std::atomic<double> input_gain{1.0};
    std::atomic<double> output_gain{0.7};
    patchtray::AudioEngineCallback callback{telemetry, meters, input_gain,
                                            output_gain};
    std::shared_ptr<Stream> stream = std::make_shared<Stream>();
    FakeDevice device{stream, "Speakers"};

    explicit CallbackRig(const std::vector<int>& output_channels) {
        stream->has_input = true;
        stream->config.channels = 64;
        juce::BigInteger mask;
        patchtray::DeviceIoLayout layout;
        for (const int channel : output_channels) mask.setBit(channel);
        layout.active_input_channels = {0, 1};
        layout.active_output_channels = output_channels;
        callback.set_device_layout(layout);
        PT_REQUIRE(device.open({}, mask, 0.0, 0).isEmpty());
        device.start(&callback);
        callback.set_session_ready(true);
    }

    void pump(const Block& input) {
        stream->in = input;
        PT_REQUIRE(stream->pump());
    }
};

struct RecordingTap final : PostFaderTap {
    Block blocks;
    std::vector<int> channels;
    int silent_frames = 0;
    int stops = 0;

    void on_block(const float* const* outputs, const int* ids, int count,
                  int frames) noexcept override {
        channels.assign(ids, ids + count);
        blocks.clear();
        for (int i = 0; i < count; ++i) {
            blocks.emplace_back(outputs[i], outputs[i] + frames);
        }
    }
    void on_silent_block(int frames) noexcept override { silent_frames += frames; }
    void on_stream_stopped() noexcept override { ++stops; }
};

void test_03_the_tap_sees_the_final_output_and_changes_nothing() {
    CallbackRig plain({2, 5});
    CallbackRig tapped({2, 5});
    RecordingTap tap;
    tapped.callback.attach_post_fader_tap(tap);

    std::mt19937 random(7);
    std::uniform_real_distribution<float> sample(-1.0f, 1.0f);
    for (int block = 0; block < 20; ++block) {  // covers the fade-in and after
        Block input(2, std::vector<float>(480));
        for (auto& channel : input) {
            for (auto& value : channel) value = sample(random);
        }
        plain.pump(input);
        tapped.pump(input);
        for (std::size_t channel = 0; channel < 2; ++channel) {
            const auto& expected = plain.stream->out[channel];
            const auto& actual = tapped.stream->out[channel];
            PT_REQUIRE(std::memcmp(expected.data(), actual.data(),
                                   expected.size() * sizeof(float)) == 0);
            // After gain and fade-in, and named by absolute channel.
            PT_REQUIRE(tap.blocks[channel] == actual);
        }
        PT_REQUIRE((tap.channels == std::vector<int>{2, 5}));
    }
    PT_REQUIRE(peak(tap.blocks[0]) > 0.5f && peak(tap.blocks[0]) <= 0.7f);
    PT_REQUIRE(tap.silent_frames == 0);

    // Muted by a session change: silence for the tap as well.
    tap.blocks.clear();
    tapped.callback.set_session_ready(false);
    tapped.pump(Block(2, std::vector<float>(480, 1.0f)));
    PT_REQUIRE(tap.blocks.empty() && tap.silent_frames == 480);
    PT_REQUIRE(all_equal(tapped.stream->out[0], 0.0f));

    tapped.device.stop();
    PT_REQUIRE(tap.stops == 1);
    PT_REQUIRE(tapped.callback.detach_post_fader_tap(0ms));
}

void test_04_detaching_waits_for_a_running_copy() {
    struct BlockingTap final : PostFaderTap {
        std::atomic<bool> entered{false};
        std::atomic<bool> release{false};
        void on_block(const float* const*, const int*, int,
                      int) noexcept override {
            entered = true;
            while (!release) std::this_thread::yield();
        }
        void on_silent_block(int) noexcept override {}
        void on_stream_stopped() noexcept override {}
    } tap;
    CallbackRig rig({0, 1});
    PT_REQUIRE(rig.callback.detach_post_fader_tap(0ms));  // nothing attached
    rig.callback.attach_post_fader_tap(tap);
    std::thread audio([&] { rig.stream->pump(); });
    while (!tap.entered) std::this_thread::yield();
    const bool detached_early = rig.callback.detach_post_fader_tap(20ms);
    const bool idle_early = rig.callback.post_fader_tap_idle();
    tap.release = true;
    audio.join();
    PT_REQUIRE(!detached_early && !idle_early);
    PT_REQUIRE(rig.callback.post_fader_tap_idle());
    tap.entered = false;
    PT_REQUIRE(rig.stream->pump());
    PT_REQUIRE(!tap.entered);
}

void test_05_a_detached_tap_is_never_called_again() {
    struct GuardedTap final : PostFaderTap {
        std::atomic<bool>& misused;
        std::atomic<bool> alive{true};
        std::vector<float> storage = std::vector<float>(64, 0.0f);
        explicit GuardedTap(std::atomic<bool>& flag) : misused(flag) {}
        void on_block(const float* const* outputs, const int*, int count,
                      int) noexcept override {
            if (!alive) misused = true;
            if (count > 0) storage[0] = outputs[0][0];
        }
        void on_silent_block(int) noexcept override {
            if (!alive) misused = true;
        }
        void on_stream_stopped() noexcept override {}
    };
    CallbackRig rig({0, 1});
    std::atomic<bool> misused{false};
    RepeatingThreads audio;
    audio.add([&] { rig.stream->pump(); });
    bool all_detached = true;
    for (int i = 0; i < 1'000; ++i) {
        auto tap = std::make_unique<GuardedTap>(misused);
        rig.callback.attach_post_fader_tap(*tap);
        if (i % 3 == 0) std::this_thread::yield();
        all_detached = rig.callback.detach_post_fader_tap(2s) && all_detached;
        tap->alive = false;
    }
    audio.join();
    PT_REQUIRE(all_detached);
    PT_REQUIRE(!misused);
}

// --- 06-09: headphone path ---------------------------------------------------------------------

void test_06_different_rates_keep_pitch_and_level() {
    struct Pair {
        double main_rate;
        int main_block;
        double phones_rate;
        int phones_block;
    };
    for (const auto& pair : {Pair{48'000.0, 480, 48'000.0, 480},
                             Pair{44'100.0, 441, 48'000.0, 480},
                             Pair{48'000.0, 480, 44'100.0, 441},
                             Pair{48'000.0, 480, 96'000.0, 960},
                             Pair{96'000.0, 960, 48'000.0, 480},
                             Pair{48'000.0, 128, 48'000.0, 1'056}}) {
        const auto label = std::to_string(pair.main_rate) + " -> " +
                           std::to_string(pair.phones_rate) + " / " +
                           std::to_string(pair.phones_block);
        DeviceConfig phones;
        phones.rate = pair.phones_rate;
        phones.block = pair.phones_block;
        MonitorRig rig(Command{}, phones, pair.main_rate, pair.main_block);
        // The headphones keep their own format; Windows converts nothing.
        PT_REQUIRE_DETAIL(rig.phones().requested_rate == 0.0, label);

        std::vector<float> heard;
        std::uint64_t main_frames = 0;
        std::uint64_t phones_frames = 0;
        const auto second = static_cast<std::uint64_t>(pair.phones_rate);
        while (phones_frames < 2 * second) {
            const double main_time =
                static_cast<double>(main_frames) / pair.main_rate;
            const double phones_time =
                static_cast<double>(phones_frames) / pair.phones_rate;
            if (main_time <= phones_time) {
                Block tone(2, std::vector<float>(
                                  static_cast<std::size_t>(pair.main_block)));
                for (std::size_t i = 0; i < tone[0].size(); ++i) {
                    const double angle = 2.0 * kPi * 1'000.0 *
                                         static_cast<double>(main_frames + i) /
                                         pair.main_rate;
                    tone[0][i] = static_cast<float>(0.5 * std::sin(angle));
                    tone[1][i] = -tone[0][i];
                }
                const float* pointers[] = {tone[0].data(), tone[1].data()};
                const int channels[] = {0, 1};
                rig.monitor->on_block(pointers, channels, 2, pair.main_block);
                main_frames += tone[0].size();
            } else {
                PT_REQUIRE(rig.phones().pump());
                const auto& out = rig.phones().out;
                if (phones_frames >= second) {
                    heard.insert(heard.end(), out[0].begin(), out[0].end());
                    PT_REQUIRE_DETAIL(close_to(out[0][7], -out[1][7], 1.0e-5f), label);
                }
                phones_frames += out[0].size();
            }
        }
        int cycles = 0;
        for (std::size_t i = 1; i < heard.size(); ++i) {
            if (heard[i - 1] < 0.0f && heard[i] >= 0.0f) ++cycles;
        }
        const double expected =
            1'000.0 * static_cast<double>(heard.size()) / pair.phones_rate;
        PT_REQUIRE_DETAIL(std::abs(cycles - expected) <= 4.0,
                          label + ": " + std::to_string(cycles));
        PT_REQUIRE_DETAIL(close_to(peak(heard), 0.5f, 0.01f),
                          label + ": " + std::to_string(peak(heard)));
        PT_REQUIRE_DETAIL(rig.monitor->xruns() == 0, label);
    }
}

void test_07_sources_are_absolute_channels() {
    const auto heard = [](const std::string& sources, int device_channels,
                          const std::vector<float>& values,
                          const std::vector<int>& channels) {
        Command command;
        command.sources = sources;
        DeviceConfig phones;
        phones.channels = device_channels;
        MonitorRig rig(command, phones);
        rig.run(12, values, channels);
        std::vector<float> last;
        for (const auto& channel : rig.phones().out) last.push_back(channel.back());
        return last;
    };
    const std::vector<float> values{0.1f, 0.2f, 0.3f};
    const std::vector<int> channels{0, 4, 7};

    auto out = heard("[7,0]", 2, values, channels);
    PT_REQUIRE(out.size() == 2 && close_to(out[0], 0.3f) && close_to(out[1], 0.1f));
    out = heard("[4,4]", 2, values, channels);
    PT_REQUIRE(out.size() == 2 && close_to(out[0], 0.2f) && close_to(out[1], 0.2f));
    // One source opens one channel, and only that one is played.
    out = heard("[4]", 2, values, channels);
    PT_REQUIRE(out.size() == 1 && close_to(out[0], 0.2f));
    // A mono device plays the first source. Nothing is mixed.
    out = heard("[7,0]", 1, values, channels);
    PT_REQUIRE(out.size() == 1 && close_to(out[0], 0.3f));
    // A source that is not open any more is silent, never another channel.
    out = heard("[5,0]", 2, values, channels);
    PT_REQUIRE(out[0] == 0.0f && close_to(out[1], 0.1f));
}

void test_08_every_level_change_is_a_short_ramp() {
    Command command;
    command.gain = "-6";
    MonitorRig rig(command);
    const float half = static_cast<float>(0.5 * std::pow(10.0, -6.0 / 20.0));
    std::vector<float> heard;
    const auto run = [&](int blocks) {
        for (int i = 0; i < blocks; ++i) {
            rig.run(1, {0.5f, 0.5f});
            const auto& out = rig.phones().out[0];
            heard.insert(heard.end(), out.begin(), out.end());
        }
        return heard.back();
    };
    PT_REQUIRE(close_to(run(12), half));
    rig.monitor->set_level(0.0, false);
    PT_REQUIRE(close_to(run(2), 0.5f));
    rig.monitor->set_level(0.0, true);
    PT_REQUIRE(run(2) == 0.0f);
    rig.monitor->set_level(-60.0, false);
    PT_REQUIRE(close_to(run(2), 0.0005f, 1.0e-5f));
    rig.monitor->set_level(0.0, false);
    PT_REQUIRE(close_to(run(2), 0.5f));
    // A change in the middle of a ramp starts from the current level.
    rig.monitor->set_level(0.0, true);
    rig.phones().config.block = 120;
    rig.phones().pump();
    heard.insert(heard.end(), rig.phones().out[0].begin(),
                 rig.phones().out[0].end());
    rig.phones().config.block = 480;
    rig.monitor->set_level(0.0, false);
    PT_REQUIRE(close_to(run(2), 0.5f));
    PT_REQUIRE(rig.type.created.size() == 1);
    PT_REQUIRE(rig.monitor->xruns() == 0);

    // The final ramp ends within one 10 ms block although audio is still queued.
    rig.monitor->begin_stop();
    PT_REQUIRE(run(1) == 0.0f);
    PT_REQUIRE(!rig.monitor->silent_.load());  // the device has yet to play it
    rig.monitor->set_level(0.0, false);  // no way back
    PT_REQUIRE(run(4) == 0.0f);
    PT_REQUIRE(rig.monitor->silent_.load());
    // 0.5 over 480 frames is about 0.00104 per frame.
    PT_REQUIRE_DETAIL(roughness(heard) < 0.0022f, std::to_string(roughness(heard)));
}

void test_09_broken_samples_and_odd_blocks_are_safe() {
    MonitorRig rig(Command{});
    rig.run(8, {0.5f, 0.5f});
    const float nan = std::numeric_limits<float>::quiet_NaN();
    const float infinity = std::numeric_limits<float>::infinity();
    for (int i = 0; i < 8; ++i) {
        rig.run(1, {nan, infinity});
        for (const auto& channel : rig.phones().out) {
            PT_REQUIRE(std::all_of(channel.begin(), channel.end(), [](float value) {
                return std::isfinite(value) && value != kUnwritten;
            }));
        }
    }
    // The converter has no feedback, so good audio returns by itself.
    rig.run(12, {0.5f, 0.5f});
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));

    // A driver block larger than announced is still filled completely.
    rig.phones().config.block = 1'100;
    for (int i = 0; i < 6; ++i) rig.push({0.5f, 0.5f});
    rig.phones().pump();
    for (const auto& channel : rig.phones().out) {
        PT_REQUIRE(std::none_of(channel.begin(), channel.end(), [](float value) {
            return value == kUnwritten || !std::isfinite(value);
        }));
    }
}

// --- Engine harness -------------------------------------------------------------------------------

struct EngineRig {
    FakeType type;  // outlives the engine
    patchtray::AudioEngine engine{
        patchtray::AudioEngine::MessageThread::current_for_tests};
    Impl& impl = *engine.impl_;
    int scans = 0;
    bool independent = false;
    std::string failing_main;
    std::function<void()> before_open;
    std::uint64_t next_request = 1;
    // What src-core/controls.rs adds to a request: "graph", "device" or nothing.
    std::string scope;
    std::chrono::steady_clock::time_point clock = std::chrono::steady_clock::now();

    EngineRig() {
        impl.test_render_scan_hook = [this](juce::AudioIODeviceType*& used) {
            ++scans;
            used = &type;
            return type.scan();
        };
        // The production open without the Windows scan.
        impl.test_open_hook = [this](const Impl::DeviceOpenParams& params,
                                     std::uint64_t) -> Impl::DeviceOpenOutcome {
            if (before_open) before_open();
            impl.split_session.reset();
            if (params.output_endpoint_id == failing_main) {
                return Impl::DeviceOpenOutcome::failure("fake", "fake failure",
                                                        false);
            }
            SplitDuplexOpenParams open;
            open.device_type = &type;
            open.capture_device_name = "Mic";
            for (const auto& output : type.outputs) {
                if (output.id == params.output_endpoint_id) {
                    open.render_device_name = output.name;
                }
            }
            open.independent = independent;
            auto session = std::make_unique<SplitDuplexSession>(impl.audio_callback);
            PT_REQUIRE_DETAIL(session->open(open),
                              session->last_error().toStdString());
            PT_REQUIRE(session->start());
            impl.split_session = std::move(session);
            return Impl::DeviceOpenOutcome::ok();
        };
    }
    virtual ~EngineRig() {
        impl.test_open_hook = nullptr;
        impl.test_render_scan_hook = nullptr;
    }
    EngineRig(const EngineRig&) = delete;
    EngineRig& operator=(const EngineRig&) = delete;

    Stream& stream(const std::string& name) { return *type.streams.at(name); }
    virtual Stream& main() { return stream("Speakers"); }
    Stream& phones() { return stream("Headphones"); }

    [[nodiscard]] std::string scope_field() const {
        return scope.empty() ? "" : R"("apply_scope":")" + scope + R"(",)";
    }

    std::uint64_t submit(const std::string& output = kSpeakersId,
                         bool connected = true) {
        const auto container =
            patchtray::independent_route_container_id(kMicId, output);
        const std::string wires =
            R"({"source":"in","target":"out","source_channel":0,"target_channel":0},)"
            R"({"source":"in","target":"out","source_channel":1,"target_channel":1})";
        const std::string payload =
            R"({"device":{"backend":"wasapi_shared","juce_type_name":"Windows Audio",)"
            R"("display_name":"Mic + )" + output +
            R"(","input_endpoint_id":")" + kMicId +
            R"(","output_endpoint_id":")" + output +
            R"(","container_id":")" + container +
            R"(","auto_reconnect":true,"sample_rate_hz":null,)"
            R"("buffer_size_samples":null},"graph":{)" + scope_field() +
            R"("nodes":[)"
            R"({"id":"in","type":"input","num_inputs":0,"num_outputs":2},)"
            R"({"id":"out","type":"output","num_inputs":2,"num_outputs":0}],)"
            R"("connections":[)" + (connected ? wires : "") + "]}}";
        return submit_payload(payload);
    }

    std::uint64_t submit_payload(const std::string& payload) {
        const auto id = next_request++;
        impl.apply_audio_session(
            id, payload,
            static_cast<std::uint32_t>(patchtray::safety_limits::kGraphNodes));
        return id;
    }

    patchtray::ApplyResult wait(std::uint64_t id) {
        patchtray::ApplyResult found;
        PT_REQUIRE(pump_until([&] {
            patchtray::ApplyResult result;
            while (engine.poll_apply_result(result)) {
                if (result.request_id == id) found = result;
            }
            return found.request_id == id;
        }));
        return found;
    }

    void apply(const std::string& output = kSpeakersId, bool connected = true) {
        const auto result = wait(submit(output, connected));
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::applied,
                          result.error_message);
        PT_REQUIRE(impl.audio_callback.session_ready());
    }

    // Starts the main route with a constant 0.5 on both channels.
    void go_live() {
        apply();
        main().set_input(0.5f);
        for (int i = 0; i < 3; ++i) main().pump();  // past the main fade-in
        check_main();
    }

    // The main route plays its input, bit for bit.
    void check_main() {
        PT_REQUIRE(impl.audio_callback.session_ready());
        PT_REQUIRE(main().pump());
        PT_REQUIRE(all_equal(main().out[0], 0.5f));
        PT_REQUIRE(all_equal(main().out[1], 0.5f));
    }

    void run(int blocks) {
        for (int i = 0; i < blocks; ++i) {
            main().pump();
            phones().pump();
        }
    }

    // On the message thread, so it takes effect before this returns.
    void send(const std::string& json) { impl.set_headphone_monitor(json); }

    void enable(const Command& command = {}) {
        send(command.json());
        PT_REQUIRE_DETAIL(state().status == "Running", state().message);
    }

    // The way production does it: the control thread only posts.
    void on_control_thread(const std::function<void()>& work) {
        std::thread(work).join();
    }

    const HeadphoneMonitorState& state() const { return impl.headphone_state; }
    void service(std::uint64_t later_us = 0) {
        impl.service_headphone_monitor(HeadphoneMonitor::now_us() + later_us);
    }

    // Runs one control tick `step` later and returns the event 30s it sent.
    std::vector<juce::var> events(std::chrono::milliseconds step = 33ms) {
        clock += step;
        impl.publish_headphone_monitor(clock);
        std::vector<juce::var> found;
        patchtray::Event event;
        while (engine.poll_event(event)) {
            if (event.kind != patchtray::EVENT_HEADPHONE_MONITOR) continue;
            found.push_back(juce::JSON::parse(juce::String(event.message)));
            PT_REQUIRE((event.code != 0) ==
                       (found.back()["status"].toString() == "Error"));
        }
        PT_REQUIRE(found.size() <= 1);
        return found;
    }

    void expect_event(const std::string& status, const std::string& token) {
        const auto found = events();
        PT_REQUIRE_DETAIL(found.size() == 1, status);
        PT_REQUIRE_DETAIL(found[0]["status"].toString().toStdString() == status,
                          found[0]["message"].toString().toStdString());
        PT_REQUIRE(found[0]["token"].toString().toStdString() == token);
        PT_REQUIRE((int(found[0]["sample_rate"]) > 0) == (status == "Running"));
        PT_REQUIRE(events(1h).empty());  // said once
    }

    void expect_closed() {
        PT_REQUIRE(impl.headphone_monitor == nullptr);
        PT_REQUIRE(!impl.headphone_timer.running());
        PT_REQUIRE(impl.audio_callback.post_fader_tap_.load() == nullptr);
        for (const auto& name : {"Headphones", "Headset"}) {
            const auto found = type.streams.find(name);
            if (found == type.streams.end()) continue;
            PT_REQUIRE_DETAIL(!found->second->open && !found->second->playing, name);
        }
    }
};

// The main route is a fake ASIO driver behind the production open. The device
// manager gets only fake types, in JUCE's order, so it cannot reach real hardware.
struct AsioRig final : EngineRig {
    FakeType* windows;   // both owned by the device manager
    FakeAsioType* asio;
    bool auto_reconnect = true;
    std::string rate = "null";  // the saved format; null is the driver's own
    std::string buffer = "null";
    std::string revision = "null";  // the earlier shell asserts one every time
    decltype(Impl::test_open_hook) open_windows;  // of the base class
    // Input channels 1 and 2 to output channels 1 and 2.
    std::string graph =
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":2},)"
        R"({"id":"out","type":"output","num_inputs":2,"num_outputs":0}],)"
        R"("connections":[)"
        R"({"source":"in","target":"out","source_channel":0,"target_channel":0},)"
        R"({"source":"in","target":"out","source_channel":1,"target_channel":1}]})";

    AsioRig() : open_windows(std::exchange(impl.test_open_hook, nullptr)) {
        auto windows_type = std::make_unique<FakeType>();
        auto asio_type = std::make_unique<FakeAsioType>();
        windows = windows_type.get();
        asio = asio_type.get();
        impl.device_manager.addAudioDeviceType(std::move(windows_type));
        impl.device_manager.addAudioDeviceType(std::move(asio_type));
    }

    Stream& main() override { return *asio->stream; }

    std::uint64_t submit_asio(const std::string& driver = kAsioDriver) {
        return submit_payload(
            R"({"device":{"backend":"asio","juce_type_name":"ASIO",)"
            R"("display_name":")" + driver +
            R"(","auto_reconnect":)" + (auto_reconnect ? "true" : "false") +
            R"(,"sample_rate_hz":)" + rate + R"(,"buffer_size_samples":)" +
            buffer + R"(},"capability_revision":)" + revision +
            R"(,"graph":{)" + scope_field() + graph.substr(1) + "}");
    }

    void apply_asio(const std::string& driver = kAsioDriver) {
        const auto result = wait(submit_asio(driver));
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::applied,
                          result.error_message);
        PT_REQUIRE(impl.audio_callback.session_ready());
        PT_REQUIRE(impl.device_manager.getCurrentAudioDevice() == asio->device);
        PT_REQUIRE(asio->device->getName().toStdString() == driver);
    }

    // Plays 0.5 on both inputs, past the main fade-in.
    void feed() {
        main().set_input(0.5f);
        const auto& config = main().config;
        for (double time = 0.0; time < 0.05; time += config.block / config.rate) {
            PT_REQUIRE(main().pump());
        }
    }

    void go_live_asio(const std::string& driver = kAsioDriver) {
        apply_asio(driver);
        feed();
    }

    // Both devices, each at its own pace.
    void run_for(double seconds) {
        double main_time = 0.0;
        double phones_time = 0.0;
        while (phones_time < seconds) {
            const bool main_next = main_time <= phones_time;
            auto& next = main_next ? main() : phones();
            next.pump();
            (main_next ? main_time : phones_time) +=
                next.config.block / next.config.rate;
        }
    }

    // What the control thread asks for after a driver restarted by itself.
    void resume() {
        impl.post_callback_resume_finalize();
        PT_REQUIRE(impl.audio_callback.session_ready());
    }

    // One block of the open driver, and then one control tick.
    void tick() {
        if (main().open) main().pump();
        impl.publish_telemetry();
    }

    // The next reconnect attempt, without waiting for its time.
    void retry() {
        {
            const std::lock_guard<std::mutex> lock(impl.reconnect_mutex);
            impl.reconnect_at = {};
        }
        tick();
    }

    // The driver stops, and automatic reconnect opens it again.
    void reconnect() {
        const auto lost = asio->stream;
        asio->device->stop();
        tick();
        PT_REQUIRE(!impl.audio_callback.session_ready());
        retry();
        PT_REQUIRE(asio->stream != lost && !lost->open);
        feed();
        check_main();
    }

    // The driver changes its own settings, as its control panel does.
    void set_driver_format(double new_rate, int new_block) {
        asio->config.rate = new_rate;
        asio->config.block = new_block;
    }

    // It then restarts its open device by itself, and the engine resumes.
    void restart_at_driver_format() {
        asio->device->restart(asio->config.rate, asio->config.block, 8);
        asio->notify();
        // Resume attempts are 250 ms apart.
        PT_REQUIRE(pump_until([&] {
            tick();
            return impl.audio_callback.session_ready();
        }));
        feed();
        check_main();
    }

    // The format that the open session is committed to; 0 is the driver's own.
    void expect_committed_format(double committed_rate, int committed_block) {
        const auto& identity = impl.active_device_identity;
        const auto detail = std::to_string(identity.sample_rate) + " / " +
                            std::to_string(identity.buffer_size);
        PT_REQUIRE(identity.display_name == kAsioDriver);
        PT_REQUIRE_DETAIL(identity.sample_rate == committed_rate, detail);
        PT_REQUIRE_DETAIL(identity.buffer_size == committed_block, detail);
    }

    // The result is true while nothing has opened, started, stopped or changed
    // the driver since this call.
    std::function<bool()> watch_driver() {
        return [this, stream = asio->stream, created = asio->created,
                changes = asio->format_changes, playing = main().playing,
                starts = impl.audio_callback.start_generation()] {
            return asio->stream == stream && asio->created == created &&
                   asio->format_changes == changes && stream->playing == playing &&
                   impl.audio_callback.start_generation() == starts;
        };
    }

    // A cable is removed, a plug-in that cannot be loaded is inserted, and the
    // cable comes back. The app sends the saved device along with every edit.
    // The driver must run on through all of them.
    void expect_edits_keep_the_driver() {
        const auto unchanged = watch_driver();
        const auto whole = graph;
        const std::string cable =
            R"(,{"source":"in","target":"out","source_channel":1,"target_channel":1})";
        graph.erase(graph.find(cable), cable.size());
        apply_asio();
        PT_REQUIRE(unchanged());
        feed();
        PT_REQUIRE(all_equal(main().out[0], 0.5f) && all_equal(main().out[1], 0.0f));

        graph = whole;
        graph.insert(graph.find("],"), R"(,{"id":"p","type":"plugin","path":"fake://x"})");
        const auto result = wait(submit_asio());
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(!result.rollback_attempted && result.active_session_available);
        PT_REQUIRE(unchanged());

        graph = whole;
        apply_asio();
        PT_REQUIRE(unchanged());
        feed();
        check_main();
    }

    // The edit is refused with a reason, and the driver is left alone.
    void expect_edit_refused(const std::string& reason,
                             const std::string& driver = kAsioDriver) {
        device_states();
        const bool live = impl.audio_callback.session_ready();
        const auto unchanged = watch_driver();
        const auto result = wait(submit_asio(driver));
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::failed,
                          reason);
        PT_REQUIRE_DETAIL(result.error_code == "device_review_required",
                          result.error_code + ": " + result.error_message);
        PT_REQUIRE_DETAIL(result.error_message.find(reason) != std::string::npos,
                          result.error_message);
        PT_REQUIRE(!result.rollback_attempted);
        PT_REQUIRE(result.active_session_available ==
                   impl.audio_callback_registered.load());
        PT_REQUIRE_DETAIL(unchanged(), reason);
        PT_REQUIRE_DETAIL(impl.audio_callback.session_ready() == live, reason);
        PT_REQUIRE_DETAIL(device_states().empty(), reason);
    }

    // The saved format is 48000 / 480, but the driver now runs at another one.
    // Either it was away for a moment, or it has reset itself.
    void leave_saved_format(double new_rate, int new_block, bool reset) {
        rate = "48000";
        buffer = "480";
        asio->rates = {44'100.0, 48'000.0};
        asio->blocks = {256, 480};
        go_live_asio();
        set_driver_format(new_rate, new_block);
        if (reset) {
            restart_at_driver_format();
        } else {
            reconnect();
        }
        expect_driver_format(new_rate, new_block, 0);
        device_states();
    }

    // `changes` counts the formats that the app has asked the driver for.
    void expect_driver_format(double expected_rate, int expected_block, int changes) {
        PT_REQUIRE(main().config.rate == expected_rate);
        PT_REQUIRE(main().config.block == expected_block);
        PT_REQUIRE(asio->config.rate == expected_rate);
        PT_REQUIRE(asio->config.block == expected_block);
        PT_REQUIRE_DETAIL(asio->format_changes == changes,
                          std::to_string(asio->format_changes));
    }

    // Moves the output to channels 3 and 4, which only a reopened driver has.
    void move_output() {
        graph.insert(graph.find(R"("num_inputs":2)"),
                     R"("device_binding":{"mode":"stereo","channels":[2,3]},)");
    }

    void expect_outputs(int first) {
        juce::BigInteger mask;
        mask.setRange(first, 2, true);
        PT_REQUIRE_DETAIL(main().outputs == mask, std::to_string(first));
    }

    // The device states published since the last call.
    std::vector<juce::var> device_states() {
        std::vector<juce::var> found;
        patchtray::Event event;
        while (engine.poll_event(event)) {
            if (event.kind != patchtray::EVENT_DEVICE_STATE) continue;
            found.push_back(juce::JSON::parse(juce::String(event.message)));
        }
        return found;
    }

    // Exactly one loss of the saved driver, and nothing that says it runs.
    void expect_loss() {
        const auto states = device_states();
        PT_REQUIRE_DETAIL(states.size() == 1, std::to_string(states.size()));
        const auto status = states[0]["status"].toString().toStdString();
        PT_REQUIRE_DETAIL(status == "Disconnected", status);
        PT_REQUIRE(states[0]["display_name"].toString().toStdString() == kAsioDriver);
    }

    // No device but the saved driver was ever loaded, and none was heard.
    void expect_no_substitute() {
        auto others = asio->loaded;
        for (const auto& [name, stream] : windows->streams) {
            others.emplace_back("Windows Audio " + name, stream);
        }
        for (const auto& [name, stream] : others) {
            if (name == kAsioDriver || !stream->playing) continue;
            stream->set_input(0.9f);
            for (int i = 0; i < 5; ++i) stream->pump();
            for (const auto& channel : stream->out) {
                PT_REQUIRE_DETAIL(all_equal(channel, 0.0f),
                                  "the microphone of " + name + " was played");
            }
        }
        for (const auto& [name, stream] : others) {
            PT_REQUIRE_DETAIL(name == kAsioDriver, name + " was loaded");
        }
        PT_REQUIRE(windows->created.empty());
    }

    // Puts another driver into the device manager behind the engine's back.
    void force_substitute() {
        juce::AudioDeviceManager::AudioDeviceSetup setup;
        setup.inputDeviceName = setup.outputDeviceName = kOtherAsioDriver;
        setup.useDefaultInputChannels = setup.useDefaultOutputChannels = false;
        setup.inputChannels.setRange(0, 2, true);
        setup.outputChannels.setRange(0, 2, true);
        PT_REQUIRE(impl.device_manager.setAudioDeviceSetup(setup, true).isEmpty());
        PT_REQUIRE(asio->device->getName().toStdString() == kOtherAsioDriver);
        PT_REQUIRE(main().playing && main().inputs.countNumberOfSetBits() == 2);
        main().set_input(0.9f);
    }

    void expect_refused(const Command& command, const std::string& status,
                        const std::string& reason) {
        const auto opened = type.created.size();
        send(command.json());
        PT_REQUIRE_DETAIL(state().status == status, reason + ": " + state().status);
        PT_REQUIRE_DETAIL(state().message.find(reason) != std::string::npos,
                          reason + ": " + state().message);
        PT_REQUIRE_DETAIL(state().token == std::to_string(command.token), reason);
        PT_REQUIRE_DETAIL(type.created.size() == opened, reason);
        expect_closed();
    }
};

// --- 10-15: commands ------------------------------------------------------------------------------

void test_10_off_by_default_then_runs_and_stops() {
    EngineRig rig;
    rig.go_live();
    PT_REQUIRE(rig.type.created_count("Headphones") == 0);
    PT_REQUIRE(rig.scans == 0);
    PT_REQUIRE(rig.events().empty());
    PT_REQUIRE(rig.impl.audio_callback.post_fader_tap_.load() == nullptr);

    Command command;
    command.gain = "-20";
    command.token = 5;
    rig.enable(command);
    const auto& state = rig.state();
    PT_REQUIRE(state.sample_rate == 48'000 && state.buffer_size == 480);
    // 10 ms of device latency plus the ring, whose limit is 100 ms.
    PT_REQUIRE_DETAIL(state.latency_ms > 30.0 && state.latency_ms < 60.0,
                      std::to_string(state.latency_ms));
    PT_REQUIRE(state.output_endpoint_id == kPhonesId && state.message.empty());
    rig.expect_event("Running", "5");

    const double normal = state.latency_ms;
    PT_REQUIRE(rig.impl.headphone_monitor->profile_ ==
               patchtray::BridgeLatencyProfile::mirror);

    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.05f));
    PT_REQUIRE(close_to(rig.phones().out[1].back(), 0.05f));
    rig.check_main();
    PT_REQUIRE(rig.type.created_count("Speakers") == 1);

    rig.send(disable_json(6));
    rig.expect_closed();
    rig.expect_event("Stopped", "6");
    rig.check_main();

    // The safe profile only adds headphone delay. The normal one already leaves
    // room for the plug-ins, which run before the copy is made.
    PT_REQUIRE(state.latency_ms == 0.0);
    command.safe = true;
    rig.enable(command);
    PT_REQUIRE_DETAIL(state.latency_ms > normal + 9.0,
                      std::to_string(state.latency_ms));
    PT_REQUIRE(rig.impl.headphone_monitor->profile_ ==
               patchtray::BridgeLatencyProfile::safe);
    rig.check_main();
}

void test_11_invalid_targets_are_refused() {
    EngineRig rig;
    rig.send(Command{}.json());
    PT_REQUIRE(rig.state().status == "Error");  // nothing is running
    rig.go_live();
    rig.events();

    struct Case {
        std::string json;
        std::string status;
    };
    const auto with = [](const std::function<void(Command&)>& change) {
        Command command;
        command.token = 9;
        change(command);
        return command.json();
    };
    const std::vector<Case> cases{
        {with([](auto& c) { c.main = kHeadsetId; }), "Error"},
        {with([](auto& c) { c.output = kSpeakersId; }), "Error"},
        {with([](auto& c) {
             c.output = juce::String(kSpeakersId).toUpperCase().toStdString();
         }), "Error"},
        {with([](auto& c) { c.sources = "[0,2]"; }), "Error"},
        {with([](auto& c) { c.output = "{0.0.0.00000000}.{gone}"; }),
         "Disconnected"},
        {with([](auto& c) { c.output = kMicId; }), "Disconnected"},
        {with([](auto& c) { c.gain = "6"; }), "Error"},
    };
    for (const auto& test : cases) {
        rig.send(test.json);
        PT_REQUIRE_DETAIL(rig.state().status == test.status, test.json);
        PT_REQUIRE_DETAIL(!rig.state().message.empty(), test.json);
        PT_REQUIRE_DETAIL(rig.state().token == "9", test.json);
        rig.expect_closed();
        rig.check_main();
    }
    PT_REQUIRE(rig.type.created_count("Headphones") == 0);

    // Two devices with one name in an order Windows and JUCE do not share.
    rig.type.outputs.push_back({"{other}", "Headphones"});
    rig.send(Command{}.json());
    PT_REQUIRE(rig.state().status == "Error");
    PT_REQUIRE(rig.type.created_count("Headphones") == 0);
    rig.type.outputs.pop_back();

    // Another backend can have the same output, but not this feature.
    rig.impl.active_device_identity.backend =
        patchtray::DeviceBackend::wasapi_exclusive;
    rig.send(Command{}.json());
    PT_REQUIRE(rig.state().status == "Error");
    rig.impl.active_device_identity.backend =
        patchtray::DeviceBackend::wasapi_shared;

    // An invalid command also ends a running monitor: the newest one counts.
    rig.enable();
    rig.send("{}");
    PT_REQUIRE(rig.state().status == "Error" && rig.state().token.empty());
    rig.expect_closed();
    rig.check_main();
}

void test_12_gain_and_mute_change_in_place() {
    EngineRig rig;
    rig.go_live();
    Command command;
    rig.enable(command);
    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
    const auto* monitor = rig.impl.headphone_monitor.get();

    command.gain = "-20";
    command.update_only = true;
    command.token = 2;
    rig.enable(command);
    rig.run(2);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.05f));
    command.muted = true;
    command.token = 3;
    rig.enable(command);
    rig.run(2);
    PT_REQUIRE(rig.phones().out[0].back() == 0.0f);
    command.muted = false;
    command.gain = "0";
    command.token = 4;
    rig.enable(command);
    rig.run(2);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));

    // The same device, the same ring, and no second scan.
    PT_REQUIRE(rig.impl.headphone_monitor.get() == monitor);
    PT_REQUIRE(rig.type.created_count("Headphones") == 1 && rig.scans == 1);
    PT_REQUIRE(rig.state().token == "4" && rig.state().xruns == 0);
    rig.check_main();
}

void test_13_other_changes_reopen_only_the_headphones() {
    EngineRig rig;
    rig.go_live();
    Command command;
    rig.enable(command);
    const auto stream = rig.type.streams.at("Headphones");
    command.sources = "[1]";
    rig.enable(command);
    PT_REQUIRE(!stream->open && rig.type.created_count("Headphones") == 2);
    command.safe = true;
    rig.enable(command);
    PT_REQUIRE(rig.type.created_count("Headphones") == 3);
    command.output = kHeadsetId;
    rig.enable(command);
    PT_REQUIRE(!rig.phones().open && rig.stream("Headset").playing);
    PT_REQUIRE(rig.state().output_endpoint_id == kHeadsetId);
    PT_REQUIRE(rig.type.created_count("Speakers") == 1);
    rig.check_main();

    // A mono device says that the second source is not played.
    rig.type.configs["Headphones"].channels = 1;
    rig.enable();
    PT_REQUIRE(!rig.state().message.empty());
    rig.check_main();
}

void test_14_headphone_failures_never_reach_the_main_route() {
    EngineRig rig;
    rig.go_live();
    std::vector<DeviceConfig> broken(7);
    broken[0].fail_create = true;
    broken[1].fail_open = true;
    broken[2].fail_start = true;
    broken[3].fault_start = true;
    broken[4].rate = 1'000.0;
    broken[5].block = 8'000;  // cannot meet the 100 ms limit
    broken[6].channels = 0;
    for (std::size_t i = 0; i < broken.size(); ++i) {
        const auto label = "case " + std::to_string(i);
        rig.type.configs["Headphones"] = broken[i];
        Command command;
        command.token = static_cast<int>(i) + 1;
        rig.send(command.json());
        PT_REQUIRE_DETAIL(rig.state().status == "Error", label);
        PT_REQUIRE_DETAIL(!rig.state().message.empty(), label);
        rig.expect_closed();
        rig.expect_event("Error", std::to_string(i + 1));
        rig.check_main();
    }
    // Nothing is left behind: the next request works.
    rig.type.configs["Headphones"] = {};
    rig.enable();
    PT_REQUIRE(rig.type.created_count("Speakers") == 1);
}

void test_15_a_moving_slider_does_not_flood_the_queue() {
    EngineRig rig;
    rig.go_live();
    Command command;
    rig.enable(command);
    rig.expect_event("Running", "1");
    int events = 0;
    // Three seconds with a new gain every 10 ms and a tick every 30 ms.
    for (int i = 2; i <= 301; ++i) {
        command.token = i;
        command.gain = std::to_string(-(i % 60));
        rig.enable(command);
        if (i % 3 == 0) events += static_cast<int>(rig.events(30ms).size());
    }
    PT_REQUIRE_DETAIL(events > 5 && events <= 31, std::to_string(events));
    // The newest token always arrives in the end.
    const auto last = rig.events(100ms);
    PT_REQUIRE(last.size() == 1 && last[0]["token"].toString() == "301");
    PT_REQUIRE(rig.type.created_count("Headphones") == 1 && rig.scans == 1);
}

// --- 16-21: lifecycle -------------------------------------------------------------------------------

void test_16_a_graph_edit_keeps_the_headphones_open() {
    EngineRig rig;
    rig.go_live();
    rig.enable();
    rig.run(12);
    const auto* monitor = rig.impl.headphone_monitor.get();
    rig.events();

    rig.apply();
    PT_REQUIRE(rig.impl.headphone_monitor.get() == monitor);
    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));

    // A long mute feeds silence, so the ring neither drains nor re-primes.
    rig.impl.audio_callback.set_session_ready(false);
    rig.run(20);
    PT_REQUIRE(all_equal(rig.phones().out[0], 0.0f));
    rig.impl.audio_callback.set_session_ready(true);
    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
    PT_REQUIRE(monitor->xruns() == 0);

    // A graph without a route is silent in both places.
    rig.apply(kSpeakersId, false);
    rig.run(12);
    PT_REQUIRE(all_equal(rig.main().out[0], 0.0f));
    PT_REQUIRE(all_equal(rig.phones().out[0], 0.0f));
    PT_REQUIRE(rig.impl.headphone_monitor.get() == monitor);
    PT_REQUIRE(rig.type.created_count("Headphones") == 1);
    PT_REQUIRE(rig.type.created_count("Speakers") == 1);
    rig.service();
    PT_REQUIRE(rig.state().status == "Running" && rig.events(1h).empty());
}

void test_17_a_device_switch_closes_the_headphones_first() {
    EngineRig rig;
    rig.go_live();
    Command command;
    command.token = 3;
    rig.enable(command);
    rig.events();
    rig.run(12);
    int opens = 0;
    rig.before_open = [&] {
        ++opens;
        rig.expect_closed();
        PT_REQUIRE(rig.main().playing);  // the main device is still untouched
    };
    // The new main output may even be the device that was the headphones.
    rig.apply(kPhonesId);
    PT_REQUIRE(opens == 1);
    rig.expect_event("Stopped", "3");
    PT_REQUIRE(rig.type.created_count("Headphones") == 1 + 1);
    // Not carried over to the new route.
    PT_REQUIRE(rig.impl.headphone_monitor == nullptr);
    rig.send(command.json());
    PT_REQUIRE(rig.state().status == "Error");
    command.main = kPhonesId;
    command.output = kHeadsetId;
    rig.enable(command);

    // A failed switch restores the main route, but not the monitor.
    rig.before_open = nullptr;
    rig.failing_main = kSpeakersId;
    const auto result = rig.wait(rig.submit(kSpeakersId));
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.rollback_succeeded);
    PT_REQUIRE(rig.impl.headphone_monitor == nullptr);
    PT_REQUIRE(!rig.stream("Headset").open);
    PT_REQUIRE(rig.phones().playing);  // the restored main output
    PT_REQUIRE(rig.state().status == "Stopped");
}

void test_18_stop_silences_at_once_and_then_closes() {
    EngineRig rig;
    rig.go_live();
    Command command;
    command.token = 8;
    rig.enable(command);
    rig.run(12);
    rig.events();
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));

    // The message thread has not run yet, and the ring still holds audio.
    rig.on_control_thread([&] { rig.impl.close_device(); });
    PT_REQUIRE(rig.impl.headphone_monitor != nullptr);
    rig.phones().pump();
    PT_REQUIRE(roughness(rig.phones().out[0]) < 0.0022f);
    PT_REQUIRE(rig.phones().out[0].back() == 0.0f);
    PT_REQUIRE(pump_until([&] { return !rig.impl.split_session; }));
    rig.expect_closed();
    rig.expect_event("Stopped", "8");

    // Stop followed at once by Start on the same device: the queued close is
    // obsolete, so the main device stays open. The monitor must still end.
    rig.go_live();
    rig.enable(command);
    const auto main = rig.type.streams.at("Speakers");
    const auto opened = rig.type.created_count("Speakers");
    main->stopped = {};
    rig.on_control_thread([&] {
        rig.impl.close_device();
        rig.submit();
    });
    PT_REQUIRE(rig.wait(rig.next_request - 1).status ==
               patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(pump_until([&] { return rig.impl.headphone_monitor == nullptr; }));
    PT_REQUIRE(rig.state().status == "Stopped");
    rig.expect_closed();
    PT_REQUIRE(rig.type.streams.at("Speakers") == main);
    PT_REQUIRE(rig.type.created_count("Speakers") == opened);
    PT_REQUIRE(main->open && main->playing);
    PT_REQUIRE(main->stopped == std::chrono::steady_clock::time_point{});
    // An explicit retry works.
    rig.enable(command);
}

void test_19_only_the_newest_command_counts() {
    EngineRig rig;
    rig.go_live();
    Command first;
    // Both are queued before the message thread runs.
    rig.on_control_thread([&] {
        rig.send(first.json());
        rig.send(disable_json(2));
    });
    PT_REQUIRE(pump_until([&] { return rig.state().token == "2"; }));
    PT_REQUIRE(rig.state().status == "Stopped");
    PT_REQUIRE(rig.type.created_count("Headphones") == 0 && rig.scans == 0);

    // Two different outputs in a row: the first one is never opened.
    Command headset;
    headset.output = kHeadsetId;
    headset.token = 3;
    rig.on_control_thread([&] {
        rig.send(first.json());
        rig.send(headset.json());
    });
    PT_REQUIRE(pump_until([&] { return rig.state().token == "3"; }));
    PT_REQUIRE(rig.state().status == "Running");
    PT_REQUIRE(rig.state().output_endpoint_id == kHeadsetId);
    PT_REQUIRE(rig.type.created_count("Headphones") == 0 && rig.scans == 1);
    rig.send(disable_json(4));

    // Enabled, and then stopped before it could open anything.
    Command third;
    third.token = 3;
    rig.on_control_thread([&] {
        rig.send(third.json());
        rig.impl.close_device();
    });
    PT_REQUIRE(pump_until([&] { return !rig.impl.split_session; }));
    PT_REQUIRE(rig.state().status == "Stopped" && rig.state().token == "3");
    PT_REQUIRE(rig.type.created_count("Headphones") == 0);

    // A quick off and on must not revive the monitor that was silenced.
    rig.go_live();
    rig.enable();
    const auto old = rig.type.streams.at("Headphones");
    Command fifth;
    fifth.token = 5;
    rig.on_control_thread([&] {
        rig.send(disable_json(4));
        rig.send(fifth.json());
    });
    PT_REQUIRE(pump_until([&] { return rig.state().token == "5"; }));
    PT_REQUIRE(rig.state().status == "Running" && !old->open);
    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
    rig.check_main();
}

void test_20_a_main_restart_or_stall_disconnects() {
    EngineRig rig;
    rig.go_live();
    rig.enable();
    rig.run(12);
    rig.events();
    // The main device restarts at another rate. Nothing may be played at the
    // wrong speed, not even until the timer notices.
    rig.type.devices.at("Speakers")->restart(96'000.0, 960, 2);
    rig.impl.audio_callback.set_session_ready(true);
    rig.main().set_input(0.5f);
    rig.run(1);
    PT_REQUIRE(rig.phones().out[0].back() == 0.0f);
    rig.run(3);
    PT_REQUIRE(all_equal(rig.phones().out[0], 0.0f));
    rig.service();
    rig.expect_closed();
    rig.expect_event("Disconnected", "1");

    // Recovery reopens the main route and leaves the monitor off.
    EngineRig other;
    other.go_live();
    other.enable();
    other.events();
    other.impl.post_device_open(other.impl.active_device_identity);
    PT_REQUIRE(pump_until([&] { return other.impl.audio_callback.session_ready(); }));
    other.expect_closed();
    other.expect_event("Disconnected", "1");

    // A main callback that hangs without any notification.
    other.enable();
    other.phones().pump();
    other.impl.headphone_monitor->last_headphone_us_ =
        HeadphoneMonitor::now_us() + 3'000'000;
    other.service(1'500'000);
    PT_REQUIRE(other.impl.headphone_monitor != nullptr);
    other.service(2'500'000);
    PT_REQUIRE(other.state().status == "Disconnected");
    other.expect_closed();
}

void test_21_headphone_loss_and_format_changes() {
    EngineRig rig;
    rig.go_live();
    rig.enable();
    rig.run(12);
    rig.events();

    // JUCE follows a format change in place, here with a larger block.
    rig.type.devices.at("Headphones")->restart(44'100.0, 882, 2);
    for (int i = 0; i < 12; ++i) {
        rig.main().pump();
        rig.main().pump();
        rig.phones().pump();
    }
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
    rig.service();
    PT_REQUIRE(rig.state().sample_rate == 44'100 && rig.state().buffer_size == 882);
    rig.expect_event("Running", "1");
    PT_REQUIRE(rig.type.created_count("Headphones") == 1);

    // To a format that cannot be used.
    rig.type.devices.at("Headphones")->restart(1'000.0, 480, 2);
    rig.phones().pump();
    PT_REQUIRE(all_equal(rig.phones().out[0], 0.0f));
    rig.service();
    rig.expect_closed();
    rig.expect_event("Error", "1");
    rig.check_main();

    // Unplugged: the stream stops. A short pause is not a loss yet.
    rig.type.configs["Headphones"] = {};
    rig.enable();
    rig.events();
    rig.type.devices.at("Headphones")->stop();
    rig.service();
    rig.service(400'000);
    PT_REQUIRE(rig.state().status == "Running");
    rig.service(600'000);
    rig.expect_closed();
    rig.expect_event("Disconnected", "1");
    rig.check_main();

    // A late UI level gesture must never open another playback stream.
    const auto opened = rig.type.created_count("Headphones");
    Command late;
    late.update_only = true;
    late.token = 5;
    late.gain = "-6";
    rig.send(late.json());
    rig.expect_closed();
    PT_REQUIRE(rig.state().status == "Disconnected" && rig.state().token == "5");
    PT_REQUIRE(rig.type.created_count("Headphones") == opened);
    rig.check_main();

    // The timer finds a loss without any help.
    rig.enable();
    rig.type.devices.at("Headphones")->stop();
    PT_REQUIRE(pump_until([&] {
        rig.main().pump();
        return rig.impl.headphone_monitor == nullptr;
    }));
    PT_REQUIRE(rig.state().status == "Disconnected");
    // Nothing comes back without a command.
    PT_REQUIRE(!pump_until([&] { return rig.impl.headphone_monitor != nullptr; },
                           300ms));
    rig.check_main();
}

// --- 22-24: other routes and threads ---------------------------------------------------------------

void test_22_works_behind_an_independent_main_route() {
    EngineRig rig;
    rig.independent = true;
    rig.type.configs["Mic"].rate = 44'100.0;
    rig.type.configs["Mic"].block = 441;
    const auto id = rig.submit();
    PT_REQUIRE(pump_until([&] { return rig.type.streams.count("Speakers") == 1; }));
    auto& mic = rig.stream("Mic");
    mic.set_input(0.5f);
    const auto run_main = [&](int blocks) {
        for (int i = 0; i < blocks; ++i) {
            mic.pump();
            rig.main().pump();
        }
    };
    run_main(8);
    PT_REQUIRE(rig.wait(id).status == patchtray::ApplyResultStatus::applied);
    DeviceConfig phones;
    phones.rate = 96'000.0;
    phones.block = 960;
    rig.type.configs["Headphones"] = phones;
    rig.enable();
    for (int i = 0; i < 15; ++i) {
        run_main(1);
        rig.phones().pump();
    }
    PT_REQUIRE(close_to(rig.main().out[0].back(), 0.5f));
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
    PT_REQUIRE(rig.impl.headphone_monitor->xruns() == 0);
}

void test_23_a_suspended_main_callback_keeps_the_memory() {
    EngineRig rig;
    rig.go_live();
    rig.enable();
    // As if the main thread had been suspended inside the copy.
    rig.impl.audio_callback.post_fader_tap_users_.fetch_add(1);
    rig.send(disable_json(2));
    rig.expect_closed();
    PT_REQUIRE(rig.state().status == "Stopped");
    PT_REQUIRE(rig.impl.retired_headphone_monitors.size() == 1);
    rig.enable();  // still possible
    PT_REQUIRE(rig.impl.retired_headphone_monitors.size() == 1);
    rig.impl.audio_callback.post_fader_tap_users_.fetch_sub(1);
    rig.send(disable_json(3));
    rig.enable();
    PT_REQUIRE(rig.impl.retired_headphone_monitors.empty());
    rig.check_main();
}

void test_24_all_threads_at_once() {
    EngineRig rig;
    rig.go_live();
    rig.enable();
    const auto main = rig.type.streams.at("Speakers");
    std::mutex heard_mutex;
    auto heard = rig.type.streams.at("Headphones");
    std::atomic<int> main_blocks{0};
    std::atomic<int> wrong_blocks{0};
    std::atomic<int> phones_blocks{0};
    std::atomic<int> loud_samples{0};
    std::atomic<bool> commands_done{false};

    RepeatingThreads audio;
    audio.add([&] {
        if (!main->pump()) return;
        ++main_blocks;
        // Never muted and never different while headphones come and go.
        if (!all_equal(main->out[0], 0.5f) || !all_equal(main->out[1], 0.5f)) {
            ++wrong_blocks;
        }
    });
    audio.add([&] {
        std::shared_ptr<Stream> stream;
        {
            const std::lock_guard<std::mutex> lock(heard_mutex);
            stream = heard;
        }
        if (!stream->pump()) return;
        ++phones_blocks;
        for (const float value : stream->out[0]) {
            // The converter may overshoot slightly at the edge of a gap.
            if (!(std::abs(value) <= 0.6f)) ++loud_samples;
        }
    });
    std::thread control([&] {
        for (int i = 0; i < 150; ++i) {
            Command command;
            command.token = 10 + i;
            command.gain = std::to_string(-(i % 7));
            command.muted = i % 5 == 0;
            command.output = i % 25 < 12 ? kPhonesId : kHeadsetId;
            rig.send(i % 11 == 10 ? disable_json(10 + i) : command.json());
            rig.impl.publish_headphone_monitor(std::chrono::steady_clock::now());
            std::this_thread::sleep_for(2ms);
        }
        commands_done = true;
    });
    const bool finished = pump_until(
        [&] {
            if (rig.impl.headphone_monitor) {
                const bool phones = rig.state().output_endpoint_id == kPhonesId;
                const std::lock_guard<std::mutex> lock(heard_mutex);
                heard = rig.type.streams.at(phones ? "Headphones" : "Headset");
            }
            return commands_done && rig.state().token == "159";
        },
        15s);
    control.join();
    audio.join();
    PT_REQUIRE(finished);
    PT_REQUIRE(rig.state().status == "Running");
    PT_REQUIRE_DETAIL(wrong_blocks == 0, std::to_string(wrong_blocks.load()));
    PT_REQUIRE_DETAIL(loud_samples == 0, std::to_string(loud_samples.load()));
    PT_REQUIRE(main_blocks > 100 && phones_blocks > 20);
    PT_REQUIRE(rig.type.created_count("Speakers") == 1);
    rig.check_main();
}

void test_25_shutdown_while_both_devices_run() {
    for (int round = 0; round < 5; ++round) {
        std::shared_ptr<Stream> main;
        std::shared_ptr<Stream> phones;
        RepeatingThreads audio;
        {
            EngineRig rig;
            rig.go_live();
            rig.enable();
            main = rig.type.streams.at("Speakers");
            phones = rig.type.streams.at("Headphones");
            audio.add([main] { main->pump(); });
            audio.add([phones] { phones->pump(); });
            std::this_thread::sleep_for(10ms);
            if (round % 2 == 1) {
                // Stop and a new request are still queued.
                rig.on_control_thread([&] {
                    rig.impl.close_device();
                    rig.send(Command{}.json());
                });
            }
        }
        PT_REQUIRE(!main->open && !phones->open);
        PT_REQUIRE(!main->pump() && !phones->pump());
    }
}

void test_26_turning_it_off_fades_out_before_closing() {
    EngineRig rig;
    int starved = 0;
    for (int round = 0; round < 2;) {
        const bool switch_main = round == 1;
        rig.go_live();
        rig.enable();
        rig.run(12);
        const auto phones = rig.type.streams.at("Headphones");
        PT_REQUIRE(close_to(phones->out[0].back(), 0.5f));
        std::vector<float> heard{phones->out[0].back()};
        int fading = 0;  // callbacks since the fade began
        const auto began = std::chrono::steady_clock::now();
        {
            // The headphones keep running while the message thread closes them.
            RepeatingThreads audio;
            audio.add([&] {
                pause(9ms);  // close to the real period
                if (!phones->pump()) return;
                heard.insert(heard.end(), phones->out[0].begin(),
                             phones->out[0].end());
                fading += !close_to(heard.back(), 0.5f);
            });
            if (switch_main) {
                rig.apply(kHeadsetId);
            } else {
                rig.send(disable_json(2));
            }
        }
        PT_REQUIRE(!phones->open);
        // The fade and the silence after it take five callbacks, and closing waits
        // 80 ms for them. A PC that is too busy for that says nothing about the fade.
        if (fading < 5 && phones->stopped - began >= 80ms) {
            PT_REQUIRE_DETAIL(++starved < 50, "this PC is too busy");
            continue;
        }
        ++round;
        PT_REQUIRE(heard.size() > 1 && heard.back() == 0.0f);
        PT_REQUIRE_DETAIL(roughness(heard) < 0.0022f,
                          std::to_string(roughness(heard)));
        // Closing discards what Windows has not played: 1,056 frames, and the
        // block that the last callback returned. None of it may be sound.
        PT_REQUIRE_DETAIL(trailing_zeros(heard) >= 1'056 + 480,
                          std::to_string(trailing_zeros(heard)));
    }
}

void test_27_the_device_plays_the_fade_before_it_stops() {
    struct Format {
        double rate;
        int block;
        int latency;
    };
    for (const auto& format : {Format{48'000.0, 480, 480}, Format{48'000.0, 480, 960},
                               Format{44'100.0, 441, 441}, Format{48'000.0, 144, 144},
                               Format{96'000.0, 960, 0}}) {
        const auto label = std::to_string(format.rate) + " / " +
                           std::to_string(format.block) + " / " +
                           std::to_string(format.latency);
        DeviceConfig config;
        config.rate = format.rate;
        config.block = format.block;
        config.latency = format.latency;
        MonitorRig rig(Command{}, config);
        std::vector<float> written;
        double main_time = 0.0;
        double phones_time = 0.0;
        while (phones_time < 0.3) {
            if (main_time <= phones_time) {
                rig.push({0.5f, 0.5f});
                main_time += rig.main_block / rig.main_rate;
            } else {
                rig.phones().pump();
                phones_time += format.block / format.rate;
            }
        }
        PT_REQUIRE_DETAIL(close_to(rig.phones().out[0].back(), 0.5f), label);
        PT_REQUIRE(!rig.monitor->silent_.load());

        // The device is late: it still plays what it has and asks for nothing.
        rig.monitor->begin_stop();
        std::size_t queued_when_released = 0;
        {
            RepeatingThreads audio;
            audio.add([&, first = true]() mutable {
                pause(std::exchange(first, false) ? 25ms : 1ms);
                const auto before = written.size();
                if (!rig.phones().pump()) return;
                const auto& out = rig.phones().out[0];
                written.insert(written.end(), out.begin(), out.end());
                // This callback's own block is queued only after it returns.
                if (queued_when_released == 0 && rig.monitor->silent_.load()) {
                    queued_when_released = before;
                }
            });
            rig.monitor->wait_until_silent(2s);
            rig.monitor->close();
        }
        PT_REQUIRE_DETAIL(queued_when_released > 0, label);
        PT_REQUIRE_DETAIL(roughness(written) < 0.0055f,
                          label + ": " + std::to_string(roughness(written)));
        // Windows holds up to 2.2 blocks. By now they are all silence.
        written.resize(queued_when_released);
        PT_REQUIRE_DETAIL(trailing_zeros(written) * 10 >= format.block * 22,
                          label + ": " + std::to_string(trailing_zeros(written)));
    }
}

void test_28_closing_is_bounded_and_immediate_when_silent() {
    constexpr auto kLimit = 80ms;
    // Generous, because a busy test machine may suspend this thread.
    constexpr double kLatest = 400.0;
    const auto play = [](MonitorRig& rig) {
        rig.run(12, {0.5f, 0.5f});
        PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
        rig.monitor->begin_stop();
    };

    // The device has stopped calling.
    {
        MonitorRig rig(Command{});
        play(rig);
        const auto start = std::chrono::steady_clock::now();
        rig.monitor->wait_until_silent(kLimit);
        const double waited = elapsed_ms(start);
        PT_REQUIRE_DETAIL(waited < kLatest, std::to_string(waited));
        PT_REQUIRE(!rig.monitor->silent_.load());
    }
    // It calls too slowly to finish in time.
    {
        MonitorRig rig(Command{});
        play(rig);
        RepeatingThreads audio;
        audio.add([&] {
            std::this_thread::sleep_for(50ms);
            rig.phones().pump();
        });
        const auto start = std::chrono::steady_clock::now();
        rig.monitor->wait_until_silent(kLimit);
        const double waited = elapsed_ms(start);
        PT_REQUIRE_DETAIL(waited >= 79.0 && waited < kLatest,
                          std::to_string(waited));
    }
    // Nothing was ever played, or it has been muted for a while.
    {
        Command command;
        command.muted = true;
        MonitorRig rig(command);
        PT_REQUIRE(rig.monitor->silent_.load());
        rig.run(1, {0.5f, 0.5f});
        PT_REQUIRE(rig.monitor->silent_.load());
        rig.run(12, {0.5f, 0.5f});
        PT_REQUIRE(rig.monitor->silent_.load());

        rig.monitor->set_level(0.0, false);
        rig.run(4, {0.5f, 0.5f});
        PT_REQUIRE(!rig.monitor->silent_.load());
        rig.monitor->set_level(0.0, true);
        rig.run(2, {0.5f, 0.5f});
        PT_REQUIRE(rig.phones().out[0].back() == 0.0f);
        PT_REQUIRE(!rig.monitor->silent_.load());
        rig.run(4, {0.5f, 0.5f});
        PT_REQUIRE(rig.monitor->silent_.load());
        rig.monitor->begin_stop();
        const auto start = std::chrono::steady_clock::now();
        rig.monitor->wait_until_silent(10s);
        PT_REQUIRE(elapsed_ms(start) < kLatest);
    }
    // A device that comes back in another format holds a different amount.
    {
        MonitorRig rig(Command{});
        const auto before = rig.monitor->drain_frames_;
        PT_REQUIRE(before == 3 * 480 + 480);
        rig.type.devices.at("Headphones")->restart(48'000.0, 960, 2);
        // The reported 480 cannot be right: it includes one block.
        PT_REQUIRE(rig.monitor->drain_frames_ == 3 * 960 + 960);
    }
}

// --- 29-39: ASIO main route ------------------------------------------------------------------------

void test_29_the_main_route_has_exactly_one_name() {
    HeadphoneMonitorRequest request;
    const auto parse = [&](const std::string& json) {
        return patchtray::parse_headphone_monitor_request(json, request);
    };
    PT_REQUIRE(parse(asio_command().json()).empty());
    PT_REQUIRE(request.enabled && request.primary_asio_driver == kAsioDriver);
    PT_REQUIRE(request.primary_output_endpoint_id.empty());
    // Taken exactly as it is written.
    auto command = asio_command();
    command.asio_driver = " K\xc3\xb6nig  ASIO ";
    PT_REQUIRE(parse(command.json()).empty());
    PT_REQUIRE(request.primary_asio_driver == command.asio_driver);
    // Nothing is left over from the previous request.
    PT_REQUIRE(parse(Command{}.json()).empty());
    PT_REQUIRE(request.primary_asio_driver.empty());

    const std::string endpoint =
        R"("primary_output_endpoint_id":")" + kSpeakersId + "\"";
    const std::string driver = R"("primary_asio_driver":")" + kAsioDriver + "\"";
    for (const std::string& fields :
         {std::string(R"("other":1)"), endpoint + "," + driver,
          driver + "," + endpoint, endpoint + R"(,"primary_asio_driver":null)",
          endpoint + R"(,"primary_asio_driver":"")",
          driver + R"(,"primary_output_endpoint_id":null)",
          driver + R"(,"primary_output_endpoint_id":"")",
          std::string(R"("primary_asio_driver":"")"),
          std::string(R"("primary_asio_driver":null)"),
          std::string(R"("primary_asio_driver":true)"),
          std::string(R"("primary_asio_driver":5)"),
          std::string(R"("primary_asio_driver":["Interface ASIO"])"),
          std::string(R"("Primary_Asio_Driver":"Interface ASIO")"),
          R"("primary_asio_driver":")" + std::string(1'025, 'x') + "\""}) {
        auto json = Command{}.json();
        json.replace(json.find(endpoint), endpoint.size(), fields);
        PT_REQUIRE_DETAIL(!parse(json).empty(), json);
        PT_REQUIRE_DETAIL(!request.enabled && request.token == "1", json);
    }

    const auto asio = parsed(asio_command());
    auto other = asio;
    PT_REQUIRE(asio.same_route(other));
    other.gain_db = -6.0;
    PT_REQUIRE(asio.same_route(other));
    other.primary_asio_driver = "interface asio";
    PT_REQUIRE(!asio.same_route(other));
    PT_REQUIRE(!asio.same_route(parsed(Command{})));
}

void test_30_an_asio_main_output_is_copied() {
    struct Format {
        double rate;
        int block;
    };
    const std::vector<std::pair<Format, Format>> pairs{
        {{48'000.0, 480}, {48'000.0, 480}},
        {{44'100.0, 64}, {48'000.0, 480}},
        {{48'000.0, 512}, {44'100.0, 441}},
        {{96'000.0, 1'024}, {48'000.0, 480}},
    };
    for (const auto& [main, phones] : pairs) {
        const auto label = std::to_string(main.rate) + " / " +
                           std::to_string(main.block) + " -> " +
                           std::to_string(phones.rate);
        AsioRig rig;
        rig.asio->config.rate = main.rate;
        rig.asio->config.block = main.block;
        rig.type.configs["Headphones"].rate = phones.rate;
        rig.type.configs["Headphones"].block = phones.block;
        rig.go_live_asio();
        rig.check_main();
        PT_REQUIRE_DETAIL(rig.type.created.empty() && rig.scans == 0, label);
        PT_REQUIRE_DETAIL(rig.events().empty(), label);
        const auto stream = rig.asio->stream;
        const int created = rig.asio->created;

        auto command = asio_command(5);
        command.gain = "-20";
        rig.enable(command);
        PT_REQUIRE_DETAIL(rig.state().sample_rate == phones.rate &&
                              rig.state().buffer_size == phones.block,
                          label);
        rig.expect_event("Running", "5");
        rig.run_for(0.5);
        for (const auto& channel : rig.phones().out) {
            PT_REQUIRE_DETAIL(close_to(channel.back(), 0.05f, 2.0e-4f), label);
        }
        PT_REQUIRE_DETAIL(rig.impl.headphone_monitor->xruns() == 0, label);
        rig.service();
        PT_REQUIRE_DETAIL(rig.state().status == "Running", label);
        rig.check_main();

        rig.send(disable_json(6));
        rig.expect_closed();
        rig.expect_event("Stopped", "6");
        rig.check_main();
        // The ASIO driver was opened once and never touched again.
        PT_REQUIRE_DETAIL(rig.asio->stream == stream && stream->playing &&
                              rig.asio->created == created,
                          label);
    }
}

void test_31_sparse_asio_channels_keep_their_numbers() {
    AsioRig rig;
    // Input 1 to output 3, input 2 to output 5, and nothing to output 6.
    rig.graph =
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":2},)"
        R"({"id":"a","type":"output","num_inputs":1,"num_outputs":0,)"
        R"("device_binding":{"mode":"mono","channels":[2]}},)"
        R"({"id":"b","type":"output","num_inputs":2,"num_outputs":0,)"
        R"("device_binding":{"mode":"stereo","channels":[4,5]}}],)"
        R"("connections":[)"
        R"({"source":"in","target":"a","source_channel":0,"target_channel":0},)"
        R"({"source":"in","target":"b","source_channel":1,"target_channel":0}]})";
    rig.go_live_asio();
    juce::BigInteger mask;
    for (const int channel : {2, 4, 5}) mask.setBit(channel);
    PT_REQUIRE(rig.main().outputs == mask);
    rig.main().in = {std::vector<float>(480, 0.25f), std::vector<float>(480, 0.5f)};

    struct Case {
        const char* sources;
        std::vector<float> heard;
    };
    int token = 0;
    for (const auto& test : std::vector<Case>{{"[2,4]", {0.25f, 0.5f}},
                                              {"[4,2]", {0.5f, 0.25f}},
                                              {"[2,2]", {0.25f, 0.25f}},
                                              {"[5,4]", {0.0f, 0.5f}},
                                              {"[4]", {0.5f}}}) {
        rig.enable(asio_command(++token, test.sources));
        rig.run(12);
        const auto& out = rig.phones().out;
        PT_REQUIRE_DETAIL(out.size() == test.heard.size(), test.sources);
        for (std::size_t i = 0; i < out.size(); ++i) {
            PT_REQUIRE_DETAIL(close_to(out[i].back(), test.heard[i]), test.sources);
        }
        PT_REQUIRE(all_equal(rig.main().out[0], 0.25f));
        PT_REQUIRE(all_equal(rig.main().out[1], 0.5f));
        PT_REQUIRE(all_equal(rig.main().out[2], 0.0f));
    }
    // Channels of the driver that are not open, although three others are.
    rig.expect_refused(asio_command(20, "[0,1]"), "Error", "channel 1 is not in use");
    rig.expect_refused(asio_command(21, "[2,3]"), "Error", "channel 4 is not in use");
    rig.expect_refused(asio_command(22, "[7]"), "Error", "channel 8 is not in use");
    rig.expect_refused(asio_command(23, "[63]"), "Error", "channel 64 is not in use");
}

void test_32_unclear_asio_routes_are_refused() {
    AsioRig rig;
    rig.expect_refused(asio_command(), "Error", "needs a running ASIO route");
    rig.go_live_asio();
    const auto refuse = [&](const std::string& reason,
                            const std::function<void(Command&)>& change) {
        auto command = asio_command(9);
        change(command);
        rig.expect_refused(command, "Error", reason);
        rig.check_main();
    };
    refuse("driver has changed", [](auto& c) { c.asio_driver = kOtherAsioDriver; });
    refuse("driver has changed", [](auto& c) { c.asio_driver = "INTERFACE ASIO"; });
    refuse("driver has changed", [](auto& c) { c.asio_driver += " "; });
    refuse("running Windows Audio route", [](auto& c) { c.asio_driver.clear(); });
    auto gone = asio_command();
    gone.output = "{0.0.0.00000000}.{gone}";
    rig.expect_refused(gone, "Disconnected", "");

    // Each state is broken on its own, and repaired again.
    auto& impl = rig.impl;
    auto& stream = rig.main();
    const auto broken = [&](const std::string& reason,
                            const std::function<void()>& damage,
                            const std::function<void()>& repair) {
        damage();
        rig.expect_refused(asio_command(9), "Error", reason);
        repair();
    };
    broken("not running", [&] { stream.playing = false; },
           [&] { stream.playing = true; });
    broken("not running", [&] { stream.open = false; }, [&] { stream.open = true; });
    broken("not running", [&] { impl.audio_callback_registered = false; },
           [&] { impl.audio_callback_registered = true; });
    broken("not running", [&] { impl.audio_callback.stopped_called_ = true; },
           [&] { impl.audio_callback.stopped_called_ = false; });
    broken("not ready", [&] { impl.audio_callback.set_session_ready(false); },
           [&] { impl.audio_callback.set_session_ready(true); });
    broken("inputs and outputs", [&] { stream.inputs.clear(); },
           [&] { stream.inputs.setRange(0, 2, true); });
    broken("unclear", [&] { stream.config.rate = 44'100.0; },
           [&] { stream.config.rate = 48'000.0; });
    broken("unclear", [&] { stream.config.block = 256; },
           [&] { stream.config.block = 480; });
    auto& listed = impl.current_device_layout.active_output_channels;
    broken("unclear", [&] { listed = {0, 2}; }, [&] { listed = {0, 1}; });
    broken("unclear", [&] { listed.clear(); }, [&] { listed = {0, 1}; });
    // The device manager holds another driver than the session.
    auto other = asio_command();
    other.asio_driver = kOtherAsioDriver;
    impl.active_device_identity.display_name = kOtherAsioDriver;
    rig.expect_refused(other, "Error", "different ASIO driver");
    impl.active_device_identity.display_name = kAsioDriver;

    PT_REQUIRE(rig.type.created.empty());
    rig.check_main();
    rig.enable(asio_command());

    // The other way round: a Windows route has no ASIO driver.
    EngineRig windows;
    windows.go_live();
    windows.send(asio_command().json());
    PT_REQUIRE(windows.state().status == "Error");
    PT_REQUIRE(windows.type.created_count("Headphones") == 0);
    windows.expect_closed();
    windows.check_main();
}

void test_33_voicemeeter_insert_drivers_are_refused() {
    for (const std::string name :
         {"Voicemeeter Insert Virtual ASIO", "Voicemeeter Potato Insert Virtual ASIO",
          "VOICEMEETER INSERT VIRTUAL ASIO", "Voicemeeter Virtual ASIO"}) {
        AsioRig rig;
        rig.asio->installed = {name};
        rig.go_live_asio(name);
        auto command = asio_command();
        command.asio_driver = name;
        if (name == "Voicemeeter Virtual ASIO") {
            rig.enable(command);  // an ordinary device, not an insert
        } else {
            rig.expect_refused(command, "Error", "VoiceMeeter Insert");
        }
        rig.check_main();
    }
}

void test_34_a_driver_reset_ends_the_copy_for_good() {
    for (const double rate : {48'000.0, 96'000.0}) {
        const int block = static_cast<int>(rate / 100.0);
        AsioRig rig;
        rig.go_live_asio();
        rig.enable(asio_command());
        rig.run(12);
        rig.events();
        PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));

        rig.asio->device->restart(rate, block, 8);
        // Silent within one block, before any timer or command.
        rig.phones().pump();
        PT_REQUIRE(roughness(rig.phones().out[0]) < 0.0022f);
        PT_REQUIRE(rig.phones().out[0].back() == 0.0f);
        // It stays silent when the main route plays again.
        rig.resume();
        rig.feed();
        rig.check_main();
        for (int i = 0; i < 4; ++i) {
            rig.run(1);
            PT_REQUIRE(all_equal(rig.phones().out[0], 0.0f));
        }
        rig.service();
        rig.expect_closed();
        rig.expect_event("Disconnected", "1");
        PT_REQUIRE(!pump_until([&] { return rig.impl.headphone_monitor != nullptr; },
                               250ms));
        auto level = asio_command(2);
        level.update_only = true;
        rig.expect_refused(level, "Disconnected", "start monitoring again");

        rig.enable(asio_command(3));
        rig.run_for(0.2);
        PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
        rig.check_main();

        // Commands that arrive before the timer: a new level never revives the
        // old copy, and an explicit start opens a new one.
        rig.asio->device->restart(48'000.0, 480, 8);
        rig.resume();
        rig.expect_refused(level, "Disconnected", "start monitoring again");
        rig.feed();
        rig.enable(asio_command(4));
        const auto old = rig.type.streams.at("Headphones");
        rig.asio->device->restart(48'000.0, 480, 8);
        rig.resume();
        rig.feed();
        rig.enable(asio_command(5));
        PT_REQUIRE(!old->open && rig.type.streams.at("Headphones") != old);
        rig.run(12);
        PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
    }
}

void test_35_changes_that_no_callback_reports_end_the_copy() {
    const std::vector<std::pair<std::string, std::function<void(AsioRig&)>>> changes{
        {"restart", [](auto& rig) {
             rig.impl.audio_callback.audioDeviceAboutToStart(rig.asio->device);
         }},
        {"rate", [](auto& rig) { rig.main().config.rate = 44'100.0; }},
        {"block", [](auto& rig) { rig.main().config.block = 256; }},
        {"channels", [](auto& rig) { rig.main().outputs.setBit(5); }},
        {"closed", [](auto& rig) { rig.main().open = false; }},
        {"not playing", [](auto& rig) { rig.main().playing = false; }},
        {"identity", [](auto& rig) {
             rig.impl.active_device_identity.display_name = kOtherAsioDriver;
         }},
    };
    for (const auto& [name, change] : changes) {
        for (const bool by_command : {false, true}) {
            AsioRig rig;
            rig.go_live_asio();
            rig.enable(asio_command());
            rig.service();
            PT_REQUIRE_DETAIL(rig.state().status == "Running", name);
            change(rig);
            if (by_command) {
                auto level = asio_command(2);
                level.update_only = true;
                rig.send(level.json());
            } else {
                rig.service();
            }
            PT_REQUIRE_DETAIL(rig.state().status == "Disconnected", name);
            PT_REQUIRE_DETAIL(rig.type.created_count("Headphones") == 1, name);
            rig.expect_closed();
        }
    }

    // A reset that could not reopen the driver.
    {
        AsioRig rig;
        rig.go_live_asio();
        rig.enable(asio_command());
        rig.asio->device->restart_without_reopening();
        PT_REQUIRE(rig.asio->device->isPlaying() && !rig.asio->device->isOpen());
        PT_REQUIRE(!rig.impl.audio_callback.stopped_called());
        rig.service();
        PT_REQUIRE(rig.state().status == "Disconnected");
        rig.expect_closed();
        rig.expect_refused(asio_command(2), "Error", "not running");
    }
    // Another driver takes its place. JUCE must not do that (tests 41 and 44).
    {
        AsioRig rig;
        rig.go_live_asio();
        rig.enable(asio_command());
        rig.force_substitute();
        rig.service();
        PT_REQUIRE(rig.state().status == "Disconnected");
        rig.expect_closed();
        rig.expect_refused(asio_command(2), "Error", "different ASIO driver");
    }
}

void test_36_a_reset_while_the_second_device_opens() {
    AsioRig rig;
    rig.go_live_asio();
    // The same format, and the main route is ready again at once.
    rig.type.while_creating = [&] {
        rig.asio->device->restart(48'000.0, 480, 8);
        rig.resume();
    };
    rig.send(asio_command().json());
    PT_REQUIRE(rig.type.created_count("Headphones") == 1);
    PT_REQUIRE_DETAIL(rig.state().status == "Disconnected", rig.state().message);
    rig.expect_closed();
    rig.expect_event("Disconnected", "1");
    rig.feed();
    rig.check_main();

    rig.type.while_creating = nullptr;
    rig.enable(asio_command(2));
    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
}

void test_37_updates_and_failures_leave_the_asio_driver_alone() {
    AsioRig rig;
    rig.go_live_asio();
    const auto stream = rig.asio->stream;
    const int created = rig.asio->created;
    rig.enable(asio_command());
    rig.run(12);
    const auto* monitor = rig.impl.headphone_monitor.get();

    // Level changes and graph edits keep both devices.
    auto level = asio_command(2);
    level.update_only = true;
    level.gain = "-20";
    rig.enable(level);
    rig.run(2);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.05f));
    level.muted = true;
    rig.enable(level);
    rig.run(2);
    PT_REQUIRE(rig.phones().out[0].back() == 0.0f);
    level.muted = false;
    level.gain = "0";
    rig.enable(level);
    rig.apply_asio();
    rig.service();
    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
    PT_REQUIRE(rig.impl.headphone_monitor.get() == monitor);
    PT_REQUIRE(rig.type.created_count("Headphones") == 1 && rig.scans == 1);
    rig.check_main();

    // A level gesture cannot change the route.
    level.sources = "[1]";
    rig.expect_refused(level, "Disconnected", "start monitoring again");
    rig.check_main();

    // The second device goes away, or cannot be used.
    rig.enable(asio_command(3));
    rig.type.devices.at("Headphones")->stop();
    rig.service();
    rig.service(600'000);
    PT_REQUIRE(rig.state().status == "Disconnected");
    rig.expect_closed();
    rig.check_main();
    std::vector<DeviceConfig> unusable(4);
    unusable[0].fail_create = true;
    unusable[1].fail_open = true;
    unusable[2].fault_start = true;
    unusable[3].block = 8'000;
    for (const auto& config : unusable) {
        rig.type.configs["Headphones"] = config;
        rig.send(asio_command(4).json());
        PT_REQUIRE(rig.state().status == "Error" && !rig.state().message.empty());
        rig.expect_closed();
        rig.check_main();
    }
    PT_REQUIRE(rig.asio->stream == stream && rig.asio->created == created);
}

void test_38_an_asio_stop_switch_or_reconnect_needs_a_new_start() {
    AsioRig rig;
    rig.go_live_asio();
    rig.enable(asio_command());
    rig.run(12);
    rig.events();
    rig.on_control_thread([&] { rig.impl.close_device(); });
    rig.phones().pump();  // the message thread has not run yet
    PT_REQUIRE(roughness(rig.phones().out[0]) < 0.0022f);
    PT_REQUIRE(rig.phones().out[0].back() == 0.0f);
    PT_REQUIRE(pump_until([&] { return !rig.main().open; }));
    rig.expect_closed();
    rig.expect_event("Stopped", "1");
    rig.expect_refused(asio_command(2), "Error", "ASIO");

    // Another driver.
    rig.go_live_asio();
    PT_REQUIRE(rig.impl.headphone_monitor == nullptr);
    rig.enable(asio_command(3));
    rig.events();
    rig.go_live_asio(kOtherAsioDriver);
    rig.expect_closed();
    rig.expect_event("Stopped", "3");
    rig.expect_refused(asio_command(4), "Error", "driver has changed");
    auto other = asio_command(5);
    other.asio_driver = kOtherAsioDriver;
    rig.enable(other);

    // The same driver with other channels is opened again.
    rig.events(1h);
    const auto at = rig.graph.find(R"("num_inputs":2,)");
    rig.graph.insert(
        at, R"("device_binding":{"mode":"stereo","channels":[2,3]},)");
    rig.go_live_asio(kOtherAsioDriver);
    rig.expect_closed();
    rig.expect_event("Stopped", "5");
    other.token = 6;
    rig.expect_refused(other, "Error", "channel 1 is not in use");
    other.sources = "[2,3]";
    rig.enable(other);
    rig.events(1h);

    // Recovery reopens the main route and leaves the monitor off.
    rig.impl.post_device_open(rig.impl.active_device_identity);
    PT_REQUIRE(pump_until([&] {
        return rig.impl.headphone_monitor == nullptr &&
               rig.impl.audio_callback.session_ready();
    }));
    rig.expect_closed();
    rig.expect_event("Disconnected", "6");
    rig.feed();
    rig.check_main();
    rig.enable(other);
    rig.run(12);
    PT_REQUIRE(close_to(rig.phones().out[0].back(), 0.5f));
}

void test_39_shutdown_and_commands_while_asio_runs() {
    for (int round = 0; round < 4; ++round) {
        std::shared_ptr<Stream> main;
        std::shared_ptr<Stream> phones;
        std::atomic<int> wrong_blocks{0};
        RepeatingThreads audio;
        {
            AsioRig rig;
            rig.go_live_asio();
            rig.enable(asio_command());
            main = rig.asio->stream;
            phones = rig.type.streams.at("Headphones");
            audio.add([main, &wrong_blocks] {
                if (main->pump() && !all_equal(main->out[0], 0.5f)) ++wrong_blocks;
            });
            audio.add([phones] { phones->pump(); });
            // The monitor comes and goes while the ASIO driver keeps calling.
            for (int i = 0; i < 10; ++i) {
                rig.send(disable_json(2));
                rig.enable(asio_command(3));
                rig.service();
            }
            PT_REQUIRE_DETAIL(wrong_blocks == 0,
                              std::to_string(wrong_blocks.load()));
            phones = rig.type.streams.at("Headphones");
            audio.add([phones] { phones->pump(); });
            if (round % 2 == 1) {
                // Stop and a new request are still queued.
                rig.on_control_thread([&] {
                    rig.impl.close_device();
                    rig.send(asio_command(4).json());
                });
            }
        }
        PT_REQUIRE(!main->open && !phones->open);
        PT_REQUIRE(!main->pump() && !phones->pump());
    }
}

// --- 40-44: identity of the ASIO main route -----------------------------------------------------------

void test_40_only_the_saved_driver_is_loaded() {
    // JUCE's own default is the first driver of the list.
    for (const bool saved_first : {false, true}) {
        AsioRig rig;
        if (saved_first) rig.asio->installed = {kAsioDriver, kOtherAsioDriver};
        rig.go_live_asio();
        rig.check_main();
        rig.expect_no_substitute();
        // Other channels open the driver again.
        const auto at = rig.graph.find(R"("num_inputs":2,)");
        rig.graph.insert(
            at, R"("device_binding":{"mode":"stereo","channels":[2,3]},)");
        rig.go_live_asio();
        rig.check_main();
        rig.expect_no_substitute();
    }
}

void test_41_a_driver_that_disappears_is_never_replaced() {
    struct Case {
        std::vector<std::string> installed;
        bool windows_notifies;  // or the ASIO driver, after a reset
        bool auto_reconnect;
    };
    const std::vector<std::vector<std::string>> lists{
        {kOtherAsioDriver, kAsioDriver},
        {kAsioDriver, kOtherAsioDriver},
        {kAsioDriver},  // JUCE would go on to the Windows microphone
    };
    std::vector<Case> cases;
    for (const auto& list : lists) {
        for (const bool windows_notifies : {false, true}) {
            for (const bool reconnect : {true, false}) {
                cases.push_back({list, windows_notifies, reconnect});
            }
        }
    }
    for (const auto& test : cases) {
        AsioRig rig;
        rig.asio->installed = test.installed;
        rig.auto_reconnect = test.auto_reconnect;
        rig.go_live_asio();
        rig.enable(asio_command());
        // Twice: a recovered session is as safe as a new one.
        for (int round = 0; round < 2; ++round) {
            rig.tick();
            PT_REQUIRE(rig.impl.audio_callback.session_ready());
            rig.device_states();
            // Uninstalled, and then the device list in the app was refreshed.
            rig.asio->uninstall(kAsioDriver);
            rig.asio->scanForDevices();
            if (test.windows_notifies) {
                rig.windows->notify();
            } else {
                rig.asio->device->restart(48'000.0, 480, 8);
                rig.asio->notify();
            }
            for (int i = 0; i < 5; ++i) rig.tick();
            rig.expect_no_substitute();
            PT_REQUIRE(!rig.impl.audio_callback.session_ready());
            PT_REQUIRE(rig.impl.device_manager.getCurrentAudioDevice() == nullptr);
            rig.expect_loss();
            rig.service();
            rig.expect_closed();

            // Still missing, and then only a similar name exists.
            const int created = rig.asio->created;
            rig.retry();
            rig.asio->installed.push_back("INTERFACE ASIO");
            rig.retry();
            rig.asio->uninstall("INTERFACE ASIO");
            for (const auto& state : rig.device_states()) {
                PT_REQUIRE(state["status"].toString() != "Running");
            }
            PT_REQUIRE(rig.asio->created == created);
            rig.expect_no_substitute();

            // The same driver returns.
            rig.asio->installed = test.installed;
            rig.windows->notify();
            rig.retry();
            PT_REQUIRE(rig.impl.audio_callback.session_ready() ==
                       test.auto_reconnect);
            if (!test.auto_reconnect) {
                PT_REQUIRE(rig.asio->created == created);
                rig.apply_asio();  // only by an explicit start
            }
            rig.feed();
            rig.check_main();
            rig.expect_no_substitute();
            // The monitor does not come back by itself.
            rig.service();
            rig.expect_closed();
        }
    }
}

void test_42_a_missing_driver_fails_the_open() {
    const std::string missing = "Unplugged ASIO";
    {
        AsioRig rig;
        const auto result = rig.wait(rig.submit_asio(missing));
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == "device_not_found", result.error_code);
        PT_REQUIRE(!result.active_session_available);
        PT_REQUIRE(rig.asio->created == 0 && rig.windows->created.empty());
        PT_REQUIRE(!rig.impl.audio_callback_registered);
        PT_REQUIRE(!rig.impl.audio_callback.session_ready());
        for (const auto& state : rig.device_states()) {
            PT_REQUIRE(state["status"].toString() != "Running");
        }
        rig.go_live_asio();
        rig.expect_no_substitute();
    }
    // A failed switch goes back to the exact previous driver.
    {
        AsioRig rig;
        rig.go_live_asio();
        const auto result = rig.wait(rig.submit_asio(missing));
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(result.error_code == "device_not_found");
        PT_REQUIRE(result.rollback_succeeded);
        rig.feed();
        rig.check_main();
        rig.expect_no_substitute();
    }
    // A lost session may not resume, so nothing stays open behind the error.
    {
        AsioRig rig;
        rig.auto_reconnect = false;
        rig.go_live_asio();
        rig.asio->device->restart(48'000.0, 480, 8);
        rig.tick();
        const auto lost = rig.asio->stream;
        const auto result = rig.wait(rig.submit_asio(missing));
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(!result.active_session_available);
        PT_REQUIRE(!lost->open && !lost->playing);
        rig.expect_no_substitute();
    }
    // JUCE opens something, but not what was asked for.
    {
        AsioRig rig;
        rig.asio->opens_as = "INTERFACE ASIO";
        const auto result = rig.wait(rig.submit_asio());
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == "device_not_found", result.error_code);
        PT_REQUIRE(!rig.main().open && !rig.impl.audio_callback_registered);
        for (const auto& state : rig.device_states()) {
            PT_REQUIRE(state["status"].toString() != "Running");
        }
    }
}

void test_43_a_driver_reset_keeps_the_driver_and_reports_the_truth() {
    AsioRig rig;
    rig.go_live_asio();
    rig.tick();
    rig.device_states();
    auto* device = rig.asio->device;
    device->restart(96'000.0, 960, 8);
    rig.asio->notify();
    rig.tick();
    rig.tick();
    PT_REQUIRE(rig.impl.device_manager.getCurrentAudioDevice() == device);
    rig.feed();
    rig.check_main();
    const auto running = rig.device_states();
    PT_REQUIRE(!running.empty() && running.back()["status"].toString() == "Running");
    PT_REQUIRE(double(running.back()["sample_rate"]) == 96'000.0);

    // The driver does not come back from its reset. It must not be called
    // running, although JUCE says that it plays.
    const auto expect_failed_reset = [](AsioRig& failing) {
        failing.asio->device->restart_without_reopening();
        failing.asio->notify();
        const auto until = std::chrono::steady_clock::now() + 400ms;
        while (std::chrono::steady_clock::now() < until) {
            failing.tick();
            failing.impl.finalize_reconnect_open_on_message_thread(
                failing.impl.session_generation);
            PT_REQUIRE(!failing.impl.audio_callback.session_ready());
            std::this_thread::sleep_for(20ms);
        }
        failing.expect_loss();
    };
    expect_failed_reset(rig);
    rig.retry();
    rig.feed();
    rig.check_main();
    rig.expect_no_substitute();

    // The same without a good reset just before it. The engine then tries to
    // resume at once, while the last callback still looks recent.
    for (const bool reconnect : {true, false}) {
        AsioRig settled;
        settled.auto_reconnect = reconnect;
        settled.go_live_asio();
        settled.tick();
        settled.device_states();
        expect_failed_reset(settled);
        if (reconnect) {
            settled.retry();
        } else {
            settled.apply_asio();
        }
        PT_REQUIRE(settled.main().open);
        settled.feed();
        settled.check_main();

        // Applying the same route before the loss was noticed opens it again.
        settled.asio->device->restart_without_reopening();
        settled.auto_reconnect = false;
        settled.apply_asio();
        PT_REQUIRE(settled.main().open);
        settled.feed();
        settled.check_main();
        settled.expect_no_substitute();
    }
}

void test_44_a_substitute_device_is_never_heard() {
    // Name and type have to match exactly, on every start of the device.
    {
        CallbackRig rig({0, 1});
        const auto goes_live = [&](const char* type_name, const char* name) {
            rig.callback.set_required_device(type_name, name);
            rig.device.restart(48'000.0, 480, 64);
            const bool live =
                rig.callback.make_session_live(rig.callback.start_generation());
            PT_REQUIRE(live == rig.callback.session_ready());
            PT_REQUIRE(live == rig.callback.device_accepted());
            return live;
        };
        PT_REQUIRE(goes_live("Windows Audio", "Speakers"));
        PT_REQUIRE(!goes_live("ASIO", "Speakers"));
        PT_REQUIRE(!goes_live("Windows Audio", "speakers"));
        PT_REQUIRE(!goes_live("Windows Audio", "Speakers 2"));
        PT_REQUIRE(goes_live("", ""));
    }
    for (const bool reconnect : {true, false}) {
        AsioRig rig;
        rig.auto_reconnect = reconnect;
        rig.go_live_asio();
        rig.tick();
        rig.device_states();
        rig.force_substitute();
        const auto substitute = rig.asio->stream;
        const auto silent = [&] {
            PT_REQUIRE(!rig.impl.audio_callback.session_ready());
            return all_equal(substitute->out[0], 0.0f) &&
                   all_equal(substitute->out[1], 0.0f);
        };
        for (int i = 0; i < 20; ++i) {
            rig.tick();
            PT_REQUIRE(silent());
            // The finalizer, however often it is asked.
            rig.impl.post_callback_resume_finalize();
        }
        rig.expect_loss();
        // Every other way to unmute.
        PT_REQUIRE(!rig.impl.audio_callback.make_session_live(
            rig.impl.audio_callback.start_generation()));
        PT_REQUIRE(!rig.impl.resume_open_session(rig.impl.session_generation));
        substitute->pump();
        PT_REQUIRE(silent());

        if (reconnect) {
            rig.retry();
        } else {
            rig.apply_asio();
        }
        PT_REQUIRE(!substitute->open && !substitute->playing);
        PT_REQUIRE(rig.asio->device->getName().toStdString() == kAsioDriver);
        rig.feed();
        rig.check_main();
    }
    // The saved driver is gone as well: the substitute is closed, not kept.
    AsioRig rig;
    rig.go_live_asio();
    rig.force_substitute();
    const auto substitute = rig.asio->stream;
    rig.asio->uninstall(kAsioDriver);
    rig.tick();
    rig.retry();
    PT_REQUIRE(!substitute->open && !rig.impl.audio_callback.session_ready());
    PT_REQUIRE(rig.impl.device_manager.getCurrentAudioDevice() == nullptr);

    // A Windows route after an ASIO route accepts its own devices again.
    AsioRig other;
    other.go_live_asio();
    other.impl.close_device();
    PT_REQUIRE(!other.main().open);
    other.impl.test_open_hook = other.open_windows;
    other.apply();
    auto& speakers = other.stream("Speakers");
    speakers.set_input(0.5f);
    for (int i = 0; i < 4; ++i) PT_REQUIRE(speakers.pump());
    PT_REQUIRE(all_equal(speakers.out[0], 0.5f));
}

struct NamedTest {
    const char* name;
    void (*function)();
};

// --- 45-46: edits after an ASIO reconnect ---------------------------------------------------------------

void test_45_an_edit_after_a_reconnect_keeps_the_driver() {
    struct Case {
        std::string rate;
        std::string buffer;
    };
    for (const auto& [rate, buffer] : {Case{"48000", "480"}, Case{"48000", "null"},
                                       Case{"null", "480"}, Case{"null", "null"}}) {
        AsioRig rig;
        rig.rate = rate;
        rig.buffer = buffer;
        rig.asio->rates = {44'100.0, 96'000.0};
        rig.asio->blocks = {128, 256};
        rig.go_live_asio();
        const auto expect_saved_format = [&] {
            rig.expect_committed_format(rate == "null" ? 0.0 : 48'000.0,
                                        buffer == "null" ? 0 : 480);
        };
        // Twice: the edit commits what the next reconnect starts from.
        for (int round = 1; round <= 2; ++round) {
            rig.reconnect();
            expect_saved_format();
            rig.enable(asio_command(round));
            rig.run(12);
            const auto* monitor = rig.impl.headphone_monitor.get();
            rig.expect_edits_keep_the_driver();
            expect_saved_format();
            rig.service();
            PT_REQUIRE(rig.state().status == "Running");
            PT_REQUIRE(rig.impl.headphone_monitor.get() == monitor);
            PT_REQUIRE(rig.type.created_count("Headphones") == round);
        }
        PT_REQUIRE(rig.asio->format_changes == 0);
        rig.expect_no_substitute();
    }
}

void test_46_a_reconnect_at_another_format_claims_and_changes_nothing() {
    // The saved format is 48000 / 480. The driver comes back at another one.
    const auto come_back_at = [](AsioRig& rig, double rate, int block) {
        rig.rate = "48000";
        rig.buffer = "480";
        rig.asio->rates = {44'100.0, 48'000.0};
        rig.asio->blocks = {256, 480};
        rig.go_live_asio();
        rig.device_states();
        rig.set_driver_format(rate, block);
        rig.reconnect();
        // It is used as it is. Nothing asks the driver for the saved format,
        // and nothing says that the session has it.
        PT_REQUIRE(rig.asio->format_changes == 0);
        PT_REQUIRE(rig.main().config.rate == rate && rig.main().config.block == block);
        const auto states = rig.device_states();
        PT_REQUIRE(!states.empty());
        for (const auto& state : states) {
            if (state["status"].toString() != "Running") continue;
            PT_REQUIRE(double(state["sample_rate"]) == rate);
            PT_REQUIRE(int(state["buffer_size"]) == block);
            PT_REQUIRE(!state["error_message"].toString().contains("not available"));
        }
        PT_REQUIRE(states.back()["status"].toString() == "Running");
        rig.expect_committed_format(rate == 48'000.0 ? 48'000.0 : 0.0,
                                    block == 480 ? 480 : 0);
    };
    // Each value counts on its own. The next request for the saved format is
    // strict: it opens the driver once, and later edits keep it.
    for (const auto& [rate, block] : {std::pair{44'100.0, 256}, std::pair{48'000.0, 256},
                                      std::pair{44'100.0, 480}}) {
        AsioRig rig;
        come_back_at(rig, rate, block);
        const auto adopted = rig.asio->stream;
        rig.apply_asio();
        PT_REQUIRE(rig.asio->stream != adopted && rig.asio->format_changes == 1);
        PT_REQUIRE(rig.main().config.rate == 48'000.0 && rig.main().config.block == 480);
        rig.expect_committed_format(48'000.0, 480);
        rig.expect_edits_keep_the_driver();
    }
    // The driver goes back to the saved format by itself, one value at a time.
    {
        AsioRig rig;
        come_back_at(rig, 44'100.0, 256);
        rig.set_driver_format(48'000.0, 256);
        rig.restart_at_driver_format();
        rig.expect_committed_format(48'000.0, 0);
        rig.set_driver_format(48'000.0, 480);
        rig.restart_at_driver_format();
        rig.expect_committed_format(48'000.0, 480);
        rig.expect_edits_keep_the_driver();
        PT_REQUIRE(rig.asio->format_changes == 0);
    }
    // The driver no longer offers the saved rate. The edit is refused, and the
    // session goes on as it was. The selection still counts when it returns.
    {
        AsioRig rig;
        come_back_at(rig, 44'100.0, 480);
        rig.asio->rates.clear();
        for (int i = 0; i < 2; ++i) {
            const auto result = rig.wait(rig.submit_asio());
            PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
            PT_REQUIRE_DETAIL(result.error_code == "format_not_accepted",
                              result.error_code);
            PT_REQUIRE(result.rollback_succeeded);
            PT_REQUIRE(rig.asio->format_changes == 0);
            PT_REQUIRE(rig.main().config.rate == 44'100.0);
            rig.expect_committed_format(0.0, 480);
            rig.feed();
            rig.check_main();
        }
        rig.set_driver_format(48'000.0, 480);
        rig.reconnect();
        rig.expect_committed_format(48'000.0, 480);
        rig.expect_edits_keep_the_driver();
        PT_REQUIRE(rig.asio->format_changes == 0);
    }
    // The user chooses the driver's own format instead. The old one is forgotten.
    {
        AsioRig rig;
        come_back_at(rig, 44'100.0, 256);
        rig.rate = rig.buffer = "null";
        rig.apply_asio();
        rig.set_driver_format(48'000.0, 480);
        rig.reconnect();
        rig.expect_committed_format(0.0, 0);
        rig.expect_edits_keep_the_driver();
        PT_REQUIRE(rig.asio->format_changes == 0);
    }
    // After a good reconnect the user changes the driver's control panel. Edits
    // do not undo that, and the next reconnect does not claim the old format.
    {
        AsioRig rig;
        come_back_at(rig, 48'000.0, 480);
        rig.set_driver_format(44'100.0, 256);
        rig.restart_at_driver_format();
        PT_REQUIRE(double(rig.device_states().back()["sample_rate"]) == 44'100.0);
        rig.expect_edits_keep_the_driver();
        PT_REQUIRE(rig.asio->format_changes == 0);
        PT_REQUIRE(rig.asio->config.rate == 44'100.0 && rig.asio->config.block == 256);
        rig.reconnect();
        rig.expect_committed_format(0.0, 0);
        PT_REQUIRE(rig.asio->format_changes == 0);
    }
    // Another driver that runs at the saved format proves nothing.
    {
        AsioRig rig;
        come_back_at(rig, 44'100.0, 256);
        rig.set_driver_format(48'000.0, 480);
        rig.force_substitute();
        for (int i = 0; i < 5; ++i) {
            rig.tick();
            rig.impl.post_callback_resume_finalize();
        }
        PT_REQUIRE(!rig.impl.audio_callback.session_ready());
        rig.expect_committed_format(0.0, 0);
    }
}

// --- 47-50: graph edits and device requests on an ASIO route ---------------------------------------------

struct OtherFormat {
    double rate;
    int block;
};
const std::vector<OtherFormat> kOtherFormats{
    {44'100.0, 256}, {48'000.0, 256}, {44'100.0, 480}};

void test_47_a_graph_edit_keeps_the_format_the_driver_runs_at() {
    for (const bool reset : {false, true}) {
        for (const auto& [rate, block] : kOtherFormats) {
            AsioRig rig;
            rig.leave_saved_format(rate, block, reset);
            rig.scope = "graph";
            rig.enable(asio_command());
            rig.run_for(0.1);
            const auto* monitor = rig.impl.headphone_monitor.get();
            rig.expect_edits_keep_the_driver();
            rig.expect_driver_format(rate, block, 0);
            PT_REQUIRE(rig.device_states().empty());
            rig.service();
            PT_REQUIRE(rig.state().status == "Running");
            PT_REQUIRE(rig.impl.headphone_monitor.get() == monitor);
            PT_REQUIRE(rig.type.created_count("Headphones") == 1);

            // The saved format still counts when the user asks for it.
            rig.scope = "device";
            const auto edited = rig.asio->stream;
            rig.apply_asio();
            PT_REQUIRE(rig.asio->stream != edited);
            rig.expect_driver_format(48'000.0, 480, 1);
            rig.expect_committed_format(48'000.0, 480);
            // Asking again changes nothing, and neither do edits.
            const auto unchanged = rig.watch_driver();
            rig.apply_asio();
            PT_REQUIRE(unchanged());
            rig.feed();
            rig.check_main();
            rig.scope = "graph";
            rig.expect_edits_keep_the_driver();
            rig.expect_no_substitute();
        }
        // It also counts when the driver goes back to it by itself.
        AsioRig rig;
        rig.leave_saved_format(44'100.0, 256, reset);
        rig.scope = "graph";
        rig.expect_edits_keep_the_driver();
        rig.set_driver_format(48'000.0, 480);
        rig.reconnect();
        rig.expect_committed_format(48'000.0, 480);
        rig.expect_edits_keep_the_driver();
        rig.expect_driver_format(48'000.0, 480, 0);
    }
}

void test_48_an_edit_of_the_channels_reopens_the_driver_as_it_runs() {
    for (const bool reset : {false, true}) {
        for (const auto& [rate, block] : kOtherFormats) {
            AsioRig rig;
            rig.leave_saved_format(rate, block, reset);
            rig.scope = "graph";
            const auto before = rig.graph;

            // The edit fails after the driver was opened for it. Going back must
            // not ask for the saved format either.
            rig.move_output();
            const auto moved = rig.graph;
            rig.graph.insert(rig.graph.find("],"),
                             R"(,{"id":"p","type":"plugin","path":"fake://x"})");
            auto stream = rig.asio->stream;
            const auto result = rig.wait(rig.submit_asio());
            PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
            PT_REQUIRE_DETAIL(result.rollback_succeeded, result.error_message);
            PT_REQUIRE(rig.asio->stream != stream);
            rig.expect_driver_format(rate, block, 0);
            rig.expect_outputs(0);
            rig.feed();
            rig.check_main();
            rig.graph = before;
            rig.expect_edits_keep_the_driver();

            rig.graph = moved;
            stream = rig.asio->stream;
            rig.apply_asio();
            PT_REQUIRE(rig.asio->stream != stream);
            rig.expect_driver_format(rate, block, 0);
            rig.expect_outputs(2);
            rig.expect_committed_format(rate == 48'000.0 ? rate : 0.0,
                                        block == 480 ? block : 0);
            rig.feed();
            rig.check_main();

            rig.scope = "device";
            rig.apply_asio();
            rig.expect_driver_format(48'000.0, 480, 1);
            rig.expect_outputs(2);
        }
    }
    // At the saved format this is an ordinary edit.
    AsioRig rig;
    rig.rate = "48000";
    rig.buffer = "480";
    rig.go_live_asio();
    rig.scope = "graph";
    rig.move_output();
    rig.apply_asio();
    rig.expect_driver_format(48'000.0, 480, 0);
    rig.expect_outputs(2);
    rig.expect_committed_format(48'000.0, 480);

    // The driver prefers another buffer size than the one that is saved and
    // running. The edit keeps what is running.
    AsioRig chosen;
    chosen.rate = "48000";
    chosen.buffer = "256";
    chosen.asio->blocks = {256, 480};
    chosen.go_live_asio();
    chosen.asio->config.block = 480;
    chosen.scope = "graph";
    chosen.move_output();
    chosen.apply_asio();
    PT_REQUIRE(chosen.main().config.block == 256);
    chosen.expect_outputs(2);
    chosen.expect_committed_format(48'000.0, 256);
}

void test_49_a_graph_edit_never_follows_a_changed_device() {
    // Nothing is running, so there is nothing to edit.
    {
        AsioRig rig;
        rig.scope = "graph";
        const auto result = rig.wait(rig.submit_asio());
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == "device_review_required",
                          result.error_code);
        PT_REQUIRE(!result.active_session_available);
        PT_REQUIRE(rig.asio->created == 0);
    }
    // The edit was made for another driver, or for another selected format.
    {
        AsioRig rig;
        rig.leave_saved_format(44'100.0, 256, false);
        rig.scope = "graph";
        rig.expect_edit_refused("another audio device or format", kOtherAsioDriver);
        for (const auto& [rate, buffer] :
             {std::pair{"44100", "480"}, std::pair{"48000", "256"},
              std::pair{"44100", "256"}, std::pair{"null", "null"}}) {
            rig.rate = rate;
            rig.buffer = buffer;
            rig.expect_edit_refused("another audio device or format");
        }
        rig.rate = "48000";
        rig.buffer = "480";
        rig.expect_edits_keep_the_driver();
        rig.expect_no_substitute();
    }
    // The driver now has other channels, so the numbers in the patch may mean
    // something else. Applying the device again accepts them.
    for (const bool reset : {false, true}) {
        AsioRig rig;
        rig.go_live_asio();
        rig.scope = "graph";
        rig.expect_edits_keep_the_driver();
        rig.asio->config.channels = 4;
        if (reset) {
            rig.asio->device->restart(48'000.0, 480, 4);
            rig.asio->notify();
            PT_REQUIRE(pump_until([&] {
                rig.tick();
                return rig.impl.audio_callback.session_ready();
            }));
        } else {
            rig.reconnect();
        }
        rig.feed();
        for (int i = 0; i < 2; ++i) {
            rig.expect_edit_refused("cannot confirm that the channels of \"" +
                                    kAsioDriver + "\"");
        }
        rig.check_main();
        rig.scope = "device";
        rig.apply_asio();
        rig.scope = "graph";
        rig.expect_edits_keep_the_driver();
    }
    // The same, but noticed only once the driver was opened for the edit.
    {
        AsioRig rig;
        rig.leave_saved_format(44'100.0, 256, false);
        rig.scope = "graph";
        rig.asio->config.channels = 4;
        rig.move_output();
        const auto result = rig.wait(rig.submit_asio());
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == "device_review_required",
                          result.error_code);
        PT_REQUIRE(result.rollback_succeeded && result.active_session_available);
        rig.expect_driver_format(44'100.0, 256, 0);
        rig.expect_outputs(0);
        rig.feed();
        rig.check_main();
        for (const auto& state : rig.device_states()) {
            PT_REQUIRE(state["status"].toString() == "Running");
        }
    }
    // Another driver took its place.
    {
        AsioRig rig;
        rig.go_live_asio();
        rig.tick();
        rig.force_substitute();
        const auto substitute = rig.asio->stream;
        rig.scope = "graph";
        rig.expect_edit_refused("changed");
        PT_REQUIRE(substitute->pump());
        PT_REQUIRE(all_equal(substitute->out[0], 0.0f));
        rig.tick();
        rig.retry();
        PT_REQUIRE(!substitute->open);
        rig.feed();
        rig.check_main();
        rig.expect_edits_keep_the_driver();
    }
    // Without automatic reconnect, only the user starts audio again.
    {
        AsioRig rig;
        rig.auto_reconnect = false;
        rig.go_live_asio();
        rig.scope = "graph";
        rig.asio->device->stop();
        rig.expect_edit_refused("stopped");
        rig.scope = "device";
        rig.apply_asio();
        rig.feed();
        rig.check_main();
    }
    // With it, an edit may open the driver a moment before the next attempt
    // would. It asks for no format, just like that attempt.
    for (const bool other_channels : {false, true}) {
        AsioRig rig;
        rig.rate = "48000";
        rig.buffer = "480";
        rig.asio->rates = {44'100.0, 48'000.0};
        rig.asio->blocks = {256, 480};
        rig.go_live_asio();
        rig.scope = "graph";
        rig.asio->uninstall(kAsioDriver);
        rig.asio->device->stop();
        rig.tick();
        rig.retry();
        PT_REQUIRE(rig.impl.device_manager.getCurrentAudioDevice() == nullptr);
        rig.asio->installed.push_back(kAsioDriver);
        rig.set_driver_format(44'100.0, 256);
        if (other_channels) {
            // There is no session to go back to.
            rig.asio->config.channels = 4;
            const auto result = rig.wait(rig.submit_asio());
            PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
            PT_REQUIRE_DETAIL(result.error_code == "device_review_required",
                              result.error_code);
            PT_REQUIRE(!result.active_session_available);
            PT_REQUIRE(rig.impl.device_manager.getCurrentAudioDevice() == nullptr);
            PT_REQUIRE(!rig.impl.audio_callback.session_ready());
            PT_REQUIRE(rig.asio->format_changes == 0);
            continue;
        }
        rig.apply_asio();
        rig.expect_driver_format(44'100.0, 256, 0);
        rig.expect_committed_format(0.0, 0);
        rig.feed();
        rig.check_main();
        rig.expect_edits_keep_the_driver();
        rig.expect_no_substitute();
    }
}

void test_50_graph_edits_keep_the_live_asio_or_windows_route() {
    // The earlier shell asserts a revision with everything it sends, including
    // presets that it has read from a file. A marker in one of those is ignored.
    for (const std::string scope : {"", "graph", "device"}) {
        AsioRig away;
        away.leave_saved_format(44'100.0, 256, false);
        away.revision = "1";
        away.scope = scope;
        away.apply_asio();
        away.expect_driver_format(48'000.0, 480, 1);

        AsioRig reset;
        reset.leave_saved_format(44'100.0, 256, true);
        reset.revision = "1";
        reset.scope = scope;
        reset.expect_edits_keep_the_driver();
        reset.expect_driver_format(44'100.0, 256, 0);
    }
    // An unknown marker is refused.
    {
        AsioRig rig;
        rig.go_live_asio();
        rig.scope = "Graph";
        const auto unchanged = rig.watch_driver();
        const auto result = rig.wait(rig.submit_asio());
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == "invalid_request", result.error_code);
        PT_REQUIRE(unchanged());
        rig.check_main();
    }
    // The driver no longer offers the format that the user asks for. The session
    // goes on at the format that it had.
    for (const bool reset : {false, true}) {
        AsioRig rig;
        rig.leave_saved_format(44'100.0, 480, reset);
        rig.asio->rates.clear();
        rig.scope = "device";
        const auto result = rig.wait(rig.submit_asio());
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code == "format_not_accepted",
                          result.error_code);
        PT_REQUIRE_DETAIL(result.rollback_succeeded, result.error_message);
        rig.expect_driver_format(44'100.0, 480, 0);
        rig.feed();
        rig.check_main();
        rig.scope = "graph";
        rig.expect_edits_keep_the_driver();
    }
    // On Windows only a graph edit must keep the current endpoints.
    for (const std::string scope : {"", "graph", "device", "other"}) {
        EngineRig rig;
        rig.go_live();
        rig.scope = scope;
        rig.apply(kSpeakersId, false);
        if (scope == "graph") {
            const auto result = rig.wait(rig.submit(kHeadsetId));
            PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
            PT_REQUIRE_DETAIL(result.error_code == "device_review_required",
                              result.error_code);
            PT_REQUIRE(result.active_session_available);
            PT_REQUIRE(rig.impl.audio_callback.session_ready());
            PT_REQUIRE(rig.main().playing);
            PT_REQUIRE(rig.type.created_count("Headset") == 0);
            // Unmarked, the same request switches the route.
            rig.scope.clear();
        }
        rig.apply(kHeadsetId);
        PT_REQUIRE(rig.stream("Headset").playing && !rig.main().playing);
    }
}

void test_51_the_cable_that_is_the_input_never_gets_the_copy() {
    // The main input is the recording end of a virtual cable, and the extra output
    // would be its playback end.
    EngineRig rig;
    rig.type.cable_ends = {{kMicId, "ROOT\\MEDIA\\0000"},
                           {kPhonesId, "ROOT\\MEDIA\\0000"}};
    rig.go_live();
    rig.events();
    rig.send(Command{}.json());
    PT_REQUIRE_DETAIL(rig.state().status == "Error", rig.state().status);
    PT_REQUIRE(rig.state().error_code == "virtual_cable_loop");
    PT_REQUIRE(!rig.state().message.empty());
    PT_REQUIRE(rig.type.created_count("Headphones") == 0);
    rig.expect_closed();
    rig.check_main();
    const auto sent = rig.events();
    PT_REQUIRE(sent.size() == 1);
    PT_REQUIRE(sent[0]["error_code"].toString() == "virtual_cable_loop");

    // Another output works, and says nothing about the refusal any more.
    Command headset;
    headset.output = kHeadsetId;
    rig.enable(headset);
    PT_REQUIRE(rig.state().error_code.empty());
    PT_REQUIRE(rig.events()[0]["error_code"].toString().isEmpty());

    // The playback end of a second cable goes somewhere else.
    rig.type.cable_ends[kPhonesId] = "ROOT\\MEDIA\\0001";
    rig.enable();
    // The playback end is an ordinary extra output for any other input.
    rig.type.cable_ends = {{kPhonesId, "ROOT\\MEDIA\\0000"}};
    rig.send(disable_json(2));
    rig.enable();

    // An ASIO driver does not say which endpoint it records from.
    AsioRig asio;
    asio.type.cable_ends = {{kMicId, "ROOT\\MEDIA\\0000"},
                            {kPhonesId, "ROOT\\MEDIA\\0000"}};
    asio.go_live_asio();
    asio.enable(asio_command());
}

}  // namespace

int patchtray_run_headphone_monitor_tests() {
    const std::array<NamedTest, 51> tests{{
        {"01 requests are parsed strictly", test_01_requests_are_parsed_strictly},
        {"02 state JSON and event limits", test_02_state_json_and_event_limits},
        {"03 the tap sees the final output and changes nothing",
         test_03_the_tap_sees_the_final_output_and_changes_nothing},
        {"04 detaching waits for a running copy",
         test_04_detaching_waits_for_a_running_copy},
        {"05 a detached tap is never called again",
         test_05_a_detached_tap_is_never_called_again},
        {"06 different rates keep pitch and level",
         test_06_different_rates_keep_pitch_and_level},
        {"07 sources are absolute channels", test_07_sources_are_absolute_channels},
        {"08 every level change is a short ramp",
         test_08_every_level_change_is_a_short_ramp},
        {"09 broken samples and odd blocks are safe",
         test_09_broken_samples_and_odd_blocks_are_safe},
        {"10 off by default, then runs and stops",
         test_10_off_by_default_then_runs_and_stops},
        {"11 invalid targets are refused", test_11_invalid_targets_are_refused},
        {"12 gain and mute change in place", test_12_gain_and_mute_change_in_place},
        {"13 other changes reopen only the headphones",
         test_13_other_changes_reopen_only_the_headphones},
        {"14 headphone failures never reach the main route",
         test_14_headphone_failures_never_reach_the_main_route},
        {"15 a moving slider does not flood the queue",
         test_15_a_moving_slider_does_not_flood_the_queue},
        {"16 a graph edit keeps the headphones open",
         test_16_a_graph_edit_keeps_the_headphones_open},
        {"17 a device switch closes the headphones first",
         test_17_a_device_switch_closes_the_headphones_first},
        {"18 stop silences at once and then closes",
         test_18_stop_silences_at_once_and_then_closes},
        {"19 only the newest command counts",
         test_19_only_the_newest_command_counts},
        {"20 a main restart or stall disconnects",
         test_20_a_main_restart_or_stall_disconnects},
        {"21 headphone loss and format changes",
         test_21_headphone_loss_and_format_changes},
        {"22 works behind an independent main route",
         test_22_works_behind_an_independent_main_route},
        {"23 a suspended main callback keeps the memory",
         test_23_a_suspended_main_callback_keeps_the_memory},
        {"24 all threads at once", test_24_all_threads_at_once},
        {"25 shutdown while both devices run",
         test_25_shutdown_while_both_devices_run},
        {"26 turning it off fades out before closing",
         test_26_turning_it_off_fades_out_before_closing},
        {"27 the device plays the fade before it stops",
         test_27_the_device_plays_the_fade_before_it_stops},
        {"28 closing is bounded, and immediate when silent",
         test_28_closing_is_bounded_and_immediate_when_silent},
        {"29 the main route has exactly one name",
         test_29_the_main_route_has_exactly_one_name},
        {"30 an ASIO main output is copied", test_30_an_asio_main_output_is_copied},
        {"31 sparse ASIO channels keep their numbers",
         test_31_sparse_asio_channels_keep_their_numbers},
        {"32 unclear ASIO routes are refused",
         test_32_unclear_asio_routes_are_refused},
        {"33 VoiceMeeter Insert drivers are refused",
         test_33_voicemeeter_insert_drivers_are_refused},
        {"34 a driver reset ends the copy for good",
         test_34_a_driver_reset_ends_the_copy_for_good},
        {"35 changes that no callback reports end the copy",
         test_35_changes_that_no_callback_reports_end_the_copy},
        {"36 a reset while the second device opens",
         test_36_a_reset_while_the_second_device_opens},
        {"37 updates and failures leave the ASIO driver alone",
         test_37_updates_and_failures_leave_the_asio_driver_alone},
        {"38 an ASIO stop, switch, or reconnect needs a new start",
         test_38_an_asio_stop_switch_or_reconnect_needs_a_new_start},
        {"39 shutdown and commands while ASIO runs",
         test_39_shutdown_and_commands_while_asio_runs},
        {"40 only the saved driver is loaded",
         test_40_only_the_saved_driver_is_loaded},
        {"41 a driver that disappears is never replaced",
         test_41_a_driver_that_disappears_is_never_replaced},
        {"42 a missing driver fails the open",
         test_42_a_missing_driver_fails_the_open},
        {"43 a driver reset keeps the driver and reports the truth",
         test_43_a_driver_reset_keeps_the_driver_and_reports_the_truth},
        {"44 a substitute device is never heard",
         test_44_a_substitute_device_is_never_heard},
        {"45 an edit after a reconnect keeps the driver",
         test_45_an_edit_after_a_reconnect_keeps_the_driver},
        {"46 a reconnect at another format claims and changes nothing",
         test_46_a_reconnect_at_another_format_claims_and_changes_nothing},
        {"47 a graph edit keeps the format the driver runs at",
         test_47_a_graph_edit_keeps_the_format_the_driver_runs_at},
        {"48 an edit of the channels reopens the driver as it runs",
         test_48_an_edit_of_the_channels_reopens_the_driver_as_it_runs},
        {"49 a graph edit never follows a changed device",
         test_49_a_graph_edit_never_follows_a_changed_device},
        {"50 graph edits keep the live ASIO or Windows route",
         test_50_graph_edits_keep_the_live_asio_or_windows_route},
        {"51 the cable that is the input never gets the copy",
         test_51_the_cable_that_is_the_input_never_gets_the_copy},
    }};

    int passed = 0;
    int failed = 0;
    for (const auto& test : tests) {
        std::cout << "[ RUN      ] " << test.name << '\n';
        try {
            test.function();
            ++passed;
            std::cout << "[       OK ] " << test.name << '\n';
        } catch (const std::exception& error) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name << "\n  "
                      << error.what() << '\n';
        } catch (...) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name
                      << "\n  unexpected non-standard exception\n";
        }
    }
    std::cout << "[==========] " << tests.size()
              << " headphone monitor cases: " << passed << " passed, " << failed
              << " failed\n";
    return failed == 0 ? 0 : 1;
}
