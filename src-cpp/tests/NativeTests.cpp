#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <functional>
#include <future>
#include <iostream>
#include <limits>
#include <memory>
#include <mutex>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <thread>
#include <unordered_set>
#include <utility>
#include <vector>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_formats/juce_audio_formats.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>
#include <juce_gui_basics/juce_gui_basics.h>

#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

// This translation unit is compiled only when PATCHTRAY_BUILD_TESTS is on.
// Access control is relaxed locally so the audit tests can inspect publication,
// retirement, and the compiled callback without adding production test seams.
#define private public
#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#undef private

#include "GraphTypes.h"
#include "JsonUtils.h"
#include "ParameterTypes.h"
#include "PluginProbe.h"
#include "SafetyLimits.h"
#include "../src/ParameterDiscovery.h"
#include "../src/ParameterMetadataWorker.h"
#include "../src/engine/AudioEngineImpl.h"
#include "../src/engine/MidiControlEngine.h"
#include "FakeAudioDevice.h"

namespace {

using namespace std::chrono_literals;
using patchtray::AudioEngine;
using patchtray::Command;
using patchtray::CompiledRoute;
using patchtray::CompiledMidiRoute;
using patchtray::Connection;
using patchtray::EditorCloseRequest;
using patchtray::EditorEntry;
using patchtray::Event;
using patchtray::GraphSnapshot;
using patchtray::HostedPlugin;
using patchtray::NodeKind;
using patchtray::NodeState;
using patchtray::MidiSourceHandle;
using patchtray::ParamDescriptor;
using patchtray::PluginCacheEntry;
using patchtray::PluginHandle;
using patchtray::RetiredGraph;

namespace limits = patchtray::safety_limits;

constexpr std::uint32_t kPing = 1;
constexpr std::uint32_t kApplyAudioSession = 19;

static_assert(limits::kGraphJsonBytes == 16u * limits::kMiB);
static_assert(limits::kGraphNodes == 128);
static_assert(limits::kGraphConnections == 512);
static_assert(limits::kPluginParameters == 4096);
static_assert(limits::kPluginHydrateParamIds == 128);
static_assert(limits::kPluginDiscreteOptions == 128);
static_assert(limits::kMidiInputNodes == 32);
static_assert(limits::kMidiControlBindings == 128);
static_assert(limits::kMidiControlSources == 32);
static_assert(limits::kMidiControlTapPacketsPerSource == 1024);
static_assert(limits::kMidiControlEdgeFifo == 64);
static_assert(limits::kMidiConnections == 256);
static_assert(limits::kQueuedMidiPacketsPerSource == 4096);
static_assert(limits::kMidiEventsPerSourcePerBlock == 256);
static_assert(limits::kMidiEventsPerBlock == 1024);
static_assert(limits::kMidiMaximumMessageBytes == 65'529);
static_assert(limits::kMidiPluginRejectionGuardBytes == 65'535);
static_assert(limits::kMidiMaximumFanInEventsPerPluginBlock == 8'192);
static_assert(limits::kMidiMaximumFanInCursorInspectionsPerPluginBlock ==
              262'176);
static_assert(limits::kNodeIdBytes == 128);
static_assert(limits::kPluginPathBytes == 4096);
static_assert(limits::kChannelsPerNode == 64);
static_assert(limits::kPluginStateBytes == 8u * limits::kMiB);
static_assert(limits::kGraphStateBytes == 32u * limits::kMiB);
static_assert(limits::kRetiredGraphs == 8);
static_assert(limits::kQueuedCommands == 128);
static_assert(limits::kQueuedCommandBytes == 32u * limits::kMiB);
static_assert(limits::kCommandPayloadBytes == 16u * limits::kMiB);
static_assert(limits::kQueuedEvents == 512);
static_assert(limits::kQueuedEventBytes == 32u * limits::kMiB);
static_assert(limits::kEventPayloadBytes == 16u * limits::kMiB);
static_assert(limits::kAuthoritativeEventReserve == 64);
static_assert(limits::kReplaceableEventSlots == 448);
static_assert(limits::kParameterPollBudget == 64);

class TestFailure final : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

class TestSkipped final : public std::runtime_error {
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

std::vector<Event> drain_events(AudioEngine& engine) {
    std::vector<Event> events;
    Event event;
    while (engine.poll_event(event)) {
        events.push_back(std::move(event));
    }
    return events;
}

bool contains_event(const std::vector<Event>& events, std::uint32_t kind,
                    const std::string& text = {}) {
    return std::any_of(events.begin(), events.end(), [&](const Event& event) {
        return event.kind == kind &&
               (text.empty() || event.message.find(text) != std::string::npos);
    });
}

Event require_event(AudioEngine& engine, std::uint32_t kind,
                    const std::string& text = {},
                    std::chrono::milliseconds timeout = 3000ms) {
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    Event event;
    std::string observed;
    while (std::chrono::steady_clock::now() < deadline) {
        while (engine.poll_event(event)) {
            if (event.kind == kind &&
                (text.empty() || event.message.find(text) != std::string::npos)) {
                return event;
            }
            if (!observed.empty()) observed += " | ";
            observed += "kind=" + std::to_string(event.kind) + ": " + event.message;
        }
        std::this_thread::sleep_for(1ms);
    }
    fail("expected event", __FILE__, __LINE__,
         text + (observed.empty() ? " (no events observed)"
                                  : " (observed: " + observed + ")"));
}

template <typename Predicate>
bool wait_until(Predicate&& predicate,
                std::chrono::milliseconds timeout = 2000ms) {
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    while (std::chrono::steady_clock::now() < deadline) {
        if (predicate()) return true;
        std::this_thread::sleep_for(1ms);
    }
    return predicate();
}

template <typename Predicate>
bool pump_messages_until(Predicate&& predicate,
                         std::chrono::milliseconds timeout = 2000ms) {
    auto* manager = juce::MessageManager::getInstanceWithoutCreating();
    PT_REQUIRE(manager != nullptr);
    PT_REQUIRE(manager->isThisTheMessageThread());
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    while (std::chrono::steady_clock::now() < deadline) {
        if (predicate()) return true;
       #if defined(_WIN32)
        MSG message{};
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
       #elif JUCE_MODAL_LOOPS_PERMITTED
        manager->runDispatchLoopUntil(2);
       #else
        std::this_thread::sleep_for(2ms);
       #endif
    }
    return predicate();
}

std::string read_source_file(const char* relative) {
    const auto path = std::filesystem::path(PATCHTRAY_TEST_SOURCE_DIR) / relative;
    std::ifstream input(path, std::ios::binary);
    PT_REQUIRE_DETAIL(input.good(), path.string());
    return std::string(std::istreambuf_iterator<char>(input),
                       std::istreambuf_iterator<char>());
}

class TestParameter final : public juce::HostedAudioProcessorParameter {
public:
    TestParameter(std::uint32_t id, float initial,
                  juce::String hosted_id = {})
        : id_(id), value_(initial),
          hosted_id_(hosted_id.isEmpty() ? juce::String(id)
                                         : std::move(hosted_id)) {}

    float getValue() const override {
        reads.fetch_add(1, std::memory_order_relaxed);
        return value_.load(std::memory_order_relaxed);
    }
    void setValue(float value) override {
        value_.store(value, std::memory_order_relaxed);
    }
    float getDefaultValue() const override { return 0.0f; }
    juce::String getName(int) const override { return "Parameter " + juce::String(id_); }
    juce::String getLabel() const override { return {}; }
    float getValueForText(const juce::String& text) const override {
        return text.getFloatValue();
    }
    juce::String getText(float value, int) const override {
        return juce::String(value, 3);
    }
    juce::String getParameterID() const override { return hosted_id_; }

    mutable std::atomic<int> reads{0};

private:
    std::uint32_t id_{};
    std::atomic<float> value_{0.0f};
    juce::String hosted_id_;
};

class TestPlugin final : public juce::AudioPluginInstance {
public:
    explicit TestPlugin(juce::AudioPluginExtensions::VST3Client* vst3 = nullptr)
        : juce::AudioPluginInstance(
              BusesProperties()
                  .withInput("Input", juce::AudioChannelSet::stereo(), true)
                  .withOutput("Output", juce::AudioChannelSet::stereo(), true)),
          vst3_(vst3) {}

    const juce::String getName() const override { return "PatchTray Test Plugin"; }
    void prepareToPlay(double sample_rate, int block_size) override {
        last_prepare_sample_rate.store(sample_rate, std::memory_order_release);
        last_prepare_block_size.store(block_size, std::memory_order_release);
        ++prepare_calls;
        if (sample_rate == refused_sample_rate.load()) {
            throw std::runtime_error("unsupported sample rate");
        }
    }
    void releaseResources() override { ++release_calls; }
    void reset() override { ++reset_calls; }
    void processBlock(juce::AudioBuffer<float>& buffer,
                      juce::MidiBuffer& midi) override {
        ++process_calls;
        if (auto* playhead = getPlayHead()) {
            if (const auto position = playhead->getPosition()) {
                ++playhead_observations;
                playhead_is_playing.store(position->getIsPlaying(),
                                          std::memory_order_release);
                if (const auto samples = position->getTimeInSamples()) {
                    playhead_samples.store(*samples,
                                           std::memory_order_release);
                }
                if (const auto seconds = position->getTimeInSeconds()) {
                    playhead_seconds.store(*seconds,
                                           std::memory_order_release);
                }
                if (const auto host_time = position->getHostTimeNs()) {
                    playhead_host_time_ns.store(*host_time,
                                                std::memory_order_release);
                }
            }
        }
        last_midi_events.store(midi.getNumEvents(), std::memory_order_release);
        const auto storage_before = midi.isEmpty()
            ? std::uintptr_t{0}
            : reinterpret_cast<std::uintptr_t>((*midi.cbegin()).data);
        last_midi_storage_before.store(storage_before,
                                       std::memory_order_release);
        {
            std::unique_lock<std::mutex> lock(process_gate_mutex_);
            if (process_gate_enabled_) {
                process_gate_entered_ = true;
                process_gate_cv_.notify_all();
                process_gate_cv_.wait(lock, [this] { return process_gate_released_; });
            }
        }
        if (buffer.getNumSamples() == 0) ++empty_blocks;
        if (throw_in_process.load()) throw std::runtime_error("process fault");
        if (const int change = queued_change.exchange(-1); change >= 0) {
            state = {static_cast<std::uint8_t>(change)};
        }
        if (process_gain != 1.0f) buffer.applyGain(process_gain);
        for (int index = 0; index < output_midi_events; ++index) {
            midi.addEvent(
                juce::MidiMessage::noteOn(
                    1, 60, static_cast<juce::uint8>(100)),
                0);
        }
        if (!output_midi_sysex.empty()) {
            midi.addEvent(output_midi_sysex.data(),
                          static_cast<int>(output_midi_sysex.size()), 0);
            if (output_midi_event_after_sysex) {
                midi.addEvent(
                    juce::MidiMessage::noteOn(
                        1, 61, static_cast<juce::uint8>(100)),
                    1);
            }
        }
        const auto storage_after = midi.isEmpty()
            ? std::uintptr_t{0}
            : reinterpret_cast<std::uintptr_t>((*midi.cbegin()).data);
        last_midi_storage_after.store(storage_after,
                                      std::memory_order_release);
    }
    double getTailLengthSeconds() const override { return 0.0; }
    bool acceptsMidi() const override { return accepts_midi; }
    bool producesMidi() const override { return produces_midi; }
    juce::AudioProcessorEditor* createEditor() override { return nullptr; }
    bool hasEditor() const override { return false; }
    int getNumPrograms() override { return 1; }
    int getCurrentProgram() override { return 0; }
    void setCurrentProgram(int) override {}
    const juce::String getProgramName(int) override { return "Default"; }
    void changeProgramName(int, const juce::String&) override {}
    void getStateInformation(juce::MemoryBlock& destination) override {
        ++get_state_calls;
        if (!state.empty()) destination.append(state.data(), state.size());
    }
    void setStateInformation(const void* data, int size) override {
        ++set_state_calls;
        state.assign(static_cast<const std::uint8_t*>(data),
                     static_cast<const std::uint8_t*>(data) + std::max(size, 0));
        if (on_set_state) on_set_state(*this);
    }
    void fillInPluginDescription(juce::PluginDescription& description) const override {
        description.name = getName();
        description.pluginFormatName = "PatchTrayTest";
    }
    juce::AudioPluginExtensions::VST3Client* getVST3Client() override {
        return vst3_;
    }
    const juce::AudioPluginExtensions::VST3Client* getVST3Client() const override {
        return vst3_;
    }

    TestParameter* add_test_parameter(std::uint32_t id, float value,
                                      juce::String hosted_id = {}) {
        auto parameter = std::make_unique<TestParameter>(
            id, value, std::move(hosted_id));
        auto* raw = parameter.get();
        addHostedParameter(std::move(parameter));
        return raw;
    }

    void enable_process_gate() {
        std::lock_guard<std::mutex> lock(process_gate_mutex_);
        process_gate_enabled_ = true;
        process_gate_entered_ = false;
        process_gate_released_ = false;
    }

    bool wait_for_process_gate(std::chrono::milliseconds timeout = 2000ms) {
        std::unique_lock<std::mutex> lock(process_gate_mutex_);
        return process_gate_cv_.wait_for(
            lock, timeout, [this] { return process_gate_entered_; });
    }

    void release_process_gate() {
        std::lock_guard<std::mutex> lock(process_gate_mutex_);
        process_gate_released_ = true;
        process_gate_cv_.notify_all();
    }

    std::atomic<int> prepare_calls{0};
    std::atomic<double> last_prepare_sample_rate{0.0};
    std::atomic<int> last_prepare_block_size{0};
    std::atomic<double> refused_sample_rate{-1.0};
    std::atomic<int> release_calls{0};
    std::atomic<int> reset_calls{0};
    std::atomic<int> process_calls{0};
    std::atomic<int> empty_blocks{0};
    std::atomic<bool> throw_in_process{false};
    // As in a VST3, a parameter change reaches `state` only by processing.
    std::atomic<int> queued_change{-1};
    std::atomic<int> playhead_observations{0};
    std::atomic<bool> playhead_is_playing{false};
    std::atomic<std::int64_t> playhead_samples{-1};
    std::atomic<double> playhead_seconds{-1.0};
    std::atomic<std::uint64_t> playhead_host_time_ns{0};
    std::atomic<int> last_midi_events{0};
    std::atomic<std::uintptr_t> last_midi_storage_before{0};
    std::atomic<std::uintptr_t> last_midi_storage_after{0};
    std::atomic<int> set_state_calls{0};
    std::atomic<int> get_state_calls{0};
    float process_gain{1.0f};
    bool accepts_midi{false};
    bool produces_midi{false};
    int output_midi_events{0};
    bool output_midi_event_after_sysex{false};
    std::vector<std::uint8_t> output_midi_sysex;
    std::vector<std::uint8_t> state;
    std::function<void(TestPlugin&)> on_set_state;

private:
    juce::AudioPluginExtensions::VST3Client* vst3_{};
    std::mutex process_gate_mutex_;
    std::condition_variable process_gate_cv_;
    bool process_gate_enabled_{};
    bool process_gate_entered_{};
    bool process_gate_released_{};
};

class TestPluginFormat final : public juce::AudioPluginFormat {
public:
    juce::String getName() const override { return "PatchTrayTest"; }
    void findAllTypesForFile(juce::OwnedArray<juce::PluginDescription>& results,
                             const juce::String& identifier) override {
        if (!identifier.startsWith("fake://")) return;
        ++description_scans;
        auto description = std::make_unique<juce::PluginDescription>();
        description->name = identifier.fromFirstOccurrenceOf("fake://", false, false);
        description->fileOrIdentifier = identifier;
        description->pluginFormatName = getName();
        description->uniqueId = identifier.hashCode();
        results.add(description.release());
    }
    bool fileMightContainThisPluginType(const juce::String& identifier) override {
        return identifier.startsWith("fake://");
    }
    juce::String getNameOfPluginFromIdentifier(
        const juce::String& identifier) override {
        return identifier;
    }
    bool pluginNeedsRescanning(const juce::PluginDescription&) override { return false; }
    bool doesPluginStillExist(const juce::PluginDescription&) override { return true; }
    bool canScanForPlugins() const override { return false; }
    bool isTrivialToScan() const override { return true; }
    juce::StringArray searchPathsForPlugins(const juce::FileSearchPath&, bool,
                                             bool) override {
        return {};
    }
    juce::FileSearchPath getDefaultLocationsToSearch() override { return {}; }
    bool requiresUnblockedMessageThreadDuringCreation(
        const juce::PluginDescription&) const override {
        return false;
    }

    std::function<void(TestPlugin&)> state_observer;
    std::vector<TestPlugin*> created;
    int description_scans{};

protected:
    void createPluginInstance(const juce::PluginDescription&, double, int,
                              PluginCreationCallback callback) override {
        auto plugin = std::make_unique<TestPlugin>();
        plugin->on_set_state = state_observer;
        created.push_back(plugin.get());
        callback(std::move(plugin), {});
    }
};

PluginHandle make_plugin_handle(const juce::String& path,
                                TestPlugin*& raw,
                                int inputs = 2,
                                int outputs = 2) {
    auto plugin = std::make_unique<TestPlugin>();
    raw = plugin.get();
    auto hosted = std::make_shared<HostedPlugin>();
    hosted->path = path;
    hosted->num_inputs = inputs;
    hosted->num_outputs = outputs;
    hosted->instance = std::move(plugin);
    return hosted;
}

NodeState make_node(const char* id, NodeKind kind, int inputs, int outputs,
                    juce::AudioPluginInstance* plugin = nullptr) {
    NodeState node;
    node.id = id;
    node.kind = kind;
    node.type = kind == NodeKind::Input ? "input"
              : kind == NodeKind::Output ? "output" : "plugin";
    node.num_inputs = inputs;
    node.num_outputs = outputs;
    node.plugin = plugin;
    return node;
}

std::string valid_io_graph() {
    return R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":2},{"id":"out","type":"output","num_inputs":2,"num_outputs":0}],"connections":[{"source":"in","source_channel":0,"target":"out","target_channel":0},{"source":"in","source_channel":1,"target":"out","target_channel":1}]})";
}

std::string plugin_graph(const std::string& path, bool with_state) {
    std::string result =
        R"({"nodes":[{"id":"p","type":"plugin","path":")" + path +
        R"(","num_inputs":2,"num_outputs":2)";
    if (with_state) result += R"(,"state":"AQID")";
    result += R"(}],"connections":[]})";
    return result;
}

// Minimal VST3 objects used to verify that ParameterDiscovery releases the
// exact queryInterface reference.  Stack ownership keeps deletion out of the
// fake COM refcount path while still making every add/release observable.
class FakeEditController : public Steinberg::Vst::IEditController {
public:
    Steinberg::tresult PLUGIN_API queryInterface(const Steinberg::TUID iid,
                                                  void** object) override {
        if (object == nullptr) return Steinberg::kInvalidArgument;
        *object = nullptr;
        if (Steinberg::FUnknownPrivate::iidEqual(
                iid, Steinberg::Vst::IEditController::iid)) {
            *object = static_cast<Steinberg::Vst::IEditController*>(this);
            addRef();
            return Steinberg::kResultOk;
        }
        return Steinberg::kNoInterface;
    }
    Steinberg::uint32 PLUGIN_API addRef() override {
        ++add_calls;
        return static_cast<Steinberg::uint32>(++references);
    }
    Steinberg::uint32 PLUGIN_API release() override {
        ++release_calls;
        return static_cast<Steinberg::uint32>(--references);
    }
    Steinberg::tresult PLUGIN_API initialize(Steinberg::FUnknown*) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API terminate() override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API setComponentState(Steinberg::IBStream*) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API setState(Steinberg::IBStream*) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API getState(Steinberg::IBStream*) override {
        return Steinberg::kResultOk;
    }

    Steinberg::int32 PLUGIN_API getParameterCount() override { return 0; }
    Steinberg::tresult PLUGIN_API getParameterInfo(
        Steinberg::int32, Steinberg::Vst::ParameterInfo&) override {
        return Steinberg::kResultFalse;
    }
    Steinberg::tresult PLUGIN_API getParamStringByValue(
        Steinberg::Vst::ParamID, Steinberg::Vst::ParamValue,
        Steinberg::Vst::String128) override {
        return Steinberg::kResultFalse;
    }
    Steinberg::tresult PLUGIN_API getParamValueByString(
        Steinberg::Vst::ParamID, Steinberg::Vst::TChar*,
        Steinberg::Vst::ParamValue&) override {
        return Steinberg::kResultFalse;
    }
    Steinberg::Vst::ParamValue PLUGIN_API normalizedParamToPlain(
        Steinberg::Vst::ParamID, Steinberg::Vst::ParamValue value) override {
        return value;
    }
    Steinberg::Vst::ParamValue PLUGIN_API plainParamToNormalized(
        Steinberg::Vst::ParamID, Steinberg::Vst::ParamValue value) override {
        return value;
    }
    Steinberg::Vst::ParamValue PLUGIN_API getParamNormalized(
        Steinberg::Vst::ParamID) override {
        return 0.0;
    }
    Steinberg::tresult PLUGIN_API setParamNormalized(
        Steinberg::Vst::ParamID, Steinberg::Vst::ParamValue) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API setComponentHandler(
        Steinberg::Vst::IComponentHandler*) override {
        return Steinberg::kResultOk;
    }
    Steinberg::IPlugView* PLUGIN_API createView(Steinberg::FIDString) override {
        return nullptr;
    }

    std::atomic<int> references{1};
    std::atomic<int> add_calls{0};
    std::atomic<int> release_calls{0};
};

class FakeComponent final : public Steinberg::Vst::IComponent {
public:
    explicit FakeComponent(FakeEditController& controller)
        : controller_(controller) {}

    Steinberg::tresult PLUGIN_API queryInterface(const Steinberg::TUID iid,
                                                  void** object) override {
        if (query_delay.count() > 0) std::this_thread::sleep_for(query_delay);
        if (object == nullptr) return Steinberg::kInvalidArgument;
        *object = nullptr;
        if (Steinberg::FUnknownPrivate::iidEqual(
                iid, Steinberg::Vst::IEditController::iid)) {
            *object = static_cast<Steinberg::Vst::IEditController*>(&controller_);
            controller_.addRef();
            return Steinberg::kResultOk;
        }
        return Steinberg::kNoInterface;
    }
    Steinberg::uint32 PLUGIN_API addRef() override { return ++references_; }
    Steinberg::uint32 PLUGIN_API release() override { return --references_; }
    Steinberg::tresult PLUGIN_API initialize(Steinberg::FUnknown*) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API terminate() override { return Steinberg::kResultOk; }
    Steinberg::tresult PLUGIN_API getControllerClassId(Steinberg::TUID) override {
        return Steinberg::kResultFalse;
    }
    Steinberg::tresult PLUGIN_API setIoMode(Steinberg::Vst::IoMode) override {
        return Steinberg::kResultOk;
    }
    Steinberg::int32 PLUGIN_API getBusCount(
        Steinberg::Vst::MediaType, Steinberg::Vst::BusDirection) override {
        return 0;
    }
    Steinberg::tresult PLUGIN_API getBusInfo(
        Steinberg::Vst::MediaType, Steinberg::Vst::BusDirection,
        Steinberg::int32, Steinberg::Vst::BusInfo&) override {
        return Steinberg::kResultFalse;
    }
    Steinberg::tresult PLUGIN_API getRoutingInfo(
        Steinberg::Vst::RoutingInfo&, Steinberg::Vst::RoutingInfo&) override {
        return Steinberg::kResultFalse;
    }
    Steinberg::tresult PLUGIN_API activateBus(
        Steinberg::Vst::MediaType, Steinberg::Vst::BusDirection,
        Steinberg::int32, Steinberg::TBool) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API setActive(Steinberg::TBool) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API setState(Steinberg::IBStream*) override {
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API getState(Steinberg::IBStream*) override {
        return Steinberg::kResultOk;
    }

    std::chrono::milliseconds query_delay{};

private:
    FakeEditController& controller_;
    std::atomic<Steinberg::uint32> references_{1};
};

class FakeVST3Client final : public juce::AudioPluginExtensions::VST3Client {
public:
    explicit FakeVST3Client(FakeComponent& component) : component_(component) {}
    Steinberg::Vst::IComponent* getIComponentPtr() const noexcept override {
        return &component_;
    }
    juce::MemoryBlock getPreset() const override { return {}; }
    bool setPreset(const juce::MemoryBlock&) override { return true; }

private:
    FakeComponent& component_;
};

// A controller with real parameter metadata, used to verify the two-stage
// discovery split: the basic catalog pass must NOT enumerate discrete options
// while hydration must. Discrete options render as "opt:<id>:<step value>";
// continuous parameters render a high-precision value string so the
// lying-discrete probe observes >20 unique strings and stays continuous.
class FakeCatalogController final : public FakeEditController {
public:
    struct Info {
        std::uint32_t id{};
        std::uint32_t flags{};
        std::int32_t stepCount{};
        std::uint32_t unitId{};
        juce::String title;
        juce::String shortTitle;
        juce::String units;
    };

    void add_parameter(Info info) { params_.push_back(std::move(info)); }

    void report_parameter_count(Steinberg::int32 count) {
        has_reported_parameter_count_ = true;
        reported_parameter_count_ = count;
    }

    Steinberg::int32 PLUGIN_API getParameterCount() override {
        ++parameter_count_calls;
        if (has_reported_parameter_count_) return reported_parameter_count_;
        return static_cast<Steinberg::int32>(params_.size());
    }
    Steinberg::tresult PLUGIN_API getParameterInfo(
        Steinberg::int32 index, Steinberg::Vst::ParameterInfo& info) override {
        ++parameter_info_calls;
        if (index < 0 || index >= static_cast<Steinberg::int32>(params_.size())) {
            return Steinberg::kResultFalse;
        }
        const auto& p = params_[static_cast<std::size_t>(index)];
        info.id = static_cast<Steinberg::Vst::ParamID>(p.id);
        info.flags = static_cast<Steinberg::int32>(p.flags);
        info.stepCount = p.stepCount;
        info.unitId = static_cast<Steinberg::Vst::UnitID>(p.unitId);
        info.defaultNormalizedValue = 0.5;
        fill128(info.title, p.title);
        fill128(info.shortTitle, p.shortTitle);
        fill128(info.units, p.units);
        return Steinberg::kResultOk;
    }
    Steinberg::tresult PLUGIN_API getParamStringByValue(
        Steinberg::Vst::ParamID id, Steinberg::Vst::ParamValue value,
        Steinberg::Vst::String128 text) override {
        ++parameter_string_calls;
        if (text_for) {
            const auto own = text_for(id, value);
            if (!own) return Steinberg::kResultFalse;
            fill128(text, *own);
            return Steinberg::kResultOk;
        }
        fill128(text, "opt:" + juce::String(static_cast<juce::int64>(id)) +
                          ":" + juce::String(value, 6));
        return Steinberg::kResultOk;
    }
    Steinberg::Vst::ParamValue PLUGIN_API normalizedParamToPlain(
        Steinberg::Vst::ParamID id, Steinberg::Vst::ParamValue value) override {
        ++parameter_number_calls;
        return number_for ? number_for(id, value) : value;
    }

    // Replace the text and plain numbers above. No text means a refusal.
    std::function<std::optional<juce::String>(std::uint32_t, double)> text_for;
    std::function<double(std::uint32_t, double)> number_for;
    std::atomic<int> parameter_info_calls{0};
    std::atomic<int> parameter_count_calls{0};
    std::atomic<int> parameter_string_calls{0};
    std::atomic<int> parameter_number_calls{0};

private:
    static void fill128(Steinberg::Vst::TChar* out, const juce::String& value) {
        for (int i = 0; i < 128; ++i) {
            out[i] = Steinberg::Vst::TChar(0);
        }
        auto utf16 = value.getCharPointer();
        for (int i = 0; i < 127 && !utf16.isEmpty(); ++i) {
            out[i] = static_cast<Steinberg::Vst::TChar>(utf16.getAndAdvance());
        }
    }

    std::vector<Info> params_;
    bool has_reported_parameter_count_{};
    Steinberg::int32 reported_parameter_count_{};
};

void test_01_transactional_graph_failure() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* plugin_raw = nullptr;
    const auto handle = make_plugin_handle("missing://reusable", plugin_raw);

    impl.active_graph = std::make_unique<GraphSnapshot>();
    impl.active_graph->generation = 41;
    impl.active_graph->nodes.push_back(
        make_node("p", NodeKind::Plugin, 2, 2, plugin_raw));
    impl.active_graph->plugin_handles.push_back(handle);
    impl.plugin_cache.emplace("p", PluginCacheEntry{handle});
    impl.next_graph_generation = std::numeric_limits<std::uint64_t>::max();

    auto* const original_graph = impl.active_graph.get();
    const auto original_generation = impl.active_graph->generation;
    const auto original_count = handle.use_count();
    // A live edit: the candidate must reach publication holding this instance.
    impl.preserve_existing_plugin_instances_for_apply = true;
    impl.set_graph(plugin_graph("missing://reusable", false));

    PT_REQUIRE(impl.active_graph.get() == original_graph);
    PT_REQUIRE(impl.active_graph->generation == original_generation);
    PT_REQUIRE(impl.plugin_cache.at("p").plugin == handle);
    PT_REQUIRE(handle.use_count() == original_count);
    PT_REQUIRE(impl.next_graph_generation ==
               std::numeric_limits<std::uint64_t>::max());
    const auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR,
                              "graph generation counter exhausted"));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_ACK,
                               "graph snapshot applied"));
}

void test_02_state_uses_fresh_unpublished_instance() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    const juce::String plugin_path = "fake://stateful";
    auto format = std::make_unique<TestPluginFormat>();
    auto* format_raw = format.get();
    impl.plugin_format_manager.addFormat(std::move(format));
    TestPlugin* old_raw = nullptr;
    const auto old = make_plugin_handle(plugin_path, old_raw);

    impl.active_graph = std::make_unique<GraphSnapshot>();
    impl.active_graph->nodes.push_back(
        make_node("p", NodeKind::Plugin, 2, 2, old_raw));
    impl.active_graph->plugin_handles.push_back(old);
    impl.plugin_cache.emplace("p", PluginCacheEntry{old});
    auto* const original_graph = impl.active_graph.get();

    bool graph_state_was_unpublished = false;
    format_raw->state_observer = [&](TestPlugin& replacement) {
        graph_state_was_unpublished =
            impl.active_graph.get() == original_graph &&
            impl.plugin_cache.at("p").plugin == old &&
            &replacement != old_raw;
    };
    impl.set_graph(plugin_graph(plugin_path.toStdString(), true));
    PT_REQUIRE(impl.active_graph.get() != original_graph);
    PT_REQUIRE(impl.plugin_cache.at("p").plugin != old);
    PT_REQUIRE(old_raw->set_state_calls.load() == 0);
    auto graph_replacement = impl.plugin_cache.at("p").plugin;
    auto* graph_replacement_raw =
        static_cast<TestPlugin*>(graph_replacement->instance.get());
    PT_REQUIRE(graph_replacement_raw->set_state_calls.load() == 1);
    PT_REQUIRE(graph_replacement_raw->prepare_calls.load() == 2);
    PT_REQUIRE(graph_replacement_raw->release_calls.load() == 1);
    PT_REQUIRE(graph_replacement_raw->reset_calls.load() == 1);
    PT_REQUIRE(!graph_replacement_raw->isSuspended());
    PT_REQUIRE(graph_state_was_unpublished);
    auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ACK, "graph snapshot applied"));

    impl.active_plugin = old;
    impl.active_plugin_path = plugin_path;
    bool standalone_state_was_unpublished = false;
    format_raw->state_observer = [&](TestPlugin& replacement) {
        standalone_state_was_unpublished =
            impl.active_plugin == old && &replacement != old_raw;
    };
    impl.set_plugin_state("AQID");
    PT_REQUIRE(impl.active_plugin != old);
    PT_REQUIRE(old_raw->set_state_calls.load() == 0);
    auto* standalone_replacement_raw =
        static_cast<TestPlugin*>(impl.active_plugin->instance.get());
    PT_REQUIRE(standalone_replacement_raw->set_state_calls.load() == 1);
    PT_REQUIRE(standalone_replacement_raw->prepare_calls.load() == 2);
    PT_REQUIRE(standalone_replacement_raw->release_calls.load() == 1);
    PT_REQUIRE(standalone_replacement_raw->reset_calls.load() == 1);
    PT_REQUIRE(!standalone_replacement_raw->isSuspended());
    PT_REQUIRE(standalone_state_was_unpublished);
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ACK,
                              "plugin state restored"));
}

void test_03_delayed_discovery_keeps_old_owner() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* old_raw = nullptr;
    auto old = make_plugin_handle("test://old-discovery", old_raw);
    old_raw->add_test_parameter(100, 0.25f);
    std::weak_ptr<HostedPlugin> old_weak = old;
    impl.plugin_cache.emplace("p", PluginCacheEntry{old});

    std::atomic<bool> worker_done{false};
    std::thread worker([&] {
        impl.get_plugin_params(R"({"node_id":"p"})");
        worker_done.store(true, std::memory_order_release);
    });

    PT_REQUIRE(wait_until([&] { return old.use_count() > 2; }));
    TestPlugin* replacement_raw = nullptr;
    auto replacement = make_plugin_handle("test://replacement", replacement_raw);
    {
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        impl.plugin_cache["p"] = PluginCacheEntry{replacement};
    }
    old.reset();
    PT_REQUIRE(!old_weak.expired());

    // The async discovery job self-suppresses on the next pumped slice:
    // get_plugin_params returned immediately (worker_done), so completion is
    // observed as the job aborting and releasing its retained owner.
    const bool completed = pump_messages_until(
        [&] { return old_weak.expired(); });
    if (worker.joinable()) worker.join();
    PT_REQUIRE(completed);
    PT_REQUIRE(worker_done.load(std::memory_order_acquire));
    PT_REQUIRE(old_weak.expired());
    PT_REQUIRE(replacement->param_descriptors.isEmpty());
    PT_REQUIRE(impl.param_discovery_jobs.find("p") ==
               impl.param_discovery_jobs.end());
    const auto events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_PLUGIN_PARAMS));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                               "error"));
}

void test_04_delayed_editor_close_is_identity_safe() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* old_raw = nullptr;
    auto old = make_plugin_handle("test://old-editor", old_raw);
    old->editor_open.store(true, std::memory_order_release);
    std::weak_ptr<HostedPlugin> old_weak = old;
    impl.editor_windows.emplace("p", EditorEntry{old, nullptr});

    std::thread worker([&] {
        std::vector<EditorCloseRequest> requests;
        requests.push_back(EditorCloseRequest{"p", old});
        impl.close_editors_for_nodes(std::move(requests));
    });
    worker.join();

    TestPlugin* replacement_raw = nullptr;
    auto replacement = make_plugin_handle("test://new-editor", replacement_raw);
    replacement->editor_open.store(true, std::memory_order_release);
    impl.editor_windows["p"] = EditorEntry{replacement, nullptr};
    old.reset();
    PT_REQUIRE(!old_weak.expired());

    PT_REQUIRE(pump_messages_until([&] { return old_weak.expired(); }));
    PT_REQUIRE(impl.editor_windows.contains("p"));
    PT_REQUIRE(impl.editor_windows.at("p").plugin == replacement);
    PT_REQUIRE(replacement->editor_open.load(std::memory_order_acquire));

    impl.close_editors_for_nodes(
        std::vector<EditorCloseRequest>{{"p", replacement}});
    PT_REQUIRE(!impl.editor_windows.contains("p"));
    PT_REQUIRE(!replacement->editor_open.load(std::memory_order_acquire));

    // Repeat the delayed identity check for the standalone "active" editor.
    // This path queues close_plugin_editor rather than the graph batch helper.
    TestPlugin* standalone_old_raw = nullptr;
    auto standalone_old =
        make_plugin_handle("test://old-standalone-editor", standalone_old_raw);
    standalone_old->editor_open.store(true, std::memory_order_release);
    std::weak_ptr<HostedPlugin> standalone_old_weak = standalone_old;
    {
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        impl.active_plugin = standalone_old;
    }
    impl.editor_windows.emplace(
        "active", EditorEntry{standalone_old, nullptr});

    std::thread standalone_worker([&] {
        impl.close_plugin_editor({}, false, standalone_old);
    });
    standalone_worker.join();

    TestPlugin* standalone_replacement_raw = nullptr;
    auto standalone_replacement = make_plugin_handle(
        "test://new-standalone-editor", standalone_replacement_raw);
    standalone_replacement->editor_open.store(true, std::memory_order_release);
    {
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        impl.active_plugin = standalone_replacement;
    }
    impl.editor_windows["active"] =
        EditorEntry{standalone_replacement, nullptr};
    standalone_old.reset();
    PT_REQUIRE(!standalone_old_weak.expired());

    PT_REQUIRE(pump_messages_until([&] { return standalone_old_weak.expired(); }));
    PT_REQUIRE(impl.editor_windows.contains("active"));
    PT_REQUIRE(impl.editor_windows.at("active").plugin == standalone_replacement);
    PT_REQUIRE(standalone_replacement->editor_open.load(std::memory_order_acquire));
    {
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        PT_REQUIRE(impl.active_plugin == standalone_replacement);
    }

    impl.close_plugin_editor({}, false, standalone_replacement);
    PT_REQUIRE(!impl.editor_windows.contains("active"));
    PT_REQUIRE(!standalone_replacement->editor_open.load(std::memory_order_acquire));
    {
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        impl.active_plugin.reset();
    }
}

std::unique_ptr<GraphSnapshot> graph_with_generation(std::uint64_t generation) {
    auto graph = std::make_unique<GraphSnapshot>();
    graph->generation = generation;
    return graph;
}

void test_05_retirement_generations_and_cap() {
    // Hold the callback inside graph A while B and C are published.  This is
    // the lifetime interleaving that retirement exists to make safe: neither
    // A nor the skipped generation B may be destroyed until a callback has
    // completed C.
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        TestPlugin* plugin_a_raw = nullptr;
        auto plugin_a = make_plugin_handle("test://retired-a", plugin_a_raw, 1, 1);
        plugin_a_raw->enable_process_gate();
        std::weak_ptr<HostedPlugin> plugin_a_weak = plugin_a;

        auto graph_a = graph_with_generation(1);
        graph_a->max_block_size = 64;
        graph_a->nodes.push_back(
            make_node("plugin-a", NodeKind::Plugin, 1, 1, plugin_a_raw));
        graph_a->plugin_handles.push_back(plugin_a);
        graph_a->incoming_routes.resize(1);
        graph_a->incoming_midi_routes.resize(1);
        graph_a->input_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(1, 64));
        graph_a->output_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(1, 64));
        auto midi_work = std::make_unique<juce::MidiBuffer>();
        midi_work->ensureSize(
            static_cast<int>(limits::kMidiPluginBufferBytes));
        graph_a->midi_work_buffers.push_back(std::move(midi_work));
        auto* const graph_a_raw = graph_a.get();
        impl.active_graph = std::move(graph_a);
        impl.next_graph_generation = 2;
        impl.audio_callback.set_graph_snapshot(impl.active_graph.get());
        impl.audio_callback.set_session_ready(true);
        impl.audio_callback_registered.store(true, std::memory_order_release);
        plugin_a.reset();

        const juce::AudioIODeviceCallbackContext context{};
        std::thread callback_a([&] {
            impl.audio_callback.audioDeviceIOCallbackWithContext(
                nullptr, 0, nullptr, 0, 16, context);
        });
        const bool entered_a = plugin_a_raw->wait_for_process_gate();
        if (!entered_a) {
            plugin_a_raw->release_process_gate();
            callback_a.join();
            PT_REQUIRE_DETAIL(false, "graph A callback did not reach processBlock");
        }

        impl.set_graph(valid_io_graph());
        auto* const graph_b_raw = impl.active_graph.get();
        const bool b_published = graph_b_raw != nullptr &&
                                 graph_b_raw != graph_a_raw &&
                                 graph_b_raw->generation == 2;
        impl.set_graph(valid_io_graph());
        auto* const graph_c_raw = impl.active_graph.get();
        const bool c_published = graph_c_raw != nullptr &&
                                 graph_c_raw != graph_b_raw &&
                                 graph_c_raw->generation == 3;
        const bool retirement_ordered = impl.retired_graphs.size() == 2 &&
            impl.retired_graphs[0].graph.get() == graph_a_raw &&
            impl.retired_graphs[0].safe_after_generation == 2 &&
            impl.retired_graphs[1].graph.get() == graph_b_raw &&
            impl.retired_graphs[1].safe_after_generation == 3;
        const bool a_retained_while_stalled = !plugin_a_weak.expired();

        plugin_a_raw->release_process_gate();
        callback_a.join();
        PT_REQUIRE(b_published);
        PT_REQUIRE(c_published);
        PT_REQUIRE(retirement_ordered);
        PT_REQUIRE(a_retained_while_stalled);
        PT_REQUIRE(impl.audio_callback.completed_graph_generation() == 1);

        impl.drain_retired_graphs();
        PT_REQUIRE(impl.retired_graphs.size() == 2);
        PT_REQUIRE(!plugin_a_weak.expired());

        impl.audio_callback.audioDeviceIOCallbackWithContext(
            nullptr, 0, nullptr, 0, 16, context);
        PT_REQUIRE(impl.audio_callback.completed_graph_generation() == 3);
        impl.drain_retired_graphs();
        PT_REQUIRE(impl.retired_graphs.empty());
        PT_REQUIRE(plugin_a_weak.expired());
        impl.audio_callback.set_graph_snapshot(nullptr);
        impl.audio_callback_registered.store(false, std::memory_order_release);
    }

    // Exercise each drain predicate independently and verify cap rejection is
    // transactional when the callback cannot advance.
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.retired_graphs.push_back(RetiredGraph{2, graph_with_generation(1)});
    impl.retired_graphs.push_back(RetiredGraph{3, graph_with_generation(2)});
    impl.retired_graphs.push_back(RetiredGraph{4, graph_with_generation(3)});

    impl.audio_callback.completed_graph_generation_.store(1,
                                                           std::memory_order_release);
    impl.drain_retired_graphs();
    PT_REQUIRE(impl.retired_graphs.size() == 3);
    impl.audio_callback.completed_graph_generation_.store(2,
                                                           std::memory_order_release);
    impl.drain_retired_graphs();
    PT_REQUIRE(impl.retired_graphs.size() == 2);
    PT_REQUIRE(impl.retired_graphs[0].graph->generation == 2);
    PT_REQUIRE(impl.retired_graphs[1].graph->generation == 3);
    impl.audio_callback.completed_graph_generation_.store(4,
                                                           std::memory_order_release);
    impl.drain_retired_graphs();
    PT_REQUIRE(impl.retired_graphs.empty());

    impl.active_graph = graph_with_generation(20);
    auto* const active_before = impl.active_graph.get();
    for (std::size_t i = 0; i < limits::kRetiredGraphs; ++i) {
        impl.retired_graphs.push_back(
            RetiredGraph{100 + i, graph_with_generation(30 + i)});
    }
    impl.audio_callback.completed_graph_generation_.store(0,
                                                           std::memory_order_release);
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.set_graph(valid_io_graph());
    impl.audio_callback_registered.store(false, std::memory_order_release);
    PT_REQUIRE(impl.active_graph.get() == active_before);
    PT_REQUIRE(impl.retired_graphs.size() == limits::kRetiredGraphs);
    const auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR,
                              "retired graph limit reached"));
}

void test_06_latency_message_thread_and_single_update() {
    const auto callback_source = read_source_file("src/AudioEngineCallback.cpp");
    const auto parameter_source =
        read_source_file("src/engine/AudioEngineParameters.cpp");
    PT_REQUIRE(callback_source.find("getLatencySamples") == std::string::npos);
    PT_REQUIRE(callback_source.find("graph.connections") == std::string::npos);
    PT_REQUIRE(parameter_source.find("getLatencySamples") != std::string::npos);

    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    auto* const message_manager = juce::MessageManager::getInstanceWithoutCreating();
    PT_REQUIRE(message_manager != nullptr);
    PT_REQUIRE(message_manager->isThisTheMessageThread());
    TestPlugin* plugin_raw = nullptr;
    auto plugin = make_plugin_handle("test://latency", plugin_raw);
    plugin_raw->setLatencySamples(96);
    plugin->latency_samples.store(0, std::memory_order_release);
    impl.plugin_cache.emplace("p", PluginCacheEntry{plugin});
    impl.latency_dirty.store(false, std::memory_order_release);

    // With poll_plugin_parameters invoked on the JUCE message thread, its
    // lambda executes synchronously.  The cache transition from 0 to 96 makes
    // the actual AudioProcessor::getLatencySamples read observable.
    impl.poll_plugin_parameters();
    PT_REQUIRE(!impl.param_poll_pending.load(std::memory_order_acquire));
    PT_REQUIRE(plugin->latency_samples.load(std::memory_order_acquire) == 96);
    PT_REQUIRE(impl.latency_dirty.load(std::memory_order_acquire));

    auto graph = std::make_unique<GraphSnapshot>();
    graph->nodes.push_back(make_node("in", NodeKind::Input, 0, 1));
    graph->nodes.push_back(make_node("p", NodeKind::Plugin, 1, 1, plugin_raw));
    graph->nodes.push_back(make_node("out", NodeKind::Output, 1, 0));
    graph->plugin_handles = {nullptr, plugin, nullptr};
    graph->incoming_routes.resize(3);
    graph->incoming_routes[1].push_back(CompiledRoute{0, 0, 0});
    graph->incoming_routes[2].push_back(CompiledRoute{1, 0, 0});
    impl.active_graph = std::move(graph);
    impl.last_total_latency_samples = 0;
    impl.last_plugin_latency_samples = {{"p", 0}};

    impl.re_evaluate_latency();
    auto events = drain_events(engine);
    PT_REQUIRE(std::count_if(events.begin(), events.end(), [](const Event& event) {
        return event.kind == patchtray::EVENT_LATENCY_CHANGED;
    }) == 1);
    PT_REQUIRE(impl.active_graph->total_latency_samples == 96);

    impl.re_evaluate_latency();
    PT_REQUIRE(drain_events(engine).empty());
    impl.latency_dirty.store(true, std::memory_order_release);
    impl.re_evaluate_latency();
    PT_REQUIRE(drain_events(engine).empty());
}

void test_07_delayed_poll_handle_and_stale_suppression() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* old_raw = nullptr;
    auto old = make_plugin_handle("test://old-poll", old_raw);
    old_raw->add_test_parameter(1, 0.75f);
    ParamDescriptor descriptor;
    descriptor.id = 1;
    descriptor.widgetType = patchtray::WidgetType::Meter;
    old->param_descriptors.add(descriptor);
    old->last_param_values = {0.0};
    old->meter_parameter_indices = {0};
    std::weak_ptr<HostedPlugin> old_weak = old;
    impl.plugin_cache.emplace("p", PluginCacheEntry{old});

    std::thread worker([&] { impl.poll_plugin_parameters(); });
    worker.join();
    PT_REQUIRE(impl.param_poll_pending.load(std::memory_order_acquire));

    TestPlugin* replacement_raw = nullptr;
    auto replacement = make_plugin_handle("test://new-poll", replacement_raw);
    {
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        impl.plugin_cache["p"] = PluginCacheEntry{replacement};
        impl.param_poll_generation.fetch_add(1, std::memory_order_acq_rel);
    }
    old.reset();
    PT_REQUIRE(!old_weak.expired());
    PT_REQUIRE(pump_messages_until([&] {
        return !impl.param_poll_pending.load(std::memory_order_acquire);
    }));
    PT_REQUIRE(old_weak.expired());
    const auto events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_LATENCY_CHANGED));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_PARAMETER_CHANGED));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_METER_UPDATE));
}

void test_08_vst3_controller_reference_raii() {
    FakeEditController controller;
    FakeComponent component(controller);
    FakeVST3Client client(component);
    TestPlugin plugin(&client);

    constexpr int iterations = 1000;
    for (int i = 0; i < iterations; ++i) {
        const auto descriptors = patchtray::discoverParameters(&plugin);
        PT_REQUIRE(descriptors.isEmpty());
        PT_REQUIRE(controller.references.load(std::memory_order_acquire) == 1);
    }
    PT_REQUIRE(controller.add_calls.load() == iterations);
    PT_REQUIRE(controller.release_calls.load() == iterations);
}

void test_09_payload_and_queue_limits() {
    PT_REQUIRE(limits::kReplaceableEventSlots +
                   limits::kAuthoritativeEventReserve == limits::kQueuedEvents);

    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        for (std::size_t i = 0; i < limits::kQueuedCommands; ++i) {
            PT_REQUIRE(engine.send_command(Command{kPing, i, {}}));
        }
        PT_REQUIRE(!engine.send_command(Command{kPing, 999, {}}));
        PT_REQUIRE(engine.impl_->cmd_queue.size() <= limits::kQueuedCommands);
        PT_REQUIRE(engine.impl_->outstanding_command_count == limits::kQueuedCommands);
        PT_REQUIRE(engine.impl_->queued_command_bytes <= limits::kQueuedCommandBytes);
    }
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        PT_REQUIRE(!engine.send_command(Command{
            kPing, 0, std::string(limits::kCommandPayloadBytes + 1, 'x')}));
    }
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        PT_REQUIRE(engine.send_command(Command{
            kPing, 1, std::string(limits::kCommandPayloadBytes, 'a')}));
        PT_REQUIRE(engine.send_command(Command{
            kPing, 2, std::string(limits::kCommandPayloadBytes, 'b')}));
        PT_REQUIRE(!engine.send_command(Command{kPing, 3, "x"}));
        PT_REQUIRE(engine.impl_->queued_command_bytes == limits::kQueuedCommandBytes);
    }
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        PT_REQUIRE(engine.start());
        std::size_t accepted = 0;
        std::uint64_t id = 0;
        while (accepted < 256) {
            if (engine.send_command(Command{kPing, id++, std::string(128, 'p')})) {
                ++accepted;
            } else {
                std::this_thread::yield();
            }
            std::lock_guard<std::mutex> lock(engine.impl_->cmd_mutex);
            PT_REQUIRE(engine.impl_->outstanding_command_count <=
                       limits::kQueuedCommands);
            PT_REQUIRE(engine.impl_->queued_command_bytes <=
                       limits::kQueuedCommandBytes);
        }
        PT_REQUIRE(wait_until([&] {
            std::lock_guard<std::mutex> lock(engine.impl_->cmd_mutex);
            return engine.impl_->outstanding_command_count == 0 &&
                   engine.impl_->queued_command_bytes == 0;
        }));
        engine.stop();
    }
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        PT_REQUIRE(!impl.push_event(Event{
            patchtray::EVENT_ACK, 0,
            std::string(limits::kEventPayloadBytes + 1, 'x')}));
        PT_REQUIRE(impl.evt_queue.empty());
    }
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        for (std::size_t i = 0; i < limits::kReplaceableEventSlots; ++i) {
            PT_REQUIRE(impl.push_event(Event{patchtray::EVENT_METER_UPDATE, 0,
                                             std::to_string(i)}));
        }
        PT_REQUIRE(!impl.push_event(
            Event{patchtray::EVENT_METER_UPDATE, 0, "replaceable overflow"}));
        for (std::size_t i = 0; i < limits::kAuthoritativeEventReserve; ++i) {
            PT_REQUIRE(impl.push_event(
                Event{patchtray::EVENT_ACK, 0, std::to_string(i)}));
        }
        PT_REQUIRE(impl.evt_queue.size() == limits::kQueuedEvents);
        PT_REQUIRE(impl.push_event(
            Event{patchtray::EVENT_ACK, 0, "authoritative priority"}));
        PT_REQUIRE(impl.evt_queue.size() == limits::kQueuedEvents);
        PT_REQUIRE(impl.queued_replaceable_events ==
                   limits::kReplaceableEventSlots - 1);
    }
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        PT_REQUIRE(impl.push_event(Event{
            patchtray::EVENT_ACK, 0,
            std::string(limits::kEventPayloadBytes, 'a')}));
        PT_REQUIRE(impl.push_event(Event{
            patchtray::EVENT_ACK, 0,
            std::string(limits::kEventPayloadBytes, 'b')}));
        PT_REQUIRE(!impl.push_event(Event{patchtray::EVENT_ACK, 0, "x"}));
        PT_REQUIRE(impl.queued_event_bytes == limits::kQueuedEventBytes);
        Event first;
        PT_REQUIRE(engine.poll_event(first));
        Event overflow;
        PT_REQUIRE(engine.poll_event(overflow));
        PT_REQUIRE(overflow.kind == patchtray::EVENT_ERROR);
        PT_REQUIRE(overflow.code == 2);
        PT_REQUIRE(overflow.message.find("event queue overflow") != std::string::npos);
    }
}

std::string utf8_bytes(const juce::String& value) {
    return std::string(value.toRawUTF8(),
                       static_cast<std::size_t>(value.getNumBytesAsUTF8()));
}

void test_10_json_roundtrip_and_nul_policy() {
    std::string adversarial = "quote=\" backslash=\\ controls=";
    for (int code = 1; code <= 31; ++code) {
        adversarial.push_back(static_cast<char>(code));
    }
    adversarial += " utf8=\xC3\xA9\xE6\xBC\xA2\xF0\x9F\x8E\x9B";
    const auto value = juce::String::fromUTF8(
        adversarial.data(), static_cast<int>(adversarial.size()));

    ParamDescriptor descriptor;
    descriptor.id = 7;
    descriptor.title = value;
    descriptor.shortTitle = value;
    descriptor.units = value;
    descriptor.currentValuePlain = value;
    descriptor.discreteOptions.add(value);
    juce::Array<ParamDescriptor> descriptors;
    descriptors.add(descriptor);
    const auto serialized =
        patchtray::serializeParamDescriptors(value, descriptors).toStdString();
    const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
        serialized.data(), static_cast<int>(serialized.size())));
    auto* root = parsed.getDynamicObject();
    PT_REQUIRE(root != nullptr);
    PT_REQUIRE(utf8_bytes(root->getProperty("node_id").toString()) == adversarial);
    auto* params = root->getProperty("params").getArray();
    PT_REQUIRE(params != nullptr && params->size() == 1);
    auto* parameter = params->getReference(0).getDynamicObject();
    PT_REQUIRE(parameter != nullptr);
    PT_REQUIRE(utf8_bytes(parameter->getProperty("title").toString()) == adversarial);
    PT_REQUIRE(utf8_bytes(parameter->getProperty("units").toString()) == adversarial);
    PT_REQUIRE(utf8_bytes(parameter->getProperty("currentValuePlain").toString()) ==
               adversarial);
    auto* options = parameter->getProperty("discreteOptions").getArray();
    PT_REQUIRE(options != nullptr && options->size() == 1);
    PT_REQUIRE(utf8_bytes(options->getReference(0).toString()) == adversarial);

    juce::var invalid(new juce::DynamicObject());
    invalid.getDynamicObject()->setProperty(
        "not_finite", std::numeric_limits<double>::quiet_NaN());
    bool rejected_nonfinite = false;
    try {
        (void) patchtray::json_to_string(invalid);
    } catch (const std::invalid_argument&) {
        rejected_nonfinite = true;
    }
    PT_REQUIRE(rejected_nonfinite);

    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    std::string raw_nul = valid_io_graph();
    raw_nul.insert(raw_nul.begin() + 2, '\0');
    engine.impl_->set_graph(raw_nul);
    auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, "embedded NUL byte"));
    engine.impl_->set_graph(
        R"({"nodes":[{"id":"bad\u0000id","type":"input","num_inputs":0,"num_outputs":1}],"connections":[]})");
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR,
                              "embedded U+0000 value"));
}

std::string many_nodes_graph(std::size_t count) {
    std::string json = R"({"nodes":[)";
    for (std::size_t i = 0; i < count; ++i) {
        if (i != 0) json += ',';
        json += R"({"id":"n)" + std::to_string(i) +
                R"(","type":"input","num_inputs":0,"num_outputs":1})";
    }
    json += R"(],"connections":[]})";
    return json;
}

std::string many_connections_graph(std::size_t count) {
    std::string json =
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1},{"id":"out","type":"output","num_inputs":1,"num_outputs":0}],"connections":[)";
    for (std::size_t i = 0; i < count; ++i) {
        if (i != 0) json += ',';
        json += R"({"source":"in","source_channel":0,"target":"out","target_channel":0})";
    }
    json += "]}";
    return json;
}

std::string oversized_state_graph() {
    juce::MemoryBlock state(limits::kPluginStateBytes + 1, true);
    const auto encoded = juce::Base64::toBase64(
        state.getData(), state.getSize()).toStdString();
    return R"({"nodes":[{"id":"p","type":"plugin","path":"Z:\\PATCHTRAY_MUST_NOT_OPEN\\state.vst3","num_inputs":1,"num_outputs":1,"state":")" +
           encoded + R"("}],"connections":[]})";
}

void test_11_graph_validation_precedes_plugin_creation() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    PT_REQUIRE(engine.start());
    engine.impl_->set_graph(valid_io_graph());
    (void) require_event(engine, patchtray::EVENT_ACK, "graph snapshot applied");

    struct InvalidGraph {
        const char* name;
        std::string json;
        const char* expected;
    };
    const std::string sentinel = "Z:\\\\PATCHTRAY_MUST_NOT_OPEN\\missing.vst3";
    std::vector<InvalidGraph> invalid;
    invalid.push_back({"malformed root", R"([])", "expected an object"});
    invalid.push_back({"missing arrays", R"({})",
                       "graph requires nodes and connections arrays"});
    invalid.push_back({"nodes not array", R"({"nodes":{},"connections":[]})",
                       "graph requires nodes and connections arrays"});
    invalid.push_back({"non-object node", R"({"nodes":[7],"connections":[]})",
                       "every graph node must be an object"});
    invalid.push_back({"non-object connection",
        R"({"nodes":[],"connections":[7]})",
        "every graph connection must be an object"});
    invalid.push_back({"unsupported type",
        R"({"nodes":[{"id":"x","type":"mystery","path":")" + sentinel +
            R"("}],"connections":[]})", "unsupported node type"});
    invalid.push_back({"empty node id",
        R"({"nodes":[{"id":"","type":"input","num_inputs":0,"num_outputs":1}],"connections":[]})",
        "node id must not be empty"});
    invalid.push_back({"oversized node id",
        R"({"nodes":[{"id":")" + std::string(limits::kNodeIdBytes + 1, 'n') +
            R"(","type":"input","num_inputs":0,"num_outputs":1}],"connections":[]})",
        "node id exceeds"});
    invalid.push_back({"missing plugin path",
        R"({"nodes":[{"id":"p","type":"plugin","num_inputs":1,"num_outputs":1}],"connections":[]})",
        "plugin node requires a path"});
    invalid.push_back({"oversized plugin path",
        R"({"nodes":[{"id":"p","type":"plugin","path":")" +
            std::string(limits::kPluginPathBytes + 1, 'p') +
            R"(","num_inputs":1,"num_outputs":1}],"connections":[]})",
        "plugin path exceeds"});
    invalid.push_back({"numeric type",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":"0","num_outputs":1}],"connections":[]})",
        "num_inputs must be an integer"});
    invalid.push_back({"nonintegral channel count",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1.5}],"connections":[]})",
        "num_outputs must be a finite integer"});
    invalid.push_back({"coordinate type",
        R"({"nodes":[{"id":"in","type":"input","x":"nan","num_inputs":0,"num_outputs":1}],"connections":[]})",
        "x must be a number"});
    invalid.push_back({"non-finite coordinate",
        R"({"nodes":[{"id":"in","type":"input","x":1e9999,"num_inputs":0,"num_outputs":1}],"connections":[]})",
        "x must be finite"});
    invalid.push_back({"state on non-plugin",
        R"({"nodes":[{"id":"in","type":"input","state":"AQID","num_inputs":0,"num_outputs":1}],"connections":[]})",
        "only plugin nodes may contain state"});
    invalid.push_back({"state not string",
        R"({"nodes":[{"id":"p","type":"plugin","path":")" + sentinel +
            R"(","state":7,"num_inputs":1,"num_outputs":1}],"connections":[]})",
        "plugin state must be a base64 string"});
    invalid.push_back({"invalid base64 state",
        R"({"nodes":[{"id":"p","type":"plugin","path":")" + sentinel +
            R"(","state":"%%%","num_inputs":1,"num_outputs":1}],"connections":[]})",
        "invalid base64 state"});
    invalid.push_back({"interior base64 padding",
        R"({"nodes":[{"id":"p","type":"plugin","path":")" + sentinel +
            R"(","state":"AA=A","num_inputs":1,"num_outputs":1}],"connections":[]})",
        "invalid base64 state"});
    invalid.push_back({"noncanonical base64 padding bits",
        R"({"nodes":[{"id":"p","type":"plugin","path":")" + sentinel +
            R"(","state":"AB==","num_inputs":1,"num_outputs":1}],"connections":[]})",
        "invalid base64 state"});
    invalid.push_back({"invalid base64 alphabet",
        R"({"nodes":[{"id":"p","type":"plugin","path":")" + sentinel +
            R"(","state":"AA$=","num_inputs":1,"num_outputs":1}],"connections":[]})",
        "invalid base64 state"});
    invalid.push_back({"oversized decoded state", oversized_state_graph(),
                       "decoded plugin state exceeds"});
    invalid.push_back({"unknown endpoint",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1}],"connections":[{"source":"in","target":"missing","source_channel":0,"target_channel":0}]})",
        "unknown node"});
    invalid.push_back({"empty connection endpoint",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1},{"id":"out","type":"output","num_inputs":1,"num_outputs":0}],"connections":[{"source":"","target":"out","source_channel":0,"target_channel":0}]})",
        "connection endpoints must not be empty"});
    invalid.push_back({"oversized connection endpoint",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1},{"id":"out","type":"output","num_inputs":1,"num_outputs":0}],"connections":[{"source":")" +
            std::string(limits::kNodeIdBytes + 1, 's') +
            R"(","target":"out","source_channel":0,"target_channel":0}]})",
        "connection endpoint exceeds"});
    invalid.push_back({"output direction",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1},{"id":"out","type":"output","num_inputs":1,"num_outputs":0}],"connections":[{"source":"out","target":"in","source_channel":0,"target_channel":0}]})",
        "cannot originate from an output"});
    invalid.push_back({"input direction",
        R"({"nodes":[{"id":"a","type":"input","num_inputs":1,"num_outputs":1},{"id":"b","type":"input","num_inputs":1,"num_outputs":1}],"connections":[{"source":"a","target":"b","source_channel":0,"target_channel":0}]})",
        "cannot target an input"});
    invalid.push_back({"source channel",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1},{"id":"out","type":"output","num_inputs":1,"num_outputs":0}],"connections":[{"source":"in","target":"out","source_channel":1,"target_channel":0}]})",
        "source channel is out of range"});
    invalid.push_back({"target channel",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1},{"id":"out","type":"output","num_inputs":1,"num_outputs":0}],"connections":[{"source":"in","target":"out","source_channel":0,"target_channel":1}]})",
        "target channel is out of range"});
    invalid.push_back({"negative channel",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":1},{"id":"out","type":"output","num_inputs":1,"num_outputs":0}],"connections":[{"source":"in","target":"out","source_channel":-1,"target_channel":0}]})",
        "source channel is out of range"});
    invalid.push_back({"node channel count",
        R"({"nodes":[{"id":"in","type":"input","num_inputs":0,"num_outputs":65}],"connections":[]})",
        "channel count is outside"});
    invalid.push_back({"node count", many_nodes_graph(limits::kGraphNodes + 1),
                       "node limit exceeded"});
    invalid.push_back({"connection count",
                       many_connections_graph(limits::kGraphConnections + 1),
                       "connection limit exceeded"});
    invalid.push_back({"cycle before plugin path",
        R"({"nodes":[{"id":"a","type":"plugin","path":")" + sentinel +
            R"(","num_inputs":1,"num_outputs":1},{"id":"b","type":"plugin","path":")" +
            sentinel +
            R"(","num_inputs":1,"num_outputs":1}],"connections":[{"source":"a","target":"b","source_channel":0,"target_channel":0},{"source":"b","target":"a","source_channel":0,"target_channel":0}]})",
        "graph contains a cycle"});
    invalid.push_back({"duplicate id",
        R"({"nodes":[{"id":"x","type":"input","num_inputs":0,"num_outputs":1},{"id":"x","type":"output","num_inputs":1,"num_outputs":0}],"connections":[]})",
        "duplicate node id"});

    auto* const valid_graph = engine.impl_->active_graph.get();
    const auto valid_generation = engine.impl_->active_graph->generation;
    const auto next_generation = engine.impl_->next_graph_generation;
    std::uint64_t id = 10;
    for (const auto& item : invalid) {
        ++id;
        engine.impl_->set_graph(item.json);
        const auto event = require_event(engine, patchtray::EVENT_ERROR,
                                         item.expected);
        PT_REQUIRE_DETAIL(event.message.find("plugin node failed") == std::string::npos,
                          item.name);
        PT_REQUIRE_DETAIL(engine.impl_->active_graph.get() == valid_graph, item.name);
        PT_REQUIRE_DETAIL(engine.impl_->active_graph->generation == valid_generation,
                          item.name);
        PT_REQUIRE_DETAIL(engine.impl_->next_graph_generation == next_generation,
                          item.name);
    }
    PT_REQUIRE(!engine.send_command(Command{
        kApplyAudioSession, id,
        std::string(limits::kGraphJsonBytes + 1, ' ')}));
    engine.stop();
}

void test_12_compiled_routing_matches_reference() {
    patchtray::TelemetryFIFO<4096> telemetry;
    patchtray::IOMeterFIFO<128> io_meters;
    std::atomic<double> input_gain{0.5};
    std::atomic<double> output_gain{1.0};
    patchtray::AudioEngineCallback callback(telemetry, io_meters, input_gain, output_gain);

    constexpr int samples = 64;
    GraphSnapshot graph;
    graph.max_block_size = samples;
    graph.nodes.push_back(make_node("in-a", NodeKind::Input, 0, 1));
    graph.nodes.push_back(make_node("in-b", NodeKind::Input, 0, 1));
    graph.nodes.push_back(make_node("out", NodeKind::Output, 1, 0));
    graph.incoming_routes.resize(3);
    graph.compiled_input_slots.resize(3);
    graph.compiled_input_slots[0] = {0};
    graph.compiled_input_slots[1] = {0};
    graph.incoming_routes[2] = {
        CompiledRoute{0, 0, 0}, CompiledRoute{1, 0, 0}};
    graph.compiled_device_outputs = {patchtray::CompiledDeviceOutput{2, 0, 0}};
    for (int i = 0; i < 3; ++i) {
        graph.input_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(1, samples));
        graph.output_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(1, samples));
    }

    // Poison the source graph structures.  A callback that performs string
    // lookup or scans Connection objects would either fail or change output.
    graph.node_index.emplace("poison", 9999);
    for (std::size_t i = 0; i < limits::kGraphConnections; ++i) {
        Connection connection;
        connection.source_node_id_str = "missing-source-" + std::to_string(i);
        connection.target_node_id_str = "missing-target-" + std::to_string(i);
        connection.source_channel = 63;
        connection.target_channel = 63;
        graph.connections.push_back(std::move(connection));
    }

    std::array<float, samples> input{};
    std::array<float, samples> output{};
    for (int i = 0; i < samples; ++i) input[static_cast<std::size_t>(i)] = i * 0.01f;
    const float* input_channels[] = {input.data()};
    float* output_channels[] = {output.data()};
    graph.generation = 1;
    callback.set_graph_snapshot(&graph);
    callback.set_session_ready(true);
    const juce::AudioIODeviceCallbackContext context{};
    callback.audioDeviceIOCallbackWithContext(
        input_channels, 1, output_channels, 1, samples, context);

    for (int i = 0; i < samples; ++i) {
        const auto reference = input[static_cast<std::size_t>(i)];
        PT_REQUIRE(std::abs(output[static_cast<std::size_t>(i)] - reference) < 1.0e-6f);
    }
    PT_REQUIRE(graph.incoming_routes[0].empty());
    PT_REQUIRE(graph.incoming_routes[1].empty());
    PT_REQUIRE(graph.incoming_routes[2].size() == 2);

    // A device switch can present a block larger than this snapshot's
    // preallocated capacity. The callback must produce silence rather than
    // reallocating graph buffers on the real-time thread.
    std::array<float, samples + 1> oversized_input{};
    std::array<float, samples + 1> oversized_output{};
    oversized_input.fill(1.0f);
    oversized_output.fill(1.0f);
    const float* oversized_inputs[] = {oversized_input.data()};
    float* oversized_outputs[] = {oversized_output.data()};
    callback.audioDeviceIOCallbackWithContext(
        oversized_inputs, 1, oversized_outputs, 1, samples + 1, context);
    PT_REQUIRE(std::all_of(oversized_output.begin(), oversized_output.end(),
                           [](float sample) { return sample == 0.0f; }));
}

void test_13_parameter_budget_and_no_empty_events() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* plugin_raw = nullptr;
    auto plugin = make_plugin_handle("test://budget", plugin_raw);
    std::vector<TestParameter*> parameters;
    parameters.reserve(100);
    plugin->last_param_values.assign(100, 0.0);
    for (int i = 0; i < 100; ++i) {
        parameters.push_back(plugin_raw->add_test_parameter(
            static_cast<std::uint32_t>(i + 1), 0.75f));
        ParamDescriptor descriptor;
        descriptor.id = static_cast<std::uint32_t>(i + 1);
        descriptor.widgetType = patchtray::WidgetType::Meter;
        plugin->param_descriptors.add(descriptor);
        plugin->meter_parameter_indices.push_back(i);
    }
    impl.plugin_cache.emplace("p", PluginCacheEntry{plugin});

    auto total_reads = [&] {
        int count = 0;
        for (const auto* parameter : parameters) count += parameter->reads.load();
        return count;
    };
    auto meter_event_size = [](const Event& event) {
        const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
            event.message.data(), static_cast<int>(event.message.size())));
        auto* object = parsed.getDynamicObject();
        if (object == nullptr) return -1;
        auto* meters = object->getProperty("meters").getArray();
        return meters == nullptr ? -1 : meters->size();
    };

    impl.poll_plugin_parameters();
    auto events = drain_events(engine);
    PT_REQUIRE(total_reads() == static_cast<int>(limits::kParameterPollBudget));
    const auto first = std::find_if(events.begin(), events.end(), [](const Event& event) {
        return event.kind == patchtray::EVENT_METER_UPDATE;
    });
    PT_REQUIRE(first != events.end());
    PT_REQUIRE(meter_event_size(*first) ==
               static_cast<int>(limits::kParameterPollBudget));

    impl.poll_plugin_parameters();
    events = drain_events(engine);
    PT_REQUIRE(total_reads() == 2 * static_cast<int>(limits::kParameterPollBudget));
    const auto second = std::find_if(events.begin(), events.end(), [](const Event& event) {
        return event.kind == patchtray::EVENT_METER_UPDATE;
    });
    PT_REQUIRE(second != events.end());
    PT_REQUIRE(meter_event_size(*second) == 36);

    impl.poll_plugin_parameters();
    events = drain_events(engine);
    PT_REQUIRE(total_reads() == 3 * static_cast<int>(limits::kParameterPollBudget));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_METER_UPDATE));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_PARAMETER_CHANGED));

    plugin->meter_parameter_indices.clear();
    plugin->non_meter_parameter_indices.clear();
    for (int i = 0; i < 100; ++i) {
        plugin->non_meter_parameter_indices.push_back(i);
        parameters[static_cast<std::size_t>(i)]->reads.store(0);
    }
    plugin->editor_open.store(false, std::memory_order_release);
    impl.poll_plugin_parameters();
    PT_REQUIRE(total_reads() == 0);
    PT_REQUIRE(drain_events(engine).empty());

    // A closed editor still needs feedback for the bounded set rendered on the
    // node: default curated controls plus explicit page assignments. This is
    // how a plug-in's own MIDI mapping reaches PatchNode without polling its
    // entire parameter catalog.
    plugin->param_descriptors.getReference(0).widgetType =
        patchtray::WidgetType::Knob;
    plugin->param_descriptors.getReference(0).isCurated = true;
    plugin->param_descriptors.getReference(50).widgetType =
        patchtray::WidgetType::Knob;
    plugin->param_descriptors.getReference(51).widgetType =
        patchtray::WidgetType::Knob;
    auto graph = std::make_unique<GraphSnapshot>();
    auto node = make_node("p", NodeKind::Plugin, 2, 2, plugin_raw);
    node.assigned_param_ids[0] = 51;
    node.assigned_param_count = 1;
    graph->node_index.emplace("p", 0);
    graph->nodes.push_back(std::move(node));
    graph->incoming_midi_routes.resize(1);
    graph->incoming_midi_routes[0].push_back(
        CompiledMidiRoute{0, 0, 0xffffu});
    impl.active_graph = std::move(graph);
    impl.refresh_all_closed_editor_parameter_indices_locked();
    PT_REQUIRE(plugin->closed_editor_parameter_count == 2);

    for (auto* parameter : parameters) parameter->reads.store(0);
    parameters[0]->setValue(0.25f);   // curated id 1
    parameters[50]->setValue(0.50f);  // explicitly assigned id 51
    parameters[51]->setValue(0.25f);  // unassigned/non-curated id 52
    impl.poll_plugin_parameters();
    events = drain_events(engine);
    PT_REQUIRE(total_reads() == 2);
    PT_REQUIRE(parameters[0]->reads.load() == 1);
    PT_REQUIRE(parameters[50]->reads.load() == 1);
    PT_REQUIRE(parameters[51]->reads.load() == 0);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_PARAMETER_CHANGED,
                              "\"param_id\": 1"));
    PT_REQUIRE(contains_event(events, patchtray::EVENT_PARAMETER_CHANGED,
                              "\"param_id\": 51"));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_PARAMETER_CHANGED,
                               "\"param_id\": 52"));
}

struct NamedTest {
    const char* name;
    void (*function)();
};

// `count` plug-ins next to each other, without cables.
std::string plugin_count_graph(std::size_t count) {
    std::string json = R"({"nodes":[)";
    for (std::size_t i = 0; i < count; ++i) {
        if (i != 0) json += ',';
        json += R"({"id":"p)" + std::to_string(i) +
                R"(","type":"plugin","path":"fake://p","num_inputs":2,"num_outputs":2})";
    }
    json += R"(],"connections":[]})";
    return json;
}

// Nothing but the engine's own limits bounds a graph. The synchronous compiler
// and the continuation the application uses check them before they create a
// plug-in, and a graph past them leaves the live one alone.
void test_14_only_the_native_limits_bound_a_graph() {
    for (const bool async : {true, false}) {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        auto format = std::make_unique<TestPluginFormat>();
        auto* format_raw = format.get();
        impl.plugin_format_manager.addFormat(std::move(format));

        const auto apply = [&](const std::string& json) {
            if (!async) {
                impl.set_graph(json);
                return impl.last_graph_apply_succeeded;
            }
            std::optional<patchtray::GraphApplyOutcome> outcome;
            impl.set_graph_async(
                json, impl.session_generation.load(std::memory_order_acquire),
                false, nullptr, [&](patchtray::GraphApplyOutcome result) {
                    outcome.emplace(std::move(result));
                });
            PT_REQUIRE(pump_messages_until(
                [&] { return outcome.has_value(); }, 5000ms));
            return outcome->succeeded;
        };

        // A handful of plug-ins, and as many as there can be nodes.
        for (const std::size_t count : {std::size_t{5}, limits::kGraphNodes}) {
            format_raw->created.clear();
            PT_REQUIRE_DETAIL(apply(plugin_count_graph(count)),
                              impl.last_graph_error_message);
            PT_REQUIRE(format_raw->created.size() == count);
            PT_REQUIRE(impl.active_graph->nodes.size() == count);
        }

        struct Excess {
            std::string json;
            const char* expected;
        };
        auto* const live = impl.active_graph.get();
        format_raw->created.clear();
        for (const auto& excess :
             {Excess{plugin_count_graph(limits::kGraphNodes + 1),
                     "graph node limit exceeded"},
              Excess{many_connections_graph(limits::kGraphConnections + 1),
                     "graph connection limit exceeded"}}) {
            (void) drain_events(engine);
            PT_REQUIRE_DETAIL(!apply(excess.json), excess.expected);
            PT_REQUIRE_DETAIL(contains_event(drain_events(engine),
                                             patchtray::EVENT_ERROR,
                                             excess.expected),
                              excess.expected);
            PT_REQUIRE_DETAIL(format_raw->created.empty(), excess.expected);
            PT_REQUIRE_DETAIL(impl.active_graph.get() == live, excess.expected);
        }
    }
}

void test_15_noncontiguous_absolute_slots_and_session_gate() {
    patchtray::TelemetryFIFO<4096> telemetry;
    patchtray::IOMeterFIFO<128> io_meters;
    std::atomic<double> input_gain{1.0};
    std::atomic<double> output_gain{1.0};
    patchtray::AudioEngineCallback callback(telemetry, io_meters, input_gain, output_gain);

    constexpr int samples = 16;
    GraphSnapshot graph;
    graph.generation = 42;
    graph.max_block_size = samples;
    graph.device_layout_generation = 7;
    graph.nodes.push_back(make_node("in-23", NodeKind::Input, 0, 2));
    graph.nodes.push_back(make_node("in-67", NodeKind::Input, 0, 2));
    graph.nodes.push_back(make_node("out-23", NodeKind::Output, 2, 0));
    graph.nodes.push_back(make_node("out-67", NodeKind::Output, 2, 0));
    graph.incoming_routes.resize(4);
    graph.incoming_routes[2] = {
        CompiledRoute{0, 0, 0}, CompiledRoute{0, 1, 1}};
    graph.incoming_routes[3] = {
        CompiledRoute{1, 0, 0}, CompiledRoute{1, 1, 1}};
    // Active absolute mask [2,3,6,7] becomes four dense callback slots.
    graph.compiled_input_slots = {{0, 1}, {2, 3}, {}, {}};
    graph.compiled_device_outputs = {
        patchtray::CompiledDeviceOutput{2, 0, 0},
        patchtray::CompiledDeviceOutput{2, 1, 1},
        patchtray::CompiledDeviceOutput{3, 0, 2},
        patchtray::CompiledDeviceOutput{3, 1, 3},
    };
    for (int i = 0; i < 4; ++i) {
        graph.input_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(2, samples));
        graph.output_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(2, samples));
    }

    std::array<std::array<float, samples>, 4> inputs{};
    std::array<std::array<float, samples>, 4> outputs{};
    const float* input_ptrs[4]{};
    float* output_ptrs[4]{};
    for (int channel = 0; channel < 4; ++channel) {
        inputs[channel].fill(static_cast<float>(channel + 1));
        outputs[channel].fill(99.0f);
        input_ptrs[channel] = inputs[channel].data();
        output_ptrs[channel] = outputs[channel].data();
    }
    patchtray::DeviceIoLayout meter_layout;
    meter_layout.generation = 7;
    meter_layout.active_input_channels = {2, 3, 6, 7};
    meter_layout.active_output_channels = {2, 3, 6, 7};
    callback.set_device_layout(meter_layout);
    callback.set_graph_snapshot(&graph);
    const juce::AudioIODeviceCallbackContext context{};
    callback.audioDeviceIOCallbackWithContext(
        input_ptrs, 4, output_ptrs, 4, samples, context);
    for (const auto& channel : outputs) {
        PT_REQUIRE(std::all_of(channel.begin(), channel.end(),
                               [](float sample) { return sample == 0.0f; }));
    }

    callback.set_session_ready(true);
    callback.audioDeviceIOCallbackWithContext(
        input_ptrs, 4, output_ptrs, 4, samples, context);
    for (int channel = 0; channel < 4; ++channel) {
        PT_REQUIRE(std::all_of(outputs[channel].begin(), outputs[channel].end(),
            [channel](float sample) {
                return std::abs(sample - static_cast<float>(channel + 1)) < 1.0e-6f;
            }));
    }
    patchtray::IOMeterRecord meter_record;
    PT_REQUIRE(io_meters.pop(meter_record));
    PT_REQUIRE(meter_record.layout_generation == 7);
    PT_REQUIRE(meter_record.input_count == 4);
    PT_REQUIRE(meter_record.output_count == 4);
    for (int slot = 0; slot < 4; ++slot) {
        PT_REQUIRE(meter_record.inputs[slot].channel == meter_layout.active_input_channels[slot]);
        PT_REQUIRE(meter_record.outputs[slot].channel == meter_layout.active_output_channels[slot]);
        PT_REQUIRE(std::abs(meter_record.inputs[slot].peak - static_cast<float>(slot + 1)) < 1.0e-6f);
        PT_REQUIRE(std::abs(meter_record.outputs[slot].peak - static_cast<float>(slot + 1)) < 1.0e-6f);
    }

    // The JUCE lifecycle callback itself must close the gate. Waiting for the
    // control-loop watchdog permits a restarted new-format callback to enter
    // a plug-in that is still prepared at the old rate.
    callback.audioDeviceStopped();
    PT_REQUIRE(!callback.session_ready());
    for (auto& channel : outputs) channel.fill(99.0f);
    callback.audioDeviceIOCallbackWithContext(
        input_ptrs, 4, output_ptrs, 4, samples, context);
    for (const auto& channel : outputs) {
        PT_REQUIRE(std::all_of(channel.begin(), channel.end(),
                               [](float sample) { return sample == 0.0f; }));
    }

    patchtray::IOMeterFIFO<2> full_fifo;
    PT_REQUIRE(full_fifo.push(meter_record));
    PT_REQUIRE(!full_fifo.push(meter_record));
}

void test_16_format_reprepare_preserves_instance_without_state_capture() {
    PT_REQUIRE((patchtray::kReconnectBackoffMs ==
                std::array<int, 5>{1000, 2000, 5000, 10000, 30000}));
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* raw = nullptr;
    auto handle = make_plugin_handle("test://format-stable", raw, 2, 2);
    auto graph = std::make_unique<GraphSnapshot>();
    graph->nodes.push_back(make_node("stable", NodeKind::Plugin, 2, 2, raw));
    graph->plugin_handles.push_back(handle);
    impl.active_graph = std::move(graph);
    impl.plugin_cache.emplace("stable", PluginCacheEntry{handle});
    handle->prepared_sample_rate.store(48'000.0, std::memory_order_release);
    handle->prepared_block_size.store(512, std::memory_order_release);

    const auto* identity = handle->instance.get();
    impl.reprepare_graph_in_place(44'100.0, 256);
    PT_REQUIRE(handle->instance.get() == identity);
    PT_REQUIRE(raw->prepare_calls.load() == 1);
    PT_REQUIRE(raw->release_calls.load() == 1);
    PT_REQUIRE(raw->reset_calls.load() == 1);
    PT_REQUIRE(!raw->isSuspended());
    PT_REQUIRE(raw->get_state_calls.load() == 0);
    PT_REQUIRE(raw->set_state_calls.load() == 0);
    PT_REQUIRE(handle->prepared_sample_rate.load() == 44'100.0);
    PT_REQUIRE(handle->prepared_block_size.load() == 256);

    impl.reprepare_graph_in_place(48'000.0, 512);
    PT_REQUIRE(handle->instance.get() == identity);
    PT_REQUIRE(raw->prepare_calls.load() == 2);
    PT_REQUIRE(raw->release_calls.load() == 2);
    PT_REQUIRE(raw->reset_calls.load() == 2);
    PT_REQUIRE(!raw->isSuspended());
    PT_REQUIRE(raw->get_state_calls.load() == 0);
    PT_REQUIRE(raw->set_state_calls.load() == 0);
}

void test_19_reconnect_relapse_restarts_short_backoff() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    const auto base = std::chrono::steady_clock::time_point{} + 1h;

    // Model a callback that recovered after several retries, then dropped
    // again during the ten-second stabilization window.
    impl.reconnect_armed = true;
    impl.reconnect_backoff_index = patchtray::kReconnectBackoffMs.size() - 1;
    impl.reconnect_stable_since = base;
    impl.reconnect_at = base - 1ms;

    PT_REQUIRE(!impl.update_reconnect_schedule(false, base + 100ms));
    PT_REQUIRE(impl.reconnect_backoff_index == 0);
    PT_REQUIRE(impl.reconnect_at == base + 1100ms);

    PT_REQUIRE(impl.update_reconnect_schedule(false, base + 1100ms));
    PT_REQUIRE(impl.reconnect_backoff_index == 1);

    PT_REQUIRE(!impl.update_reconnect_schedule(true, base + 11s));
    PT_REQUIRE(impl.reconnect_backoff_index == 0);

    // A second rate change is another fresh interruption with a one-second
    // first delay, not the prior attempt's elevated delay.
    PT_REQUIRE(!impl.update_reconnect_schedule(false, base + 12s));
    PT_REQUIRE(impl.reconnect_at == base + 13s);
    PT_REQUIRE(impl.update_reconnect_schedule(false, base + 13s));

    PT_REQUIRE(!impl.update_reconnect_schedule(true, base + 14s));
    PT_REQUIRE(!impl.update_reconnect_schedule(true, base + 24s));
    PT_REQUIRE(!impl.reconnect_armed);

    // Once a failed retry has torn the old session down, an endpoint-list
    // change should wake one exact-identity attempt immediately instead of
    // leaving a newly replugged device behind the silent 30-second backoff.
    // A failed wake-up attempt resumes normal backoff at two seconds.
    impl.reconnect_armed = true;
    impl.reconnect_backoff_index = patchtray::kReconnectBackoffMs.size() - 1;
    impl.reconnect_at = base + 60s;
    PT_REQUIRE(impl.update_reconnect_schedule(false, base + 30s, true));
    PT_REQUIRE(impl.reconnect_backoff_index == 1);
    PT_REQUIRE(impl.reconnect_at == base + 32s);
    PT_REQUIRE(!impl.update_reconnect_schedule(false, base + 31s));

    // Integration through publish_telemetry: do not lose an arrival edge while
    // a message-thread open is marked in flight, then consume it exactly once
    // and post an immediate recovery attempt after that open finishes.
    int arrival_wake_attempts = 0;
    impl.test_open_hook =
        [&](const AudioEngine::Impl::DeviceOpenParams& params,
            std::uint64_t) {
            ++arrival_wake_attempts;
            PT_REQUIRE(params.reconnect_attempt);
            return AudioEngine::Impl::DeviceOpenOutcome::failure(
                patchtray::device_error_code::kDeviceNotFound,
                "test endpoint is still settling", true);
        };
    impl.reconnect_device_identity.backend =
        patchtray::DeviceBackend::direct_sound;
    impl.reconnect_device_identity.juce_type_name = "DirectSound";
    impl.reconnect_device_identity.display_name = "Test endpoint pair";
    impl.reconnect_device_identity.auto_reconnect = true;
    impl.reconnect_armed = true;
    impl.reconnect_backoff_index = patchtray::kReconnectBackoffMs.size() - 1;
    impl.reconnect_at = std::chrono::steady_clock::now() + 30s;
    impl.device_list_changed.store(true, std::memory_order_release);
    impl.device_switch_in_progress.store(true, std::memory_order_release);

    impl.publish_telemetry();
    PT_REQUIRE(arrival_wake_attempts == 0);
    PT_REQUIRE(impl.device_list_changed.load(std::memory_order_acquire));

    impl.device_switch_in_progress.store(false, std::memory_order_release);
    impl.publish_telemetry();
    PT_REQUIRE(arrival_wake_attempts == 1);
    PT_REQUIRE(!impl.device_list_changed.load(std::memory_order_acquire));
    impl.publish_telemetry();
    PT_REQUIRE(arrival_wake_attempts == 1);
    impl.test_open_hook = nullptr;
}

void test_20_self_restarted_callback_reprepares_before_unmute() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* raw = nullptr;
    auto handle = make_plugin_handle("test://callback-resume", raw, 2, 2);
    auto graph = std::make_unique<GraphSnapshot>();
    graph->nodes.push_back(make_node("resumed", NodeKind::Plugin, 2, 2, raw));
    graph->plugin_handles.push_back(handle);
    impl.active_graph = std::move(graph);

    constexpr std::uint64_t generation = 42;
    impl.session_generation.store(generation, std::memory_order_release);
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.audio_callback.session_ready_.store(false, std::memory_order_release);
    impl.audio_callback.stopped_called_.store(false, std::memory_order_release);
    impl.audio_callback.start_generation_.store(2, std::memory_order_release);
    impl.audio_callback.sample_rate_.store(44'100.0, std::memory_order_release);
    impl.audio_callback.buffer_size_.store(256, std::memory_order_release);
    impl.operational_sample_rate.store(48'000.0, std::memory_order_release);
    impl.operational_buffer_size.store(512, std::memory_order_release);
    impl.active_device_identity.backend = patchtray::DeviceBackend::asio;
    impl.active_device_identity.juce_type_name = "ASIO";
    impl.active_device_identity.display_name = "Self-restarted ASIO";

    impl.finalize_callback_resume_on_message_thread(generation, 2);
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(raw->prepare_calls.load() == 1);
    PT_REQUIRE(handle->prepared_sample_rate.load() == 44'100.0);
    PT_REQUIRE(handle->prepared_block_size.load() == 256);
    PT_REQUIRE(impl.operational_sample_rate.load() == 44'100.0);
    PT_REQUIRE(impl.operational_buffer_size.load() == 256);
    const auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE,
                              "Running"));
    PT_REQUIRE(contains_event(
        events, patchtray::EVENT_DEVICE_STATE,
        "Audio format changed. PatchTray muted audio while plugins "
        "reconfigure at 44100 Hz / 256 samples."));
    PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE, "V26"));

    // A stale finalizer must never unmute a callback that stopped again.
    impl.audio_callback.set_session_ready(false);
    impl.audio_callback.stopped_called_.store(true, std::memory_order_release);
    impl.audio_callback.sample_rate_.store(48'000.0, std::memory_order_release);
    impl.finalize_callback_resume_on_message_thread(generation, 2);
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(raw->prepare_calls.load() == 1);

    // A queued finalizer from an older callback start cannot publish the
    // prior rate after a newer lifecycle has already begun.
    impl.audio_callback.stopped_called_.store(false, std::memory_order_release);
    impl.audio_callback.start_generation_.store(3, std::memory_order_release);
    impl.finalize_callback_resume_on_message_thread(generation, 2);
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(raw->prepare_calls.load() == 1);
}

void test_21_reconnect_preserves_identity_but_adopts_live_format() {
    AudioEngine::Impl::DeviceOpenParams configured;
    configured.backend = patchtray::DeviceBackend::asio;
    configured.juce_type_name = "ASIO";
    configured.display_name = "Voicemeeter Potato Insert Virtual ASIO";
    configured.input_endpoint_id = "input-id";
    configured.output_endpoint_id = "output-id";
    configured.container_id = "container-id";
    configured.capture_device_token = "capture-token";
    configured.render_device_token = "render-token";
    configured.sample_rate = 48'000.0;
    configured.buffer_size = 128;
    configured.capability_revision = 17;
    configured.input_channels = {2, 3, 4, 5};
    configured.output_channels = {2, 3, 4, 5};
    configured.auto_reconnect = true;

    const auto recovery =
        AudioEngine::Impl::recovery_open_params(configured);
    PT_REQUIRE(recovery.backend == configured.backend);
    PT_REQUIRE(recovery.juce_type_name == configured.juce_type_name);
    PT_REQUIRE(recovery.display_name == configured.display_name);
    PT_REQUIRE(recovery.input_endpoint_id == configured.input_endpoint_id);
    PT_REQUIRE(recovery.output_endpoint_id == configured.output_endpoint_id);
    PT_REQUIRE(recovery.container_id == configured.container_id);
    PT_REQUIRE(recovery.capture_device_token == configured.capture_device_token);
    PT_REQUIRE(recovery.render_device_token == configured.render_device_token);
    PT_REQUIRE(recovery.input_channels == configured.input_channels);
    PT_REQUIRE(recovery.output_channels == configured.output_channels);
    PT_REQUIRE(recovery.auto_reconnect);
    // Marks the open as automatic recovery, so a driver that is not ready yet
    // (VoiceMeeter's Insert refuses to open for seconds after its engine
    // restarts) is a retryable diagnostic rather than a fresh user-facing error.
    PT_REQUIRE(recovery.reconnect_attempt);
    PT_REQUIRE(!configured.reconnect_attempt);
    PT_REQUIRE(recovery.sample_rate == 0.0);
    PT_REQUIRE(recovery.buffer_size == 0);
    PT_REQUIRE(recovery.capability_revision == 0);

    // The persisted/configured request itself is not mutated. A later manual
    // Settings apply remains strict and may request 48 kHz again explicitly.
    PT_REQUIRE(configured.sample_rate == 48'000.0);
    PT_REQUIRE(configured.buffer_size == 128);
    PT_REQUIRE(configured.capability_revision == 17);
}

void test_22_voicemeeter_engine_stop_mutes_and_holds_identity() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;

    // An open VoiceMeeter Insert session. The Insert driver keeps invoking its
    // callback and keeps reporting isPlaying after the VoiceMeeter engine stops,
    // so no native lifecycle signal fires: the Remote observation is the only
    // thing that can classify this as an interruption (V17).
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.audio_callback.set_session_ready(true);
    impl.reconnect_device_identity.backend = patchtray::DeviceBackend::asio;
    impl.reconnect_device_identity.juce_type_name = "ASIO";
    impl.reconnect_device_identity.display_name =
        "Voicemeeter Potato Insert Virtual ASIO";
    impl.reconnect_device_identity.input_channels = {2, 3};
    impl.reconnect_device_identity.output_channels = {2, 3};
    impl.reconnect_device_identity.auto_reconnect = true;

    // "unavailable" says Remote could not be used at all. That is not evidence
    // about the engine and must leave the generic watchdog as the only
    // authority; a malformed payload must not gate audio either.
    impl.set_voicemeeter_engine_state(
        R"({"observability":"unavailable","option_sample_rate_hz":0})");
    PT_REQUIRE(!impl.voicemeeter_engine_blocked.load(std::memory_order_acquire));
    impl.set_voicemeeter_engine_state("not json");
    PT_REQUIRE(!impl.voicemeeter_engine_blocked.load(std::memory_order_acquire));

    impl.set_voicemeeter_engine_state(
        R"({"observability":"disconnected","option_sample_rate_hz":0})");
    PT_REQUIRE(impl.voicemeeter_engine_blocked.load(std::memory_order_acquire));

    const auto generation_before =
        impl.session_generation.load(std::memory_order_acquire);
    impl.publish_telemetry();

    // Muted, armed, and attributed to the VoiceMeeter engine rather than to a
    // driver fault.
    PT_REQUIRE(!impl.audio_callback.session_ready());
    PT_REQUIRE(impl.reconnect_armed);
    PT_REQUIRE(impl.reconnect_cause_voicemeeter);

    const auto events = drain_events(engine);
    const auto device_state =
        std::find_if(events.begin(), events.end(), [](const Event& event) {
            return event.kind == patchtray::EVENT_DEVICE_STATE;
        });
    PT_REQUIRE(device_state != events.end());
    const auto parsed = juce::JSON::parse(juce::String(device_state->message));
    auto* object = parsed.getDynamicObject();
    PT_REQUIRE(object != nullptr);
    PT_REQUIRE(object->getProperty("status").toString() == "Disconnected");
    PT_REQUIRE(object->getProperty("error_code").toString() == "V17");
    // The exact identity is held; no other device may be named or substituted.
    PT_REQUIRE(object->getProperty("display_name").toString() ==
               "Voicemeeter Potato Insert Virtual ASIO");
    // V17 recovery waits for a live engine, so it must promise no countdown.
    PT_REQUIRE(object->getProperty("retry_delay_ms").isVoid());
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE,
                               "reconnecting exact device identity"));

    // A due retry must not reopen the Insert driver while the engine is down,
    // and must not burn a backoff step waiting for it.
    impl.reconnect_at = std::chrono::steady_clock::now() - 1s;
    impl.publish_telemetry();
    PT_REQUIRE(impl.session_generation.load(std::memory_order_acquire) ==
               generation_before);
    PT_REQUIRE(impl.reconnect_backoff_index == 0);
    PT_REQUIRE(!impl.audio_callback.session_ready());

    // Recovery is unblocked as soon as the engine reports a live rate again.
    // The unmute itself runs through finalize_callback_resume_on_message_thread
    // (test 20), which publish_telemetry may now reach even though the Insert
    // callback never restarted and its start generation never advanced.
    impl.set_voicemeeter_engine_state(
        R"({"observability":"connected","option_sample_rate_hz":48000})");
    PT_REQUIRE(!impl.voicemeeter_engine_blocked.load(std::memory_order_acquire));

    // The frozen deadline above is now far in the past. Recovery must not treat
    // it as authorization to reopen on the same tick the engine returns — that
    // races VoiceMeeter's own startup and fails the driver open. The first
    // attempt is deferred by one short backoff step instead.
    const auto before_unblock = std::chrono::steady_clock::now();
    impl.publish_telemetry();
    PT_REQUIRE(impl.session_generation.load(std::memory_order_acquire) ==
               generation_before);
    PT_REQUIRE(impl.reconnect_backoff_index == 0);
    PT_REQUIRE(impl.reconnect_at >=
               before_unblock + std::chrono::milliseconds(
                                    patchtray::kVoiceMeeterEngineSettleMs));

    // VoiceMeeter can report a live engine while the Insert stream is already
    // dead: the device still answers isPlaying() and never calls
    // audioDeviceStopped(). Resuming on that would publish a Running session
    // that passes no audio, so the callback count must actually advance first.
    const auto baseline = impl.voicemeeter_resume_callback_baseline;
    PT_REQUIRE(baseline == impl.audio_callback.callback_count());
    PT_REQUIRE(!impl.audio_callback.session_ready());

    (void) drain_events(engine);
}

void test_23_callback_health_authority_decoupled_from_diagnostic_grace() {
    // WIN-12 hardware regression: a frozen DirectSound callback (transport still
    // reports isPlaying) was held "healthy" by the single two-second window,
    // delaying mute/disconnect by ~3 s. Health now
    // uses a short 250 ms authority while the 2000 ms window only suppresses the
    // empty-FIFO diagnostic status.
    PT_REQUIRE(patchtray::kCallbackHealthTimeoutMs == 250);
    PT_REQUIRE(patchtray::kCallbackRecentWindowMs == 2000);

    // Pure classification: a timestamp older than the health timeout but younger
    // than the diagnostic window is unhealthy yet still recent. This is the
    // decoupling itself — under the old single window both booleans tracked the
    // same 2000 ms threshold, so a 1 s-stale callback still looked healthy.
    constexpr std::uint64_t now = 1'000'000;
    const auto fresh = patchtray::classify_callback_liveness(now - 100, now);
    PT_REQUIRE(fresh.healthy);
    PT_REQUIRE(fresh.recent);

    const auto stalled = patchtray::classify_callback_liveness(now - 1000, now);
    PT_REQUIRE(!stalled.healthy);  // past the 250 ms health authority
    PT_REQUIRE(stalled.recent);    // inside the 2000 ms diagnostic grace

    const auto gone = patchtray::classify_callback_liveness(now - 3000, now);
    PT_REQUIRE(!gone.healthy);
    PT_REQUIRE(!gone.recent);

    // Window edges are inclusive.
    PT_REQUIRE(patchtray::classify_callback_liveness(
                   now - patchtray::kCallbackHealthTimeoutMs, now)
                   .healthy);
    PT_REQUIRE(!patchtray::classify_callback_liveness(
                    now - patchtray::kCallbackHealthTimeoutMs - 1, now)
                    .healthy);
    PT_REQUIRE(patchtray::classify_callback_liveness(
                   now - patchtray::kCallbackRecentWindowMs, now)
                   .recent);
    PT_REQUIRE(!patchtray::classify_callback_liveness(
                    now - patchtray::kCallbackRecentWindowMs - 1, now)
                    .recent);

    // No callback ever, or a clock skew, is neither healthy nor recent.
    const auto never = patchtray::classify_callback_liveness(0, now);
    PT_REQUIRE(!never.healthy);
    PT_REQUIRE(!never.recent);
    const auto skew = patchtray::classify_callback_liveness(now + 500, now);
    PT_REQUIRE(!skew.healthy);
    PT_REQUIRE(!skew.recent);

    // Integration: publish_telemetry wires callback_live to session health /
    // recovery and callback_recent to the empty-FIFO diagnostic. A callback last
    // seen 1000 ms ago (stale for health, recent for diagnostics) on an open,
    // auto-reconnect session must mute, arm recovery, and raise the device-state
    // interruption WITHOUT the "no callback activity" status.
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        impl.audio_callback_registered.store(true, std::memory_order_release);
        impl.audio_callback.set_session_ready(true);
        impl.reconnect_device_identity.backend =
            patchtray::DeviceBackend::direct_sound;
        impl.reconnect_device_identity.juce_type_name = "DirectSound";
        impl.reconnect_device_identity.display_name =
            "Speakers (2- Focusrite USB Audio)";
        impl.reconnect_device_identity.auto_reconnect = true;
        const auto wall =
            static_cast<std::uint64_t>(juce::Time::currentTimeMillis());
        impl.audio_callback.last_callback_time_ms_.store(
            wall - 1000, std::memory_order_release);

        impl.publish_telemetry();

        PT_REQUIRE(!impl.audio_callback.session_ready());  // transition mute
        PT_REQUIRE(impl.reconnect_armed);                  // recovery armed
        const auto events = drain_events(engine);
        PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE,
                                  "Disconnected"));
        PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE,
                                  "reconnecting exact device identity"));
        // The diagnostic grace window is still valid, so no empty-FIFO status.
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_STATUS,
                                   "no callback activity"));
    }

    // A second outage can occur while reconnect_armed is intentionally still
    // true for the prior recovery's ten-second stabilization window. It is a
    // distinct ready->muted transition and must publish one fresh Disconnected
    // state; the old !reconnect_armed gate left the canvas falsely Active.
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        impl.audio_callback_registered.store(true, std::memory_order_release);
        impl.audio_callback.set_session_ready(true);
        impl.reconnect_device_identity.backend =
            patchtray::DeviceBackend::direct_sound;
        impl.reconnect_device_identity.juce_type_name = "DirectSound";
        impl.reconnect_device_identity.display_name =
            "Speakers (2- Focusrite USB Audio)";
        impl.reconnect_device_identity.auto_reconnect = true;
        impl.reconnect_armed = true;
        impl.reconnect_backoff_index =
            patchtray::kReconnectBackoffMs.size() - 1;
        impl.reconnect_stable_since =
            std::chrono::steady_clock::now() - 1s;
        const auto wall =
            static_cast<std::uint64_t>(juce::Time::currentTimeMillis());
        impl.audio_callback.last_callback_time_ms_.store(
            wall - 1000, std::memory_order_release);

        impl.publish_telemetry();

        PT_REQUIRE(!impl.audio_callback.session_ready());
        PT_REQUIRE(impl.reconnect_armed);
        PT_REQUIRE(impl.reconnect_backoff_index == 0);
        auto events = drain_events(engine);
        PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE,
                                  "Disconnected"));
        PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE,
                                  "reconnecting exact device identity"));

        // Ongoing ticks in the same outage must not raise duplicate state/toast
        // events after the ready->muted edge has already been consumed.
        impl.publish_telemetry();
        events = drain_events(engine);
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE));
    }

    // Past the diagnostic window the empty-FIFO status is published again.
    {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        impl.audio_callback_registered.store(true, std::memory_order_release);
        impl.audio_callback.set_session_ready(true);
        impl.reconnect_device_identity.backend =
            patchtray::DeviceBackend::direct_sound;
        impl.reconnect_device_identity.display_name =
            "Speakers (2- Focusrite USB Audio)";
        impl.reconnect_device_identity.auto_reconnect = true;
        const auto wall =
            static_cast<std::uint64_t>(juce::Time::currentTimeMillis());
        impl.audio_callback.last_callback_time_ms_.store(
            wall - 3000, std::memory_order_release);

        impl.publish_telemetry();

        const auto events = drain_events(engine);
        PT_REQUIRE(contains_event(events, patchtray::EVENT_STATUS,
                                  "no callback activity"));
    }
}

void test_24_split_reconnect_retry_errors_are_diagnostic_only() {
    // WIN-12 hardware regression: the split-backend open path omitted the ASIO
    // reconnect guard, so each bounced automatic retry published a fresh
    // EVENT_DEVICE_STATE ("audio endpoints are no longer present"); a long
    // endpoint scan that overshot its deadline made a second retry immediately
    // due, raising a duplicate device-state error. Recoverable failures during
    // params.reconnect_attempt must be diagnostic EVENT_STATUS only, while manual
    // failures and nonrecoverable errors stay authoritative device-state errors.
    // Both open paths now route through emit_reconnect_diagnostic.
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;

    AudioEngine::Impl::DeviceOpenParams reconnect;
    reconnect.backend = patchtray::DeviceBackend::direct_sound;
    reconnect.juce_type_name = "DirectSound";
    reconnect.display_name = "Speakers (2- Focusrite USB Audio)";
    reconnect.input_endpoint_id = "in-endpoint";
    reconnect.output_endpoint_id = "out-endpoint";
    reconnect.container_id = "container";
    reconnect.auto_reconnect = true;
    reconnect.reconnect_attempt = true;  // automatic exact-identity retry

    // A recoverable bounce during an automatic reconnect attempt is diagnostic
    // EVENT_STATUS only: it returns the failure outcome and pushes no
    // authoritative EVENT_DEVICE_STATE.
    const auto diagnostic = impl.emit_reconnect_diagnostic(
        reconnect, patchtray::device_error_code::kDeviceNotFound,
        "audio endpoints are no longer present", true);
    PT_REQUIRE(diagnostic.has_value());
    PT_REQUIRE(!diagnostic->success);
    PT_REQUIRE(diagnostic->recoverable);
    PT_REQUIRE(diagnostic->error_code ==
               patchtray::device_error_code::kDeviceNotFound);
    PT_REQUIRE(diagnostic->error_message ==
               "audio endpoints are no longer present");
    auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_STATUS,
                              "reconnect attempt failed (device_not_found)"));
    PT_REQUIRE(contains_event(events, patchtray::EVENT_STATUS,
                              "audio endpoints are no longer present"));
    PT_REQUIRE(contains_event(events, patchtray::EVENT_STATUS,
                              "retrying exact device identity"));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE));

    // A manual apply/open error (reconnect_attempt == false) is not a diagnostic
    // bounce: the helper declines it so the caller publishes the authoritative
    // EVENT_DEVICE_STATE, keeping legitimate manual failures visible. The helper
    // itself emits nothing on this path.
    AudioEngine::Impl::DeviceOpenParams manual = reconnect;
    manual.reconnect_attempt = false;
    PT_REQUIRE(!impl.emit_reconnect_diagnostic(
                    manual, patchtray::device_error_code::kDeviceNotFound,
                    "audio endpoints are no longer present", true)
                    .has_value());
    events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_STATUS,
                               "reconnect attempt failed"));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE));

    // A nonrecoverable failure during an automatic attempt is still authoritative
    // (e.g. the endpoint pair is no longer one same-container pair): the helper
    // declines so the caller raises the device-state error.
    PT_REQUIRE(!impl.emit_reconnect_diagnostic(
                    reconnect, patchtray::device_error_code::kEndpointMappingChanged,
                    "audio endpoints are no longer one same-container pair", false)
                    .has_value());
    events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_STATUS,
                               "reconnect attempt failed"));
}

void test_17_manual_reload_isolates_target_slot() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    const juce::String plugin_path = "fake://reload-target";
    auto format = std::make_unique<TestPluginFormat>();
    auto* format_raw = format.get();
    impl.plugin_format_manager.addFormat(std::move(format));

    TestPlugin* target_raw = nullptr;
    auto target = make_plugin_handle(plugin_path, target_raw);
    target_raw->state = {1, 2, 3, 4};
    TestPlugin* other_raw = nullptr;
    auto other = make_plugin_handle("test://other-slot", other_raw);

    auto graph = std::make_unique<GraphSnapshot>();
    auto target_node = make_node("target", NodeKind::Plugin, 2, 2, target_raw);
    target_node.path = plugin_path;
    graph->nodes.push_back(std::move(target_node));
    graph->nodes.push_back(make_node("other", NodeKind::Plugin, 2, 2, other_raw));
    graph->plugin_handles.push_back(target);
    graph->plugin_handles.push_back(other);
    graph->node_index.emplace("target", 0);
    graph->node_index.emplace("other", 1);
    impl.active_graph = std::move(graph);
    impl.plugin_cache.emplace("target", PluginCacheEntry{target});
    impl.plugin_cache.emplace("other", PluginCacheEntry{other});
    impl.audio_callback.set_session_ready(true);

    bool other_path_remained_ready = false;
    format_raw->state_observer = [&](TestPlugin&) {
        other_path_remained_ready =
            impl.audio_callback.session_ready() &&
            impl.active_graph->nodes[0].failed.load(std::memory_order_acquire) &&
            !impl.active_graph->nodes[1].failed.load(std::memory_order_acquire) &&
            impl.active_graph->plugin_handles[1] == other;
    };

    impl.reload_plugin("target", true);
    const auto reload_events = drain_events(engine);

    const auto replacement = impl.active_graph->plugin_handles[0];
    PT_REQUIRE(replacement != target);
    PT_REQUIRE(replacement->instance.get() != target_raw);
    PT_REQUIRE(impl.active_graph->plugin_handles[1] == other);
    PT_REQUIRE(impl.plugin_cache.at("other").plugin == other);
    PT_REQUIRE(target_raw->get_state_calls.load() == 1);
    PT_REQUIRE(static_cast<TestPlugin*>(replacement->instance.get())
                   ->set_state_calls.load() == 1);
    PT_REQUIRE(other_path_remained_ready);
    PT_REQUIRE(!impl.active_graph->nodes[0].failed.load(std::memory_order_acquire));
    PT_REQUIRE(contains_event(reload_events, patchtray::EVENT_ACK,
                              "plugin reloaded: target"));
}

void test_18_compiled_device_bindings_reach_plugin_and_output() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    auto format = std::make_unique<TestPluginFormat>();
    auto* format_raw = format.get();
    impl.plugin_format_manager.addFormat(std::move(format));

    patchtray::DeviceIoLayout layout;
    layout.generation = 9;
    layout.active_input_channels = {0, 1};
    layout.active_output_channels = {0, 1};
    layout.input_absolute_to_callback_slot = {0, 1};
    layout.output_absolute_to_callback_slot = {0, 1};
    impl.current_device_layout = layout;
    impl.audio_callback.set_device_layout(layout);
    impl.audio_callback.sample_rate_.store(48'000.0, std::memory_order_release);
    impl.audio_callback.buffer_size_.store(256, std::memory_order_release);

    // Keep output before the plug-in in request order. The compiler must both
    // preserve device bindings across NodeState moves and publish topo order.
    const auto graph_json = R"({"nodes":[
        {"id":"input","type":"input","num_inputs":0,"num_outputs":2,
         "device_binding":{"mode":"stereo","channels":[0,1]}},
        {"id":"output","type":"output","num_inputs":2,"num_outputs":0,
         "device_binding":{"mode":"stereo","channels":[0,1]}},
        {"id":"gain","type":"plugin","path":"fake://route-gain",
         "num_inputs":2,"num_outputs":2}],
        "connections":[
          {"source":"input","source_channel":0,"target":"gain","target_channel":0},
          {"source":"input","source_channel":1,"target":"gain","target_channel":1},
          {"source":"gain","source_channel":0,"target":"output","target_channel":0},
          {"source":"gain","source_channel":1,"target":"output","target_channel":1}]})";
    impl.set_graph(graph_json);

    PT_REQUIRE(impl.active_graph != nullptr);
    PT_REQUIRE(impl.active_graph->nodes.size() == 3);
    PT_REQUIRE(impl.active_graph->nodes[0].id == "input");
    PT_REQUIRE(impl.active_graph->nodes[1].id == "gain");
    PT_REQUIRE(impl.active_graph->nodes[2].id == "output");
    PT_REQUIRE((impl.active_graph->nodes[0].device_binding.channels ==
                std::vector<int>{0, 1}));
    PT_REQUIRE((impl.active_graph->nodes[2].device_binding.channels ==
                std::vector<int>{0, 1}));
    PT_REQUIRE((impl.active_graph->compiled_input_slots[0] ==
                std::vector<int>{0, 1}));
    PT_REQUIRE(impl.active_graph->compiled_device_outputs.size() == 2);
    PT_REQUIRE(format_raw->created.size() == 1);
    // Scratch buffers retain the 4096-sample safety capacity, while plug-ins
    // receive the real ASIO callback contract rather than that capacity.
    PT_REQUIRE(impl.active_graph->max_block_size == 4096);
    PT_REQUIRE(format_raw->created.front()->last_prepare_sample_rate.load() == 48'000.0);
    PT_REQUIRE(format_raw->created.front()->last_prepare_block_size.load() == 256);
    auto* const routed_plugin = format_raw->created.front();

    const auto bypassed_graph_json = R"({"nodes":[
        {"id":"input","type":"input","num_inputs":0,"num_outputs":2,
         "device_binding":{"mode":"stereo","channels":[0,1]}},
        {"id":"output","type":"output","num_inputs":2,"num_outputs":0,
         "device_binding":{"mode":"stereo","channels":[0,1]}},
        {"id":"gain","type":"plugin","path":"fake://route-gain",
         "num_inputs":2,"num_outputs":2,"bypassed":true}],
        "connections":[
          {"source":"input","source_channel":0,"target":"gain","target_channel":0},
          {"source":"input","source_channel":1,"target":"gain","target_channel":1},
          {"source":"gain","source_channel":0,"target":"output","target_channel":0},
          {"source":"gain","source_channel":1,"target":"output","target_channel":1}]})";
    // Toggling bypass edits the running document, so its instance is kept.
    impl.preserve_existing_plugin_instances_for_apply = true;
    impl.set_graph(bypassed_graph_json);
    PT_REQUIRE(format_raw->created.size() == 1);
    PT_REQUIRE(routed_plugin->reset_calls.load() == 0);
    impl.set_graph(graph_json);
    PT_REQUIRE(format_raw->created.size() == 1);
    PT_REQUIRE(format_raw->created.front() == routed_plugin);
    PT_REQUIRE(routed_plugin->reset_calls.load() == 1);
    format_raw->created.front()->process_gain = 2.0f;

    constexpr int samples = 32;
    std::array<float, samples> input_left{};
    std::array<float, samples> input_right{};
    std::array<float, samples> output_left{};
    std::array<float, samples> output_right{};
    input_left.fill(0.125f);
    input_right.fill(-0.25f);
    const float* inputs[] = {input_left.data(), input_right.data()};
    float* outputs[] = {output_left.data(), output_right.data()};

    impl.audio_callback.set_session_ready(true);
    const juce::AudioIODeviceCallbackContext context{};
    impl.audio_callback.audioDeviceIOCallbackWithContext(
        inputs, 2, outputs, 2, samples, context);

    PT_REQUIRE(format_raw->created.front()->process_calls.load() == 1);
    PT_REQUIRE(std::all_of(output_left.begin(), output_left.end(),
                           [](float sample) {
                               return std::abs(sample - 0.25f) < 1.0e-6f;
                           }));
    PT_REQUIRE(std::all_of(output_right.begin(), output_right.end(),
                           [](float sample) {
                               return std::abs(sample + 0.5f) < 1.0e-6f;
                           }));

    impl.audio_callback.set_session_ready(false);
    impl.audio_callback.set_graph_snapshot(nullptr);
}

void test_36_live_playhead_context_advances_for_every_plugin_path() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& callback = engine.impl_->audio_callback;
    callback.sample_rate_.store(48'000.0, std::memory_order_release);
    callback.transport_sample_position_ = 0;

    constexpr int samples = 64;
    std::array<float, samples> input_left{};
    std::array<float, samples> input_right{};
    std::array<float, samples> output_left{};
    std::array<float, samples> output_right{};
    const float* inputs[] = {input_left.data(), input_right.data()};
    float* outputs[] = {output_left.data(), output_right.data()};
    const juce::AudioIODeviceCallbackContext context{};

    // The legacy standalone path and the graph path must observe the same
    // continuously advancing live timeline. The playhead is callback-scoped,
    // so no processor may retain a dangling host pointer after processBlock.
    TestPlugin standalone;
    callback.set_active_plugin(&standalone);
    callback.set_session_ready(true);
    callback.audioDeviceIOCallbackWithContext(
        inputs, 2, outputs, 2, samples, context);

    PT_REQUIRE(standalone.playhead_observations.load() == 1);
    PT_REQUIRE(standalone.playhead_is_playing.load());
    PT_REQUIRE(standalone.playhead_samples.load() == 0);
    PT_REQUIRE(std::abs(standalone.playhead_seconds.load()) < 1.0e-12);
    PT_REQUIRE(standalone.playhead_host_time_ns.load() != 0);
    PT_REQUIRE(standalone.getPlayHead() == nullptr);

    callback.audioDeviceIOCallbackWithContext(
        inputs, 2, outputs, 2, samples, context);
    PT_REQUIRE(standalone.playhead_observations.load() == 2);
    PT_REQUIRE(standalone.playhead_samples.load() == samples);
    PT_REQUIRE(std::abs(standalone.playhead_seconds.load() -
                        static_cast<double>(samples) / 48'000.0) < 1.0e-12);
    PT_REQUIRE(standalone.getPlayHead() == nullptr);

    callback.set_active_plugin(nullptr);
    GraphSnapshot graph;
    graph.generation = 1;
    graph.max_block_size = samples;
    TestPlugin graph_plugin;
    graph.nodes.push_back(
        make_node("plugin", NodeKind::Plugin, 2, 2, &graph_plugin));
    graph.input_buffers.push_back(
        std::make_unique<juce::AudioBuffer<float>>(2, samples));
    graph.output_buffers.push_back(
        std::make_unique<juce::AudioBuffer<float>>(2, samples));
    graph.incoming_routes.resize(1);
    graph.incoming_midi_routes.resize(1);
    graph.compiled_input_slots.resize(1);
    graph.midi_work_buffers.push_back(std::make_unique<juce::MidiBuffer>());
    graph.midi_source_index_by_node.push_back(-1);
    callback.set_graph_snapshot(&graph);

    callback.audioDeviceIOCallbackWithContext(
        inputs, 2, outputs, 2, samples, context);
    PT_REQUIRE(graph_plugin.playhead_observations.load() == 1);
    PT_REQUIRE(graph_plugin.playhead_is_playing.load());
    PT_REQUIRE(graph_plugin.playhead_samples.load() == 2 * samples);
    PT_REQUIRE(std::abs(graph_plugin.playhead_seconds.load() -
                        static_cast<double>(2 * samples) / 48'000.0) < 1.0e-12);
    PT_REQUIRE(graph_plugin.playhead_host_time_ns.load() != 0);
    PT_REQUIRE(graph_plugin.getPlayHead() == nullptr);

    callback.audioDeviceIOCallbackWithContext(
        inputs, 2, outputs, 2, samples, context);
    PT_REQUIRE(graph_plugin.playhead_observations.load() == 2);
    PT_REQUIRE(graph_plugin.playhead_samples.load() == 3 * samples);
    PT_REQUIRE(graph_plugin.getPlayHead() == nullptr);

    // A new device stream owns a new transport timeline.
    callback.audioDeviceAboutToStart(nullptr);
    PT_REQUIRE(callback.transport_sample_position_ == 0);

    callback.set_session_ready(false);
    callback.set_graph_snapshot(nullptr);
}

void test_25_exclusive_cadence_runtime_monitor() {
    // WIN-25: runtime stream health catches a WASAPI-exclusive stream
    // that degrades AFTER the point-in-time empirical probe approved it (the
    // Focusrite 192-sample field case: on-rate at first, then a limping
    // ~0.7x stream with fresh callbacks, zero xruns, and a still-playing
    // transport). Pure classifier behavior, deterministic timestamps.
    using patchtray::ExclusiveCadenceHealthConfig;
    using patchtray::ExclusiveCadenceHealthState;
    using patchtray::exclusive_runtime_device_xruns_authoritative;
    using patchtray::observe_exclusive_cadence;
    using patchtray::reset_exclusive_cadence;

    const ExclusiveCadenceHealthConfig config;
    // The live native counter is recovery authority only for an explicit,
    // confidently known sub-default request. Device Default and default-or-
    // larger formats remain advisory even when their raw counter grows.
    PT_REQUIRE(!exclusive_runtime_device_xruns_authoritative(0, 480));
    PT_REQUIRE(!exclusive_runtime_device_xruns_authoritative(480, 480));
    PT_REQUIRE(!exclusive_runtime_device_xruns_authoritative(512, 480));
    PT_REQUIRE(!exclusive_runtime_device_xruns_authoritative(256, 0));
    PT_REQUIRE(exclusive_runtime_device_xruns_authoritative(256, 480));
    // 48000/192 -> 250 callbacks/s; the phase-margin window is 500 ms.
    PT_REQUIRE(patchtray::exclusive_cadence_window_ms(config, 48'000.0, 192) ==
               500);
    // 44100/960 -> the window lengthens so jitter stays below the floor.
    PT_REQUIRE(patchtray::exclusive_cadence_window_ms(config, 44'100.0, 960) ==
               726);
    // The cap bounds detection latency for pathological huge buffers.
    PT_REQUIRE(patchtray::exclusive_cadence_window_ms(config, 44'100.0,
                                                      8192) == 4000);
    // No usable format: no measurement window at all.
    PT_REQUIRE(patchtray::exclusive_cadence_window_ms(config, 0.0, 192) == 500);

    // --- Healthy exact-rate sequence stays healthy and never arms. ---
    {
        ExclusiveCadenceHealthState state;
        std::uint64_t t = 1'000'000;  // synthetic wall ms
        std::uint64_t cb = 0;
        // Startup: no callback has fired yet -> no baseline, no fault.
        auto obs =
            observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0, 192);
        PT_REQUIRE(!obs.fault_active);
        PT_REQUIRE(!obs.fault_edge);
        PT_REQUIRE(state.baseline_callback_count == 0);
        // On-rate: 125 callbacks per 500 ms window (250/s exactly). The
        // first tick only arms the baseline; every later tick completes a
        // window.
        for (int i = 0; i < 30; ++i) {
            t += 500;
            cb += 125;
            obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                            192);
            PT_REQUIRE(!obs.fault_active);
            PT_REQUIRE(!obs.fault_edge);
            if (i == 0) continue;  // baseline-arming tick: no window yet
            PT_REQUIRE(!obs.under_delivering);
            PT_REQUIRE(std::abs(obs.measured_ratio - 1.0) < 1e-9);
            PT_REQUIRE(obs.window_callback_delta == 125);
        }
        PT_REQUIRE(state.fault_accumulated_ms == 0);
    }

    // --- The Focusrite case: on-rate first, then sustained ~0.70x. ---
    {
        ExclusiveCadenceHealthState state;
        std::uint64_t t = 2'000'000;
        std::uint64_t cb = 0;
        // ~7 s healthy at 250 callbacks/s (the field log showed healthy
        // telemetry for ~7 s before the degradation).
        for (int i = 0; i < 14; ++i) {
            t += 500;
            cb += 125;
            const auto obs = observe_exclusive_cadence(
                state, config, 1, cb, t, 48'000.0, 192);
            PT_REQUIRE(!obs.fault_active);
        }
        // 0.70x: 175 callbacks per 1000 ms -> measured ratio exactly 0.7.
        t += 1000;
        cb += 175;
        auto obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                             192);
        PT_REQUIRE(obs.under_delivering);
        PT_REQUIRE(std::abs(obs.measured_ratio - 0.7) < 1e-9);
        // One under window (1000 ms) is below the 1500 ms sustained
        // threshold: no fault yet.
        PT_REQUIRE(!obs.fault_edge);
        PT_REQUIRE(!obs.fault_active);
        // A second under window crosses the sustained threshold exactly on
        // that window's completion tick.
        t += 1000;
        cb += 175;
        obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                        192);
        PT_REQUIRE(obs.under_delivering);
        PT_REQUIRE(obs.fault_edge);
        PT_REQUIRE(obs.fault_active);
        PT_REQUIRE(obs.window_callback_delta == 175);
        PT_REQUIRE(std::abs(obs.measured_ratio - 0.7) < 1e-9);
        PT_REQUIRE(obs.accumulated_ms >= config.sustained_fault_ms);
        // The fault stays latched on every later tick: no repeat edges.
        for (int i = 0; i < 5; ++i) {
            t += 1000;
            cb += 175;
            obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                            192);
            PT_REQUIRE(obs.fault_active);
            PT_REQUIRE(!obs.fault_edge);
        }
    }

    // --- A stream that recovers clears the accumulation and never faults. ---
    {
        ExclusiveCadenceHealthState state;
        std::uint64_t t = 3'000'000;
        std::uint64_t cb = 0;
        t += 1000;
        cb += 175;  // baseline armed on this tick (no window completes)
        observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0, 192);
        t += 1000;
        cb += 175;  // one under window (1000 ms < 1500 ms sustained)
        auto obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                             192);
        PT_REQUIRE(obs.under_delivering);
        PT_REQUIRE(!obs.fault_edge);
        // Full recovery: on-rate windows clear the accumulation.
        for (int i = 0; i < 10; ++i) {
            t += 1000;
            cb += 250;
            obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                            192);
            PT_REQUIRE(!obs.under_delivering);
        }
        PT_REQUIRE(state.fault_accumulated_ms == 0);
        PT_REQUIRE(!state.fault_active);
        // A later limp still needs the full sustained duration again.
        t += 1000;
        cb += 175;
        obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                        192);
        PT_REQUIRE(!obs.fault_edge);
    }

    // --- Reset/reconnect: a new session generation carries no stale fault. ---
    {
        ExclusiveCadenceHealthState state;
        std::uint64_t t = 4'000'000;
        std::uint64_t cb = 0;
        t += 1000;
        cb += 175;  // baseline armed on this tick
        observe_exclusive_cadence(state, config, 7, cb, t, 48'000.0, 192);
        t += 1000;
        cb += 175;  // under window 1: 1000 ms accumulated < 1500 ms
        auto obs = observe_exclusive_cadence(state, config, 7, cb, t, 48'000.0,
                                             192);
        PT_REQUIRE(!obs.fault_edge);
        t += 1000;
        cb += 175;  // under window 2: 2000 ms accumulated -> fault confirmed
        obs = observe_exclusive_cadence(state, config, 7, cb, t, 48'000.0,
                                        192);
        PT_REQUIRE(obs.fault_edge);  // fault confirmed in generation 7
        // The reconnect's open bumps the generation: the monitor re-arms and
        // the stale fault is gone before the next session is evaluated.
        reset_exclusive_cadence(state, 8);
        t += 500;
        cb += 125;
        obs = observe_exclusive_cadence(state, config, 8, cb, t, 48'000.0,
                                        192);
        PT_REQUIRE(!obs.fault_active);
        PT_REQUIRE(!obs.fault_edge);
        // Generation change is also detected implicitly by observe() itself.
        ExclusiveCadenceHealthState implicit_state;
        t += 1000;
        cb += 175;  // baseline armed in generation 9
        observe_exclusive_cadence(implicit_state, config, 9, cb, t, 48'000.0,
                                  192);
        t += 1000;
        cb += 175;  // under window 1: 1000 ms accumulated
        obs = observe_exclusive_cadence(implicit_state, config, 9, cb, t,
                                        48'000.0, 192);
        PT_REQUIRE(!obs.fault_edge);
        t += 1000;
        cb += 175;  // under window 2: 2000 ms accumulated -> fault
        obs = observe_exclusive_cadence(implicit_state, config, 9, cb, t,
                                        48'000.0, 192);
        PT_REQUIRE(obs.fault_edge);
        t += 500;
        cb += 125;
        obs = observe_exclusive_cadence(implicit_state, config, 10, cb, t,
                                        48'000.0, 192);
        PT_REQUIRE(!obs.fault_active);  // generation 10 re-armed the state
    }

    // --- Format invalidation and format change re-arm the baseline. ---
    {
        ExclusiveCadenceHealthState state;
        std::uint64_t t = 5'000'000;
        std::uint64_t cb = 0;
        t += 1000;
        cb += 175;
        auto obs = observe_exclusive_cadence(state, config, 1, cb, t, 48'000.0,
                                             192);
        PT_REQUIRE(!obs.fault_edge);
        // audioDeviceStopped cleared the format atomics: nothing to measure.
        obs = observe_exclusive_cadence(state, config, 1, cb, t + 1, 0.0, 0);
        PT_REQUIRE(!obs.fault_active);
        PT_REQUIRE(state.baseline_callback_count == 0);
        // A driver-initiated reconfigure (V26) to a new format re-baselines:
        // no window spans the two formats, so no bogus under-delivery.
        obs = observe_exclusive_cadence(state, config, 1, cb, t + 1, 44'100.0,
                                        256);
        PT_REQUIRE(state.baseline_sample_rate == 44'100.0);
        PT_REQUIRE(state.baseline_buffer_size == 256);
        PT_REQUIRE(!obs.fault_edge);
        // A callback counter reset (new device session) also re-baselines.
        t += 1000;
        cb = 10;
        obs = observe_exclusive_cadence(state, config, 1, cb, t, 44'100.0,
                                        256);
        PT_REQUIRE(state.baseline_callback_count == 10);
        PT_REQUIRE(!obs.fault_edge);
        // Wall-clock skew re-baselines instead of producing a bogus ratio.
        t += 1000;
        cb += 200;
        obs = observe_exclusive_cadence(state, config, 1, cb, t - 5000,
                                        44'100.0, 256);
        PT_REQUIRE(state.baseline_wall_ms == t - 5000);
        PT_REQUIRE(!obs.fault_edge);
    }

    // --- Native xruns need a baseline-relative limit and sustained rate. ---
    {
        ExclusiveCadenceHealthState state;
        std::uint64_t t = 6'000'000;
        std::uint64_t cb = 100;
        constexpr double xrun_rate_limit = 2.5;
        // The first production observation establishes both callback and
        // native-xrun baselines. A startup count is not itself a fault.
        auto obs = observe_exclusive_cadence(
            state, config, 1, cb, t, 48'000.0, 256, 3,
            xrun_rate_limit);
        PT_REQUIRE(!obs.fault_active);
        PT_REQUIRE(state.baseline_device_xrun_count == 3);

        // No native growth and too little wall time for a cadence window.
        t += 100;
        cb += 19;
        obs = observe_exclusive_cadence(
            state, config, 1, cb, t, 48'000.0, 256, 3,
            xrun_rate_limit);
        PT_REQUIRE(!obs.fault_active);

        // One native discontinuity arrives before the first rolling window is
        // complete. It is evidence, but not enough to mute the session.
        t += 100;
        cb += 19;
        obs = observe_exclusive_cadence(
            state, config, 1, cb, t, 48'000.0, 256, 4,
            xrun_rate_limit);
        PT_REQUIRE(!obs.fault_active);

        // Complete the 500 ms window at healthy callback cadence. Its one
        // discontinuity is tolerated and becomes the next window's baseline.
        t += 300;
        cb += 56;
        obs = observe_exclusive_cadence(
            state, config, 1, cb, t, 48'000.0, 256, 4,
            xrun_rate_limit);
        PT_REQUIRE(!obs.fault_edge);
        PT_REQUIRE(!obs.fault_active);
        PT_REQUIRE(!obs.device_xrun_fault);
        PT_REQUIRE(obs.device_xrun_count == 4);
        PT_REQUIRE(obs.device_xrun_delta == 1);
        PT_REQUIRE(std::abs(obs.device_xrun_rate_per_second - 2.0) < 1e-9);
        PT_REQUIRE(state.xrun_fault_accumulated_ms == 0);
        PT_REQUIRE(state.baseline_device_xrun_count == 4);

        // Without an apply-time control baseline, even a very large raw burst
        // is telemetry only and cannot mute the session.
        ExclusiveCadenceHealthState advisory;
        observe_exclusive_cadence(advisory, config, 1, 100, t, 48'000.0,
                                  256, 0);
        auto advisory_obs = observe_exclusive_cadence(
            advisory, config, 1, 194, t + 500, 48'000.0, 256, 100);
        PT_REQUIRE(!advisory_obs.fault_active);
        PT_REQUIRE(advisory_obs.device_xrun_delta == 100);

        // An elevated 4 xruns/s relative to the 2.5/s limit must persist for
        // three 500 ms windows. The first two are evidence, not a fault.
        for (int window = 0; window < 2; ++window) {
            t += 500;
            cb += 94;
            obs = observe_exclusive_cadence(
                state, config, 1, cb, t, 48'000.0, 256, 6 + window * 2,
                xrun_rate_limit);
            PT_REQUIRE(!obs.fault_active);
            PT_REQUIRE(obs.device_xrun_delta == 2);
            PT_REQUIRE(state.xrun_fault_accumulated_ms ==
                       static_cast<std::uint64_t>((window + 1) * 500));
        }
        t += 500;
        cb += 94;
        obs = observe_exclusive_cadence(
            state, config, 1, cb, t, 48'000.0, 256, 10,
            xrun_rate_limit);
        PT_REQUIRE(obs.fault_edge);
        PT_REQUIRE(obs.fault_active);
        PT_REQUIRE(obs.device_xrun_fault);
        PT_REQUIRE(obs.device_xrun_count == 10);
        PT_REQUIRE(obs.device_xrun_delta == 2);
        PT_REQUIRE(obs.accumulated_ms == config.sustained_xrun_fault_ms);

        // The fault remains latched without repeating its edge, then a new
        // session generation establishes a clean device counter baseline.
        obs = observe_exclusive_cadence(
            state, config, 1, cb + 19, t + 100, 48'000.0, 256, 10,
            xrun_rate_limit);
        PT_REQUIRE(obs.fault_active);
        PT_REQUIRE(obs.device_xrun_fault);
        PT_REQUIRE(!obs.fault_edge);
        obs = observe_exclusive_cadence(
            state, config, 2, 20, t + 200, 48'000.0, 288, 0,
            xrun_rate_limit);
        PT_REQUIRE(!obs.fault_active);
        PT_REQUIRE(state.baseline_device_xrun_count == 0);

        // -1 is the explicit unsupported sentinel and never creates a fault.
        ExclusiveCadenceHealthState unsupported;
        observe_exclusive_cadence(unsupported, config, 1, 10, t, 48'000.0,
                                  256, -1, xrun_rate_limit);
        obs = observe_exclusive_cadence(unsupported, config, 1, 30, t + 100,
                                        48'000.0, 256, -1,
                                        xrun_rate_limit);
        PT_REQUIRE(!obs.fault_active);
        PT_REQUIRE(unsupported.baseline_device_xrun_count == -1);
    }
}

void test_26_exclusive_cadence_warning_is_advisory_and_rate_limited() {
    // A production stream that under-delivers must stay active and emit one
    // Running/V34 warning for the actual format. Reopening that same format
    // does not re-arm a toast; changing buffer does.
    patchtray::ExclusiveInstabilityWarningState warning;
    PT_REQUIRE(!patchtray::should_emit_exclusive_instability_warning(
        warning, 48'000.0, 192, false));
    PT_REQUIRE(patchtray::should_emit_exclusive_instability_warning(
        warning, 48'000.0, 192, true));
    PT_REQUIRE(!patchtray::should_emit_exclusive_instability_warning(
        warning, 48'000.0, 192, true));
    PT_REQUIRE(!patchtray::should_emit_exclusive_instability_warning(
        warning, 48'000.0, 288, false));
    PT_REQUIRE(patchtray::should_emit_exclusive_instability_warning(
        warning, 48'000.0, 288, true));
    PT_REQUIRE(!patchtray::should_emit_exclusive_instability_warning(
        warning, 48'000.0, 192, false));
    PT_REQUIRE(patchtray::should_emit_exclusive_instability_warning(
        warning, 48'000.0, 192, true));

    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    patchtray_test::FakeType type;
    type.config.actual_rate = 48'000.0;
    type.config.actual_buffer = 192;
    type.config.cadence_ratio_by_format[{48'000, 192}] = 0.70;
    auto session =
        std::make_unique<patchtray::SplitDuplexSession>(impl.audio_callback);
    patchtray::SplitDuplexOpenParams open_params;
    open_params.device_type = &type;
    open_params.capture_device_name = "Capture Token";
    open_params.render_device_name = "Render Token";
    open_params.capture_channels = 2;
    open_params.render_channels = 2;
    open_params.sample_rate = 48'000.0;
    open_params.buffer_size = 192;
    PT_REQUIRE(session->open(open_params));
    PT_REQUIRE(session->start());
    auto* device = type.last_created;
    PT_REQUIRE(device != nullptr);
    impl.split_session = std::move(session);
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.audio_callback.set_session_ready(true);
    impl.reconnect_device_identity.backend =
        patchtray::DeviceBackend::wasapi_exclusive;
    impl.reconnect_device_identity.juce_type_name = "Fake WASAPI";
    impl.reconnect_device_identity.display_name = "Fake Focusrite";
    impl.reconnect_device_identity.buffer_size = 192;
    impl.reconnect_device_identity.auto_reconnect = true;

    device->pump_one_block(2, 2, 192);
    impl.publish_telemetry();
    drain_events(engine);
    const auto window_ms = patchtray::exclusive_cadence_window_ms(
        patchtray::kExclusiveCadenceHealthConfig, 48'000.0, 192);
    for (int window_index = 0; window_index < 3; ++window_index) {
        device->advance_virtual_time(std::chrono::milliseconds(window_ms));
        const auto now = static_cast<std::uint64_t>(
            juce::Time::currentTimeMillis());
        PT_REQUIRE(now >= window_ms);
        impl.exclusive_cadence_health.baseline_wall_ms = now - window_ms;
        impl.publish_telemetry();
        if (window_index < 2) {
            PT_REQUIRE(!impl.exclusive_cadence_health.fault_active);
            const auto intermediate_events = drain_events(engine);
            PT_REQUIRE(!contains_event(intermediate_events,
                                       patchtray::EVENT_DEVICE_STATE, "V34"));
        }
    }

    PT_REQUIRE(impl.exclusive_cadence_health.fault_active);
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(!impl.reconnect_armed);
    auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE, "V34"));
    PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE, "Running"));
    PT_REQUIRE(contains_event(events, patchtray::EVENT_DEVICE_STATE,
                              "Audio instability detected"));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE,
                               "Disconnected"));

    // The monitor is latched and the warning owner is consumed: no repeat.
    impl.publish_telemetry();
    events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE, "V34"));

    impl.audio_callback.set_session_ready(false);
    impl.split_session->close();
    impl.split_session.reset();
    impl.audio_callback_registered.store(false, std::memory_order_release);
    impl.reconnect_device_identity = {};
}

void test_27_native_device_xruns_stay_advisory_for_explicit_buffers() {
    // Full wiring test with a real SplitDuplexSession around the fake JUCE
    // device: callback cadence remains healthy while the native discontinuity
    // counter grows aggressively. Raw driver xruns stay visible in telemetry,
    // but never mute, warn, cache a verdict, or arm recovery.
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;

    patchtray_test::FakeType type;
    type.config.actual_rate = 48'000.0;
    type.config.actual_buffer = 256;
    auto session =
        std::make_unique<patchtray::SplitDuplexSession>(impl.audio_callback);
    patchtray::SplitDuplexOpenParams open_params;
    open_params.device_type = &type;
    open_params.capture_device_name = "Capture Token";
    open_params.render_device_name = "Render Token";
    open_params.capture_channels = 2;
    open_params.render_channels = 2;
    open_params.sample_rate = 48'000.0;
    open_params.buffer_size = 256;
    PT_REQUIRE(session->open(open_params));
    PT_REQUIRE(session->start());
    auto* device = type.last_created;
    PT_REQUIRE(device != nullptr);
    impl.split_session = std::move(session);
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.audio_callback.set_session_ready(true);

    impl.reconnect_device_identity.backend =
        patchtray::DeviceBackend::wasapi_exclusive;
    impl.reconnect_device_identity.juce_type_name = "Fake WASAPI";
    impl.reconnect_device_identity.display_name = "Fake Focusrite";
    impl.reconnect_device_identity.input_endpoint_id = "capture-id";
    impl.reconnect_device_identity.output_endpoint_id = "render-id";
    impl.reconnect_device_identity.container_id = "container-id";
    impl.reconnect_device_identity.buffer_size = 256;
    impl.reconnect_device_identity.auto_reconnect = true;

    // First callback + telemetry tick establish a native count of zero as the
    // post-start production baseline.
    device->pump_one_block(2, 2, 256);
    impl.publish_telemetry();
    drain_events(engine);
    PT_REQUIRE(impl.exclusive_cadence_health.baseline_device_xrun_count == 0);
    PT_REQUIRE(!impl.exclusive_cadence_health.fault_active);

    const auto runtime_window_ms = patchtray::exclusive_cadence_window_ms(
        patchtray::kExclusiveCadenceHealthConfig, 48'000.0, 256);
    const auto complete_window = [&] {
        device->advance_virtual_time(
            std::chrono::milliseconds(runtime_window_ms));
        const auto now = static_cast<std::uint64_t>(
            juce::Time::currentTimeMillis());
        PT_REQUIRE(now >= runtime_window_ms);
        // Native tests never sleep. The fake pumps the exact callback count;
        // moving only the observer baseline supplies the matching virtual wall
        // duration before exercising the real publish_telemetry wiring.
        impl.exclusive_cadence_health.baseline_wall_ms =
            now - runtime_window_ms;
        impl.publish_telemetry();
    };

    // The callback continues normally and the native counter grows once. A
    // complete healthy window containing this singleton must stay operational,
    // publish no interruption, and re-baseline the counter at one.
    device->increment_device_xrun_count();
    complete_window();

    PT_REQUIRE(!impl.exclusive_cadence_health.fault_active);
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(!impl.reconnect_armed);
    PT_REQUIRE(impl.exclusive_cadence_health.baseline_device_xrun_count == 1);
    auto events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE,
                               "Disconnected"));

    // Repeated 22/s bursts remain advisory for an explicit sub-default buffer.
    for (int window = 0; window < 3; ++window) {
        device->increment_device_xrun_count(11);
        complete_window();
        PT_REQUIRE(!impl.exclusive_cadence_health.fault_active);
        PT_REQUIRE(impl.audio_callback.session_ready());
        PT_REQUIRE(!impl.reconnect_armed);
        if (window < 2) {
            const auto intermediate_events = drain_events(engine);
            PT_REQUIRE(!contains_event(intermediate_events,
                                       patchtray::EVENT_DEVICE_STATE,
                                       "V34"));
        }
    }

    events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE, "V34"));
    const auto telemetry_it = std::find_if(
        events.begin(), events.end(), [](const Event& event) {
            return event.kind == patchtray::EVENT_TELEMETRY;
        });
    PT_REQUIRE(telemetry_it != events.end());
    const auto telemetry_json =
        juce::JSON::parse(juce::String(telemetry_it->message));
    const auto* telemetry_object = telemetry_json.getDynamicObject();
    PT_REQUIRE(telemetry_object != nullptr);
    PT_REQUIRE(static_cast<int>(
                   telemetry_object->getProperty("dsp_xrun_count")) == 0);
    PT_REQUIRE(static_cast<int>(
                   telemetry_object->getProperty("device_xrun_count")) == 34);
    PT_REQUIRE(static_cast<int>(telemetry_object->getProperty("xrun_count")) ==
               34);

    PT_REQUIRE(impl.exclusive_cadence_cache.empty());

    // Keep teardown local and deterministic.
    impl.audio_callback.set_session_ready(false);
    impl.split_session->close();
    impl.split_session.reset();
    impl.audio_callback_registered.store(false, std::memory_order_release);
    impl.reconnect_device_identity = {};
}

void test_28_device_default_xrun_bursts_stay_advisory() {
    // Hardware regression: Focusrite Device Default negotiates 48 kHz / 480
    // frames with healthy callback cadence, but its live cumulative WASAPI
    // counter can still grow by 13-23 inside 500 ms. That signal remains in
    // telemetry; it must not mute, blacklist, or exact-reconnect the same
    // Device Default format forever.
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;

    patchtray_test::FakeType type;
    type.config.actual_rate = 48'000.0;
    type.config.actual_buffer = 480;
    auto session =
        std::make_unique<patchtray::SplitDuplexSession>(impl.audio_callback);
    patchtray::SplitDuplexOpenParams open_params;
    open_params.device_type = &type;
    open_params.capture_device_name = "Capture Token";
    open_params.render_device_name = "Render Token";
    open_params.capture_channels = 2;
    open_params.render_channels = 2;
    open_params.sample_rate = 48'000.0;
    open_params.buffer_size = 480;
    PT_REQUIRE(session->open(open_params));
    PT_REQUIRE(session->start());
    auto* device = type.last_created;
    PT_REQUIRE(device != nullptr);
    impl.split_session = std::move(session);
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.audio_callback.set_session_ready(true);

    impl.reconnect_device_identity.backend =
        patchtray::DeviceBackend::wasapi_exclusive;
    impl.reconnect_device_identity.juce_type_name = "Fake WASAPI";
    impl.reconnect_device_identity.display_name = "Fake Focusrite";
    impl.reconnect_device_identity.input_endpoint_id = "capture-id";
    impl.reconnect_device_identity.output_endpoint_id = "render-id";
    impl.reconnect_device_identity.container_id = "container-id";
    impl.reconnect_device_identity.buffer_size = 0;  // Device Default request
    impl.reconnect_device_identity.auto_reconnect = true;

    // Establish the production callback/cadence baseline through the real
    // telemetry path.
    device->pump_one_block(2, 2, 480);
    impl.publish_telemetry();
    drain_events(engine);
    // Advisory sessions still track the raw counter for telemetry.
    PT_REQUIRE(impl.exclusive_cadence_health.baseline_device_xrun_count == 0);

    // Reproduce the largest current field burst while delivering exactly 100
    // callbacks/s. Advance virtual time and the observer's synthetic wall
    // baseline without a real sleep.
    const auto runtime_window_ms = patchtray::exclusive_cadence_window_ms(
        patchtray::kExclusiveCadenceHealthConfig, 48'000.0, 480);
    device->increment_device_xrun_count(23);
    device->advance_virtual_time(
        std::chrono::milliseconds(runtime_window_ms));
    const auto now =
        static_cast<std::uint64_t>(juce::Time::currentTimeMillis());
    PT_REQUIRE(now >= runtime_window_ms);
    impl.exclusive_cadence_health.baseline_wall_ms =
        now - runtime_window_ms;
    impl.publish_telemetry();

    PT_REQUIRE(!impl.exclusive_cadence_health.fault_active);
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(!impl.reconnect_armed);
    PT_REQUIRE(impl.exclusive_cadence_cache.empty());

    const auto events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE,
                               "Disconnected"));
    const auto telemetry_it = std::find_if(
        events.begin(), events.end(), [](const Event& event) {
            return event.kind == patchtray::EVENT_TELEMETRY;
        });
    PT_REQUIRE(telemetry_it != events.end());
    const auto telemetry_json =
        juce::JSON::parse(juce::String(telemetry_it->message));
    const auto* telemetry_object = telemetry_json.getDynamicObject();
    PT_REQUIRE(telemetry_object != nullptr);
    PT_REQUIRE(static_cast<int>(
                   telemetry_object->getProperty("device_xrun_count")) == 23);

    impl.audio_callback.set_session_ready(false);
    impl.split_session->close();
    impl.split_session.reset();
    impl.audio_callback_registered.store(false, std::memory_order_release);
    impl.reconnect_device_identity = {};
}

void test_29_midi_callback_routing_and_bounded_recovery() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& callback = engine.impl_->audio_callback;
    GraphSnapshot graph;
    graph.max_block_size = 64;

    auto source = std::make_shared<MidiSourceHandle>("test-midi-input");
    NodeState midi_node;
    midi_node.id = "midi";
    midi_node.type = "midi_input";
    midi_node.kind = NodeKind::MidiInput;
    midi_node.midi_source = source;
    graph.nodes.push_back(std::move(midi_node));

    TestPlugin plugin;
    plugin.accepts_midi = true;
    NodeState plugin_node;
    plugin_node.id = "plugin";
    plugin_node.type = "plugin";
    plugin_node.kind = NodeKind::Plugin;
    plugin_node.num_inputs = 2;
    plugin_node.num_outputs = 2;
    plugin_node.plugin = &plugin;
    plugin_node.accepts_midi = true;
    graph.nodes.push_back(std::move(plugin_node));

    graph.incoming_routes.resize(2);
    graph.incoming_midi_routes.resize(2);
    graph.incoming_midi_routes[1].push_back(
        CompiledMidiRoute{0, 0, 0x0001u});
    graph.compiled_input_slots.resize(2);
    graph.midi_sources.push_back(source);
    graph.midi_source_index_by_node = {0, -1};
    auto source_buffer = std::make_unique<juce::MidiBuffer>();
    source_buffer->ensureSize(
        static_cast<int>(limits::kMidiSourceBufferBytes));
    graph.midi_source_buffers.push_back(std::move(source_buffer));
    for (int index = 0; index < 2; ++index) {
        graph.input_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(2, 64));
        graph.output_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(2, 64));
        auto work = std::make_unique<juce::MidiBuffer>();
        work->ensureSize(limits::midi_plugin_buffer_bytes(
            graph.incoming_midi_routes[static_cast<std::size_t>(index)].size()));
        graph.midi_work_buffers.push_back(std::move(work));
    }

    const auto process = [&] {
        callback.process_graph_for_test(
            graph, 64, patchtray::midi_monotonic_time_ns(), 0, 1000.0);
    };

    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::noteOn(1, 60, static_cast<juce::uint8>(100)));
    process();
    PT_REQUIRE(plugin.last_midi_events.load(std::memory_order_acquire) == 1);

    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::noteOn(2, 60, static_cast<juce::uint8>(100)));
    process();
    PT_REQUIRE(plugin.last_midi_events.load(std::memory_order_acquire) == 0);

    source->request_panic();
    process();
    PT_REQUIRE(plugin.last_midi_events.load(std::memory_order_acquire) == 3);

    for (std::size_t index = 0;
         index <= limits::kQueuedMidiPacketsPerSource; ++index) {
        source->handleIncomingMidiMessage(
            nullptr,
            juce::MidiMessage::noteOn(1, 60,
                                      static_cast<juce::uint8>(100)));
    }
    PT_REQUIRE(source->overflow_count() == 1);
    process();
    PT_REQUIRE(plugin.last_midi_events.load(std::memory_order_acquire) == 3);

    const std::uint8_t sysex_payload[]{0x01u, 0x02u, 0x03u, 0x04u};
    source->handleIncomingMidiMessage(
        nullptr,
        juce::MidiMessage::createSysExMessage(sysex_payload,
                                               sizeof(sysex_payload)));
    PT_REQUIRE(source->sysex_drop_count() == 1);

    // Native plug-ins are trusted executable code, but their returned MIDI is
    // still bounded at the host boundary. The buffer includes one rejection
    // guard beyond the accepted budget, so the first invalid boundary can be
    // observed without reallocating the host's callback storage.
    plugin.produces_midi = true;
    plugin.output_midi_events = static_cast<int>(
        limits::kMidiPluginOutputEventsPerBlock + 1);
    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::noteOn(
                     1, 61, static_cast<juce::uint8>(100)));
    process();
    PT_REQUIRE(graph.nodes[1].failed.load(std::memory_order_acquire));
    PT_REQUIRE(plugin.last_midi_storage_before.load(std::memory_order_acquire) !=
               0);
    PT_REQUIRE(plugin.last_midi_storage_before.load(std::memory_order_acquire) ==
               plugin.last_midi_storage_after.load(std::memory_order_acquire));

    // The host's maximum representation-safe JUCE event is much larger than
    // the normal short-message budget. Its payload plus six-byte record header
    // is exactly UINT16_MAX, so JUCE can step to a following event without its
    // stored stride wrapping. Both events must fit in the rejection guard and
    // normal output headroom without moving callback storage; host validation
    // then classifies the SysEx as unsupported.
    graph.nodes[1].failed.store(false, std::memory_order_release);
    plugin.output_midi_events = 0;
    plugin.output_midi_event_after_sysex = true;
    plugin.output_midi_sysex.assign(limits::kMidiMaximumMessageBytes, 0x01u);
    plugin.output_midi_sysex.front() = 0xf0u;
    plugin.output_midi_sysex.back() = 0xf7u;
    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::noteOn(
                     1, 62, static_cast<juce::uint8>(100)));
    process();
    PT_REQUIRE(graph.nodes[1].failed.load(std::memory_order_acquire));
    PT_REQUIRE(plugin.last_midi_storage_before.load(std::memory_order_acquire) !=
               0);
    PT_REQUIRE(plugin.last_midi_storage_before.load(std::memory_order_acquire) ==
               plugin.last_midi_storage_after.load(std::memory_order_acquire));

    // Several graph nodes may intentionally share one physical source. Each
    // route fans the shared buffer out independently. Preserve that full
    // 32-route replay, pin its exact fixed-stream work ceiling, and prove the
    // direct raw append stayed inside the graph's control-thread reservation.
    graph.nodes[1].failed.store(false, std::memory_order_release);
    graph.incoming_midi_routes[1].resize(
        limits::kMidiInputNodes, CompiledMidiRoute{0, 0, 0x0001u});
    graph.midi_work_buffers[1]->ensureSize(
        limits::midi_plugin_buffer_bytes(limits::kMidiInputNodes));
    const auto reserved_work_storage = reinterpret_cast<std::uintptr_t>(
        graph.midi_work_buffers[1]->data.begin());
    plugin.output_midi_event_after_sysex = false;
    plugin.output_midi_sysex.clear();
    for (std::size_t index = 0;
         index < limits::kMidiEventsPerSourcePerBlock; ++index) {
        source->handleIncomingMidiMessage(
            nullptr, juce::MidiMessage::noteOn(
                         1, 63, static_cast<juce::uint8>(100)));
    }
    process();
    PT_REQUIRE(!graph.nodes[1].failed.load(std::memory_order_acquire));
    PT_REQUIRE(plugin.last_midi_events.load(std::memory_order_acquire) ==
               static_cast<int>(limits::kMidiMaximumFanInEventsPerPluginBlock));
    PT_REQUIRE(callback.midi_fan_in_events_for_test_ ==
               limits::kMidiMaximumFanInEventsPerPluginBlock);
    PT_REQUIRE(callback.midi_fan_in_cursor_inspections_for_test_ ==
               limits::kMidiMaximumFanInCursorInspectionsPerPluginBlock);
    PT_REQUIRE(reinterpret_cast<std::uintptr_t>(
                   graph.midi_work_buffers[1]->data.begin()) ==
               reserved_work_storage);
    PT_REQUIRE(plugin.last_midi_storage_before.load(std::memory_order_acquire) ==
               reserved_work_storage + limits::kMidiBufferMetadataBytes);
    PT_REQUIRE(plugin.last_midi_storage_before.load(std::memory_order_acquire) ==
               plugin.last_midi_storage_after.load(std::memory_order_acquire));

    // Build a raw source sequence that JUCE can iterate but must never copy
    // into another MidiBuffer: 65,535 payload bytes would make JUCE's stored
    // payload+header stride wrap before the following short event. The host
    // rejects the first record before insertion and fails the target plug-in.
    graph.nodes[1].failed.store(false, std::memory_order_release);
    graph.incoming_midi_routes[1].assign(1,
        CompiledMidiRoute{0, 0, 0xffffu});
    graph.midi_sources.clear();  // retain the hand-built source buffer below
    auto& malformed_source = *graph.midi_source_buffers[0];
    malformed_source.clear();
    const auto append_raw_record = [](juce::MidiBuffer& buffer,
                                      const std::uint8_t* data,
                                      std::uint16_t size,
                                      int sample_position) {
        const auto old_size = buffer.data.size();
        const auto record_size = static_cast<int>(size) +
                                 static_cast<int>(limits::kMidiBufferMetadataBytes);
        buffer.data.insertMultiple(old_size, 0, record_size);
        auto* destination = buffer.data.begin() + old_size;
        juce::writeUnaligned<std::int32_t>(destination, sample_position);
        destination += sizeof(std::int32_t);
        juce::writeUnaligned<std::uint16_t>(destination, size);
        destination += sizeof(std::uint16_t);
        std::memcpy(destination, data, size);
    };
    std::vector<std::uint8_t> oversized_sysex(
        std::numeric_limits<std::uint16_t>::max(), 0x01u);
    oversized_sysex.front() = 0xf0u;
    oversized_sysex.back() = 0xf7u;
    append_raw_record(malformed_source, oversized_sysex.data(),
                      std::numeric_limits<std::uint16_t>::max(), 0);
    const std::uint8_t following_note[]{0x90u, 64u, 100u};
    append_raw_record(malformed_source, following_note,
                      static_cast<std::uint16_t>(sizeof(following_note)), 1);
    const auto calls_before_malformed =
        plugin.process_calls.load(std::memory_order_acquire);
    process();
    PT_REQUIRE(graph.nodes[1].failed.load(std::memory_order_acquire));
    PT_REQUIRE(plugin.process_calls.load(std::memory_order_acquire) ==
               calls_before_malformed);
    PT_REQUIRE(callback.midi_fan_in_events_for_test_ == 0);
    PT_REQUIRE(graph.midi_work_buffers[1]->isEmpty());
}

void test_midi_registry_retries_transient_errors() {
    int attempts = 0;
    patchtray::MidiDeviceRegistry registry(
        patchtray::MidiDeviceRegistry::TestBackend{
            [] {
                return std::vector<patchtray::MidiInputDescriptor>{
                    {"retry-device", "Retry Device"}};
            },
            [&](const std::string& identifier, MidiSourceHandle&) {
                PT_REQUIRE(identifier == "retry-device");
                ++attempts;
                if (attempts == 1) {
                    throw std::runtime_error("transient start failure");
                }
                return attempts >= 3;
            }});

    registry.set_required_sources(
        {{"retry-device", "Retry Device", {"midi-node"}}});
    const auto revision = registry.catalog_revision();
    const auto source = registry.source_for("retry-device");
    PT_REQUIRE(source != nullptr);
    PT_REQUIRE(revision == 1);
    PT_REQUIRE(attempts == 1);
    PT_REQUIRE(source->state() == patchtray::MidiSourceState::Error);

    // The unchanged catalog no longer suppresses a transient open/start
    // retry. Each refresh performs at most one attempt; an Error->Error retry
    // does not request redundant state publication.
    PT_REQUIRE(!registry.refresh());
    PT_REQUIRE(registry.catalog_revision() == revision);
    PT_REQUIRE(attempts == 2);
    PT_REQUIRE(source->state() == patchtray::MidiSourceState::Error);

    // Recovery is a source-state change even though catalog identity and
    // revision stayed fixed, so the control loop receives true and publishes
    // EVENT_MIDI_SOURCE_STATE.
    PT_REQUIRE(registry.refresh());
    PT_REQUIRE(registry.catalog_revision() == revision);
    PT_REQUIRE(attempts == 3);
    PT_REQUIRE(source->state() == patchtray::MidiSourceState::Connected);
    PT_REQUIRE(registry.source_states_json().find("\"state\": \"connected\"") !=
               std::string::npos);

    PT_REQUIRE(!registry.refresh());
    PT_REQUIRE(attempts == 3);
}

void test_midi_control_tap_isolated_from_routing_panic() {
    MidiSourceHandle source("control-only");
    source.set_routing_armed(false);
    source.set_control_tap_armed(true);

    for (std::size_t index = 0;
         index <= limits::kMidiControlTapPacketsPerSource; ++index) {
        source.handleIncomingMidiMessage(nullptr,
                                         juce::MidiMessage::midiClock());
    }
    patchtray::MidiPacket packet;
    PT_REQUIRE(!source.control_peek(packet));
    PT_REQUIRE(source.control_overflow_count() == 0);

    for (std::size_t index = 0;
         index <= limits::kMidiControlTapPacketsPerSource; ++index) {
        source.handleIncomingMidiMessage(
            nullptr, juce::MidiMessage::controllerEvent(1, 74, 127));
    }
    PT_REQUIRE(source.control_overflow_count() == 1);
    PT_REQUIRE(source.overflow_count() == 0);
    PT_REQUIRE(!source.consume_panic_request());

    std::size_t tapped = 0;
    while (source.control_peek(packet)) {
        source.control_pop();
        ++tapped;
    }
    PT_REQUIRE(tapped == limits::kMidiControlTapPacketsPerSource);

    source.set_control_tap_armed(false);
    source.set_routing_armed(true);
    source.handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::noteOn(
                     1, 60, static_cast<juce::uint8>(100)));
    PT_REQUIRE(source.peek(packet));
    PT_REQUIRE(!source.control_peek(packet));
}

class TestMidiControlSink final : public patchtray::MidiControlSink {
public:
    patchtray::MidiControlTargetState resolve_midi_control_target(
        const patchtray::CompiledMidiControlBinding& binding) override {
        patchtray::MidiControlTargetState state;
        state.available = target_available;
        if (!target_available) {
            state.error_code = "BIND_PARAM_NOT_ELIGIBLE";
            return state;
        }
        state.continuous = binding.continuous;
        state.normalized_value = current;
        state.boolean_value = action_current;
        return state;
    }

    void dispatch_midi_control_parameter(
        const patchtray::CompiledMidiControlBinding&, double value) override {
        parameters.push_back(value);
        current = value;
    }

    void dispatch_midi_runtime_control(
        const patchtray::CompiledMidiControlBinding&, bool value) override {
        actions.push_back(value);
        action_current = value;
    }

    void emit_midi_control_event(std::uint32_t kind,
                                 std::string payload) override {
        events.emplace_back(kind, std::move(payload));
    }

    double current{0.5};
    bool action_current{};
    bool target_available{true};
    std::vector<double> parameters;
    std::vector<bool> actions;
    std::vector<std::pair<std::uint32_t, std::string>> events;
};

void test_midi_control_transform_edges_and_learn_lifecycle() {
    patchtray::MidiDeviceRegistry registry(
        patchtray::MidiDeviceRegistry::TestBackend{
            [] {
                return std::vector<patchtray::MidiInputDescriptor>{
                    {"controller-1", "Controller One"}};
            },
            [](const std::string&, MidiSourceHandle&) { return true; }});
    PT_REQUIRE(registry.refresh());

    patchtray::MidiControlEngine control;
    TestMidiControlSink sink;
    sink.target_available = false;
    control.apply_bindings(
        R"({"bindings":[{"id":"absolute","enabled":true,"source":{"device_identifier":"controller-1","protocol":"midi1","device_name":"Controller One"},"match":{"channel":1,"message":{"kind":"cc","number":74}},"transform":{"mode":"absolute","pickup":false,"invert":true,"min":0.2,"max":0.8,"sensitivity":1.0},"target":{"type":"node_param","node_id":"plugin-1","param_id":3}}]})",
        registry, sink);
    PT_REQUIRE(std::any_of(sink.events.begin(), sink.events.end(),
                           [](const auto& event) {
                               return event.first ==
                                          patchtray::EVENT_MIDI_CONTROL_STATE &&
                                      event.second.find(
                                          "BIND_PARAM_NOT_ELIGIBLE") !=
                                          std::string::npos;
                           }));
    sink.events.clear();
    sink.target_available = true;
    control.mark_targets_dirty();
    control.process(registry, sink);
    PT_REQUIRE(std::any_of(sink.events.begin(), sink.events.end(),
                           [](const auto& event) {
                               return event.first ==
                                          patchtray::EVENT_MIDI_CONTROL_STATE &&
                                      event.second.find("error_code") ==
                                          std::string::npos;
                           }));
    const auto source = registry.source_for("controller-1");
    PT_REQUIRE(source != nullptr);
    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::controllerEvent(1, 74, 127));
    control.process(registry, sink);
    PT_REQUIRE(sink.parameters.size() == 1);
    PT_REQUIRE(std::abs(sink.parameters.back() - 0.2) < 1.0e-9);

    sink.actions.clear();
    control.apply_bindings(
        R"({"bindings":[{"id":"toggle","enabled":true,"source":{"device_identifier":"controller-1","protocol":"midi1","device_name":"Controller One"},"match":{"channel":1,"message":{"kind":"cc","number":75}},"transform":{"behavior":"toggle"},"target":{"type":"node_action","node_id":"plugin-1","action":"bypass"}}]})",
        registry, sink);
    for (const int value : {64, 100, 31, 64}) {
        source->handleIncomingMidiMessage(
            nullptr, juce::MidiMessage::controllerEvent(1, 75, value));
    }
    control.process(registry, sink);
    PT_REQUIRE(sink.actions == std::vector<bool>({true, false}));

    const auto started = patchtray::MidiControlEngine::Clock::now();
    const auto token = control.start_learn("{}", registry, sink, started);
    PT_REQUIRE(token != 0);
    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::controllerEvent(2, 21, 99));
    control.process(registry, sink, started);
    PT_REQUIRE(std::any_of(sink.events.begin(), sink.events.end(),
                          [](const auto& event) {
                              return event.first ==
                                         patchtray::EVENT_MIDI_LEARN_CANDIDATE &&
                                     event.second.find("\"settled\": false") !=
                                         std::string::npos;
                          }));
    control.process(registry, sink, started + 399ms);
    PT_REQUIRE(control.learn_active());
    control.process(registry, sink, started + 400ms);
    PT_REQUIRE(std::any_of(sink.events.begin(), sink.events.end(),
                          [](const auto& event) {
                              return event.first ==
                                         patchtray::EVENT_MIDI_LEARN_SESSION &&
                                     event.second.find("confirming") !=
                                         std::string::npos;
                          }));

    control.cancel_learn(
        "{\"token\":" + std::to_string(token + 1) + "}", registry, sink);
    PT_REQUIRE(control.learn_active());
    control.cancel_learn(
        "{\"token\":" + std::to_string(token) + "}", registry, sink);
    PT_REQUIRE(!control.learn_active());

    const auto expiry_start = started + 1s;
    control.start_learn("{}", registry, sink, expiry_start);
    control.process(registry, sink, expiry_start + 60s);
    PT_REQUIRE(!control.learn_active());
    PT_REQUIRE(std::any_of(sink.events.begin(), sink.events.end(),
                          [](const auto& event) {
                              return event.first ==
                                         patchtray::EVENT_MIDI_LEARN_SESSION &&
                                     event.second.find("expired") !=
                                         std::string::npos;
                          }));
}

void test_midi_control_pickup_meets_a_value_outside_its_range() {
    struct Case {
        double current;  // where the parameter is, outside 0.25 to 0.5
        bool invert;
        int start;  // what the control sends first
        int end;    // and where it takes over
        double taken;
    };
    for (const auto& item : {Case{0.9, false, 0, 127, 0.5},
                             Case{0.1, false, 127, 0, 0.25},
                             Case{0.9, true, 127, 0, 0.5},
                             Case{0.1, true, 0, 127, 0.25}}) {
        patchtray::MidiDeviceRegistry registry(
            patchtray::MidiDeviceRegistry::TestBackend{
                [] {
                    return std::vector<patchtray::MidiInputDescriptor>{
                        {"controller-1", "Controller One"}};
                },
                [](const std::string&, MidiSourceHandle&) { return true; }});
        PT_REQUIRE(registry.refresh());
        patchtray::MidiControlEngine control;
        TestMidiControlSink sink;
        sink.current = item.current;
        control.apply_bindings(
            std::string{
                R"({"bindings":[{"id":"ranged","enabled":true,"source":{"device_identifier":"controller-1","protocol":"midi1","device_name":"Controller One"},"match":{"channel":1,"message":{"kind":"cc","number":74}},"transform":{"mode":"absolute","pickup":true,"invert":)"} +
                (item.invert ? "true" : "false") +
                R"(,"min":0.25,"max":0.5,"sensitivity":1.0},"target":{"type":"node_param","node_id":"plugin-1","param_id":3}}]})",
            registry, sink);
        const auto source = registry.source_for("controller-1");
        PT_REQUIRE(source != nullptr);
        const auto turn = [&](int value) {
            source->handleIncomingMidiMessage(
                nullptr, juce::MidiMessage::controllerEvent(1, 74, value));
            control.process(registry, sink);
        };
        turn(item.start);
        turn(64);
        PT_REQUIRE(sink.parameters.empty());
        turn(item.end);
        PT_REQUIRE(sink.parameters.size() == 1);
        PT_REQUIRE(std::abs(sink.parameters.back() - item.taken) < 1.0e-9);
        // It has taken over and does not wait again on the way back.
        turn(64);
        PT_REQUIRE(sink.parameters.size() == 2);
        PT_REQUIRE(sink.parameters.back() > 0.25 &&
                   sink.parameters.back() < 0.5);
    }
}

void test_midi_control_parameter_pickup_uses_live_closed_editor_value() {
    constexpr std::uint32_t parameter_id = 0xf1234567u;
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* plugin_raw = nullptr;
    auto plugin = make_plugin_handle("test://midi-control-param", plugin_raw);
    auto* parameter = plugin_raw->add_test_parameter(
        1, 0.91f, "opaque-vst3-threshold-id");
    auto* cc21_parameter = plugin_raw->add_test_parameter(
        1328372421u, 0.25f);
    auto* cc22_parameter = plugin_raw->add_test_parameter(
        1902626702u, 0.40f);

    ParamDescriptor descriptor;
    descriptor.id = parameter_id;
    descriptor.title = "VAD Threshold";
    descriptor.currentValueNormalized = 0.10;
    descriptor.flags = patchtray::vst3_param_flags::kCanAutomate;
    descriptor.widgetType = patchtray::WidgetType::Knob;
    descriptor.isCurated = false;
    plugin->param_descriptors.add(descriptor);
    descriptor.id = 1902626702u;
    descriptor.title = "VAD Grace Period";
    descriptor.currentValueNormalized = 0.40;
    descriptor.isCurated = true;
    plugin->param_descriptors.add(descriptor);
    descriptor.id = 1328372421u;
    descriptor.title = "VAD Threshold";
    descriptor.currentValueNormalized = 0.25;
    plugin->param_descriptors.add(descriptor);
    plugin->last_param_values = {0.10, 0.40, 0.25};
    plugin->non_meter_parameter_indices = {0, 1, 2};
    plugin->parameter_catalog_ready = true;
    impl.refresh_parameter_processor_indices_locked(*plugin);
    PT_REQUIRE(plugin->param_descriptors[0].processorIndex == 0);
    PT_REQUIRE(plugin->param_descriptors[1].processorIndex == 2);
    PT_REQUIRE(plugin->param_descriptors[2].processorIndex == 1);
    impl.plugin_cache.emplace("rnnoise", PluginCacheEntry{plugin});

    auto graph = std::make_unique<GraphSnapshot>();
    graph->node_index.emplace("rnnoise", 0);
    graph->nodes.push_back(
        make_node("rnnoise", NodeKind::Plugin, 2, 2, plugin_raw));
    graph->nodes.back().assigned_param_ids[0] = parameter_id;
    graph->nodes.back().assigned_param_count = 1;
    graph->incoming_midi_routes.resize(1);
    graph->incoming_midi_routes[0].push_back(
        CompiledMidiRoute{0, 0, 0xffffu});
    impl.active_graph = std::move(graph);
    impl.refresh_all_closed_editor_parameter_indices_locked();

    // Closed-node polling first refreshes pickup's authority from the actual
    // processor value changed outside the host-control dispatch path.
    impl.poll_plugin_parameters();
    auto events = drain_events(engine);
    PT_REQUIRE(std::abs(plugin->last_param_values[0] - 0.91) < 1.0e-5);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_PARAMETER_CHANGED,
                              "\"param_id\": 4045620583"));

    patchtray::MidiDeviceRegistry registry(
        patchtray::MidiDeviceRegistry::TestBackend{
            [] {
                return std::vector<patchtray::MidiInputDescriptor>{
                    {"controller-1", "Controller One"}};
            },
            [](const std::string&, MidiSourceHandle&) { return true; }});
    PT_REQUIRE(registry.refresh());
    patchtray::MidiControlEngine control;
    class EngineSink final : public patchtray::MidiControlSink {
    public:
        explicit EngineSink(AudioEngine::Impl& implementation)
            : implementation_(implementation) {}
        patchtray::MidiControlTargetState resolve_midi_control_target(
            const patchtray::CompiledMidiControlBinding& binding) override {
            return implementation_.resolve_midi_control_target(binding);
        }
        void dispatch_midi_control_parameter(
            const patchtray::CompiledMidiControlBinding& binding,
            double value) override {
            implementation_.dispatch_midi_control_parameter(binding, value);
        }
        void dispatch_midi_runtime_control(
            const patchtray::CompiledMidiControlBinding& binding,
            bool value) override {
            implementation_.dispatch_midi_runtime_control(binding, value);
        }
        void emit_midi_control_event(std::uint32_t kind,
                                     std::string payload) override {
            implementation_.emit_midi_control_event(kind, std::move(payload));
        }

    private:
        AudioEngine::Impl& implementation_;
    } sink{impl};
    const auto binding_payload = [](bool pickup) {
        return std::string{
            R"({"bindings":[{"id":"threshold","enabled":true,"source":{"device_identifier":"controller-1","protocol":"midi1","device_name":"Controller One"},"match":{"channel":1,"message":{"kind":"cc","number":21}},"transform":{"mode":"absolute","pickup":)"} +
            (pickup ? "true" : "false") +
            R"(,"invert":false,"min":0.0,"max":1.0,"sensitivity":1.0},"target":{"type":"node_param","node_id":"rnnoise","param_id":4045620583}}]})";
    };
    control.apply_bindings(binding_payload(true), registry, sink);
    auto source = registry.source_for("controller-1");
    PT_REQUIRE(source != nullptr);
    drain_events(engine);

    const auto send = [&](int value) {
        source->handleIncomingMidiMessage(
            nullptr, juce::MidiMessage::controllerEvent(1, 21, value));
        control.process(registry, sink);
    };
    send(20);
    send(100);
    PT_REQUIRE(std::abs(parameter->getValue() - 0.91f) < 1.0e-5f);
    events = drain_events(engine);
    const auto activity = std::find_if(
        events.rbegin(), events.rend(), [](const Event& event) {
            return event.kind == patchtray::EVENT_MIDI_CONTROL_ACTIVITY;
        });
    PT_REQUIRE(activity != events.rend());
    const auto activity_json = juce::JSON::parse(juce::String::fromUTF8(
        activity->message.data(), static_cast<int>(activity->message.size())));
    const auto* activity_object = activity_json.getDynamicObject();
    PT_REQUIRE(activity_object != nullptr);
    PT_REQUIRE(static_cast<juce::int64>(
                   activity_object->getProperty("matched_count")) == 1);
    PT_REQUIRE(static_cast<juce::int64>(
                   activity_object->getProperty("pickup_wait_count")) == 1);
    PT_REQUIRE(activity_object->getProperty("binding_id").toString() ==
               "threshold");
    PT_REQUIRE(std::abs(static_cast<double>(
                            activity_object->getProperty("controller_norm")) -
                        100.0 / 127.0) <
               1.0e-6);
    PT_REQUIRE(std::abs(static_cast<double>(
                            activity_object->getProperty("target_norm")) -
                        0.91) <
               1.0e-5);
    send(116);  // 116/127 crosses the live 0.91 pickup target.
    PT_REQUIRE(std::abs(parameter->getValue() - 116.0f / 127.0f) < 1.0e-5f);
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_PARAMETER_CHANGED,
                              "\"param_id\": 4045620583"));
    const auto acquired_activity = std::find_if(
        events.rbegin(), events.rend(), [](const Event& event) {
            return event.kind == patchtray::EVENT_MIDI_CONTROL_ACTIVITY;
        });
    PT_REQUIRE(acquired_activity != events.rend());
    const auto acquired_json = juce::JSON::parse(juce::String::fromUTF8(
        acquired_activity->message.data(),
        static_cast<int>(acquired_activity->message.size())));
    const auto* acquired_object = acquired_json.getDynamicObject();
    PT_REQUIRE(acquired_object != nullptr);
    PT_REQUIRE(static_cast<juce::int64>(
                   acquired_object->getProperty("pickup_wait_count")) == 0);
    PT_REQUIRE(acquired_object->getProperty("binding_id").toString() ==
               "threshold");

    // Reapplying resets pickup state; disabling pickup must dispatch the first
    // matched value immediately through the same opaque-ParamID mapping.
    control.apply_bindings(binding_payload(false), registry, sink);
    source = registry.source_for("controller-1");
    PT_REQUIRE(source != nullptr);
    send(32);
    PT_REQUIRE(std::abs(parameter->getValue() - 32.0f / 127.0f) < 1.0e-5f);

    // Controller descriptor order may differ from JUCE's flattened processor
    // order. Exact CC22 matching plus pickup must update Grace Period
    // (processor slot 2), not the descriptor-index-matched CC21 parameter in
    // slot 1.
    control.apply_bindings(
        R"({"bindings":[{"id":"grace","enabled":true,"source":{"device_identifier":"controller-1","protocol":"midi1","device_name":"Controller One"},"match":{"channel":1,"message":{"kind":"cc","number":22}},"transform":{"mode":"absolute","pickup":true,"invert":false,"min":0.0,"max":1.0,"sensitivity":1.0},"target":{"type":"node_param","node_id":"rnnoise","param_id":1902626702}}]})",
        registry, sink);
    source = registry.source_for("controller-1");
    PT_REQUIRE(source != nullptr);
    drain_events(engine);
    PT_REQUIRE(std::abs(plugin->last_param_values[1] - 0.40) < 1.0e-5);
    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::controllerEvent(1, 22, 10));
    control.process(registry, sink);
    PT_REQUIRE(std::abs(cc22_parameter->getValue() - 0.40f) < 1.0e-5f);
    source->handleIncomingMidiMessage(
        nullptr, juce::MidiMessage::controllerEvent(1, 22, 60));
    control.process(registry, sink);
    PT_REQUIRE(std::abs(cc22_parameter->getValue() - 60.0f / 127.0f) <
               1.0e-5f);
    PT_REQUIRE(std::abs(cc21_parameter->getValue() - 0.25f) < 1.0e-5f);
    PT_REQUIRE(std::abs(plugin->last_param_values[1] - 60.0 / 127.0) <
               1.0e-5);
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_PARAMETER_CHANGED,
                              "\"param_id\": 1902626702"));
}

void test_30_midi_graph_rejects_capabilities_and_invalid_filters() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());

    const std::string incompatible = R"({
        "schema_version":3,
        "nodes":[
          {"id":"m","type":"midi_input","midi_binding":{"identifier":"missing-test-device","name":"Test MIDI","protocol":"midi1"}},
          {"id":"p","type":"plugin","path":"fake://no-midi","num_inputs":2,"num_outputs":2}
        ],
        "connections":[{"kind":"midi","source":"m","target":"p"}]
    })";
    impl.set_graph(incompatible);
    auto events = drain_events(engine);
    PT_REQUIRE(!impl.last_graph_apply_succeeded);
    PT_REQUIRE(impl.last_graph_error_code == "MIDI-03");
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, "[MIDI-03]"));

    const std::string invalid_filter = R"({
        "schema_version":3,
        "nodes":[
          {"id":"m","type":"midi_input","midi_binding":{"identifier":"missing-test-device","name":"Test MIDI","protocol":"midi1"}},
          {"id":"p","type":"plugin","path":"fake://no-midi","num_inputs":2,"num_outputs":2}
        ],
        "connections":[{"kind":"midi","source":"m","target":"p","filter":{"channels":[17]}}]
    })";
    impl.set_graph(invalid_filter);
    events = drain_events(engine);
    PT_REQUIRE(!impl.last_graph_apply_succeeded);
    PT_REQUIRE(impl.last_graph_error_code == "MIDI-04");
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, "[MIDI-04]"));
}

void test_31_curation_is_deterministic_and_bounded() {
    using namespace patchtray::vst3_param_flags;
    juce::Array<ParamDescriptor> descriptors;
    const auto add = [&](std::uint32_t id, const juce::String& title,
                         std::uint32_t flags, std::uint32_t unit_id) {
        ParamDescriptor descriptor;
        descriptor.id = id;
        descriptor.title = title;
        descriptor.flags = flags;
        descriptor.unitId = unit_id;
        descriptor.widgetType = patchtray::widgetTypeFromMetadata(flags, 0, {});
        descriptors.add(std::move(descriptor));
    };

    // Excluded categories: flags-based and title-based.
    add(1, "Hidden Param", kIsHidden, 1);
    add(2, "Meter Out", kIsReadOnly, 1);
    add(3, "Bypass", kIsBypass, 1);
    add(4, "Program Select", kIsProgramChange, 1);
    add(5, "Master Bypass", 0, 1);  // bypass-by-title
    add(6, "MIDI CC 74", 0, 1);     // MIDI/CC helper title
    add(7, "CC#10", 0, 1);          // MIDI/CC helper title
    add(8, "MIDI Learn", 0, 1);     // MIDI/CC helper title

    // 16 boosted common names across units 1..8.
    static const char* const kBoosted[] = {
        "macro", "gain", "output", "mix", "drive", "cutoff", "frequency",
        "resonance", "threshold", "ratio", "attack", "decay", "sustain",
        "release", "volume", "pan"};
    std::uint32_t id = 100;
    int index = 0;
    for (const char* name : kBoosted) {
        add(id++, name, kCanAutomate, static_cast<std::uint32_t>(index % 8 + 1));
        ++index;
    }
    // 26 plain automatable params, units 1..8 round-robin → 42 eligible.
    for (int i = 0; i < 26; ++i) {
        add(id++, "Plain " + juce::String(i), kCanAutomate,
            static_cast<std::uint32_t>(i % 8 + 1));
    }
    PT_REQUIRE(descriptors.size() == 50);

    std::vector<std::uint32_t> original_ids;
    original_ids.reserve(static_cast<std::size_t>(descriptors.size()));
    for (int i = 0; i < descriptors.size(); ++i) {
        original_ids.push_back(descriptors[i].id);
    }

    patchtray::curateParameterDescriptors(descriptors);

    // The descriptor array is never reordered.
    for (int i = 0; i < descriptors.size(); ++i) {
        PT_REQUIRE(descriptors[i].id == original_ids[static_cast<std::size_t>(i)]);
    }

    // Exactly 30 curated from 42 eligible.
    int curated = 0;
    std::unordered_set<std::uint32_t> curated_ids;
    for (const auto& d : descriptors) {
        if (d.isCurated) {
            ++curated;
            curated_ids.insert(d.id);
        }
    }
    PT_REQUIRE(curated == patchtray::kMaxCuratedParameters);

    // Excluded categories never appear among the curated ids.
    for (std::uint32_t excluded = 1; excluded <= 8; ++excluded) {
        PT_REQUIRE(curated_ids.find(excluded) == curated_ids.end());
    }
    // Every boosted common name is curated (ids 100..115).
    for (std::uint32_t boosted = 100; boosted < 116; ++boosted) {
        PT_REQUIRE(curated_ids.find(boosted) != curated_ids.end());
    }
    // Unit diversity: each of units 1..8 contributes at least one curated item.
    for (std::uint32_t unit = 1; unit <= 8; ++unit) {
        const bool has_unit = std::any_of(
            descriptors.begin(), descriptors.end(),
            [unit](const ParamDescriptor& d) {
                return d.isCurated && d.unitId == unit;
            });
        PT_REQUIRE(has_unit);
    }

    // Deterministic: a fresh copy produces the identical curated set.
    auto copy = descriptors;
    patchtray::curateParameterDescriptors(copy);
    std::unordered_set<std::uint32_t> copy_curated;
    for (const auto& d : copy) {
        if (d.isCurated) copy_curated.insert(d.id);
    }
    PT_REQUIRE(copy_curated == curated_ids);
}

void test_32_hydration_budget_and_manual_request() {
    using namespace patchtray::vst3_param_flags;

    // Part 1: JUCE fallback path (no VST3 controller) — the hydration budget
    // is the curated top-N plus manually requested IDs, never everything.
    TestPlugin plugin;
    for (std::uint32_t i = 1; i <= 40; ++i) {
        plugin.add_test_parameter(i, 0.5f);
    }
    const auto descriptors = patchtray::discoverParameters(&plugin, {36});
    PT_REQUIRE(descriptors.size() == 40);
    // Stable IDs and exact parameter order preserved.
    for (int i = 0; i < 40; ++i) {
        PT_REQUIRE(descriptors[i].id == static_cast<std::uint32_t>(i + 1));
    }
    int curated = 0;
    int hydrated = 0;
    for (const auto& d : descriptors) {
        if (d.isCurated) ++curated;
        if (d.isHydrated) ++hydrated;
    }
    PT_REQUIRE(curated == patchtray::kMaxCuratedParameters);
    // All descriptors tie on score, so the lowest 30 indices are curated...
    for (int i = 0; i < 30; ++i) PT_REQUIRE(descriptors[i].isCurated);
    for (int i = 30; i < 40; ++i) PT_REQUIRE(!descriptors[i].isCurated);
    // ...and exactly 30 auto-hydrated plus the one manual id (36, index 35).
    PT_REQUIRE(hydrated == patchtray::kMaxCuratedParameters + 1);
    PT_REQUIRE(!descriptors[35].isCurated);
    PT_REQUIRE(descriptors[35].isHydrated);
    PT_REQUIRE(!descriptors[33].isHydrated);
    // Non-selected descriptors keep safe basic defaults: empty plain text.
    PT_REQUIRE(descriptors[33].currentValuePlain.isEmpty());

    // The basic catalog alone never hydrates anything.
    const auto basic = patchtray::discoverParameterCatalog(&plugin);
    PT_REQUIRE(basic.size() == 40);
    PT_REQUIRE(std::none_of(basic.begin(), basic.end(), [](const ParamDescriptor& d) {
        return d.isHydrated;
    }));

    // Part 2: already-hydrated and unknown IDs are no-ops.
    auto mutable_copy = descriptors;
    const auto already = patchtray::hydrateParameterDescriptors(
        &plugin, mutable_copy, {1, 36});
    PT_REQUIRE(already.empty());
    const auto unknown = patchtray::hydrateParameterDescriptors(
        &plugin, mutable_copy, {99999u});
    PT_REQUIRE(unknown.empty());
    int still_hydrated = 0;
    for (const auto& d : mutable_copy) {
        if (d.isHydrated) ++still_hydrated;
    }
    PT_REQUIRE(still_hydrated == patchtray::kMaxCuratedParameters + 1);

    // Part 3: VST3 controller path — the basic pass must NOT enumerate
    // options; hydration of a curated id performs the expensive detail work.
    FakeCatalogController controller;
    controller.add_parameter({10, kCanAutomate, 2, 3, "Gain", "Gain", "dB"});
    controller.add_parameter({11, kCanAutomate, 0, 3, "Aux 1", "Aux 1", ""});
    FakeComponent component(controller);
    FakeVST3Client client(component);
    TestPlugin vst_plugin(&client);
    vst_plugin.add_test_parameter(10, 0.5f);
    vst_plugin.add_test_parameter(11, 0.25f);

    auto catalog = patchtray::discoverParameterCatalog(&vst_plugin);
    PT_REQUIRE(catalog.size() == 2);
    // Metadata-derived widget type is present...
    PT_REQUIRE(catalog[0].widgetType == patchtray::WidgetType::Segmented);
    // ...but no expensive detail work happened in the basic pass.
    PT_REQUIRE(catalog[0].discreteOptions.isEmpty());
    PT_REQUIRE(catalog[0].currentValuePlain.isEmpty());
    PT_REQUIRE(!catalog[0].isHydrated);
    PT_REQUIRE(!catalog[1].isHydrated);

    patchtray::curateParameterDescriptors(catalog);
    PT_REQUIRE(catalog[0].isCurated);  // boosted "Gain"
    PT_REQUIRE(catalog[1].isCurated);  // only 2 eligible → both curated

    const auto hydrated_ids = patchtray::hydrateParameterDescriptors(
        &vst_plugin, catalog, {catalog[0].id});
    PT_REQUIRE(hydrated_ids == (std::vector<std::uint32_t>{10}));
    PT_REQUIRE(catalog[0].isHydrated);
    PT_REQUIRE(!catalog[1].isHydrated);
    // Discrete options were enumerated for the hydrated descriptor only.
    PT_REQUIRE(catalog[0].discreteOptions.size() == 3);
    PT_REQUIRE(catalog[1].discreteOptions.isEmpty());
    // Its text is the plug-in's own, not a number.
    PT_REQUIRE(catalog[0].currentValuePlain == "opt:10:0.500000");
    PT_REQUIRE(catalog[0].plainMinimum == "opt:10:0.000000");
    PT_REQUIRE(catalog[0].plainMaximum == "opt:10:1.000000");
    PT_REQUIRE(catalog[1].currentValuePlain.isEmpty());

    // Part 4: the largest accepted discrete domain enumerates exactly the
    // bounded option count. INT_MAX and negative hostile stepCount metadata
    // normalize to continuous controls, so stepCount + 1 cannot overflow and
    // hydration performs only the fixed lying-discrete probe.
    FakeCatalogController hostile_steps;
    hostile_steps.add_parameter(
        {20, kCanAutomate,
         static_cast<std::int32_t>(limits::kPluginDiscreteOptions - 1u),
         1, "Boundary", "Boundary", ""});
    hostile_steps.add_parameter(
        {21, kCanAutomate, std::numeric_limits<std::int32_t>::max(),
         1, "Overflow", "Overflow", ""});
    hostile_steps.add_parameter(
        {22, kCanAutomate, -1, 1, "Negative", "Negative", ""});
    FakeComponent hostile_component(hostile_steps);
    FakeVST3Client hostile_client(hostile_component);
    TestPlugin hostile_plugin(&hostile_client);
    hostile_plugin.add_test_parameter(20, 0.25f);
    hostile_plugin.add_test_parameter(21, 0.5f);
    hostile_plugin.add_test_parameter(22, 0.75f);
    auto hostile_catalog =
        patchtray::discoverParameterCatalog(&hostile_plugin);
    PT_REQUIRE(hostile_catalog.size() == 3);
    PT_REQUIRE(hostile_catalog[0].stepCount ==
               static_cast<std::int32_t>(
                   limits::kPluginDiscreteOptions - 1u));
    PT_REQUIRE(hostile_catalog[1].stepCount == 0);
    PT_REQUIRE(hostile_catalog[2].stepCount == 0);
    PT_REQUIRE(patchtray::widgetTypeFromMetadata(
                   0, std::numeric_limits<std::int32_t>::max(), {}) ==
               patchtray::WidgetType::Dropdown);
    const auto bounded_hydration = patchtray::hydrateParameterDescriptors(
        &hostile_plugin, hostile_catalog, {20, 21, 22});
    PT_REQUIRE(bounded_hydration ==
               (std::vector<std::uint32_t>{20, 21, 22}));
    PT_REQUIRE(hostile_catalog[0].discreteOptions.size() ==
               static_cast<int>(limits::kPluginDiscreteOptions));
    PT_REQUIRE(hostile_catalog[1].discreteOptions.isEmpty());
    PT_REQUIRE(hostile_catalog[2].discreteOptions.isEmpty());
    PT_REQUIRE(hostile_steps.parameter_string_calls.load() <=
               static_cast<int>(limits::kPluginDiscreteOptions + 202u));

    // Part 5: direct synchronous compatibility discovery has no typed error
    // channel, so an excessive controller count is truncated before reserve
    // or iteration. Async production coverage below rejects the same count.
    FakeCatalogController excessive_count;
    excessive_count.report_parameter_count(
        static_cast<Steinberg::int32>(limits::kPluginParameters + 1u));
    FakeComponent excessive_component(excessive_count);
    FakeVST3Client excessive_client(excessive_component);
    TestPlugin excessive_plugin(&excessive_client);
    const auto truncated_catalog =
        patchtray::discoverParameterCatalog(&excessive_plugin);
    PT_REQUIRE(truncated_catalog.size() ==
               static_cast<int>(limits::kPluginParameters));
    PT_REQUIRE(excessive_count.parameter_info_calls.load() ==
               static_cast<int>(limits::kPluginParameters));
}

// What the engine sets up for parameter detail, without an engine: slices on
// the message loop, then the metadata worker's JSON.
struct DetailPipeline {
    juce::ScopedJuceInitialiser_GUI juce;
    std::shared_ptr<patchtray::MessageThreadWorkQueue> queue =
        std::make_shared<patchtray::MessageThreadWorkQueue>();
    std::shared_ptr<patchtray::ParameterDiscoveryScheduler> scheduler =
        std::make_shared<patchtray::ParameterDiscoveryScheduler>(queue);
    std::shared_ptr<patchtray::ParameterMetadataWorker> worker =
        std::make_shared<patchtray::ParameterMetadataWorker>();

    struct Result {
        juce::Array<ParamDescriptor> descriptors;
        juce::var metadata;
    };

    Result run(const PluginHandle& plugin, std::vector<std::uint32_t> ids,
               std::vector<std::uint32_t> late = {}) {
        using Job = patchtray::ParameterDiscoveryJob;
        Result result;
        bool finished = false;
        std::string error;
        const auto job = std::make_shared<Job>(
            "p", plugin, plugin->instance.get(), Job::Mode::HydrateCached,
            std::move(ids),
            patchtray::discoverParameterCatalog(plugin->instance.get()),
            Job::Callbacks{
                [] { return true; },
                [&](Job* self, const juce::Array<ParamDescriptor>& descriptors,
                    const std::vector<std::uint32_t>&, bool) {
                    if (!late.empty()) {
                        // Another request between worker completion and delivery. The
                        // JSON above the commit barrier still covers only the first IDs.
                        self->appendHydrateIds(late);
                        late.clear();
                        return Job::CommitResult{Job::CommitOutcome::RetryDelivery, {}};
                    }
                    if (self->deferCommitForPendingIds())
                        return Job::CommitResult{Job::CommitOutcome::DeferredWork, {}};
                    result.descriptors = descriptors;
                    result.metadata = juce::JSON::parse(juce::String::fromUTF8(
                        self->metadata_delta_json().c_str()));
                    return Job::CommitResult{};
                },
                [&](Job*) { finished = true; },
                [&](Job*, const std::string& reason) {
                    error = reason;
                    finished = true;
                }},
            scheduler, worker, patchtray::ParameterCatalogIdentity{"p", 1, 1});
        job->start();
        PT_REQUIRE(pump_messages_until([&] { return finished; }));
        PT_REQUIRE_DETAIL(error.empty(), error);
        return result;
    }
};

PluginHandle make_vst3_handle(FakeVST3Client& client, TestPlugin*& raw) {
    auto instance = std::make_unique<TestPlugin>(&client);
    raw = instance.get();
    auto plugin = std::make_shared<HostedPlugin>();
    plugin->path = "test://parameter-text";
    plugin->instance = std::move(instance);
    return plugin;
}

void test_parameter_text_is_the_plugins_own_with_numbers_standing_in() {
    using namespace patchtray::vst3_param_flags;
    using patchtray::TaperType;
    const auto infinity = std::numeric_limits<double>::infinity();
    const auto minus_infinity = juce::String::fromUTF8("-\xe2\x88\x9e dB");

    FakeCatalogController controller;
    const auto add = [&](std::uint32_t id, const char* title, const char* units) {
        controller.add_parameter({id, kCanAutomate, 0, 1, title, title, units});
    };
    add(1, "Low cut", "Hz");  // a word at the bottom, otherwise bare numbers
    add(2, "Output", "dB");   // text with its own unit
    add(3, "Speed", "");      // words at both ends of a logarithmic range
    add(4, "Curve", "");      // the same range from a plug-in without text
    add(5, "Blend", "");      // text that is empty, on a linear range
    add(6, "Rate", "Hz");     // no text, and no taper probe to reuse
    add(7, "Hold", "ms");     // neither text nor a finite number
    std::array<int, 8> asked{};
    controller.text_for = [&](std::uint32_t id,
                              double value) -> std::optional<juce::String> {
        ++asked.at(id);
        switch (id) {
            case 1:
                return value <= 0.0
                    ? juce::String("Off")
                    : juce::String(juce::roundToInt(20.0 + 200.0 * value));
            case 2:
                return value <= 0.0
                    ? minus_infinity
                    : juce::String(value * 66.0 - 60.0, 1) + " dB";
            case 3:
                return value <= 0.0   ? juce::String("Slow")
                       : value >= 1.0 ? juce::String("Fast")
                                      : juce::String(value * 100.0, 1);
            case 5: return juce::String();
            default: return std::nullopt;
        }
    };
    controller.number_for = [&](std::uint32_t id, double value) {
        switch (id) {
            case 1: return value <= 0.0 ? 0.0 : 20.0 + 200.0 * value;
            case 3:
            case 4: return 1000.0 * value * value;
            case 5: return 10.0 * value;
            case 6: return 20.0 + 80.0 * value;
            case 7: return infinity;
            default: return value;
        }
    };
    FakeComponent component(controller);
    FakeVST3Client client(component);
    TestPlugin* raw = nullptr;
    const auto plugin = make_vst3_handle(client, raw);
    for (std::uint32_t id = 1; id <= 7; ++id) {
        raw->add_test_parameter(id, id == 1 ? 0.0f : 0.5f);
    }
    const std::vector<std::uint32_t> ids{1, 2, 3, 4, 5, 6, 7};

    const auto verify = [&](const juce::Array<ParamDescriptor>& all,
                            const std::string& path) {
        PT_REQUIRE_DETAIL(all.size() == 7, path);
        const auto reads = [&](std::uint32_t id, const juce::String& minimum,
                               const juce::String& current,
                               const juce::String& maximum) {
            const auto& d = all.getReference(static_cast<int>(id) - 1);
            PT_REQUIRE_DETAIL(
                d.isHydrated && d.plainMinimum == minimum &&
                    d.currentValuePlain == current && d.plainMaximum == maximum,
                path + " " + d.title.toStdString() + ": " +
                    d.plainMinimum.toStdString() + " / " +
                    d.currentValuePlain.toStdString() + " / " +
                    d.plainMaximum.toStdString());
        };
        const auto number = [](double value) { return juce::String(value); };
        reads(1, "Off", "Off", "220");
        reads(2, minus_infinity, "-27.0 dB", "6.0 dB");
        reads(3, "Slow", "50.0", "Fast");
        reads(4, number(0.0), number(250.0), number(1000.0));
        reads(5, number(0.0), number(5.0), number(10.0));
        reads(6, number(20.0), number(60.0), number(100.0));
        reads(7, {}, {}, {});

        // Words at the ends do not disturb the numeric taper probe.
        PT_REQUIRE_DETAIL(all[2].taper == TaperType::Log, path);
        PT_REQUIRE_DETAIL(all[3].taper == TaperType::Log, path);
        PT_REQUIRE_DETAIL(all[4].taper == TaperType::Linear, path);

        // Text costs no number, the probe's numbers are not fetched again, and
        // a refusal is final: one probe call and one per value.
        PT_REQUIRE_DETAIL(controller.parameter_number_calls.load() ==
                              3 + 4 + 4 + 3 + 3,
                          path);
        for (const int id : {4, 5, 6, 7}) {
            PT_REQUIRE_DETAIL(asked[static_cast<std::size_t>(id)] == 1 + 3, path);
        }
        controller.parameter_number_calls = 0;
        asked = {};
    };

    auto synchronous = patchtray::discoverParameterCatalog(raw);
    PT_REQUIRE(controller.parameter_string_calls.load() == 0);
    PT_REQUIRE(patchtray::hydrateParameterDescriptors(raw, synchronous, ids) == ids);
    verify(synchronous, "synchronous");

    DetailPipeline pipeline;
    verify(pipeline.run(plugin, ids).descriptors, "sliced");
}

void test_late_controls_rebuild_the_parameter_metadata() {
    using namespace patchtray::vst3_param_flags;
    FakeCatalogController controller;
    controller.add_parameter({1, kCanAutomate, 0, 1, "Low cut", "Low cut", "Hz"});
    controller.add_parameter({8, 0, 1, 1, "AI noise reduction", "AI", ""});
    controller.add_parameter({9, kCanAutomate, 0, 1, "AI amount", "Amount", "%"});
    FakeComponent component(controller);
    FakeVST3Client client(component);
    TestPlugin* raw = nullptr;
    const auto plugin = make_vst3_handle(client, raw);
    raw->add_test_parameter(1, 0.3f);
    raw->add_test_parameter(8, 1.f);
    raw->add_test_parameter(9, 0.75f);

    DetailPipeline pipeline;
    const auto result = pipeline.run(plugin, {1}, {8, 9});
    const auto* patches = result.metadata["patches"].getArray();
    PT_REQUIRE(patches != nullptr && patches->size() == 3);
    std::unordered_set<int> ids;
    for (const auto& patch : *patches) ids.insert(static_cast<int>(patch["id"]));
    PT_REQUIRE(ids == std::unordered_set<int>({1, 8, 9}));
}

void test_first_metadata_after_a_restore_reads_off() {
    using namespace patchtray::vst3_param_flags;
    FakeCatalogController controller;
    controller.add_parameter(
        {1, kCanAutomate, 0, 1, "Low cut", "Low cut", "Hz"});
    controller.text_for = [](std::uint32_t, double value) {
        return std::optional<juce::String>(
            value <= 0.0 ? juce::String("Off")
                         : juce::String(juce::roundToInt(20.0 + 200.0 * value)));
    };
    controller.number_for = [](std::uint32_t, double value) {
        return value <= 0.0 ? 0.0 : 20.0 + 200.0 * value;
    };
    FakeComponent component(controller);
    FakeVST3Client client(component);
    TestPlugin* raw = nullptr;
    const auto plugin = make_vst3_handle(client, raw);
    auto* const low_cut = raw->add_test_parameter(1, 0.3f);
    raw->on_set_state = [&](TestPlugin&) { low_cut->setValue(0.0f); };
    const std::uint8_t saved{1};
    raw->setStateInformation(&saved, 1);

    // Nothing changes after the restore, so no live value will correct this.
    DetailPipeline pipeline;
    const auto metadata = pipeline.run(plugin, {1}).metadata;
    const auto* const patches = metadata["patches"].getArray();
    PT_REQUIRE(patches != nullptr && patches->size() == 1);
    const auto& patch = patches->getReference(0);
    PT_REQUIRE(static_cast<double>(patch["valueSeed"]["normalized"]) == 0.0);
    PT_REQUIRE(patch["valueSeed"]["plain"].toString() == "Off");
    PT_REQUIRE(patch["plainMinimum"].toString() == "Off");
    PT_REQUIRE(patch["plainMaximum"].toString() == "220");
}

void test_slow_parameter_text_and_its_stand_in_take_separate_turns() {
    using namespace patchtray::vst3_param_flags;
    DetailPipeline pipeline;
    FakeCatalogController controller;
    controller.add_parameter({1, kCanAutomate, 0, 1, "Rate", "Rate", "Hz"});
    // The scheduler posts once for each turn, so the count identifies it.
    std::vector<std::uint64_t> turns;
    const auto stall = [&] {
        turns.push_back(pipeline.scheduler->posted_callbacks_for_test());
        std::this_thread::sleep_for(
            std::chrono::milliseconds(patchtray::kDiscoverySliceBudgetMs + 1));
    };
    controller.text_for = [&](std::uint32_t,
                              double) -> std::optional<juce::String> {
        stall();
        return std::nullopt;
    };
    controller.number_for = [&](std::uint32_t, double value) {
        stall();
        return value;
    };
    FakeComponent component(controller);
    FakeVST3Client client(component);
    TestPlugin* raw = nullptr;
    const auto plugin = make_vst3_handle(client, raw);
    raw->add_test_parameter(1, 0.5f);

    const auto descriptors = pipeline.run(plugin, {1}).descriptors;
    PT_REQUIRE(descriptors[0].currentValuePlain == juce::String(0.5));
    // One refused probe call, even though its slice ended there, then a refusal
    // and a number for each of the three.
    PT_REQUIRE(turns.size() == 1 + 3 * 2);
    PT_REQUIRE(std::adjacent_find(turns.begin(), turns.end()) == turns.end());
}

void test_33_cached_catalog_and_hydrate_request_parser() {
    // --- request parser: validation, dedupe, malformed tolerance ---
    {
        const auto parsed = juce::JSON::parse("[1,2,2,3,4294967295,\"x\",-5,4.5]");
        const auto ids = patchtray::parseHydrateParamIds(parsed);
        PT_REQUIRE(ids == (std::vector<std::uint32_t>{1, 2, 3, 4294967295u}));
        PT_REQUIRE(patchtray::parseHydrateParamIds(juce::var(7)).empty());
        PT_REQUIRE(patchtray::parseHydrateParamIds(juce::var()).empty());
        const auto strings = juce::JSON::parse(R"(["a","b"])");
        PT_REQUIRE(patchtray::parseHydrateParamIds(strings).empty());
        const auto negative_only = juce::JSON::parse("[-1,-2]");
        PT_REQUIRE(patchtray::parseHydrateParamIds(negative_only).empty());

        juce::Array<juce::var> excessive;
        for (std::size_t i = 0;
             i < limits::kPluginHydrateParamIds + 64u; ++i) {
            excessive.add(static_cast<juce::int64>(i));
        }
        const auto bounded = patchtray::parseHydrateParamIds(
            juce::var(std::move(excessive)));
        PT_REQUIRE(bounded.size() == limits::kPluginHydrateParamIds);
        PT_REQUIRE(bounded.front() == 0u);
        PT_REQUIRE(bounded.back() ==
                   limits::kPluginHydrateParamIds - 1u);
    }

    // --- engine: cached catalog with exact call counts (async pipeline) ---
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* raw = nullptr;
    auto plugin = make_plugin_handle("test://catalog", raw);
    std::vector<TestParameter*> parameters;
    for (std::uint32_t i = 1; i <= 40; ++i) {
        parameters.push_back(raw->add_test_parameter(i, 0.5f));
    }
    impl.plugin_cache.emplace("p", PluginCacheEntry{plugin});

    const auto total_reads = [&] {
        int count = 0;
        for (const auto* parameter : parameters) count += parameter->reads.load();
        return count;
    };
    // Issue a request from a worker thread (the control-thread role).
    // wait_until sleeps WITHOUT pumping the message loop, so no discovery
    // slice can run: an async job cannot have committed yet — the exact proof
    // that get_plugin_params returns before completion.
    const auto request = [&](const char* payload) {
        std::atomic<bool> done{false};
        std::thread worker([&] {
            impl.get_plugin_params(payload);
            done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] { return done.load(std::memory_order_acquire); }));
        worker.join();
    };
    // Pump the message loop until EVENT_PLUGIN_PARAMS arrives, and take nothing
    // after it. One work-queue batch can publish the snapshot and, if the
    // metadata worker answers quickly, its metadata and settled events too.
    // Those stay queued for pump_until_metadata.
    const auto pump_until_params = [&]() -> Event {
        Event result;
        PT_REQUIRE(pump_messages_until([&] {
            while (engine.poll_event(result)) {
                if (result.kind == patchtray::EVENT_PLUGIN_PARAMS) return true;
            }
            return false;
        }));
        return result;
    };
    const auto pump_until_metadata = [&]() {
        std::vector<Event> result;
        PT_REQUIRE(pump_messages_until([&] {
            const auto events = drain_events(engine);
            result.insert(result.end(), events.begin(), events.end());
            return contains_event(result,
                                  patchtray::EVENT_PLUGIN_PARAM_METADATA) &&
                   contains_event(result,
                                  patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  "settled");
        }));
        return result;
    };
    const auto count_flag = [](const Event& event, bool curated) {
        const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
            event.message.data(), static_cast<int>(event.message.size())));
        auto* root = parsed.getDynamicObject();
        if (root == nullptr) return -1;
        auto* params = root->getProperty("params").getArray();
        if (params == nullptr) return -1;
        int count = 0;
        for (const auto& item : *params) {
            auto* object = item.getDynamicObject();
            if (object == nullptr) continue;
            const auto flag =
                curated ? object->getProperty("isCurated")
                        : object->getProperty("isHydrated");
            if (flag.isBool() && static_cast<bool>(flag)) ++count;
        }
        return count;
    };

    // Call 1: full two-stage discovery, asynchronous. The request returns
    // before the job completes; the correlated discovering/capabilities/
    // snapshot batch arrives only after message pumping. Work: 40 basic reads
    // plus the six controls that are initially visible in the node.
    request(R"({"node_id":"p","request_token":"41"})");
    PT_REQUIRE(!plugin->parameter_catalog_ready);
    auto early = drain_events(engine);
    PT_REQUIRE(!contains_event(early, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY));
    PT_REQUIRE(!contains_event(early, patchtray::EVENT_PLUGIN_PARAMS));
    auto event = pump_until_params();
    // The base snapshot is intentionally published before any enrichment.
    PT_REQUIRE(total_reads() >= 40);
    PT_REQUIRE(total_reads() <=
               40 + patchtray::kInitialVisibleParameters);
    PT_REQUIRE(plugin->parameter_catalog_ready);
    PT_REQUIRE(plugin->param_descriptors.size() == 40);
    PT_REQUIRE(plugin->last_param_values.size() == 40);
    PT_REQUIRE(plugin->non_meter_parameter_indices.size() == 40);
    PT_REQUIRE(event.kind == patchtray::EVENT_PLUGIN_PARAMS);
    PT_REQUIRE(count_flag(event, true) == patchtray::kMaxCuratedParameters);
    PT_REQUIRE(count_flag(event, false) == 0);
    const auto initial_metadata = pump_until_metadata();
    PT_REQUIRE(total_reads() == 40 + patchtray::kInitialVisibleParameters);
    PT_REQUIRE(contains_event(initial_metadata,
                              patchtray::EVENT_PLUGIN_PARAM_METADATA));
    PT_REQUIRE(contains_event(
        initial_metadata, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
        R"("request_token":"41","status":"settled","phase":"enrichment")"));
    PT_REQUIRE(plugin->param_descriptors[0].isHydrated);

    // Call 2: cached catalog, no IDs — immediate correlated handshake and
    // snapshot, with zero controller reads and no async job.
    request(R"({"node_id":"p","request_token":"42"})");
    early = drain_events(engine);
    PT_REQUIRE(contains_event(early, patchtray::EVENT_PLUGIN_PARAMS));
    PT_REQUIRE(contains_event(early, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              "discovering"));
    PT_REQUIRE(contains_event(early, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              "\"request_token\": \"42\""));
    PT_REQUIRE(total_reads() == 40 + patchtray::kInitialVisibleParameters);
    const auto cached_it = std::find_if(
        early.begin(), early.end(), [](const Event& event) {
            return event.kind == patchtray::EVENT_PLUGIN_PARAMS;
        });
    PT_REQUIRE(cached_it != early.end());
    PT_REQUIRE(count_flag(*cached_it, true) == patchtray::kMaxCuratedParameters);
    PT_REQUIRE(count_flag(*cached_it, false) == 0);

    // Call 3: manual hydration of id 37 (index 36, not curated) — a cached
    // hydration job: exactly one additional read, baseline refreshed, payload
    // now shows seven hydrated.
    const auto hydration_request =
        std::string{"{\"node_id\":\"p\",\"request_token\":\"44\","}
        + "\"hydrate_param_ids\":[37],"
        + "\"plugin_generation\":\"" +
        std::to_string(plugin->plugin_generation) +
        "\",\"catalog_revision\":" +
        std::to_string(plugin->catalog_revision) + "}";
    request(hydration_request.c_str());
    PT_REQUIRE(!plugin->param_descriptors[36].isHydrated);
    early = drain_events(engine);
    PT_REQUIRE(contains_event(early, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              "discovering"));
    const auto hydration_events = pump_until_metadata();
    PT_REQUIRE(total_reads() == 41 + patchtray::kInitialVisibleParameters);
    PT_REQUIRE(plugin->param_descriptors[36].isHydrated);
    PT_REQUIRE(!plugin->param_descriptors[36].isCurated);
    PT_REQUIRE(plugin->param_descriptors[36].currentValuePlain.isNotEmpty());
    PT_REQUIRE(plugin->last_param_values[36] == 0.5);
    PT_REQUIRE(!contains_event(hydration_events,
                               patchtray::EVENT_PLUGIN_PARAMS));
    PT_REQUIRE(contains_event(hydration_events,
                              patchtray::EVENT_PLUGIN_PARAM_METADATA,
                              "\"id\":37"));
    PT_REQUIRE(contains_event(hydration_events,
                              patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              R"("request_token":"44")"));

    // Call 4: a stale hydration request is settled against its originating
    // identity and token. It performs no controller work, so a replacement
    // catalog can never treat these IDs as hydrated.
    const auto stale_generation = plugin->plugin_generation + 1u;
    const auto stale_hydration_request =
        std::string{"{\"node_id\":\"p\",\"request_token\":\"45\","}
        + "\"hydrate_param_ids\":[38],\"plugin_generation\":\"" +
        std::to_string(stale_generation) +
        "\",\"catalog_revision\":" +
        std::to_string(plugin->catalog_revision) + "}";
    request(stale_hydration_request.c_str());
    early = drain_events(engine);
    PT_REQUIRE(total_reads() == 41 + patchtray::kInitialVisibleParameters);
    PT_REQUIRE(!plugin->param_descriptors[37].isHydrated);
    PT_REQUIRE(contains_event(early,
                              patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              "stale hydration request ignored"));
    PT_REQUIRE(contains_event(early,
                              patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              R"("request_token": "45")"));
    PT_REQUIRE(contains_event(
        early, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
        "\"plugin_generation\": \"" + std::to_string(stale_generation) +
            "\""));
    PT_REQUIRE(contains_event(early,
                              patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              R"("unknown_param_ids": [38])"));
    PT_REQUIRE(contains_event(early,
                              patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              R"("stale_request": true)"));
    PT_REQUIRE(!contains_event(early,
                               patchtray::EVENT_PLUGIN_PARAM_METADATA));

    // Call 5: malformed hydrate entries are ignored safely — parsed to empty,
    // so the cached immediate path runs again; nothing re-read.
    request(R"({"node_id":"p","request_token":"46","hydrate_param_ids":["x",-1,7.5,99999999999]})");
    early = drain_events(engine);
    PT_REQUIRE(contains_event(early, patchtray::EVENT_PLUGIN_PARAMS));
    PT_REQUIRE(contains_event(early, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              "discovering"));
    PT_REQUIRE(total_reads() == 41 + patchtray::kInitialVisibleParameters);
    const auto malformed_it = std::find_if(
        early.begin(), early.end(), [](const Event& event) {
            return event.kind == patchtray::EVENT_PLUGIN_PARAMS;
        });
    PT_REQUIRE(malformed_it != early.end());
    PT_REQUIRE(count_flag(*malformed_it, false) == 0);

    // Call 6: a full non-replaceable event queue cannot drop the stale
    // request's exact terminal. The bounded deferred lane preserves its
    // originating tuple/token and releases it after the preceding events.
    for (std::size_t index = 0; index < limits::kQueuedEvents; ++index) {
        PT_REQUIRE(impl.push_event(Event{
            patchtray::EVENT_ACK, 0, "saturated-" + std::to_string(index)}));
    }
    const auto saturated_generation = plugin->plugin_generation + 2u;
    const auto saturated_hydration_request =
        std::string{"{\"node_id\":\"p\",\"request_token\":\"47\","}
        + "\"hydrate_param_ids\":[39],\"plugin_generation\":\"" +
        std::to_string(saturated_generation) +
        "\",\"catalog_revision\":" +
        std::to_string(plugin->catalog_revision) + "}";
    request(saturated_hydration_request.c_str());
    PT_REQUIRE(impl.deferred_plugin_param_failures.size() == 1u);
    const auto& deferred_message =
        impl.deferred_plugin_param_failures.front().event.message;
    PT_REQUIRE(deferred_message.find(R"("request_token": "47")") !=
               std::string::npos);
    PT_REQUIRE(deferred_message.find(R"("stale_request": true)") !=
               std::string::npos);
    PT_REQUIRE(deferred_message.find(
                   "\"plugin_generation\": \"" +
                   std::to_string(saturated_generation) + "\"") !=
               std::string::npos);
    const auto saturated_events = drain_events(engine);
    PT_REQUIRE(contains_event(saturated_events,
                              patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                              R"("request_token": "47")"));
    PT_REQUIRE(impl.deferred_plugin_param_failures.empty());
}

void test_34_async_discovery_pipeline_interleaves_and_coalesces() {
    using namespace patchtray::vst3_param_flags;
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    const auto metadata_patch_ids = [](const std::vector<Event>& events) {
        std::vector<std::uint32_t> ids;
        const auto found = std::find_if(
            events.begin(), events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_METADATA;
            });
        if (found == events.end()) return ids;
        const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
            found->message.data(), static_cast<int>(found->message.size())));
        auto* root = parsed.getDynamicObject();
        if (root == nullptr) return ids;
        auto* patches = root->getProperty("patches").getArray();
        if (patches == nullptr) return ids;
        ids.reserve(static_cast<std::size_t>(patches->size()));
        for (const auto& patch : *patches) {
            auto* object = patch.getDynamicObject();
            if (object == nullptr) continue;
            ids.push_back(static_cast<std::uint32_t>(
                static_cast<juce::int64>(object->getProperty("id"))));
        }
        return ids;
    };

    // --- Part A: a large synthetic catalog interleaves unrelated message-loop
    // sentinels before completion ---
    {
        FakeCatalogController controller;
        for (std::uint32_t i = 1; i <= 600; ++i) {
            controller.add_parameter(
                {i, kCanAutomate, 0, 1, "Param " + juce::String(i), "", ""});
        }
        FakeComponent component(controller);
        FakeVST3Client client(component);
        TestPlugin* raw = nullptr;
        PluginHandle plugin;
        {
            auto hosted = std::make_shared<HostedPlugin>();
            hosted->path = "test://large";
            auto instance = std::make_unique<TestPlugin>(&client);
            raw = instance.get();
            hosted->instance = std::move(instance);
            plugin = std::move(hosted);
        }
        impl.plugin_cache.emplace("p", PluginCacheEntry{plugin});

        std::atomic<bool> done{false};
        std::thread worker([&] {
            impl.get_plugin_params(R"({"node_id":"p"})");
            done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] { return done.load(std::memory_order_acquire); }));
        worker.join();
        PT_REQUIRE(!plugin->parameter_catalog_ready);

        // A sentinel queued behind the job's first slice must run while the
        // job is still mid-flight (600 parameters need many slices) and
        // before the params event: proof that unrelated message-loop work
        // interleaves before completion.
        std::atomic<bool> sentinel_ran{false};
        bool sentinel_saw_incomplete_catalog = false;
        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        PT_REQUIRE(mm != nullptr);
        PT_REQUIRE(mm->callAsync([&, plugin] {
            sentinel_ran.store(true, std::memory_order_release);
            sentinel_saw_incomplete_catalog = !plugin->parameter_catalog_ready;
        }));

        Event params_event;
        std::vector<Event> pumped;
        PT_REQUIRE(pump_messages_until([&] {
            const auto events = drain_events(engine);
            const auto found = std::find_if(
                events.begin(), events.end(), [](const Event& event) {
                    return event.kind == patchtray::EVENT_PLUGIN_PARAMS;
                });
            if (found != events.end()) params_event = *found;
            const bool complete = found != events.end();
            pumped.insert(pumped.end(), events.begin(), events.end());
            return complete;
        }));
        PT_REQUIRE(sentinel_ran.load(std::memory_order_acquire));
        PT_REQUIRE(sentinel_saw_incomplete_catalog);
        PT_REQUIRE(plugin->parameter_catalog_ready);
        PT_REQUIRE(plugin->param_descriptors.size() == 600);
        PT_REQUIRE(pump_messages_until([&] {
            const auto events = drain_events(engine);
            pumped.insert(pumped.end(), events.begin(), events.end());
            return impl.param_discovery_jobs.find("p") ==
                   impl.param_discovery_jobs.end();
        }));
        int hydrated = 0;
        for (const auto& d : plugin->param_descriptors) {
            if (d.isHydrated) ++hydrated;
        }
        PT_REQUIRE(hydrated == patchtray::kInitialVisibleParameters);
        const auto discovering_count = std::count_if(
            pumped.begin(), pumped.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find("discovering") != std::string::npos;
            });
        PT_REQUIRE(discovering_count == 1);
        PT_REQUIRE(std::count_if(
            pumped.begin(), pumped.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAMS;
            }) == 1);
        PT_REQUIRE(std::count_if(
            pumped.begin(), pumped.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_METADATA;
            }) == 1);
    }

    // --- Part B: concurrent requests coalesce; late hydration ids are not
    // lost; duplicate ids hydrate exactly once ---
    {
        TestPlugin* raw = nullptr;
        auto plugin = make_plugin_handle("test://coalesce", raw);
        std::vector<TestParameter*> parameters;
        for (std::uint32_t i = 1; i <= 40; ++i) {
            parameters.push_back(raw->add_test_parameter(i, 0.5f));
        }
        impl.plugin_cache.emplace("q", PluginCacheEntry{plugin});
        const auto total_reads = [&] {
            int count = 0;
            for (const auto* parameter : parameters) count += parameter->reads.load();
            return count;
        };

        // Request 1 starts a catalog job with manual id 37.
        std::atomic<bool> first_done{false};
        std::thread first([&] {
            impl.get_plugin_params(R"({"node_id":"q","hydrate_param_ids":[37]})");
            first_done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] { return first_done.load(std::memory_order_acquire); }));
        first.join();

        // Request 2 arrives while the job is still in flight (nothing has
        // been pumped): it must coalesce into the same job — no second
        // discovering event — and the late id 38 must not be lost. 37 is a
        // duplicate and must not hydrate twice.
        std::atomic<bool> second_done{false};
        std::thread second([&] {
            impl.get_plugin_params(R"({"node_id":"q","hydrate_param_ids":[38,37]})");
            second_done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] { return second_done.load(std::memory_order_acquire); }));
        second.join();

        std::vector<Event> pumped;
        PT_REQUIRE(pump_messages_until([&] {
            const auto events = drain_events(engine);
            pumped.insert(pumped.end(), events.begin(), events.end());
            return impl.param_discovery_jobs.find("q") ==
                   impl.param_discovery_jobs.end();
        }));
        PT_REQUIRE(plugin->parameter_catalog_ready);
        PT_REQUIRE(plugin->param_descriptors[36].isHydrated);
        PT_REQUIRE(plugin->param_descriptors[37].isHydrated);
        // 40 catalog reads + six visible controls + ids 37 and 38.
        PT_REQUIRE(total_reads() == 40 + patchtray::kInitialVisibleParameters + 2);
        const auto discovery_count = std::count_if(
            pumped.begin(), pumped.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find("discovering") != std::string::npos;
            });
        PT_REQUIRE(discovery_count == 1);
        const auto params_count = std::count_if(
            pumped.begin(), pumped.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAMS;
            });
        PT_REQUIRE(params_count == 1);
        PT_REQUIRE(std::count_if(
            pumped.begin(), pumped.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_METADATA;
            }) == 1);
        auto patch_ids = metadata_patch_ids(pumped);
        std::sort(patch_ids.begin(), patch_ids.end());
        PT_REQUIRE(patch_ids ==
                   (std::vector<std::uint32_t>{1, 2, 3, 4, 5, 6, 37, 38}));
        // The committed job's registry entry was erased atomically with its
        // commit (single plugin_mutex critical section): a later request sees
        // an empty registry + ready catalog coherently.
        PT_REQUIRE(impl.param_discovery_jobs.find("q") ==
                   impl.param_discovery_jobs.end());

        // Part C: a duplicate request for an already-hydrated id starts a
        // cached hydration job that filters it out — no additional reads.
        std::atomic<bool> third_done{false};
        const auto duplicate_request =
            std::string{"{\"node_id\":\"q\",\"hydrate_param_ids\":[37],"}
            + "\"plugin_generation\":\"" +
            std::to_string(plugin->plugin_generation) +
            "\",\"catalog_revision\":" +
            std::to_string(plugin->catalog_revision) + "}";
        std::thread third([&] {
            impl.get_plugin_params(duplicate_request);
            third_done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] { return third_done.load(std::memory_order_acquire); }));
        third.join();
        std::vector<Event> pumped2;
        PT_REQUIRE(pump_messages_until([&] {
            const auto events = drain_events(engine);
            pumped2.insert(pumped2.end(), events.begin(), events.end());
            return impl.param_discovery_jobs.find("q") ==
                   impl.param_discovery_jobs.end();
        }));
        PT_REQUIRE(total_reads() == 40 + patchtray::kInitialVisibleParameters + 2);
        // Exactly one new job was accepted — a hydration-mode job, never a
        // second full catalog job (the catalog_ready flag and the registry
        // were decided under one lock).
        const auto third_discovery_count = std::count_if(
            pumped2.begin(), pumped2.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find("discovering") != std::string::npos;
            });
        PT_REQUIRE(third_discovery_count == 1);
        PT_REQUIRE(!contains_event(pumped2,
                                   patchtray::EVENT_PLUGIN_PARAMS));
        PT_REQUIRE(contains_event(pumped2,
                                  patchtray::EVENT_PLUGIN_PARAM_METADATA,
                                  "\"id\":37"));
        // An already-hydrated targeted request is the explicit resync case:
        // it replays exactly that patch, never the prior eight.
        PT_REQUIRE(metadata_patch_ids(pumped2) ==
                   (std::vector<std::uint32_t>{37}));
    }

    // --- Part D: a stale job (plugin replaced while in flight) is cancelled,
    // emits one ordered invalidation, and coexists with exactly one fresh job
    // for the replacement handle ---
    {
        TestPlugin* old_raw = nullptr;
        auto old = make_plugin_handle("test://stale", old_raw);
        old_raw->add_test_parameter(1, 0.5f);
        std::weak_ptr<HostedPlugin> old_weak = old;
        impl.plugin_cache.emplace("r", PluginCacheEntry{old});

        std::atomic<bool> done{false};
        std::thread worker([&] {
            impl.get_plugin_params(
                R"({"node_id":"r","request_token":"8101"})");
            done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] { return done.load(std::memory_order_acquire); }));
        worker.join();

        TestPlugin* replacement_raw = nullptr;
        auto replacement = make_plugin_handle("test://stale-new", replacement_raw);
        replacement_raw->add_test_parameter(2, 0.5f);
        {
            std::lock_guard<std::mutex> lock(impl.plugin_mutex);
            impl.plugin_cache["r"] = PluginCacheEntry{replacement};
        }
        old.reset();
        PT_REQUIRE(!old_weak.expired());

        std::atomic<bool> replacement_request_done{false};
        std::thread replacement_request([&] {
            impl.get_plugin_params(
                R"({"node_id":"r","request_token":"8102"})");
            replacement_request_done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] {
            return replacement_request_done.load(std::memory_order_acquire);
        }));
        replacement_request.join();

        std::vector<Event> events;
        bool replacement_params_seen = false;
        PT_REQUIRE(pump_messages_until([&] {
            const auto batch = drain_events(engine);
            replacement_params_seen = replacement_params_seen ||
                contains_event(batch, patchtray::EVENT_PLUGIN_PARAMS);
            events.insert(events.end(), batch.begin(), batch.end());
            return old_weak.expired() && replacement_params_seen &&
                   impl.param_discovery_jobs.find("r") ==
                       impl.param_discovery_jobs.end();
        }));
        PT_REQUIRE(replacement->parameter_catalog_ready);
        PT_REQUIRE(impl.param_discovery_jobs.find("r") ==
                   impl.param_discovery_jobs.end());
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                   "error"));
        const auto invalidated = std::find_if(
            events.begin(), events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find("invalidated") != std::string::npos;
            });
        const auto discovering = invalidated == events.end()
            ? events.end()
            : std::find_if(invalidated + 1, events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find("discovering") != std::string::npos;
            });
        const auto params = std::find_if(
            events.begin(), events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAMS;
            });
        PT_REQUIRE(invalidated != events.end());
        PT_REQUIRE(discovering != events.end());
        PT_REQUIRE(params != events.end());
        PT_REQUIRE(invalidated->message.find(
                       R"("request_token": "8101")") !=
                   std::string::npos);
        PT_REQUIRE(discovering->message.find(
                       R"("request_token": "8102")") !=
                   std::string::npos);
        PT_REQUIRE(invalidated < discovering);
        PT_REQUIRE(discovering < params);
        PT_REQUIRE(std::count_if(
            events.begin(), events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find("invalidated") != std::string::npos;
            }) == 1);
    }

    // --- Part E: unit-level — a late hydrate id appended inside the terminal
    // commit turn is deferred (not lost) and hydrated before the final commit
    // ---
    {
        TestPlugin* raw = nullptr;
        auto handle = make_plugin_handle("test://defer", raw);
        for (std::uint32_t i = 1; i <= 10; ++i) {
            raw->add_test_parameter(i, 0.5f);
        }
        const auto cached = patchtray::discoverParameterCatalog(raw);

        std::shared_ptr<patchtray::ParameterDiscoveryJob> job;
        int commit_attempts = 0;
        bool deferred_observed = false;
        bool committed_once = false;
        bool finished = false;
        std::string error_seen;
        juce::Array<ParamDescriptor> final_descriptors;
        auto is_current = []() { return true; };
        auto commit = [&](patchtray::ParameterDiscoveryJob* self,
                          const juce::Array<ParamDescriptor>& descriptors,
                          const std::vector<std::uint32_t>&, bool)
            -> patchtray::ParameterDiscoveryJob::CommitResult {
            using Outcome = patchtray::ParameterDiscoveryJob::CommitOutcome;
            ++commit_attempts;
            if (commit_attempts == 1) {
                // The first terminal attempt races a late request: it lands
                // while the engine holds the plugin mutex, so the commit must
                // defer and let the job hydrate id 5 first.
                self->appendHydrateIds({5});
                if (self->deferCommitForPendingIds()) {
                    deferred_observed = true;
                    return {Outcome::DeferredWork, {}};
                }
            }
            committed_once = true;
            final_descriptors = descriptors;
            return {Outcome::Committed, {}};
        };
        auto on_finished = [&](patchtray::ParameterDiscoveryJob*) { finished = true; };
        auto on_error = [&](patchtray::ParameterDiscoveryJob*,
                            const std::string& error) { error_seen = error; };
        job = std::make_shared<patchtray::ParameterDiscoveryJob>(
            "defer", handle, raw, patchtray::ParameterDiscoveryJob::Mode::HydrateCached,
            std::vector<std::uint32_t>{1, 2, 3}, cached,
            patchtray::ParameterDiscoveryJob::Callbacks{std::move(is_current),
                                                        std::move(commit),
                                                        std::move(on_finished),
                                                        std::move(on_error)},
            impl.param_discovery_scheduler);
        job->start();
        PT_REQUIRE(pump_messages_until([&] { return finished; }));
        PT_REQUIRE(deferred_observed);
        PT_REQUIRE(committed_once);
        PT_REQUIRE(commit_attempts == 2);
        PT_REQUIRE(error_seen.empty());
        PT_REQUIRE(final_descriptors.size() == 10);
        PT_REQUIRE(final_descriptors[0].isHydrated);   // id 1
        PT_REQUIRE(final_descriptors[2].isHydrated);   // id 3
        PT_REQUIRE(final_descriptors[4].isHydrated);   // id 5 (late)
        PT_REQUIRE(!final_descriptors[5].isHydrated);  // id 6 untouched
    }

    // --- Part F: terminal-race harness — a coalesced-request append that
    // lands while the terminal commit is in progress must be seen by the
    // commit's deferral drain (which, in the engine, is atomic with the
    // exact-handle commit and the registry erase under plugin_mutex) and
    // hydrated before the final commit. It can never be silently lost. The
    // flags force the racer's append to occur strictly before the drain —
    // the interleaving that must defer the commit. No production test hooks.
    {
        TestPlugin* raw = nullptr;
        auto handle = make_plugin_handle("test://race", raw);
        for (std::uint32_t i = 1; i <= 10; ++i) {
            raw->add_test_parameter(i, 0.5f);
        }
        const auto cached = patchtray::discoverParameterCatalog(raw);

        std::shared_ptr<patchtray::ParameterDiscoveryJob> job;
        std::atomic<bool> commit_in_section{false};
        std::atomic<bool> racer_done{false};
        int commit_attempts = 0;
        bool deferred_observed = false;
        bool committed_once = false;
        bool finished = false;
        std::string error_seen;
        juce::Array<ParamDescriptor> final_descriptors;
        auto is_current = []() { return true; };
        auto commit = [&](patchtray::ParameterDiscoveryJob* self,
                          const juce::Array<ParamDescriptor>& descriptors,
                          const std::vector<std::uint32_t>&, bool)
            -> patchtray::ParameterDiscoveryJob::CommitResult {
            using Outcome = patchtray::ParameterDiscoveryJob::CommitOutcome;
            ++commit_attempts;
            if (commit_attempts == 1) {
                // Simulate the engine commit critical section: announce it is
                // in progress, wait for the racer's append to land, then run
                // the deferral drain. The append is thereby forced to occur
                // strictly before the drain — the exact interleaving the
                // engine's single plugin_mutex section makes atomic.
                commit_in_section.store(true, std::memory_order_release);
                while (!racer_done.load(std::memory_order_acquire)) {
                    std::this_thread::yield();
                }
                if (self->deferCommitForPendingIds()) {
                    deferred_observed = true;
                    return {Outcome::DeferredWork, {}};
                }
            }
            committed_once = true;
            final_descriptors = descriptors;
            return {Outcome::Committed, {}};
        };
        auto on_finished = [&](patchtray::ParameterDiscoveryJob*) { finished = true; };
        auto on_error = [&](patchtray::ParameterDiscoveryJob*,
                            const std::string& error) { error_seen = error; };
        job = std::make_shared<patchtray::ParameterDiscoveryJob>(
            "race", handle, raw, patchtray::ParameterDiscoveryJob::Mode::HydrateCached,
            std::vector<std::uint32_t>{1, 2, 3}, cached,
            patchtray::ParameterDiscoveryJob::Callbacks{std::move(is_current),
                                                        std::move(commit),
                                                        std::move(on_finished),
                                                        std::move(on_error)},
            impl.param_discovery_scheduler);

        // The racer appends a late id as soon as the commit section starts —
        // exactly the coalesced-request interleaving (appendHydrateIds takes
        // only the job's ids mutex, which is free until the drain runs).
        std::thread racer([&] {
            while (!commit_in_section.load(std::memory_order_acquire)) {
                std::this_thread::yield();
            }
            job->appendHydrateIds({5});
            racer_done.store(true, std::memory_order_release);
        });

        job->start();
        PT_REQUIRE(pump_messages_until([&] { return finished; }));
        racer.join();
        PT_REQUIRE(deferred_observed);
        PT_REQUIRE(committed_once);
        PT_REQUIRE(commit_attempts == 2);
        PT_REQUIRE(error_seen.empty());
        PT_REQUIRE(final_descriptors.size() == 10);
        // id 5 was appended concurrently with the terminal commit and is
        // hydrated by the deferred final commit, never lost.
        PT_REQUIRE(final_descriptors[4].isHydrated);
        PT_REQUIRE(!final_descriptors[5].isHydrated);
    }

    // --- Part G: the hard turn deadline starts before controller acquisition.
    // A deliberately indivisible queryInterface call may itself overrun the
    // ceiling, but the host must yield immediately afterward instead of
    // compounding it with getParameterCount in the same scheduler turn. ---
    {
        FakeCatalogController controller;
        controller.add_parameter(
            {1, kCanAutomate, 0, 0, "Gain", "Gain", "dB"});
        FakeComponent component(controller);
        component.query_delay = std::chrono::milliseconds(
            patchtray::kDiscoverySliceHardLimitMs + 3);
        FakeVST3Client client(component);
        auto instance = std::make_unique<TestPlugin>(&client);
        auto* raw = instance.get();
        raw->add_test_parameter(1, 0.5f);
        auto handle = std::make_shared<HostedPlugin>();
        handle->path = "test://hard-slice";
        handle->instance = std::move(instance);

        bool finished = false;
        std::string error_seen;
        auto job = std::make_shared<patchtray::ParameterDiscoveryJob>(
            "hard-slice", handle, raw,
            patchtray::ParameterDiscoveryJob::Mode::Catalog,
            std::vector<std::uint32_t>{}, juce::Array<ParamDescriptor>{},
            patchtray::ParameterDiscoveryJob::Callbacks{
                [] { return true; },
                [](patchtray::ParameterDiscoveryJob*,
                   const juce::Array<ParamDescriptor>&,
                   const std::vector<std::uint32_t>&, bool) {
                    return patchtray::ParameterDiscoveryJob::CommitResult{};
                },
                [&](patchtray::ParameterDiscoveryJob*) { finished = true; },
                [&](patchtray::ParameterDiscoveryJob*, const std::string& error) {
                    error_seen = error;
                }},
            impl.param_discovery_scheduler);

        std::atomic<int> count_calls_after_first_turn{-1};
        job->start();
        auto* manager = juce::MessageManager::getInstanceWithoutCreating();
        PT_REQUIRE(manager != nullptr);
        PT_REQUIRE(manager->callAsync([&] {
            count_calls_after_first_turn.store(
                controller.parameter_count_calls.load(),
                std::memory_order_release);
        }));
        PT_REQUIRE(pump_messages_until([&] {
            return count_calls_after_first_turn.load(std::memory_order_acquire) >= 0;
        }));
        PT_REQUIRE(count_calls_after_first_turn.load(std::memory_order_acquire) == 0);
        PT_REQUIRE(pump_messages_until([&] { return finished; }));
        PT_REQUIRE(error_seen.empty());
        PT_REQUIRE(controller.parameter_count_calls.load() == 1);
    }
}

void test_35_discovery_typed_errors_and_commit_exception_cleanup() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;

    // --- Part 1: a valid node_id with no hosted plugin must emit the typed
    // kind-23 {status:"error"} (plus the generic EVENT_ERROR for existing
    // consumers) so the frontend clears pending coordinator state and can
    // offer retry; no discovering event, no job, no params.
    {
        std::atomic<bool> done{false};
        std::thread worker([&] {
            impl.get_plugin_params(R"({"node_id":"ghost"})");
            done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until([&] { return done.load(std::memory_order_acquire); }));
        worker.join();
        const auto events = drain_events(engine);
        PT_REQUIRE(contains_event(events, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  "\"ghost\""));
        PT_REQUIRE(contains_event(events, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  "node not in cache"));
        PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR,
                                  "node not in cache"));
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                   "discovering"));
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_PLUGIN_PARAMS));
        PT_REQUIRE(impl.param_discovery_jobs.empty());
    }

    // --- Part 2: a terminal commit callback that throws must surface the
    // job's typed error and still clean up: on_error is invoked with the
    // commit exception detail, on_finished runs once, the job finishes
    // (no params, no infinite reposting).
    {
        TestPlugin* raw = nullptr;
        auto handle = make_plugin_handle("test://commit-exception", raw);
        for (std::uint32_t i = 1; i <= 4; ++i) {
            raw->add_test_parameter(i, 0.5f);
        }
        const auto cached = patchtray::discoverParameterCatalog(raw);

        int commit_attempts = 0;
        bool finished = false;
        std::string error_seen;
        auto is_current = []() { return true; };
        auto commit = [&](patchtray::ParameterDiscoveryJob*,
                          const juce::Array<ParamDescriptor>&,
                          const std::vector<std::uint32_t>&, bool)
            -> patchtray::ParameterDiscoveryJob::CommitResult {
            ++commit_attempts;
            throw std::runtime_error("boom");
            return {};  // unreachable; pins the required return type
        };
        auto on_finished = [&](patchtray::ParameterDiscoveryJob*) { finished = true; };
        auto on_error = [&](patchtray::ParameterDiscoveryJob*,
                            const std::string& error) { error_seen = error; };
        auto job = std::make_shared<patchtray::ParameterDiscoveryJob>(
            "boom", handle, raw, patchtray::ParameterDiscoveryJob::Mode::HydrateCached,
            std::vector<std::uint32_t>{1}, cached,
            patchtray::ParameterDiscoveryJob::Callbacks{std::move(is_current),
                                                        std::move(commit),
                                                        std::move(on_finished),
                                                        std::move(on_error)},
            impl.param_discovery_scheduler);
        job->start();
        PT_REQUIRE(pump_messages_until([&] { return finished; }));
        PT_REQUIRE(commit_attempts == 1);
        PT_REQUIRE(error_seen.find("commit exception") != std::string::npos);
        PT_REQUIRE(error_seen.find("boom") != std::string::npos);
        // The job finished and never reposted: nothing further to pump or
        // drain, and the registry (engine side) stays empty.
        const auto leftover = drain_events(engine);
        PT_REQUIRE(leftover.empty());
        PT_REQUIRE(impl.param_discovery_jobs.empty());
    }

    // The native boundary independently enforces the same 128 UTF-8 byte
    // node-ID ceiling as Rust, before hydrate parsing or typed fallback JSON
    // can retain the untrusted identity.
    {
        std::string oversized_id;
        for (int i = 0; i < 65; ++i) oversized_id += "\xC3\xA9";
        impl.get_plugin_params(
            "{\"node_id\":\"" + oversized_id +
            "\",\"hydrate_param_ids\":[1,2,3]}");
        const auto events = drain_events(engine);
        PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR,
                                  "exceeds 128 UTF-8 bytes"));
        PT_REQUIRE(!contains_event(events,
                                   patchtray::EVENT_PLUGIN_PARAM_DISCOVERY));
        PT_REQUIRE(impl.param_discovery_jobs.empty());
        PT_REQUIRE(impl.deferred_plugin_param_failures.empty());
    }

    // --- Part 3: saturating the main queue with authoritative events rejects
    // the terminal pair atomically. The exact-handle job stays registered,
    // no lone capabilities event is inserted, and draining the queue lets a
    // delayed retry deliver capabilities -> params and finish normally.
    {
        TestPlugin* raw = nullptr;
        auto plugin = make_plugin_handle("test://delivery-retry", raw);
        for (std::uint32_t i = 1; i <= 4; ++i) {
            raw->add_test_parameter(i, 0.5f);
        }
        impl.plugin_cache.emplace("queue-retry", PluginCacheEntry{plugin});
        for (std::size_t i = 0; i < limits::kQueuedEvents; ++i) {
            PT_REQUIRE(impl.push_event(
                Event{patchtray::EVENT_ACK, 0, std::to_string(i)}));
        }

        std::atomic<bool> request_done{false};
        std::thread worker([&] {
            impl.get_plugin_params(R"({"node_id":"queue-retry"})");
            request_done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until(
            [&] { return request_done.load(std::memory_order_acquire); }));
        worker.join();
        const auto overflows_before = impl.authoritative_overflow_events;
        PT_REQUIRE(pump_messages_until([&] {
            return impl.authoritative_overflow_events > overflows_before;
        }));
        PT_REQUIRE(!plugin->parameter_catalog_ready);
        PT_REQUIRE(impl.param_discovery_jobs.find("queue-retry") !=
                   impl.param_discovery_jobs.end());
        {
            std::lock_guard<std::mutex> lock(impl.evt_mutex);
            PT_REQUIRE(std::none_of(
                impl.evt_queue.begin(), impl.evt_queue.end(),
                [](const Event& event) {
                    return event.kind == patchtray::EVENT_PLUGIN_CAPABILITIES ||
                           event.kind == patchtray::EVENT_PLUGIN_PARAMS;
                }));
        }

        // No message-loop dispatch occurs while polling, so the delayed retry
        // cannot race this drain. Once space exists, the next timer turn
        // succeeds and removes the retained registry entry.
        const auto saturated = drain_events(engine);
        PT_REQUIRE(!contains_event(saturated,
                                   patchtray::EVENT_PLUGIN_CAPABILITIES));
        PT_REQUIRE(!contains_event(saturated, patchtray::EVENT_PLUGIN_PARAMS));

        std::vector<Event> recovered;
        PT_REQUIRE(pump_messages_until([&] {
            const auto batch = drain_events(engine);
            recovered.insert(recovered.end(), batch.begin(), batch.end());
            return contains_event(recovered, patchtray::EVENT_PLUGIN_PARAMS,
                                  "queue-retry") &&
                   impl.param_discovery_jobs.find("queue-retry") ==
                       impl.param_discovery_jobs.end();
        }));
        const auto capabilities = std::find_if(
            recovered.begin(), recovered.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_CAPABILITIES;
            });
        const auto params = std::find_if(
            recovered.begin(), recovered.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAMS;
            });
        PT_REQUIRE(capabilities != recovered.end());
        PT_REQUIRE(params != recovered.end());
        PT_REQUIRE(capabilities < params);
        PT_REQUIRE(!contains_event(
            recovered, patchtray::EVENT_PLUGIN_PARAM_DISCOVERY, "error"));
        PT_REQUIRE(impl.param_discovery_jobs.find("queue-retry") ==
                   impl.param_discovery_jobs.end());
    }

    // --- Part 4: a cached catalog whose serialized payload is permanently
    // oversized produces neither half of the atomic pair. The small deferred
    // kind-23 error is still observable with the exact node ID, which is the
    // terminal transition the frontend uses to clear pending and allow retry.
    {
        TestPlugin* raw = nullptr;
        auto plugin = make_plugin_handle("test://delivery-oversize", raw);
        ParamDescriptor descriptor;
        descriptor.id = 1;
        const std::string oversized_title(512u, 'x');
        descriptor.title = juce::String::fromUTF8(
            oversized_title.data(), static_cast<int>(oversized_title.size()));
        plugin->param_descriptors.add(std::move(descriptor));
        const patchtray::ParameterCatalogIdentity identity{
            "oversize", plugin->plugin_generation,
            plugin->catalog_revision};
        plugin->serialized_parameter_capabilities =
            patchtray::serializeParameterCapabilities(identity, {});
        plugin->serialized_parameter_catalog =
            patchtray::serializeParameterCatalogSnapshot(
                identity,
                {patchtray::ParameterCatalogValue{
                    plugin->param_descriptors.getReference(0)}});
        plugin->parameter_catalog_ready = true;
        impl.plugin_cache.emplace("oversize", PluginCacheEntry{plugin});
        impl.authoritative_batch_payload_limit_for_test = 256u;

        std::atomic<bool> request_done{false};
        std::thread worker([&] {
            impl.get_plugin_params(R"({"node_id":"oversize"})");
            request_done.store(true, std::memory_order_release);
        });
        PT_REQUIRE(wait_until(
            [&] { return request_done.load(std::memory_order_acquire); }));
        worker.join();
        impl.authoritative_batch_payload_limit_for_test =
            limits::kEventPayloadBytes;
        const auto events = drain_events(engine);
        PT_REQUIRE(!contains_event(events,
                                   patchtray::EVENT_PLUGIN_CAPABILITIES));
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_PLUGIN_PARAMS));
        PT_REQUIRE(contains_event(events,
                                  patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  "oversize"));
        PT_REQUIRE(contains_event(events,
                                  patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  "exceeds the event payload limit"));
        PT_REQUIRE(impl.deferred_plugin_param_failures.empty());
    }

    // --- Part 5: the exact-identity fallback is hard-bounded without silent
    // eviction. Oversized identities/payloads are refused, and a saturated
    // arbitrary cache miss cannot consume or replace any retained result.
    {
        AudioEngine bounded_engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& bounded = *bounded_engine.impl_;
        TestPlugin* raw = nullptr;
        auto plugin = make_plugin_handle("test://fallback-bound", raw);
        const auto failure = [](const std::string& node_id) {
            return Event{
                patchtray::EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                "{\"node_id\":\"" + node_id +
                    "\",\"status\":\"error\"}"};
        };
        for (std::size_t i = 0; i < limits::kGraphNodes; ++i) {
            const auto node = "fallback-" + std::to_string(i);
            bounded.plugin_cache[node] = PluginCacheEntry{plugin};
            PT_REQUIRE(bounded.defer_plugin_param_failure(
                node, plugin, failure(node)));
        }
        PT_REQUIRE(bounded.deferred_plugin_param_failures.size() ==
                   limits::kGraphNodes);
        PT_REQUIRE(!bounded.defer_plugin_param_failure(
            "fallback-overflow", plugin, failure("fallback-overflow")));
        PT_REQUIRE(bounded.deferred_plugin_param_failures.size() ==
                   limits::kGraphNodes);
        PT_REQUIRE(bounded.deferred_plugin_param_failures.front().node_id ==
                   "fallback-0");
        PT_REQUIRE(!bounded.defer_plugin_param_failure(
            std::string(limits::kNodeIdBytes + 1u, 'n'), plugin,
            failure("oversized-node")));
        PT_REQUIRE(!bounded.defer_plugin_param_failure(
            "oversized-payload", plugin,
            Event{patchtray::EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                  std::string(4097u, 'x')}));

        // A changed graph ID can still claim a slot: only the fallback for a
        // node no longer present in the authoritative cache is reclaimed.
        bounded.plugin_cache.erase("fallback-0");
        bounded.plugin_cache["fallback-new"] = PluginCacheEntry{plugin};
        PT_REQUIRE(bounded.defer_plugin_param_failure(
            "fallback-new", plugin, failure("fallback-new")));
        PT_REQUIRE(bounded.deferred_plugin_param_failures.size() ==
                   limits::kGraphNodes);
        PT_REQUIRE(std::none_of(
            bounded.deferred_plugin_param_failures.begin(),
            bounded.deferred_plugin_param_failures.end(),
            [](const auto& pending) {
                return pending.node_id == "fallback-0";
            }));

        for (std::size_t i = 0; i < limits::kQueuedEvents; ++i) {
            PT_REQUIRE(bounded.push_event(
                Event{patchtray::EVENT_ACK, 0, std::to_string(i)}));
        }
        bounded.get_plugin_params(R"({"node_id":"arbitrary-cache-miss"})");
        PT_REQUIRE(bounded.deferred_plugin_param_failures.size() ==
                   limits::kGraphNodes);
        PT_REQUIRE(std::any_of(
            bounded.deferred_plugin_param_failures.begin(),
            bounded.deferred_plugin_param_failures.end(),
            [](const auto& pending) {
                return pending.node_id == "fallback-new";
            }));
        // Test-only direct inspection/cleanup; production drains through
        // poll_event and never exceeds one entry per graph node.
        {
            std::lock_guard<std::mutex> lock(bounded.evt_mutex);
            bounded.deferred_plugin_param_failures.clear();
        }
        drain_events(bounded_engine);
    }

    // --- Part 6: a saturated main queue cannot strand a reused node's latest
    // pre-identity request behind the prior lifecycle's request token. The
    // deferred lane is latest-request-wins for cache misses while remaining
    // bounded to one entry for the node.
    {
        AudioEngine reused_engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& reused = *reused_engine.impl_;
        for (std::size_t i = 0; i < limits::kQueuedEvents; ++i) {
            PT_REQUIRE(reused.push_event(
                Event{patchtray::EVENT_ACK, 0, std::to_string(i)}));
        }

        reused.get_plugin_params(
            R"({"node_id":"reused-cache-miss","request_token":"7001"})");
        PT_REQUIRE(reused.deferred_plugin_param_failures.size() == 1u);
        PT_REQUIRE(reused.deferred_plugin_param_failures.front().node_id ==
                   "reused-cache-miss");
        PT_REQUIRE(
            reused.deferred_plugin_param_failures.front().event.message.find(
                R"("request_token": "7001")") != std::string::npos);

        // Model a frontend reset followed by reuse of the same graph node ID.
        // There is still no native plugin identity, so only the request token
        // distinguishes this lifecycle from the saturated, deferred request.
        reused.get_plugin_params(
            R"({"node_id":"reused-cache-miss","request_token":"7002"})");
        PT_REQUIRE(reused.deferred_plugin_param_failures.size() == 1u);
        PT_REQUIRE(
            reused.deferred_plugin_param_failures.front().event.message.find(
                R"("request_token": "7002")") != std::string::npos);
        PT_REQUIRE(
            reused.deferred_plugin_param_failures.front().event.message.find(
                R"("request_token": "7001")") == std::string::npos);

        const auto events = drain_events(reused_engine);
        PT_REQUIRE(std::count_if(
                       events.begin(), events.end(), [](const Event& event) {
                           return event.kind ==
                                      patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                                  event.message.find("reused-cache-miss") !=
                                      std::string::npos;
                       }) == 1);
        PT_REQUIRE(contains_event(events,
                                  patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  R"("request_token": "7002")"));
        PT_REQUIRE(!contains_event(events,
                                   patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                   R"("request_token": "7001")"));
        PT_REQUIRE(reused.deferred_plugin_param_failures.empty());
    }

    // --- Part 7: invalidation atomically removes only the stale handle's
    // deferred error when enqueue succeeds. Under queue pressure invalidation
    // owns its own bounded terminal slot and remains ordered ahead of a later
    // replacement catalog batch.
    {
        TestPlugin* old_raw = nullptr;
        auto old_plugin = make_plugin_handle("test://cleanup-old", old_raw);
        TestPlugin* replacement_raw = nullptr;
        auto replacement =
            make_plugin_handle("test://cleanup-replacement", replacement_raw);
        impl.plugin_cache["cleanup"] = PluginCacheEntry{replacement};
        PT_REQUIRE(impl.defer_plugin_param_failure(
            "cleanup", old_plugin,
            Event{patchtray::EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                  R"({"node_id":"cleanup","status":"error"})"}));
        // A reload can replace the handle before its first identity-bearing
        // lifecycle event reaches the frontend. The invalidation carries the
        // cancelled job's request token so only that pre-identity request can
        // treat the old generation as terminal.
        auto pending_job = std::make_shared<patchtray::ParameterDiscoveryJob>(
            "cleanup", old_plugin, old_plugin->instance.get(),
            patchtray::ParameterDiscoveryJob::Mode::Catalog,
            std::vector<std::uint32_t>{},
            juce::Array<patchtray::ParamDescriptor>{},
            patchtray::ParameterDiscoveryJob::Callbacks{},
            std::weak_ptr<patchtray::ParameterDiscoveryScheduler>{}, nullptr,
            patchtray::ParameterCatalogIdentity{
                "cleanup", old_plugin->plugin_generation,
                old_plugin->catalog_revision},
            patchtray::ParameterCapabilityValue{}, "9001");
        impl.param_discovery_jobs["cleanup"] = pending_job;
        impl.refresh_plugin_params_after_replacement("cleanup", old_plugin);
        PT_REQUIRE(old_plugin->parameter_invalidation_emitted);
        PT_REQUIRE(impl.param_discovery_jobs.find("cleanup") ==
                   impl.param_discovery_jobs.end());
        PT_REQUIRE(pending_job->cancelled());
        PT_REQUIRE(impl.deferred_plugin_param_failures.empty());
        const auto cleanup_events = drain_events(engine);
        PT_REQUIRE(contains_event(cleanup_events,
                                  patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  "invalidated"));
        PT_REQUIRE(contains_event(cleanup_events,
                                  patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                  R"("request_token": "9001")"));

        TestPlugin* blocked_old_raw = nullptr;
        auto blocked_old =
            make_plugin_handle("test://cleanup-blocked-old", blocked_old_raw);
        TestPlugin* blocked_new_raw = nullptr;
        auto blocked_new =
            make_plugin_handle("test://cleanup-blocked-new", blocked_new_raw);
        impl.plugin_cache["cleanup-blocked"] = PluginCacheEntry{blocked_new};
        for (std::size_t i = 0; i < limits::kQueuedEvents; ++i) {
            PT_REQUIRE(impl.push_event(
                Event{patchtray::EVENT_ACK, 0, std::to_string(i)}));
        }
        PT_REQUIRE(impl.publish_plugin_param_invalidation(
            "cleanup-blocked", blocked_old, "9101"));
        PT_REQUIRE(blocked_old->parameter_invalidation_emitted);
        PT_REQUIRE(impl.deferred_plugin_param_failures.size() == 1u);
        const auto& pending_invalidation =
            impl.deferred_plugin_param_failures.front();
        PT_REQUIRE(pending_invalidation.invalidation);
        PT_REQUIRE(pending_invalidation.node_id == "cleanup-blocked");
        PT_REQUIRE(pending_invalidation.event.message.find(
                       R"("request_token": "9101")") != std::string::npos);
        PT_REQUIRE(pending_invalidation.event.message.find(
                       "\"plugin_generation\": \"" +
                       std::to_string(blocked_old->plugin_generation) +
                       "\"") != std::string::npos);

        // Drain only enough slots for a replacement base batch. Queuing that
        // newer identity must not erase the deferred invalidation; its FIFO
        // barrier makes the frontend discard the old catalog first.
        Event discarded;
        PT_REQUIRE(engine.poll_event(discarded));
        PT_REQUIRE(engine.poll_event(discarded));
        PT_REQUIRE(engine.poll_event(discarded));
        std::vector<Event> replacement_batch;
        replacement_batch.push_back(Event{
            patchtray::EVENT_PLUGIN_PARAM_DISCOVERY, 0,
            R"({"node_id":"cleanup-blocked","status":"discovering","marker":"replacement"})"});
        replacement_batch.push_back(Event{
            patchtray::EVENT_PLUGIN_CAPABILITIES, 0,
            R"({"node_id":"cleanup-blocked","marker":"replacement"})"});
        replacement_batch.push_back(Event{
            patchtray::EVENT_PLUGIN_PARAMS, 0,
            R"({"node_id":"cleanup-blocked","marker":"replacement"})"});
        PT_REQUIRE(impl.push_authoritative_event_batch(
                       std::move(replacement_batch), "cleanup-blocked",
                       blocked_new) ==
                   patchtray::AuthoritativeBatchResult::Queued);
        PT_REQUIRE(impl.deferred_plugin_param_failures.size() == 1u);

        // Rapid A -> B -> C replacement while A remains deferred must retain
        // B's distinct invalidation. Collapsing it into A would allow the
        // queued B snapshot to persist and reject C's later handshake.
        TestPlugin* blocked_latest_raw = nullptr;
        auto blocked_latest = make_plugin_handle(
            "test://cleanup-blocked-latest", blocked_latest_raw);
        impl.plugin_cache["cleanup-blocked"] =
            PluginCacheEntry{blocked_latest};
        PT_REQUIRE(impl.publish_plugin_param_invalidation(
            "cleanup-blocked", blocked_new, "9102"));
        PT_REQUIRE(blocked_new->parameter_invalidation_emitted);
        PT_REQUIRE(impl.deferred_plugin_param_failures.size() == 2u);

        const auto blocked_events = drain_events(engine);
        const auto first_invalidation = std::find_if(
            blocked_events.begin(), blocked_events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find(R"("request_token": "9101")") !=
                           std::string::npos;
            });
        const auto replacement_params = std::find_if(
            blocked_events.begin(), blocked_events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAMS &&
                       event.message.find("replacement") != std::string::npos;
            });
        const auto second_invalidation = std::find_if(
            blocked_events.begin(), blocked_events.end(), [](const Event& event) {
                return event.kind == patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                       event.message.find(R"("request_token": "9102")") !=
                           std::string::npos;
            });
        PT_REQUIRE(first_invalidation != blocked_events.end());
        PT_REQUIRE(replacement_params != blocked_events.end());
        PT_REQUIRE(second_invalidation != blocked_events.end());
        PT_REQUIRE(first_invalidation < replacement_params);
        PT_REQUIRE(replacement_params < second_invalidation);
        PT_REQUIRE(std::count_if(
                       blocked_events.begin(), blocked_events.end(),
                       [](const Event& event) {
                           return event.kind ==
                                      patchtray::EVENT_PLUGIN_PARAM_DISCOVERY &&
                                  event.message.find("invalidated") !=
                                      std::string::npos;
                       }) == 2);
        PT_REQUIRE(impl.deferred_plugin_param_failures.empty());
    }

    // --- Part 8: terminal state closes hydration admission before on_error,
    // and the old callback cannot poison a fresh same-handle lifecycle. Force
    // the old job's authoritative batch to fail permanently, block its real
    // engine on_error before plugin_mutex, then request the now-cached catalog.
    {
        TestPlugin* raw = nullptr;
        auto plugin = make_plugin_handle("test://terminal-race", raw);
        raw->add_test_parameter(1, 0.5f);
        impl.plugin_cache["terminal-race"] = PluginCacheEntry{plugin};

        std::atomic<bool> error_entered{false};
        std::atomic<bool> replacement_request_done{false};
        std::shared_ptr<patchtray::ParameterDiscoveryJob> terminal_job;
        impl.authoritative_batch_payload_limit_for_test = 1u;
        impl.parameter_discovery_on_error_before_lock_for_test =
            [&](patchtray::ParameterDiscoveryJob* self) {
                {
                    std::lock_guard<std::mutex> lock(impl.plugin_mutex);
                    const auto registered =
                        impl.param_discovery_jobs.find("terminal-race");
                    if (registered != impl.param_discovery_jobs.end() &&
                        registered->second.get() == self) {
                        terminal_job = registered->second;
                    }
                }
                // The failed base pair did not commit the cache. Let a fresh
                // same-handle request rebuild and publish successfully.
                impl.authoritative_batch_payload_limit_for_test =
                    limits::kEventPayloadBytes;
                error_entered.store(true, std::memory_order_release);
                while (!replacement_request_done.load(
                    std::memory_order_acquire)) {
                    std::this_thread::yield();
                }
            };
        std::thread requester([&] {
            while (!error_entered.load(std::memory_order_acquire)) {
                std::this_thread::yield();
            }
            impl.get_plugin_params(R"({"node_id":"terminal-race"})");
            replacement_request_done.store(true, std::memory_order_release);
        });
        impl.get_plugin_params(R"({"node_id":"terminal-race"})");
        PT_REQUIRE(pump_messages_until([&] {
            return replacement_request_done.load(std::memory_order_acquire);
        }));
        requester.join();
        impl.parameter_discovery_on_error_before_lock_for_test = {};
        impl.authoritative_batch_payload_limit_for_test =
            limits::kEventPayloadBytes;
        PT_REQUIRE(terminal_job != nullptr);
        PT_REQUIRE(terminal_job->finished());
        PT_REQUIRE(!terminal_job->appendHydrateIds({1}));
        std::vector<Event> race_events;
        PT_REQUIRE(pump_messages_until([&] {
            const auto events = drain_events(engine);
            race_events.insert(race_events.end(), events.begin(), events.end());
            return impl.param_discovery_jobs.find("terminal-race") ==
                       impl.param_discovery_jobs.end() &&
                   contains_event(race_events,
                                  patchtray::EVENT_PLUGIN_PARAMS,
                                  "terminal-race");
        }));
        PT_REQUIRE(contains_event(race_events, patchtray::EVENT_PLUGIN_PARAMS,
                                  "terminal-race"));
        PT_REQUIRE(!contains_event(race_events,
                                   patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                   "\"status\":\"error\""));
    }

    // --- Part 9: a legitimate large VST3 catalog is safely truncated rather
    // than rejected wholesale. This preserves compatibility with instruments
    // that expose broad automation surfaces while retaining the memory bound.
    {
        FakeCatalogController excessive_controller;
        excessive_controller.report_parameter_count(
            static_cast<Steinberg::int32>(limits::kPluginParameters + 1u));
        FakeComponent excessive_component(excessive_controller);
        FakeVST3Client excessive_client(excessive_component);
        auto instance = std::make_unique<TestPlugin>(&excessive_client);
        auto plugin = std::make_shared<HostedPlugin>();
        plugin->path = "test://excessive-parameter-count";
        plugin->instance = std::move(instance);
        impl.plugin_cache["excessive-parameter-count"] =
            PluginCacheEntry{plugin};

        impl.get_plugin_params(
            R"({"node_id":"excessive-parameter-count"})");
        PT_REQUIRE(pump_messages_until([&] {
            std::lock_guard<std::mutex> lock(impl.plugin_mutex);
            return impl.param_discovery_jobs.find(
                       "excessive-parameter-count") ==
                   impl.param_discovery_jobs.end();
        }));
        const auto count_events = drain_events(engine);
        PT_REQUIRE(excessive_controller.parameter_info_calls.load() ==
                   static_cast<int>(limits::kPluginParameters));
        PT_REQUIRE(contains_event(count_events,
                                  patchtray::EVENT_PLUGIN_PARAMS,
                                  "excessive-parameter-count"));
        PT_REQUIRE(!contains_event(count_events,
                                   patchtray::EVENT_PLUGIN_PARAM_DISCOVERY,
                                   "\"status\":\"error\""));
    }
}

void test_39_metadata_worker_value_contract_and_shutdown() {
    const patchtray::ParameterCatalogIdentity identity{
        "metadata-\"\\\n-node", std::numeric_limits<std::uint64_t>::max(), 7};

    patchtray::ParameterCatalogValue descriptor;
    descriptor.id = 42;
    descriptor.title = "Gain \"quoted\" \\ line\nnext";
    descriptor.short_title = "Gain";
    descriptor.units = "dB";
    descriptor.plain_minimum = "-60";
    descriptor.plain_maximum = "12";
    descriptor.default_value_normalized =
        std::numeric_limits<double>::quiet_NaN();
    descriptor.current_value_normalized =
        std::numeric_limits<double>::infinity();
    descriptor.mod_depth = -std::numeric_limits<double>::infinity();

    const auto snapshot_json = patchtray::serializeParameterCatalogSnapshot(
        identity, {descriptor});
    const auto snapshot = juce::JSON::parse(juce::String::fromUTF8(
        snapshot_json.data(), static_cast<int>(snapshot_json.size())));
    auto* snapshot_object = snapshot.getDynamicObject();
    PT_REQUIRE(snapshot_object != nullptr);
    PT_REQUIRE(static_cast<int>(snapshot_object->getProperty("schema_version")) == 2);
    PT_REQUIRE(snapshot_object->getProperty("node_id").toString().toStdString() ==
               identity.node_id);
    PT_REQUIRE(snapshot_object->getProperty("plugin_generation").toString() ==
               "18446744073709551615");
    const auto params_value = snapshot_object->getProperty("params");
    auto* params = params_value.getArray();
    PT_REQUIRE(params != nullptr && params->size() == 1);
    auto* serialized_descriptor = params->getReference(0).getDynamicObject();
    PT_REQUIRE(serialized_descriptor != nullptr);
    PT_REQUIRE(serialized_descriptor->getProperty("title").toString().toStdString() ==
               descriptor.title);
    PT_REQUIRE(static_cast<double>(serialized_descriptor->getProperty(
                   "defaultValueNormalized")) == 0.0);
    PT_REQUIRE(static_cast<double>(serialized_descriptor->getProperty(
                   "currentValueNormalized")) == 0.0);
    PT_REQUIRE(static_cast<double>(serialized_descriptor->getProperty("modDepth")) ==
               0.0);
    PT_REQUIRE(serialized_descriptor->getProperty("plainMinimum").toString().toStdString() ==
               descriptor.plain_minimum);
    PT_REQUIRE(serialized_descriptor->getProperty("plainMaximum").toString().toStdString() ==
               descriptor.plain_maximum);

    patchtray::ParameterCapabilityValue capabilities;
    capabilities.audio_inputs = -4;
    capabilities.audio_outputs = 999;
    const auto capabilities_json = patchtray::serializeParameterCapabilities(
        identity, capabilities);
    const auto capabilities_value = juce::JSON::parse(juce::String::fromUTF8(
        capabilities_json.data(), static_cast<int>(capabilities_json.size())));
    auto* capabilities_object = capabilities_value.getDynamicObject();
    PT_REQUIRE(capabilities_object != nullptr);
    PT_REQUIRE(static_cast<int>(capabilities_object->getProperty("schema_version")) ==
               1);
    PT_REQUIRE(static_cast<int>(capabilities_object->getProperty("audio_inputs")) ==
               0);
    PT_REQUIRE(static_cast<int>(capabilities_object->getProperty("audio_outputs")) ==
               limits::kChannelsPerNode);

    patchtray::ParameterMetadataPatch patch;
    patch.id = descriptor.id;
    patch.has_value_seed = true;
    patch.plain_minimum = "0";
    patch.plain_maximum = "500";
    patch.value_seed.normalized = std::numeric_limits<double>::quiet_NaN();
    patch.value_seed.plain = "-3.0 \"dB\"";
    const auto delta_json = patchtray::serializeParameterMetadataDelta(
        identity, {patch});
    const auto delta_value = juce::JSON::parse(juce::String::fromUTF8(
        delta_json.data(), static_cast<int>(delta_json.size())));
    auto* delta_object = delta_value.getDynamicObject();
    PT_REQUIRE(delta_object != nullptr);
    PT_REQUIRE(static_cast<int>(delta_object->getProperty("schema_version")) == 1);
    const auto patches_value = delta_object->getProperty("patches");
    auto* patches = patches_value.getArray();
    PT_REQUIRE(patches != nullptr && patches->size() == 1);
    auto* serialized_patch = patches->getReference(0).getDynamicObject();
    PT_REQUIRE(serialized_patch != nullptr);
    auto* value_seed =
        serialized_patch->getProperty("valueSeed").getDynamicObject();
    PT_REQUIRE(value_seed != nullptr);
    PT_REQUIRE(static_cast<double>(value_seed->getProperty("normalized")) == 0.0);
    PT_REQUIRE(value_seed->getProperty("plain").toString().toStdString() ==
               patch.value_seed.plain);
    PT_REQUIRE(serialized_patch->getProperty("plainMinimum").toString().toStdString() ==
               patch.plain_minimum);
    PT_REQUIRE(serialized_patch->getProperty("plainMaximum").toString().toStdString() ==
               patch.plain_maximum);

    patchtray::ParameterMetadataWorker worker(2);
    patchtray::ParameterCatalogTask task;
    task.request_id = 901;
    task.identity = identity;
    task.catalog.push_back(descriptor);
    std::mutex completion_mutex;
    std::condition_variable completion_ready;
    std::optional<patchtray::ParameterCatalogResult> result;
    PT_REQUIRE(worker.enqueueCatalog(
        std::move(task), [&](patchtray::ParameterCatalogResult completed) {
            std::lock_guard<std::mutex> lock(completion_mutex);
            result.emplace(std::move(completed));
            completion_ready.notify_one();
        }));
    {
        std::unique_lock<std::mutex> lock(completion_mutex);
        PT_REQUIRE(completion_ready.wait_for(
            lock, 2s, [&] { return result.has_value(); }));
    }
    PT_REQUIRE(result->succeeded());
    PT_REQUIRE(result->request_id == 901);
    PT_REQUIRE(result->catalog.size() == 1);
    PT_REQUIRE(std::isfinite(result->catalog[0].default_value_normalized));
    PT_REQUIRE(!result->snapshot_json.empty() &&
               !result->capabilities_json.empty());

    patchtray::ParameterMetadataTask cancelled_task;
    cancelled_task.request_id = 902;
    cancelled_task.identity = identity;
    auto cancellation = cancelled_task.cancellation;
    cancellation.cancel();
    std::atomic<bool> cancelled_completion{false};
    PT_REQUIRE(cancellation.cancelled());
    PT_REQUIRE(!worker.enqueueMetadata(
        std::move(cancelled_task), [&](auto) { cancelled_completion = true; }));
    PT_REQUIRE(!cancelled_completion.load());

    worker.shutdown();
    PT_REQUIRE(!worker.accepting());
    patchtray::ParameterMetadataTask after_shutdown;
    after_shutdown.identity = identity;
    PT_REQUIRE(!worker.enqueueMetadata(std::move(after_shutdown), [](auto) {}));

    // Shutdown while one item is active must cancel that callback, discard all
    // queued callbacks, reject new admission, and join the worker before it
    // returns. The test-only gate makes the race deterministic without putting
    // sleeps or plugin/controller ownership into the production work item.
    patchtray::ParameterMetadataWorker shutdown_worker(4);
    std::atomic<bool> active_entered{false};
    std::atomic<bool> release_active{false};
    std::atomic<int> shutdown_callbacks{0};
    shutdown_worker.setBeforeProcessForTest([&] {
        active_entered.store(true, std::memory_order_release);
        while (!release_active.load(std::memory_order_acquire)) {
            std::this_thread::yield();
        }
    });

    patchtray::ParameterCatalogTask active_task;
    active_task.request_id = 903;
    active_task.identity = identity;
    active_task.catalog.push_back(descriptor);
    PT_REQUIRE(shutdown_worker.enqueueCatalog(
        std::move(active_task),
        [&](auto) { shutdown_callbacks.fetch_add(1); }));
    PT_REQUIRE(wait_until(
        [&] { return active_entered.load(std::memory_order_acquire); }));
    for (std::uint64_t request_id : {904u, 905u}) {
        patchtray::ParameterMetadataTask queued_task;
        queued_task.request_id = request_id;
        queued_task.identity = identity;
        queued_task.patches.push_back(patch);
        PT_REQUIRE(shutdown_worker.enqueueMetadata(
            std::move(queued_task),
            [&](auto) { shutdown_callbacks.fetch_add(1); }));
    }
    PT_REQUIRE(shutdown_worker.pending() == 2u);

    std::atomic<bool> shutdown_returned{false};
    std::thread shutdown_thread([&] {
        shutdown_worker.shutdown();
        shutdown_returned.store(true, std::memory_order_release);
    });
    PT_REQUIRE(wait_until([&] { return !shutdown_worker.accepting(); }));
    PT_REQUIRE(shutdown_worker.pending() == 0u);
    PT_REQUIRE(!shutdown_returned.load(std::memory_order_acquire));
    release_active.store(true, std::memory_order_release);
    shutdown_thread.join();
    PT_REQUIRE(shutdown_returned.load(std::memory_order_acquire));
    PT_REQUIRE(shutdown_callbacks.load(std::memory_order_acquire) == 0);
}

void test_38_probe_contract_and_stale_graph_publication_guard() {
    // The C ABI rejects malformed requests before initializing JUCE or touching
    // any AudioEngine state, and always returns bounded, terminated diagnostics.
    std::array<char, 128> code{};
    std::array<char, 2048> message{};
    PT_REQUIRE(patchtray_probe_vst3(
                   nullptr, 48000.0, 512, 2, 2, nullptr, nullptr,
                   code.data(), code.size(),
                   message.data(), message.size()) == 0);
    PT_REQUIRE(std::string(code.data()) == "probe_invalid_argument");
    PT_REQUIRE(std::string(message.data()) ==
               "VST3 probe arguments are invalid");

    std::array<char, 5> short_code{'x', 'x', 'x', 'x', 'x'};
    std::array<char, 8> short_message{
        'x', 'x', 'x', 'x', 'x', 'x', 'x', 'x'};
    PT_REQUIRE(patchtray_probe_vst3(
                   "", 48000.0, 512, 2, 2, nullptr, nullptr,
                   short_code.data(),
                   short_code.size(), short_message.data(),
                   short_message.size()) == 0);
    PT_REQUIRE(short_code.back() == '\0');
    PT_REQUIRE(short_message.back() == '\0');
    PT_REQUIRE(std::string(short_code.data()) == "prob");
    PT_REQUIRE(std::string(short_message.data()) == "VST3 pr");

    struct ProbeStageTrace {
        std::array<const char*, 8> stages{};
        std::size_t count{};
    } trace;
    const auto record_stage = [](const char* stage, void* context) noexcept {
        auto& trace = *static_cast<ProbeStageTrace*>(context);
        if (trace.count < trace.stages.size()) {
            trace.stages[trace.count++] = stage;
        }
    };
    code.fill(0);
    message.fill(0);
    PT_REQUIRE(patchtray_probe_vst3(
                   "C:/PatchTray/does-not-exist/Fixture.vst3", 48000.0,
                   512, 2, 2, record_stage, &trace, code.data(), code.size(),
                   message.data(), message.size()) == 0);
    PT_REQUIRE(std::string(code.data()) == "probe_plugin_not_found");
    PT_REQUIRE(trace.count == 2);
    PT_REQUIRE(std::string(trace.stages[0]) == "initialization");
    PT_REQUIRE(std::string(trace.stages[1]) == "discovery");

    // Candidate construction may finish after a newer control-thread apply
    // has taken session authority. The final guard rejects it without changing
    // the immutable live graph, ownership cache, or graph generation.
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.set_graph(valid_io_graph());
    (void) drain_events(engine);
    auto* const original_graph = impl.active_graph.get();
    const auto original_generation = impl.active_graph->generation;
    const auto next_generation = impl.next_graph_generation;
    impl.session_generation.store(12, std::memory_order_release);

    impl.set_graph(valid_io_graph(), 11);

    PT_REQUIRE(!impl.last_graph_apply_succeeded);
    PT_REQUIRE(impl.last_graph_apply_superseded);
    PT_REQUIRE(impl.last_graph_error_code ==
               patchtray::apply_result_code::kApplySuperseded);
    PT_REQUIRE(impl.active_graph.get() == original_graph);
    PT_REQUIRE(impl.active_graph->generation == original_generation);
    PT_REQUIRE(impl.next_graph_generation == next_generation);
    PT_REQUIRE(drain_events(engine).empty());
}

void test_40_graph_build_continuation_yields_and_cancels_after_vendor_call() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    auto format = std::make_unique<TestPluginFormat>();
    auto* format_raw = format.get();
    impl.plugin_format_manager.addFormat(std::move(format));
    impl.session_generation.store(41, std::memory_order_release);

    juce::MemoryBlock state;
    const std::array<std::uint8_t, 3> state_bytes{1, 2, 3};
    state.append(state_bytes.data(), state_bytes.size());
    const auto encoded = juce::Base64::toBase64(
        state.getData(), state.getSize()).toStdString();
    const auto graph = [&](const char* id, const char* path) {
        return std::string{"{\"nodes\":[{\"id\":\""} + id +
            "\",\"type\":\"plugin\",\"path\":\"" + path +
            "\",\"num_inputs\":2,\"num_outputs\":2,\"state\":\"" +
            encoded + "\"}],\"connections\":[]}";
    };

    std::vector<std::string> stages;
    impl.graph_build_stage_for_test =
        [&](std::uint64_t, const char* stage) { stages.emplace_back(stage); };
    auto transaction = std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    transaction->request_id = 900;
    transaction->session_generation = 41;
    std::optional<patchtray::GraphApplyOutcome> outcome;
    impl.set_graph_async(
        graph("p", "fake://continuation"), 41, false, transaction,
        [&](patchtray::GraphApplyOutcome result) {
            outcome.emplace(std::move(result));
        });
    PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }));
    PT_REQUIRE(outcome->succeeded);
    PT_REQUIRE(transaction->publication_committed.load());
    PT_REQUIRE(format_raw->created.size() == 1);
    PT_REQUIRE(format_raw->created[0]->set_state_calls.load() == 1);
    // The prepared final compiler must not repeat either state restore or reset.
    PT_REQUIRE(format_raw->created[0]->reset_calls.load() == 1);
    const auto stage_index = [&](const char* name) {
        const auto found = std::find(stages.begin(), stages.end(), name);
        PT_REQUIRE(found != stages.end());
        return static_cast<std::size_t>(std::distance(stages.begin(), found));
    };
    PT_REQUIRE(stage_index("describe_plugin") < stage_index("create_plugin"));
    PT_REQUIRE(stage_index("create_plugin") < stage_index("configure_plugin"));
    PT_REQUIRE(stage_index("configure_plugin") < stage_index("prepare_plugin"));
    PT_REQUIRE(stage_index("prepare_plugin") < stage_index("activate_plugin"));
    PT_REQUIRE(stage_index("activate_plugin") < stage_index("restore_state"));
    PT_REQUIRE(stage_index("restore_state") < stage_index("reset_plugin"));
    PT_REQUIRE(stage_index("reset_plugin") < stage_index("prepare_old_resets"));
    PT_REQUIRE(stage_index("prepare_old_resets") <
               stage_index("finalize_candidate"));
    // Lifecycle calls have individual continuation boundaries. Cheap steps
    // may share a bounded UI batch; a slow vendor call ends that batch.
    PT_REQUIRE(std::count(stages.begin(), stages.end(), "restore_state") == 5);
    PT_REQUIRE(std::count(stages.begin(), stages.end(), "reset_plugin") == 2);
    PT_REQUIRE(transaction->progress_sequence.load() >= stages.size());
    // Identity-less kind-22 publication was retired; discovery owns the typed
    // capabilities+catalog pair.
    PT_REQUIRE(!contains_event(drain_events(engine),
                               patchtray::EVENT_PLUGIN_CAPABILITIES));

    auto* const published_graph = impl.active_graph.get();
    const auto published_generation = impl.active_graph->generation;
    stages.clear();
    auto cancelled = std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    cancelled->request_id = 901;
    cancelled->session_generation = 41;
    format_raw->state_observer = [cancelled](TestPlugin&) {
        // Cancellation lands inside the indivisible state vendor call. The
        // post-call checkpoint must stop the job before reset/publication.
        cancelled->cancel_requested.store(true, std::memory_order_release);
    };
    std::optional<patchtray::GraphApplyOutcome> cancelled_outcome;
    impl.set_graph_async(
        graph("q", "fake://cancel-after-state"), 41, false, cancelled,
        [&](patchtray::GraphApplyOutcome result) {
            cancelled_outcome.emplace(std::move(result));
        });
    PT_REQUIRE(pump_messages_until(
        [&] { return cancelled_outcome.has_value(); }));
    PT_REQUIRE(cancelled_outcome->cancelled);
    PT_REQUIRE(cancelled_outcome->error_code ==
               patchtray::apply_result_code::kApplyCancelled);
    PT_REQUIRE(!cancelled->publication_committed.load());
    PT_REQUIRE(impl.active_graph.get() == published_graph);
    PT_REQUIRE(impl.active_graph->generation == published_generation);
    PT_REQUIRE(std::find(stages.begin(), stages.end(), "restore_state") !=
               stages.end());
    PT_REQUIRE(std::find(stages.begin(), stages.end(), "reset_plugin") ==
               stages.end());
    impl.graph_build_stage_for_test = {};
}

void test_41_graph_build_supersedes_at_every_yield_stage() {
    constexpr std::array<const char*, 17> stages{
        "validate", "midi_union", "select_node", "describe_plugin", "create_plugin",
        "plugin_accepts_midi", "plugin_produces_midi", "plugin_midi_effect", "plugin_mpe",
        "configure_plugin", "prepare_plugin", "activate_plugin",
        "restore_state", "reset_plugin", "insert_node",
        "prepare_old_resets", "finalize_candidate"};

    juce::MemoryBlock state;
    const std::array<std::uint8_t, 3> state_bytes{4, 5, 6};
    state.append(state_bytes.data(), state_bytes.size());
    const auto encoded = juce::Base64::toBase64(
        state.getData(), state.getSize()).toStdString();

    for (std::size_t stage_index = 0; stage_index < stages.size();
         ++stage_index) {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        impl.plugin_format_manager.addFormat(
            std::make_unique<TestPluginFormat>());
        impl.set_graph(valid_io_graph());
        (void) drain_events(engine);
        auto* const original_graph = impl.active_graph.get();
        const auto original_graph_generation = impl.active_graph->generation;
        PT_REQUIRE(impl.midi_registry.required_sources().empty());
        impl.session_generation.store(41, std::memory_order_release);

        const auto candidate =
            std::string{"{\"nodes\":[{\"id\":\"p\",\"type\":\"plugin\","}
            + "\"path\":\"fake://supersede-" +
            std::to_string(stage_index) +
            "\",\"num_inputs\":2,\"num_outputs\":2,\"state\":\"" +
            encoded + "\"}],\"connections\":[]}";
        const auto target_stage = std::string{stages[stage_index]};
        bool invalidated = false;
        impl.graph_build_stage_for_test =
            [&](std::uint64_t, const char* observed) {
                if (!invalidated && target_stage == observed) {
                    invalidated = true;
                    impl.session_generation.fetch_add(
                        1, std::memory_order_acq_rel);
                }
            };
        auto transaction =
            std::make_shared<AudioEngine::Impl::ApplyTransaction>();
        transaction->request_id = 1000 + stage_index;
        transaction->session_generation = 41;
        std::optional<patchtray::GraphApplyOutcome> outcome;
        impl.set_graph_async(
            candidate, 41, false, transaction,
            [&](patchtray::GraphApplyOutcome result) {
                outcome.emplace(std::move(result));
            });
        PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }));
        PT_REQUIRE(invalidated);
        PT_REQUIRE(outcome->superseded);
        PT_REQUIRE(!outcome->succeeded);
        PT_REQUIRE(outcome->error_code ==
                   patchtray::apply_result_code::kApplySuperseded);
        PT_REQUIRE(!transaction->publication_committed.load());
        PT_REQUIRE(impl.active_graph.get() == original_graph);
        PT_REQUIRE(impl.active_graph->generation == original_graph_generation);
        PT_REQUIRE(impl.midi_registry.required_sources().empty());
        impl.graph_build_stage_for_test = {};
    }
}

void test_live_plugin_description_avoids_reprobing_loaded_modules() {
    AudioEngine engine{AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    auto format = std::make_unique<TestPluginFormat>();
    auto* observed = format.get();
    impl.plugin_format_manager.addFormat(std::move(format));
    impl.set_graph(plugin_graph("fake://live-description", true));
    PT_REQUIRE(impl.last_graph_apply_succeeded);
    const auto original = impl.plugin_cache.at("p").plugin;
    PT_REQUIRE(observed->description_scans == 1);
    PT_REQUIRE(original->description.has_value());

    impl.session_generation.store(41);
    std::optional<patchtray::GraphApplyOutcome> outcome;
    impl.set_graph_async(plugin_graph("fake://live-description", true), 41, false, nullptr,
        [&](auto result) { outcome.emplace(std::move(result)); });
    PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }));
    PT_REQUIRE(outcome->succeeded);
    PT_REQUIRE(impl.plugin_cache.at("p").plugin != original);
    PT_REQUIRE(observed->description_scans == 1);
    PT_REQUIRE(impl.plugin_cache.at("p").plugin->description->uniqueId ==
               original->description->uniqueId);

    impl.set_graph(valid_io_graph());
    PT_REQUIRE(impl.last_graph_apply_succeeded);
    PT_REQUIRE(!impl.live_plugin_description("fake://live-description"));
    impl.set_graph(plugin_graph("fake://live-description", true));
    PT_REQUIRE(impl.last_graph_apply_succeeded);
    PT_REQUIRE(observed->description_scans == 2);
    outcome.reset();
    impl.set_graph_async(R"({"nodes":[
        {"id":"p","type":"plugin","path":"fake://new-batch","num_inputs":2,"num_outputs":2},
        {"id":"q","type":"plugin","path":"fake://new-batch","num_inputs":2,"num_outputs":2}
        ],"connections":[]})", 41, false, nullptr,
        [&](auto result) { outcome.emplace(std::move(result)); });
    PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }));
    PT_REQUIRE(outcome->succeeded);
    PT_REQUIRE(observed->description_scans == 3);
    PT_REQUIRE(impl.plugin_cache.at("p").plugin != impl.plugin_cache.at("q").plugin);
}

void test_engine_restart_waits_for_stopped_control_thread() {
    AudioEngine engine;
    PT_REQUIRE(engine.start());
    PT_REQUIRE(!engine.start());
    PT_REQUIRE(engine.send_command(Command{kPing, 0, "before restart"}));
    require_event(engine, patchtray::EVENT_ACK, "pong: before restart");

    // Block event delivery, including the old loop's final stopped event, so
    // that thread cannot finish before restart begins. This forces an overlap
    // instead of relying on a fast stop/start race winning by chance.
    std::unique_lock<std::mutex> event_lock(engine.impl_->evt_mutex);
    PT_REQUIRE(engine.send_command(Command{kPing, 0, "blocked before restart"}));
    engine.stop();
    PT_REQUIRE(!engine.is_running());

    std::promise<void> restart_entered;
    auto entered = restart_entered.get_future();
    auto restarted = std::async(std::launch::async, [&] {
        restart_entered.set_value();
        return engine.start();
    });
    const bool restart_began = entered.wait_for(2s) == std::future_status::ready;
    const bool resumed_before_exit = restart_began &&
        wait_until([&] { return engine.is_running(); }, 250ms);
    event_lock.unlock();

    const bool restart_completed =
        restarted.wait_for(2s) == std::future_status::ready;
    if (!restart_completed) {
        // Recover the broken ordering: its old loop was revived before join.
        // Signalling stop again lets that loop exit and keeps this regression
        // from hanging the entire suite when the fix is removed.
        engine.stop();
        if (restarted.wait_for(2s) != std::future_status::ready) {
            std::cerr << "Engine restart did not finish after recovery stop\n";
            std::terminate();
        }
    }
    const bool restart_succeeded = restarted.get();
    PT_REQUIRE(restart_began);
    PT_REQUIRE(!resumed_before_exit);
    PT_REQUIRE(restart_completed);
    PT_REQUIRE(restart_succeeded);
    PT_REQUIRE(engine.is_running());
    PT_REQUIRE(!engine.start());
    PT_REQUIRE(engine.send_command(Command{kPing, 0, "after restart"}));
    require_event(engine, patchtray::EVENT_ACK, "pong: after restart");
}

void test_dedicated_juce_thread_keeps_host_dispatching_during_vendor_stalls() {
    // Use the production constructor; existing unit cases explicitly own/pump
    // JUCE on the test thread so they can inspect engine internals synchronously.
    const auto host_thread = GetCurrentThreadId();
    AudioEngine engine;
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    PT_REQUIRE(mm != nullptr && !mm->isThisTheMessageThread());
    auto on_juce = [&](auto action) {
        auto task = std::make_shared<std::packaged_task<void()>>(std::move(action));
        auto result = task->get_future();
        PT_REQUIRE(juce::MessageManager::callAsync([task] { (*task)(); }));
        result.get();
    };
    static int host_ticks = 0;
    host_ticks = 0;
    const auto timer = SetTimer(nullptr, 0, USER_TIMER_MINIMUM,
        [](HWND, UINT, UINT_PTR, DWORD) { ++host_ticks; });
    PT_REQUIRE(timer != 0);
    struct StopTimer {
        UINT_PTR id;
        ~StopTimer() { KillTimer(nullptr, id); }
    } stop_timer{timer};
    PT_REQUIRE(engine.start());
    on_juce([&] {
        engine.impl_->plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());
    });
    for (const bool editor_open : {false, true}) {
        std::atomic<bool> blocked{false};
        std::promise<void> applied;
        auto finished = applied.get_future();
        on_juce([&] {
            auto& impl = *engine.impl_;
            if (editor_open) {
                juce::String error;
                auto plugin = impl.create_plugin_instance("fake://editor", 2, 2, 48000, 512, error);
                auto window = std::make_unique<patchtray::PluginEditorWindow>(
                    new juce::GenericAudioProcessorEditor(*plugin->instance), "Isolation test", [] {});
                auto hwnd = static_cast<HWND>(window->getPeer()->getNativeHandle());
                PT_REQUIRE(GetWindowThreadProcessId(hwnd, nullptr) == GetCurrentThreadId());
                PT_REQUIRE(GetCurrentThreadId() != host_thread);
                PT_REQUIRE(GetParent(hwnd) == nullptr);
                PT_REQUIRE(GetWindow(hwnd, GW_OWNER) == nullptr);
                impl.editor_windows.emplace("isolation", EditorEntry{plugin, std::move(window)});
            }
            impl.session_generation.store(41);
            impl.graph_build_stage_for_test = [&](std::uint64_t, const char* stage) {
                if (std::string_view(stage) == "create_plugin") {
                    blocked.store(true);
                    std::this_thread::sleep_for(2s);
                    blocked.store(false);
                }
            };
            impl.set_graph_async(plugin_graph(editor_open ? "fake://open" : "fake://closed", true),
                41, false, nullptr, [&](auto outcome) {
                    if (outcome.succeeded) applied.set_value();
                    else applied.set_exception(std::make_exception_ptr(std::runtime_error("graph failed")));
                });
        });
        PT_REQUIRE(wait_until([&] { return blocked.load(); }));
        const int before = host_ticks;
        PT_REQUIRE(engine.send_command(Command{kPing, 0, "during vendor stall"}));
        bool pong = false;
        const auto deadline = std::chrono::steady_clock::now() + 1s;
        while (std::chrono::steady_clock::now() < deadline) {
            MSG message{};
            while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            Event event;
            while (engine.poll_event(event)) {
                if (event.message == "pong: during vendor stall") pong = true;
            }
            std::this_thread::sleep_for(1ms);
        }
        const bool still_blocked = blocked.load();
        const int ticks_during_stall = host_ticks - before;
        finished.get();
        on_juce([&] {
            engine.impl_->graph_build_stage_for_test = {};
            engine.impl_->editor_windows.clear();
        });
        PT_REQUIRE(still_blocked);
        PT_REQUIRE(ticks_during_stall >= 10);
        PT_REQUIRE(pong);
    }
    // Destructor must stop/join both threads and destroy JUCE on its owner.
}

void test_plugin_work_queue_services_native_timers_and_releases_on_shutdown() {
    // A callAsync heartbeat would falsely pass with continuous posted work:
    // Windows gives those messages priority over input/paint/WM_TIMER.
    static int heartbeats = 0;
    heartbeats = 0;
    const auto timer = SetTimer(nullptr, 0, USER_TIMER_MINIMUM,
        [](HWND, UINT, UINT_PTR, DWORD) { ++heartbeats; });
    PT_REQUIRE(timer != 0);
    struct StopTimer {
        UINT_PTR id;
        ~StopTimer() { KillTimer(nullptr, id); }
    } stop_timer{timer};

    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());
    impl.session_generation.store(41);
    int heartbeat_at_creation = -1;
    int heartbeat_at_prepare = -1;
    impl.graph_build_stage_for_test = [&](std::uint64_t, const char* stage) {
        if (std::string_view(stage) == "create_plugin") heartbeat_at_creation = heartbeats;
        if (std::string_view(stage) == "prepare_plugin") heartbeat_at_prepare = heartbeats;
        // Deterministic simulated expensive phases, independent of installed VSTs.
        std::this_thread::sleep_for(8ms);
    };
    std::optional<patchtray::GraphApplyOutcome> outcome;
    impl.set_graph_async(plugin_graph("fake://timer-yield", true), 41, false, nullptr,
        [&](auto result) { outcome.emplace(std::move(result)); });
    PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }));
    PT_REQUIRE(outcome->succeeded);
    PT_REQUIRE(heartbeat_at_creation >= 0);
    PT_REQUIRE(heartbeat_at_prepare > heartbeat_at_creation);
    impl.graph_build_stage_for_test = {};

    // Cross-thread admission and shutdown without another timer turn must not
    // retain captured plugin owners or execute abandoned work.
    const auto queue = impl.plugin_work_queue;
    auto owner = std::make_shared<int>(0);
    std::weak_ptr<int> weak_owner = owner;
    bool ran = false;
    bool accepted = false;
    std::thread producer([&] {
        accepted = queue->post([owner, &ran] { ran = true; });
    });
    producer.join();
    PT_REQUIRE(accepted);
    owner.reset();
    PT_REQUIRE(!weak_owner.expired());
    queue->shutdown();
    PT_REQUIRE(weak_owner.expired());
    PT_REQUIRE(!ran);
    PT_REQUIRE(!queue->post([] {}));
}

void test_42_replacement_jobs_share_the_stable_midi_rollback_baseline() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    const auto midi_graph = [](const char* id, const char* identifier) {
        return std::string{"{\"schema_version\":3,\"nodes\":[{\"id\":\""} +
            id + "\",\"type\":\"midi_input\",\"midi_binding\":{" +
            "\"identifier\":\"" + identifier +
            "\",\"name\":\"Missing Test MIDI\",\"protocol\":\"midi1\"}}]," +
            "\"connections\":[]}";
    };

    impl.set_graph(midi_graph("old", "midi-old"));
    PT_REQUIRE(impl.last_graph_apply_succeeded);
    auto* const original_graph = impl.active_graph.get();
    auto required = impl.midi_registry.required_sources();
    PT_REQUIRE(required.size() == 1);
    PT_REQUIRE(required[0].identifier == "midi-old");
    impl.session_generation.store(41, std::memory_order_release);

    auto first = std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    first->request_id = 1101;
    first->session_generation = 41;
    auto second = std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    second->request_id = 1102;
    second->session_generation = 41;
    std::optional<patchtray::GraphApplyOutcome> first_outcome;
    std::optional<patchtray::GraphApplyOutcome> second_outcome;
    bool second_started = false;
    impl.graph_build_stage_for_test =
        [&](std::uint64_t request_id, const char* stage) {
            if (std::string_view{stage} != "select_node") return;
            if (request_id == first->request_id && !second_started) {
                second_started = true;
                // The first job has already installed old+A as its temporary
                // union. The replacement must inherit the stable old-only
                // rollback baseline before cancelling the first job.
                impl.set_graph_async(
                    midi_graph("b", "midi-b"), 41, false, second,
                    [&](patchtray::GraphApplyOutcome result) {
                        second_outcome.emplace(std::move(result));
                    });
            } else if (request_id == second->request_id) {
                second->cancel_requested.store(true, std::memory_order_release);
            }
        };
    impl.set_graph_async(
        midi_graph("a", "midi-a"), 41, false, first,
        [&](patchtray::GraphApplyOutcome result) {
            first_outcome.emplace(std::move(result));
        });
    PT_REQUIRE(pump_messages_until([&] {
        return first_outcome.has_value() && second_outcome.has_value();
    }));
    PT_REQUIRE(second_started);
    PT_REQUIRE(first_outcome->cancelled);
    PT_REQUIRE(second_outcome->cancelled);
    PT_REQUIRE(impl.active_graph.get() == original_graph);
    required = impl.midi_registry.required_sources();
    PT_REQUIRE(required.size() == 1);
    PT_REQUIRE(required[0].identifier == "midi-old");
    impl.graph_build_stage_for_test = {};
}

void test_43_old_midi_plugin_resets_yield_one_per_ui_turn() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;

    TestPlugin* first_raw = nullptr;
    TestPlugin* second_raw = nullptr;
    auto first = make_plugin_handle("test://old-midi-1", first_raw);
    auto second = make_plugin_handle("test://old-midi-2", second_raw);

    auto old_graph = std::make_unique<GraphSnapshot>();
    old_graph->generation = 40;
    old_graph->nodes.push_back(make_node("midi-1", NodeKind::MidiInput, 0, 0));
    old_graph->nodes.push_back(
        make_node("plugin-1", NodeKind::Plugin, 2, 2,
                  first->instance.get()));
    old_graph->nodes.push_back(make_node("midi-2", NodeKind::MidiInput, 0, 0));
    old_graph->nodes.push_back(
        make_node("plugin-2", NodeKind::Plugin, 2, 2,
                  second->instance.get()));
    old_graph->plugin_handles = {PluginHandle{}, first, PluginHandle{}, second};
    for (std::size_t index = 0; index < old_graph->nodes.size(); ++index) {
        old_graph->node_index.emplace(
            old_graph->nodes[index].id.toStdString(), index);
    }
    old_graph->incoming_midi_routes.resize(old_graph->nodes.size());
    old_graph->incoming_midi_routes[1].push_back(
        CompiledMidiRoute{0, 0, 0xffffu});
    old_graph->incoming_midi_routes[3].push_back(
        CompiledMidiRoute{2, 1, 0xffffu});
    impl.active_graph = std::move(old_graph);
    impl.plugin_cache.emplace("plugin-1", PluginCacheEntry{first});
    impl.plugin_cache.emplace("plugin-2", PluginCacheEntry{second});
    impl.next_graph_generation = 41;
    impl.session_generation.store(77, std::memory_order_release);
    auto* const original_graph = impl.active_graph.get();
    impl.audio_callback.set_graph_snapshot(original_graph);
    impl.audio_callback.set_session_ready(false);
    impl.audio_callback_registered.store(true, std::memory_order_release);

    // A cancellation at the last pre-publication turn must leave both the
    // authoritative graph and its MIDI processor state completely untouched.
    auto cancelled =
        std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    cancelled->request_id = 1200;
    cancelled->session_generation = 77;
    impl.graph_build_stage_for_test =
        [&](std::uint64_t request_id, const char* stage) {
            if (request_id == cancelled->request_id &&
                std::string_view{stage} == "finalize_candidate") {
                cancelled->cancel_requested.store(true,
                                                  std::memory_order_release);
            }
        };
    std::optional<patchtray::GraphApplyOutcome> cancelled_outcome;
    impl.set_graph_async(
        valid_io_graph(), 77, false, cancelled,
        [&](patchtray::GraphApplyOutcome result) {
            cancelled_outcome.emplace(std::move(result));
        });
    PT_REQUIRE(pump_messages_until(
        [&] { return cancelled_outcome.has_value(); }));
    PT_REQUIRE(cancelled_outcome->cancelled);
    PT_REQUIRE(!cancelled->publication_committed.load());
    PT_REQUIRE(impl.active_graph.get() == original_graph);
    PT_REQUIRE(impl.audio_callback.graph_snapshot_.load(
                   std::memory_order_acquire) == original_graph);
    PT_REQUIRE(first_raw->reset_calls.load() == 0);
    PT_REQUIRE(second_raw->reset_calls.load() == 0);

    std::vector<int> reset_counts_at_turn_start;
    int reset_count_at_finalize = -1;
    bool every_reset_was_callback_safe = true;
    auto transaction =
        std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    transaction->request_id = 1201;
    transaction->session_generation = 77;
    impl.graph_build_stage_for_test =
        [&](std::uint64_t request_id, const char* stage) {
            if (request_id != transaction->request_id) return;
            const int total = first_raw->reset_calls.load() +
                              second_raw->reset_calls.load();
            if (std::string_view{stage} == "reset_old_plugin") {
                reset_counts_at_turn_start.push_back(total);
                every_reset_was_callback_safe =
                    every_reset_was_callback_safe &&
                    transaction->publication_committed.load(
                        std::memory_order_acquire) &&
                    !impl.audio_callback.session_ready() &&
                    impl.audio_callback.callbacks_in_flight_.load(
                        std::memory_order_acquire) == 0 &&
                    impl.active_graph.get() != original_graph &&
                    impl.audio_callback.graph_snapshot_.load(
                        std::memory_order_acquire) == impl.active_graph.get();
            } else if (std::string_view{stage} == "finalize_candidate") {
                reset_count_at_finalize = total;
            }
        };

    std::optional<patchtray::GraphApplyOutcome> outcome;
    impl.set_graph_async(
        valid_io_graph(), 77, false, transaction,
        [&](patchtray::GraphApplyOutcome result) {
            outcome.emplace(std::move(result));
        });
    PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }));
    PT_REQUIRE(outcome->succeeded);
    PT_REQUIRE(transaction->publication_committed.load());
    PT_REQUIRE(reset_counts_at_turn_start == std::vector<int>({0, 1}));
    PT_REQUIRE(reset_count_at_finalize == 0);
    PT_REQUIRE(every_reset_was_callback_safe);
    PT_REQUIRE(first_raw->reset_calls.load() == 1);
    PT_REQUIRE(second_raw->reset_calls.load() == 1);
    impl.audio_callback_registered.store(false, std::memory_order_release);
    impl.graph_build_stage_for_test = {};
}

void test_44_superseded_postpublication_cleanup_skips_reused_handles() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;

    TestPlugin* reused_raw = nullptr;
    TestPlugin* detached_raw = nullptr;
    auto reused = make_plugin_handle("test://reused-midi", reused_raw);
    auto detached = make_plugin_handle("test://detached-midi", detached_raw);
    reused_raw->accepts_midi = true;
    reused->accepts_midi = true;

    auto old_graph = std::make_unique<GraphSnapshot>();
    old_graph->generation = 50;
    old_graph->nodes.push_back(
        make_node("midi-old-reused", NodeKind::MidiInput, 0, 0));
    old_graph->nodes.push_back(
        make_node("plugin-reused", NodeKind::Plugin, 2, 2,
                  reused->instance.get()));
    old_graph->nodes.push_back(
        make_node("midi-old-detached", NodeKind::MidiInput, 0, 0));
    old_graph->nodes.push_back(
        make_node("plugin-detached", NodeKind::Plugin, 2, 2,
                  detached->instance.get()));
    old_graph->plugin_handles = {
        PluginHandle{}, reused, PluginHandle{}, detached};
    for (std::size_t index = 0; index < old_graph->nodes.size(); ++index) {
        old_graph->node_index.emplace(
            old_graph->nodes[index].id.toStdString(), index);
    }
    old_graph->incoming_midi_routes.resize(old_graph->nodes.size());
    old_graph->incoming_midi_routes[1].push_back(
        CompiledMidiRoute{0, 0, 0xffffu});
    old_graph->incoming_midi_routes[3].push_back(
        CompiledMidiRoute{2, 1, 0xffffu});
    impl.active_graph = std::move(old_graph);
    impl.plugin_cache.emplace("plugin-reused", PluginCacheEntry{reused});
    impl.plugin_cache.emplace("plugin-detached", PluginCacheEntry{detached});
    impl.next_graph_generation = 51;
    impl.session_generation.store(91, std::memory_order_release);

    // The first apply changes the MIDI route on the reused plug-in and removes
    // the other plug-in, so both old handles are queued for post-publication
    // reset. A newer publication below keeps the first exact handle live.
    // Both are live edits; the nested synchronous apply reads this flag.
    impl.preserve_existing_plugin_instances_for_apply = true;
    const auto graph_with_reused_handle = [] {
        return std::string{R"({"schema_version":3,"nodes":[{"id":"midi-new","type":"midi_input","midi_binding":{"identifier":"missing-new-midi","name":"Missing New MIDI","protocol":"midi1"}},{"id":"plugin-reused","type":"plugin","path":"test://reused-midi","num_inputs":2,"num_outputs":2}],"connections":[{"kind":"midi","source":"midi-new","target":"plugin-reused"}]})"};
    };

    auto transaction =
        std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    transaction->request_id = 1301;
    transaction->session_generation = 91;
    bool newer_graph_published = false;
    std::vector<int> reset_counts_at_turn_start;
    impl.graph_build_stage_for_test =
        [&](std::uint64_t request_id, const char* stage) {
            if (request_id != transaction->request_id ||
                std::string_view{stage} != "reset_old_plugin") {
                return;
            }
            reset_counts_at_turn_start.push_back(
                reused_raw->reset_calls.load() +
                detached_raw->reset_calls.load());
            if (newer_graph_published) return;

            // Supersede after the old graph has published but before its first
            // retained reset target is inspected. The synchronous apply makes
            // the publication boundary deterministic within this test hook.
            transaction->cancel_requested.store(true,
                                                 std::memory_order_release);
            impl.session_generation.store(92, std::memory_order_release);
            impl.set_graph(graph_with_reused_handle(), 92);
            PT_REQUIRE(impl.last_graph_apply_succeeded);
            PT_REQUIRE(impl.active_graph);
            const auto node =
                impl.active_graph->node_index.find("plugin-reused");
            PT_REQUIRE(node != impl.active_graph->node_index.end());
            PT_REQUIRE(node->second <
                       impl.active_graph->plugin_handles.size());
            PT_REQUIRE(impl.active_graph->plugin_handles[node->second] ==
                       reused);
            newer_graph_published = true;
        };

    std::optional<patchtray::GraphApplyOutcome> outcome;
    impl.set_graph_async(
        graph_with_reused_handle(), 91, true, transaction,
        [&](patchtray::GraphApplyOutcome result) {
            outcome.emplace(std::move(result));
        });
    PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }));
    PT_REQUIRE(newer_graph_published);
    // Publication already won for the older transaction. Superseding its
    // cleanup cannot rewrite that terminal result into a cancellation.
    PT_REQUIRE(outcome->succeeded);
    PT_REQUIRE(transaction->publication_committed.load(
        std::memory_order_acquire));
    PT_REQUIRE(reset_counts_at_turn_start == std::vector<int>({0, 0}));
    PT_REQUIRE(reused_raw->reset_calls.load() == 0);
    PT_REQUIRE(detached_raw->reset_calls.load() == 1);
    impl.graph_build_stage_for_test = {};
}

// Applies a graph through the continuation the application uses.
patchtray::GraphApplyOutcome apply_graph_async(AudioEngine::Impl& impl,
                                               const std::string& json,
                                               bool preserve_plugin_instances) {
    std::optional<patchtray::GraphApplyOutcome> outcome;
    impl.set_graph_async(
        json, impl.session_generation.load(std::memory_order_acquire),
        preserve_plugin_instances, nullptr,
        [&](patchtray::GraphApplyOutcome result) {
            outcome.emplace(std::move(result));
        });
    PT_REQUIRE(pump_messages_until([&] { return outcome.has_value(); }, 5000ms));
    return std::move(*outcome);
}

enum class SavedState { absent, empty, blob };

// The same node id and path every time; only the saved state differs.
std::string plugin_document(SavedState state, bool bypassed = false) {
    std::string json =
        R"({"nodes":[{"id":"p","type":"plugin","path":"fake://document","num_inputs":2,"num_outputs":2)";
    if (bypassed) json += R"(,"bypassed":true)";
    if (state == SavedState::empty) json += R"(,"state":"")";
    if (state == SavedState::blob) json += R"(,"state":"AQID")";
    return json + R"(}],"connections":[]})";
}

void test_document_replacement_starts_fresh_and_live_edits_keep_instances() {
    const std::vector<std::uint8_t> saved{1, 2, 3};
    const std::vector<std::uint8_t> edited{9, 8, 7, 6};
    const auto hosted = [](const PluginHandle& handle) -> TestPlugin& {
        return static_cast<TestPlugin&>(*handle->instance);
    };

    // The continuation and the synchronous compiler each decide on reuse.
    for (const bool async : {true, false}) {
        AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
        auto& impl = *engine.impl_;
        auto format = std::make_unique<TestPluginFormat>();
        auto* format_raw = format.get();
        impl.plugin_format_manager.addFormat(std::move(format));
        impl.session_generation.store(41, std::memory_order_release);

        const auto apply = [&](const std::string& json, bool preserve) {
            if (async) {
                const auto outcome = apply_graph_async(impl, json, preserve);
                PT_REQUIRE_DETAIL(outcome.succeeded, outcome.error_message);
            } else {
                impl.preserve_existing_plugin_instances_for_apply = preserve;
                impl.set_graph(json);
                PT_REQUIRE_DETAIL(impl.last_graph_apply_succeeded,
                                  impl.last_graph_error_message);
            }
            PluginHandle handle = impl.plugin_cache.at("p").plugin;
            PT_REQUIRE(impl.active_graph->plugin_handles.at(0) == handle);
            PT_REQUIRE(impl.active_graph->nodes.at(0).plugin ==
                       handle->instance.get());
            return handle;
        };

        auto live = apply(plugin_document(SavedState::blob), false);
        PT_REQUIRE(hosted(live).state == saved);

        for (const auto state :
             {SavedState::absent, SavedState::empty, SavedState::blob}) {
            // Settings the user changed since the document was last saved.
            hosted(live).state = edited;
            const int restores = hosted(live).set_state_calls.load();
            const auto created = format_raw->created.size();

            // A live edit keeps them, even if it carries an older saved state.
            PT_REQUIRE(apply(plugin_document(state), true) == live);
            PT_REQUIRE(format_raw->created.size() == created);
            PT_REQUIRE(hosted(live).set_state_calls.load() == restores);
            PT_REQUIRE(hosted(live).state == edited);

            // Opening a document gives its saved state or factory defaults,
            // never the settings of the instance that happened to be running.
            const bool has_blob = state == SavedState::blob;
            const auto opened = apply(plugin_document(state), false);
            PT_REQUIRE(opened != live);
            PT_REQUIRE(format_raw->created.size() == created + 1);
            PT_REQUIRE(hosted(opened).state ==
                       (has_blob ? saved : std::vector<std::uint8_t>{}));
            PT_REQUIRE(hosted(opened).set_state_calls.load() ==
                       (has_blob ? 1 : 0));
            PT_REQUIRE(hosted(opened).prepare_calls.load() ==
                       (has_blob ? 2 : 1));
            PT_REQUIRE(!hosted(opened).isSuspended());

            // The outgoing instance is replaced, not rewritten.
            PT_REQUIRE(hosted(live).set_state_calls.load() == restores);
            PT_REQUIRE(hosted(live).state == edited);
            live = opened;
        }

        // Bypassing is a live edit. Re-enabling clears the stale tail once.
        hosted(live).state = edited;
        const int resets = hosted(live).reset_calls.load();
        PT_REQUIRE(apply(plugin_document(SavedState::absent, true), true) == live);
        PT_REQUIRE(hosted(live).reset_calls.load() == resets);
        PT_REQUIRE(apply(plugin_document(SavedState::absent), true) == live);
        PT_REQUIRE(hosted(live).reset_calls.load() == resets + 1);
        PT_REQUIRE(hosted(live).state == edited);
    }
}

void test_failed_document_replacement_keeps_the_live_instance() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    auto format = std::make_unique<TestPluginFormat>();
    auto* format_raw = format.get();
    impl.plugin_format_manager.addFormat(std::move(format));
    impl.session_generation.store(41, std::memory_order_release);

    PT_REQUIRE(apply_graph_async(
                   impl, plugin_document(SavedState::blob), false).succeeded);
    const auto live = impl.plugin_cache.at("p").plugin;
    auto& plugin = static_cast<TestPlugin&>(*live->instance);
    const std::vector<std::uint8_t> edited{9, 8, 7, 6};
    plugin.state = edited;
    const int resets = plugin.reset_calls.load();
    auto* const original_graph = impl.active_graph.get();

    // "p" gets its fresh instance before "q" turns out to be missing.
    const auto outcome = apply_graph_async(impl, R"({"nodes":[
        {"id":"p","type":"plugin","path":"fake://document","num_inputs":2,"num_outputs":2},
        {"id":"q","type":"plugin","path":"missing://document","num_inputs":2,"num_outputs":2}
        ],"connections":[]})", false);
    PT_REQUIRE(!outcome.succeeded);
    PT_REQUIRE_DETAIL(outcome.error_message.find("plugin node failed: q") !=
                          std::string::npos,
                      outcome.error_message);
    PT_REQUIRE(format_raw->created.size() == 2);

    PT_REQUIRE(impl.active_graph.get() == original_graph);
    PT_REQUIRE(impl.plugin_cache.size() == 1);
    PT_REQUIRE(impl.plugin_cache.at("p").plugin == live);
    PT_REQUIRE(plugin.state == edited);
    PT_REQUIRE(plugin.set_state_calls.load() == 1);
    PT_REQUIRE(plugin.reset_calls.load() == resets);
    PT_REQUIRE(!plugin.isSuspended());
}

// The node belongs to `document`, which must outlive it.
juce::DynamicObject& graph_node(const juce::var& document, const char* id) {
    if (const auto* nodes = document["nodes"].getArray()) {
        for (const auto& node : *nodes) {
            if (node["id"].toString() == id) return *node.getDynamicObject();
        }
    }
    fail("the document contains the node", __FILE__, __LINE__, id);
}

// What a preset save receives from the engine.
std::string capture_graph(AudioEngine& engine) {
    (void) drain_events(engine);
    engine.impl_->get_graph();
    for (const auto& event : drain_events(engine)) {
        if (event.kind != patchtray::EVENT_GRAPH_STATE) continue;
        PT_REQUIRE_DETAIL(event.code == 0, event.message);
        return event.message;
    }
    fail("get_graph publishes the serialized graph", __FILE__, __LINE__);
}

// Stands in for a device thread: calls the real callback until destroyed.
class CallbackPump final {
public:
    explicit CallbackPump(patchtray::AudioEngineCallback& callback)
        : thread_([this, &callback] {
              std::array<std::array<float, 64>, 2> input{};
              std::array<std::array<float, 64>, 2> output{};
              const float* inputs[] = {input[0].data(), input[1].data()};
              float* outputs[] = {output[0].data(), output[1].data()};
              const juce::AudioIODeviceCallbackContext context{};
              while (running_.load(std::memory_order_acquire)) {
                  callback.audioDeviceIOCallbackWithContext(
                      inputs, 2, outputs, 2, 64, context);
                  std::this_thread::sleep_for(1ms);
              }
          }) {}
    ~CallbackPump() {
        running_.store(false, std::memory_order_release);
        thread_.join();
    }
    CallbackPump(const CallbackPump&) = delete;
    CallbackPump& operator=(const CallbackPump&) = delete;

private:
    std::atomic<bool> running_{true};
    std::thread thread_;
};

// A live session for the lifetime of the object, without a device.
class LiveAudio final {
public:
    explicit LiveAudio(AudioEngine::Impl& impl) : impl_(impl) {
        impl_.audio_callback_registered.store(true, std::memory_order_release);
        impl_.audio_callback.set_session_ready(true);
        pump_.emplace(impl_.audio_callback);
    }
    ~LiveAudio() {
        pump_.reset();
        impl_.audio_callback.set_session_ready(false);
        impl_.audio_callback_registered.store(false, std::memory_order_release);
    }
    LiveAudio(const LiveAudio&) = delete;
    LiveAudio& operator=(const LiveAudio&) = delete;

private:
    AudioEngine::Impl& impl_;
    std::optional<CallbackPump> pump_;
};

void test_capture_delivers_queued_parameters_without_racing_the_callback() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());
    impl.set_graph(R"({"nodes":[
        {"id":"live","type":"plugin","path":"fake://live","num_inputs":2,"num_outputs":2},
        {"id":"bypassed","type":"plugin","path":"fake://bypassed","num_inputs":2,"num_outputs":2,"bypassed":true},
        {"id":"muted","type":"plugin","path":"fake://muted","num_inputs":2,"num_outputs":2,"muted":true},
        {"id":"failed","type":"plugin","path":"fake://failed","num_inputs":2,"num_outputs":2}
        ],"connections":[]})");
    PT_REQUIRE_DETAIL(impl.last_graph_apply_succeeded,
                      impl.last_graph_error_message);
    const auto hosted = [&](const char* id) -> TestPlugin& {
        return static_cast<TestPlugin&>(
            *impl.plugin_cache.at(id).plugin->instance);
    };
    auto& live = hosted("live");
    auto& bypassed = hosted("bypassed");
    auto& muted = hosted("muted");
    auto& failed = hosted("failed");
    impl.active_graph->nodes.at(impl.active_graph->node_index.at("failed"))
        .failed.store(true, std::memory_order_release);

    const auto change_all = [&](int value) {
        for (auto* plugin : {&live, &bypassed, &muted, &failed}) {
            plugin->queued_change.store(value);
        }
    };
    const auto saved = [](const juce::var& document, const char* id, int value) {
        const auto byte = static_cast<std::uint8_t>(value);
        return graph_node(document, id).getProperty("state").toString() ==
               juce::Base64::toBase64(&byte, 1);
    };
    const auto capture = [&] {
        return juce::JSON::parse(juce::String(capture_graph(engine)));
    };

    // Audio is stopped, so nothing else will ever process these plug-ins.
    change_all(1);
    auto document = capture();
    PT_REQUIRE(saved(document, "live", 1));
    PT_REQUIRE(saved(document, "bypassed", 1));
    PT_REQUIRE(saved(document, "muted", 1));
    // No audio was rendered, and a failed plug-in was not entered again.
    PT_REQUIRE(live.process_calls.load() == 1 && live.empty_blocks.load() == 1);
    PT_REQUIRE(failed.process_calls.load() == 0);

    // While audio runs, the callback delivers to the live plug-in itself. Only
    // the plug-ins it skips are processed here.
    impl.audio_callback_registered.store(true, std::memory_order_release);
    impl.audio_callback.set_session_ready(true);
    {
        const CallbackPump pump{impl.audio_callback};
        for (int value = 2; value < 12; ++value) {
            change_all(value);
            document = capture();
            PT_REQUIRE(saved(document, "live", value));
            PT_REQUIRE(saved(document, "bypassed", value));
            PT_REQUIRE(saved(document, "muted", value));
        }
        PT_REQUIRE(live.empty_blocks.load() == 1);
        PT_REQUIRE(bypassed.process_calls.load() ==
                   bypassed.empty_blocks.load());

        // The same plug-in once the bypass control takes it off the callback.
        impl.set_node_runtime_control(
            R"({"node_id":"live","action":"bypass","value":true})");
        change_all(12);
        PT_REQUIRE(saved(capture(), "live", 12));
        PT_REQUIRE(live.empty_blocks.load() == 2);
        impl.set_node_runtime_control(
            R"({"node_id":"live","action":"bypass","value":false})");

        // A muted session keeps calling back but processes nothing.
        impl.audio_callback.set_session_ready(false);
        change_all(13);
        PT_REQUIRE(saved(capture(), "live", 13));
        PT_REQUIRE(live.empty_blocks.load() == 3);
        impl.audio_callback.set_session_ready(true);
    }

    // A stalled stream may resume at any moment, so its live plug-in is left
    // alone. Capture still succeeds with the last state that was delivered.
    const int live_calls = live.process_calls.load();
    change_all(14);
    document = capture();
    PT_REQUIRE(!saved(document, "live", 14));
    PT_REQUIRE(live.process_calls.load() == live_calls);
    PT_REQUIRE(saved(document, "bypassed", 14));

    // A callback stuck inside the graph might have started before the bypass.
    live.enable_process_gate();
    const int bypassed_calls = bypassed.process_calls.load();
    {
        const CallbackPump pump{impl.audio_callback};
        const bool entered = live.wait_for_process_gate();
        bypassed.queued_change.store(15);
        document = capture();
        const int calls = bypassed.process_calls.load();
        live.release_process_gate();
        PT_REQUIRE(entered);
        PT_REQUIRE(calls == bypassed_calls);
    }
    PT_REQUIRE(saved(capture(), "bypassed", 15));

    impl.audio_callback.set_session_ready(false);
    impl.audio_callback_registered.store(false, std::memory_order_release);
}

void test_reload_delivers_queued_parameters_but_never_reenters_a_faulted_plugin() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());
    impl.set_graph(R"({"nodes":[
        {"id":"live","type":"plugin","path":"fake://live","num_inputs":2,"num_outputs":2},
        {"id":"bypassed","type":"plugin","path":"fake://bypassed","num_inputs":2,"num_outputs":2,"bypassed":true}
        ],"connections":[]})");
    PT_REQUIRE_DETAIL(impl.last_graph_apply_succeeded,
                      impl.last_graph_error_message);
    const auto index = [&](const char* id) {
        return impl.active_graph->node_index.at(id);
    };
    const auto failed = [&](const char* id) -> std::atomic<bool>& {
        return impl.active_graph->nodes.at(index(id)).failed;
    };
    const auto hosted = [&](const char* id) {
        return impl.active_graph->plugin_handles.at(index(id));
    };
    const auto test_plugin = [](const PluginHandle& handle) -> TestPlugin& {
        return static_cast<TestPlugin&>(*handle->instance);
    };
    using State = std::vector<std::uint8_t>;
    // Reloads right after a change and returns the state that came across.
    const auto reload = [&](const char* id, int change) -> State {
        const auto previous = hosted(id);
        test_plugin(previous).queued_change.store(change);
        (void) drain_events(engine);
        impl.reload_plugin(id, true);
        PT_REQUIRE(contains_event(drain_events(engine), patchtray::EVENT_ACK,
                                  std::string{"plugin reloaded: "} + id));
        PT_REQUIRE(hosted(id) != previous);
        PT_REQUIRE(!failed(id).load());
        return test_plugin(hosted(id)).state;
    };

    // Stopped: only the plug-in being reloaded is processed.
    auto original = hosted("live");
    PT_REQUIRE(reload("live", 1) == State{1});
    PT_REQUIRE(test_plugin(original).process_calls.load() == 1);
    PT_REQUIRE(test_plugin(original).empty_blocks.load() == 1);
    PT_REQUIRE(test_plugin(hosted("bypassed")).process_calls.load() == 0);

    // Running: the callback delivers to the live plug-in, and only the one it
    // skips is processed by the reload.
    {
        const LiveAudio audio{impl};
        original = hosted("live");
        PT_REQUIRE(reload("live", 2) == State{2});
        PT_REQUIRE(test_plugin(original).empty_blocks.load() == 0);
        original = hosted("bypassed");
        PT_REQUIRE(reload("bypassed", 3) == State{3});
        PT_REQUIRE(test_plugin(original).process_calls.load() == 1);
        PT_REQUIRE(test_plugin(original).empty_blocks.load() == 1);
    }

    // A plug-in that faulted earlier recovers from its last good state.
    original = hosted("live");
    failed("live").store(true);
    const int calls = test_plugin(original).process_calls.load();
    PT_REQUIRE(reload("live", 4) == State{2});
    PT_REQUIRE(test_plugin(original).process_calls.load() == calls);

    // One that faults during a save is bypassed like any other, not retried.
    original = hosted("bypassed");
    test_plugin(original).throw_in_process.store(true);
    for (int save = 0; save < 2; ++save) {
        (void) capture_graph(engine);
        PT_REQUIRE(failed("bypassed").load());
        PT_REQUIRE(test_plugin(original).process_calls.load() == 1);
    }
    PT_REQUIRE(reload("bypassed", 5) == State{3});
    PT_REQUIRE(test_plugin(original).process_calls.load() == 1);

    // A rejected reload puts the slot back as it was: running or faulted.
    impl.active_graph->incoming_midi_routes.at(index("live")).emplace_back();
    for (const bool faulted : {false, true}) {
        original = hosted("live");
        failed("live").store(faulted);
        (void) drain_events(engine);
        impl.reload_plugin("live", true);
        PT_REQUIRE(contains_event(drain_events(engine), patchtray::EVENT_ERROR,
                                  "[MIDI-03]"));
        PT_REQUIRE(hosted("live") == original);
        PT_REQUIRE(failed("live").load() == faulted);
    }
    impl.active_graph->incoming_midi_routes.at(index("live")).clear();
}

// The standalone state export, as the event carries it.
std::string export_plugin_state(AudioEngine& engine) {
    (void) drain_events(engine);
    engine.impl_->get_plugin_state();
    for (const auto& event : drain_events(engine)) {
        if (event.kind != patchtray::EVENT_PLUGIN_STATE) continue;
        PT_REQUIRE_DETAIL(event.code == 0, event.message);
        return event.message;
    }
    fail("get_plugin_state publishes the state", __FILE__, __LINE__);
}

void test_standalone_export_waits_for_the_callback_and_never_processes() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    TestPlugin* plugin = nullptr;
    impl.active_plugin = make_plugin_handle("test://standalone", plugin);
    impl.active_plugin_path = "test://standalone";
    impl.audio_callback.set_active_plugin(plugin);
    const auto exports = [&](int value) {
        const auto byte = static_cast<std::uint8_t>(value);
        return export_plugin_state(engine) ==
               juce::Base64::toBase64(&byte, 1).toStdString();
    };

    {
        const LiveAudio audio{impl};
        for (int value = 1; value < 11; ++value) {
            plugin->queued_change.store(value);
            PT_REQUIRE(exports(value));
        }
    }
    // Only the callback knows whether this plug-in has faulted, so a stopped
    // one is exported as it is.
    const int calls = plugin->process_calls.load();
    plugin->queued_change.store(11);
    PT_REQUIRE(exports(10));
    PT_REQUIRE(plugin->process_calls.load() == calls);
    PT_REQUIRE(plugin->empty_blocks.load() == 0);

    // After a fault the callback drops the plug-in, and the export still works.
    plugin->throw_in_process.store(true);
    {
        const LiveAudio audio{impl};
        PT_REQUIRE(exports(10));
        PT_REQUIRE(exports(10));
    }
    PT_REQUIRE(plugin->process_calls.load() == calls + 1);
    impl.audio_callback.set_active_plugin(nullptr);
}

// The opt-in tests below host the real VST3 built from testing/rune-vst3. The
// file must carry the fixture's name and strings before anything loads it, so
// the variable cannot point the suite at an installed plug-in.
juce::File require_gain_fixture() {
    const auto path = juce::SystemStats::getEnvironmentVariable(
        "PATCHTRAY_TEST_GAIN_VST3", {});
    if (path.isEmpty()) {
        throw TestSkipped("PATCHTRAY_TEST_GAIN_VST3 is not set; see "
                          "testing/rune-vst3/engine-roundtrip.md");
    }
    const auto detail = path.toStdString();
    PT_REQUIRE_DETAIL(juce::File::isAbsolutePath(path), detail);
    const juce::File file{path};
    PT_REQUIRE_DETAIL(file.getFileName() == "PatchTrayTestGain.vst3", detail);
    PT_REQUIRE_DETAIL(file.existsAsFile(), detail);
    PT_REQUIRE_DETAIL(file.getSize() < 4 * 1024 * 1024, detail);
    juce::MemoryBlock image;
    PT_REQUIRE_DETAIL(file.loadFileAsData(image), detail);
    const std::string_view bytes{static_cast<const char*>(image.getData()),
                                 image.getSize()};
    PT_REQUIRE_DETAIL(bytes.find("PatchTray Test Gain") != bytes.npos, detail);
    PT_REQUIRE_DETAIL(bytes.find("PatchTray Tests") != bytes.npos, detail);
    return file;
}

std::string gain_document(const juce::File& fixture,
                          const std::string& extra_fields = {}) {
    return R"({"schema_version":3,"nodes":[
        {"id":"input","type":"input","num_inputs":0,"num_outputs":2,
         "device_binding":{"mode":"stereo","channels":[0,1]}},
        {"id":"gain","type":"plugin","num_inputs":2,"num_outputs":2,"path":)" +
           juce::JSON::toString(juce::var(fixture.getFullPathName()))
               .toStdString() +
           extra_fields + R"(},
        {"id":"output","type":"output","num_inputs":2,"num_outputs":0,
         "device_binding":{"mode":"stereo","channels":[0,1]}}],
        "connections":[
          {"kind":"audio","source":"input","source_channel":0,"target":"gain","target_channel":0},
          {"kind":"audio","source":"input","source_channel":1,"target":"gain","target_channel":1},
          {"kind":"audio","source":"gain","source_channel":0,"target":"output","target_channel":0},
          {"kind":"audio","source":"gain","source_channel":1,"target":"output","target_channel":1}]})";
}

// Runs the real device callback over synthetic stereo input. Samples are
// multiples of 1/256, so every gain used here is exact in float.
bool graph_scales_by(AudioEngine::Impl& impl, float gain) {
    constexpr int block = 256;
    const juce::AudioIODeviceCallbackContext context{};
    bool exact = true;
    impl.audio_callback.set_session_ready(true);
    for (const int samples : {block, block, 88}) {
        std::array<std::array<float, block>, 2> input{};
        std::array<std::array<float, block>, 2> output{};
        for (int channel = 0; channel < 2; ++channel) {
            for (int i = 0; i < samples; ++i) {
                input[channel][i] =
                    static_cast<float>((i * 37 + channel * 101) % 255 - 127) /
                    256.0f;
            }
            output[channel].fill(7.0f);
        }
        const float* inputs[] = {input[0].data(), input[1].data()};
        float* outputs[] = {output[0].data(), output[1].data()};
        impl.audio_callback.audioDeviceIOCallbackWithContext(
            inputs, 2, outputs, 2, samples, context);
        for (int channel = 0; channel < 2; ++channel) {
            for (int i = 0; i < samples; ++i) {
                exact = exact &&
                        output[channel][i] == input[channel][i] * gain;
            }
        }
    }
    impl.audio_callback.set_session_ready(false);
    return exact;
}

// Hosts the fixture at the format of a 48 kHz, 256-sample stereo device,
// without opening one.
struct GainHarness {
    const juce::File fixture = require_gain_fixture();
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    AudioEngine::Impl& impl = *engine.impl_;

    GainHarness() {
        impl.session_generation.store(41, std::memory_order_release);
        patchtray::DeviceIoLayout layout;
        layout.generation = 1;
        layout.active_input_channels = {0, 1};
        layout.active_output_channels = {0, 1};
        layout.input_absolute_to_callback_slot = {0, 1};
        layout.output_absolute_to_callback_slot = {0, 1};
        impl.current_device_layout = layout;
        impl.audio_callback.set_device_layout(layout);
        impl.audio_callback.sample_rate_.store(48'000.0,
                                               std::memory_order_release);
        impl.audio_callback.buffer_size_.store(256, std::memory_order_release);
    }

    PluginHandle apply(const std::string& document, bool preserve) {
        const auto outcome = apply_graph_async(impl, document, preserve);
        PT_REQUIRE_DETAIL(outcome.succeeded, outcome.error_message);
        return impl.plugin_cache.at("gain").plugin;
    }
    void set_gain(const std::string& normalized) {
        (void) drain_events(engine);
        impl.set_param(R"({"node_id":"gain","param_id":1,"value_norm":)" +
                       normalized + "}");
        PT_REQUIRE(contains_event(drain_events(engine), patchtray::EVENT_ACK,
                                  "set_param applied"));
    }
    void set_bypass(bool bypassed) {
        impl.set_node_runtime_control(
            std::string{R"({"node_id":"gain","action":"bypass","value":)"} +
            (bypassed ? "true}" : "false}"));
    }
    bool scales_by(float gain) { return graph_scales_by(impl, gain); }
};

void test_fixture_vst3_audio_state_and_bypass_round_trip() {
    GainHarness host;
    const auto& fixture = host.fixture;

    // A new document starts at the plug-in's own default, unity.
    const auto original = host.apply(gain_document(fixture), false);
    PT_REQUIRE(original->description.has_value());
    PT_REQUIRE(original->description->name == "PatchTray Test Gain");
    PT_REQUIRE(original->description->pluginFormatName == "VST3");
    PT_REQUIRE(host.scales_by(1.0f));

    host.set_gain("0.75");
    PT_REQUIRE(host.scales_by(1.5f));
    const auto saved = capture_graph(host.engine);
    const auto saved_document = juce::JSON::parse(juce::String(saved));
    const auto saved_state =
        graph_node(saved_document, "gain").getProperty("state").toString();
    PT_REQUIRE(saved_state.isNotEmpty());

    // Move off the saved value, so only a real restore can bring it back. The
    // same document applied as a live edit must leave the new value alone.
    host.set_gain("0.125");
    PT_REQUIRE(host.scales_by(0.25f));
    PT_REQUIRE(host.apply(saved, true) == original);
    PT_REQUIRE(host.scales_by(0.25f));

    const auto restored = host.apply(saved, false);
    PT_REQUIRE(restored != original);
    PT_REQUIRE(host.scales_by(1.5f));

    // Bypass passes the input through without losing the setting behind it.
    graph_node(saved_document, "gain").setProperty("bypassed", true);
    PT_REQUIRE(host.apply(patchtray::json_to_string(saved_document), true) ==
               restored);
    PT_REQUIRE(host.scales_by(1.0f));
    const auto bypassed = capture_graph(host.engine);
    const auto bypassed_document = juce::JSON::parse(juce::String(bypassed));
    PT_REQUIRE(static_cast<bool>(
        graph_node(bypassed_document, "gain").getProperty("bypassed")));
    PT_REQUIRE(graph_node(bypassed_document, "gain").getProperty("state").toString() ==
               saved_state);

    // Both survive reopening, and re-enabling brings the gain back.
    const auto reopened = host.apply(bypassed, false);
    PT_REQUIRE(reopened != restored);
    PT_REQUIRE(host.scales_by(1.0f));
    PT_REQUIRE(host.apply(saved, true) == reopened);
    PT_REQUIRE(host.scales_by(1.5f));

    // The bypass control toggles the running graph without another apply.
    host.set_bypass(true);
    PT_REQUIRE(host.scales_by(1.0f));
    host.set_bypass(false);
    PT_REQUIRE(host.scales_by(1.5f));

    // A document without saved state must not inherit the 1.5x still running.
    for (const std::string state_field : {"", R"(,"state":"")"}) {
        host.set_gain("0.75");
        PT_REQUIRE(host.scales_by(1.5f));
        const auto previous = host.impl.plugin_cache.at("gain").plugin;
        PT_REQUIRE(host.apply(gain_document(fixture, state_field), false) !=
                   previous);
        PT_REQUIRE(host.scales_by(1.0f));
    }
}

void test_fixture_vst3_capture_includes_changes_not_yet_processed() {
    GainHarness host;
    (void) host.apply(gain_document(host.fixture), false);
    PT_REQUIRE(host.scales_by(1.0f));

    // Bypassed: the callback runs, but never reaches the plug-in.
    host.set_bypass(true);
    host.set_gain("0.75");
    PT_REQUIRE(host.scales_by(1.0f));
    auto saved = capture_graph(host.engine);
    PT_REQUIRE(host.scales_by(1.0f));
    host.set_bypass(false);
    PT_REQUIRE(host.scales_by(1.5f));

    (void) host.apply(saved, false);
    PT_REQUIRE(host.scales_by(1.0f));
    host.set_bypass(false);
    PT_REQUIRE(host.scales_by(1.5f));

    // Stopped: no callback runs between the edit and the save.
    host.set_gain("0.125");
    saved = capture_graph(host.engine);
    (void) host.apply(saved, false);
    PT_REQUIRE(host.scales_by(0.25f));

    // Running: each save directly follows the last turn of the knob.
    const std::array<std::pair<const char*, float>, 4> edits{{
        {"0.75", 1.5f}, {"0.125", 0.25f}, {"1", 2.0f}, {"0.25", 0.5f}}};
    std::vector<std::string> documents;
    {
        const LiveAudio audio{host.impl};
        for (const auto& [normalized, gain] : edits) {
            host.set_gain(normalized);
            documents.push_back(capture_graph(host.engine));
        }
    }
    for (std::size_t i = 0; i < edits.size(); ++i) {
        (void) host.apply(documents[i], false);
        PT_REQUIRE_DETAIL(host.scales_by(edits[i].second), edits[i].first);
    }
}

void test_fixture_vst3_reload_keeps_changes_not_yet_processed() {
    GainHarness host;
    auto current = host.apply(gain_document(host.fixture), false);
    PT_REQUIRE(host.scales_by(1.0f));
    const auto reload = [&] {
        (void) drain_events(host.engine);
        host.impl.reload_plugin("gain", true);
        PT_REQUIRE(contains_event(drain_events(host.engine),
                                  patchtray::EVENT_ACK, "plugin reloaded: gain"));
        const auto replacement = host.impl.plugin_cache.at("gain").plugin;
        PT_REQUIRE(replacement != current);
        current = replacement;
    };

    // Bypassed, and still bypassed after the reload.
    host.set_bypass(true);
    host.set_gain("0.75");
    reload();
    PT_REQUIRE(host.scales_by(1.0f));
    host.set_bypass(false);
    PT_REQUIRE(host.scales_by(1.5f));

    // Stopped.
    host.set_gain("0.125");
    reload();
    PT_REQUIRE(host.scales_by(0.25f));

    // Running: each reload directly follows the change.
    const std::array<std::pair<const char*, float>, 3> edits{{
        {"0.75", 1.5f}, {"1", 2.0f}, {"0.25", 0.5f}}};
    for (const auto& [normalized, gain] : edits) {
        {
            const LiveAudio audio{host.impl};
            host.set_gain(normalized);
            reload();
        }
        PT_REQUIRE_DETAIL(host.scales_by(gain), normalized);
    }
}

void test_fixture_vst3_standalone_export_includes_the_last_change() {
    GainHarness host;
    host.impl.load_plugin(host.fixture.getFullPathName());
    PT_REQUIRE(contains_event(drain_events(host.engine),
                              patchtray::EVENT_PLUGIN_STATE, "Loaded"));
    PT_REQUIRE(host.scales_by(1.0f));

    // Without a graph node, only the plug-in's own editor changes parameters.
    const auto turn_knob = [&](float normalized) {
        for (auto* parameter :
             host.impl.active_plugin->instance->getParameters()) {
            if (parameter->getName(64) != "Gain") continue;
            parameter->setValue(normalized);
            return;
        }
        fail("the fixture exposes its gain", __FILE__, __LINE__);
    };
    const std::array<std::pair<float, float>, 3> edits{{
        {0.75f, 1.5f}, {0.125f, 0.25f}, {1.0f, 2.0f}}};
    std::vector<std::string> states;
    {
        const LiveAudio audio{host.impl};
        for (const auto& [normalized, gain] : edits) {
            turn_knob(normalized);
            states.push_back(export_plugin_state(host.engine));
        }
    }
    for (std::size_t i = 0; i < edits.size(); ++i) {
        (void) drain_events(host.engine);
        host.impl.set_plugin_state(states[i]);
        PT_REQUIRE(contains_event(drain_events(host.engine),
                                  patchtray::EVENT_ACK, "plugin state restored"));
        PT_REQUIRE(host.scales_by(edits[i].second));
    }
}

// A graph is copied before its apply is accepted and published much later. The
// plug-in switched in between must not come back with the copied value.
void test_a_switch_during_a_live_edit_is_kept_by_its_graph() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());
    impl.session_generation.store(41, std::memory_order_release);

    const auto send = [&](const char* action, bool value) {
        impl.set_node_runtime_control(
            std::string{R"({"node_id":"p","action":")"} + action +
            R"(","value":)" + (value ? "true}" : "false}"));
    };
    // Accepts an apply, then runs `during` just before its graph goes live.
    const auto apply = [&](const char* path, bool muted, bool preserve,
                           std::function<void()> during = {}) {
        impl.session_generation.fetch_add(1, std::memory_order_acq_rel);
        impl.before_graph_publication_for_test = std::move(during);
        const auto outcome = apply_graph_async(
            impl,
            std::string{R"({"nodes":[{"id":"p","type":"plugin","path":")"} +
                path + R"(","num_inputs":2,"num_outputs":2,"muted":)" +
                (muted ? "true" : "false") + R"(}],"connections":[]})",
            preserve);
        impl.before_graph_publication_for_test = {};
        PT_REQUIRE_DETAIL(outcome.succeeded, outcome.error_message);
    };
    const auto live = [&](bool bypassed, bool muted) {
        const auto& node = impl.active_graph->nodes.at(0);
        return node.bypassed == bypassed && node.muted == muted &&
               node.bypass_active.load() == bypassed &&
               node.mute_active.load() == muted &&
               !node.bypass_pending.load() && !node.mute_pending.load();
    };
    constexpr auto path = "fake://document";
    apply(path, false, false);
    PT_REQUIRE(live(false, false));

    apply(path, false, true, [&] {
        send("mute", true);
        send("bypass", true);
    });
    PT_REQUIRE(live(true, true));

    // An apply accepted after the switches is newer, for example an undo.
    apply(path, false, true);
    PT_REQUIRE(live(false, false));
    send("mute", true);
    PT_REQUIRE(live(false, true));
    apply(path, false, true);
    PT_REQUIRE(live(false, false));

    // The last of several switches counts, also when it turns one off.
    apply(path, true, true, [&] {
        send("mute", false);
        send("mute", true);
        send("mute", false);
    });
    PT_REQUIRE(live(false, false));
    PT_REQUIRE(impl.runtime_switches.size() == 1);

    // Another document, or another plug-in on the same node, starts as saved.
    apply(path, false, false, [&] { send("mute", true); });
    PT_REQUIRE(live(false, false));
    apply("fake://other", false, true, [&] { send("mute", true); });
    PT_REQUIRE(live(false, false));
}

// A controller whose bindings the engine under test holds: CC 75 toggles mute
// on node "p", and CC 74 sets its parameter 7.
class MappedController final : public patchtray::MidiControlSink {
public:
    explicit MappedController(AudioEngine::Impl& impl) : impl_(impl) {
        PT_REQUIRE(registry_.refresh());
    }

    // The application sends them once the graph of their document is live.
    void bind() {
        const std::string source =
            R"("enabled":true,"source":{"device_identifier":"controller-1","protocol":"midi1","device_name":"Controller One"},)";
        bind(R"({"bindings":[{"id":"mute",)" + source +
             R"("match":{"channel":1,"message":{"kind":"cc","number":75}},"transform":{"behavior":"toggle"},"target":{"type":"node_action","node_id":"p","action":"mute"}},{"id":"knob",)" +
             source +
             R"("match":{"channel":1,"message":{"kind":"cc","number":74}},"transform":{"mode":"absolute","pickup":false,"invert":false,"min":0.0,"max":1.0,"sensitivity":1.0},"target":{"type":"node_param","node_id":"p","param_id":7}}]})");
    }
    void bind(const std::string& payload) {
        impl_.midi_control.apply_bindings(payload, registry_, *this);
    }

    // One control tick each.
    void press() { play(75, {127, 0}); }
    void turn(int value) { play(74, {value}); }

    // Runs once, after a tick worked out what to do and before it is done.
    std::function<void()> before_dispatch;

    patchtray::MidiControlTargetState resolve_midi_control_target(
        const patchtray::CompiledMidiControlBinding& binding) override {
        return impl_.resolve_midi_control_target(binding);
    }
    void dispatch_midi_control_parameter(
        const patchtray::CompiledMidiControlBinding& binding,
        double value) override {
        if (before_dispatch) std::exchange(before_dispatch, {})();
        impl_.dispatch_midi_control_parameter(binding, value);
    }
    void dispatch_midi_runtime_control(
        const patchtray::CompiledMidiControlBinding& binding,
        bool value) override {
        if (before_dispatch) std::exchange(before_dispatch, {})();
        impl_.dispatch_midi_runtime_control(binding, value);
    }
    void emit_midi_control_event(std::uint32_t kind,
                                 std::string payload) override {
        impl_.emit_midi_control_event(kind, std::move(payload));
    }

private:
    void play(int controller, const std::vector<int>& values) {
        const auto source = registry_.source_for("controller-1");
        PT_REQUIRE(source != nullptr);
        for (const int value : values) {
            source->handleIncomingMidiMessage(
                nullptr,
                juce::MidiMessage::controllerEvent(1, controller, value));
        }
        impl_.midi_control.process(registry_, *this);
    }

    AudioEngine::Impl& impl_;
    patchtray::MidiDeviceRegistry registry_{
        patchtray::MidiDeviceRegistry::TestBackend{
            [] {
                return std::vector<patchtray::MidiInputDescriptor>{
                    {"controller-1", "Controller One"}};
            },
            [](const std::string&, MidiSourceHandle&) { return true; }}};
};

// The next document can have the same node ids. While it loads, the controls of
// the current one go on working, because it comes back if that fails. Once the
// next graph is live they must not reach it, not even in the middle of a tick.
void test_bindings_end_when_another_document_goes_live() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());
    impl.session_generation.store(41, std::memory_order_release);
    MappedController controller{impl};

    // Returns what the application hears of it.
    const auto apply = [&](bool preserve) {
        (void) drain_events(engine);
        impl.session_generation.fetch_add(1, std::memory_order_acq_rel);
        const auto outcome = apply_graph_async(
            impl, plugin_document(SavedState::absent), preserve);
        PT_REQUIRE_DETAIL(outcome.succeeded, outcome.error_message);
        return drain_events(engine);
    };
    const auto muted = [&] {
        const auto& node = impl.active_graph->nodes.at(0);
        PT_REQUIRE(node.muted == node.mute_active.load());
        return node.muted;
    };
    // Neither a switch nor a complaint that there is nothing to switch.
    const auto silent = [&] {
        const auto events = drain_events(engine);
        return !contains_event(events, patchtray::EVENT_MIDI_RUNTIME_CONTROL) &&
               !contains_event(events, patchtray::EVENT_PARAMETER_CHANGED) &&
               !contains_event(events, patchtray::EVENT_ERROR);
    };

    (void) apply(false);
    controller.bind();
    controller.press();
    PT_REQUIRE(muted());

    // A live edit goes on with them.
    (void) apply(true);
    PT_REQUIRE(!muted());
    controller.press();
    PT_REQUIRE(muted());
    controller.press();
    PT_REQUIRE(!muted());

    // The next document fails to load. The mute made meanwhile stays, and the
    // button works without new bindings.
    bool pressed = false;
    impl.graph_build_stage_for_test = [&](std::uint64_t, const char*) {
        if (!std::exchange(pressed, true)) controller.press();
    };
    impl.session_generation.fetch_add(1, std::memory_order_acq_rel);
    const auto failed = apply_graph_async(impl, R"({"nodes":[
        {"id":"p","type":"plugin","path":"fake://document","num_inputs":2,"num_outputs":2},
        {"id":"q","type":"plugin","path":"missing://document","num_inputs":2,"num_outputs":2}
        ],"connections":[]})", false);
    impl.graph_build_stage_for_test = {};
    PT_REQUIRE(!failed.succeeded && pressed);
    PT_REQUIRE(muted());
    controller.press();
    PT_REQUIRE(!muted());

    // This one loads. The last press still reaches the old graph, and is
    // reported before the new one.
    bool muted_before = false;
    impl.before_graph_publication_for_test = [&] {
        controller.press();
        muted_before = muted();
    };
    const auto events = apply(false);
    impl.before_graph_publication_for_test = {};
    PT_REQUIRE(muted_before && !muted());
    const auto reported = std::find_if(
        events.begin(), events.end(), [](const Event& event) {
            return event.kind == patchtray::EVENT_MIDI_RUNTIME_CONTROL;
        });
    PT_REQUIRE(reported != events.end());
    PT_REQUIRE(contains_event({reported, events.end()}, patchtray::EVENT_ACK,
                              "graph snapshot applied"));
    controller.press();
    PT_REQUIRE(!muted() && silent());
    // Bindings that are refused do not bring the old ones back.
    controller.bind("{}");
    (void) drain_events(engine);
    controller.press();
    PT_REQUIRE(!muted() && silent());
    controller.bind();
    controller.press();
    PT_REQUIRE(muted());
    controller.press();
    PT_REQUIRE(!muted());

    // The next graph goes live between the two halves of a tick.
    controller.before_dispatch = [&] { (void) apply(false); };
    controller.press();
    PT_REQUIRE(!controller.before_dispatch);
    PT_REQUIRE(!muted() && silent());

    const auto add_parameter = [&] {
        auto& hosted = *impl.plugin_cache.at("p").plugin;
        ParamDescriptor descriptor;
        descriptor.id = 7;
        descriptor.flags = patchtray::vst3_param_flags::kCanAutomate;
        descriptor.isCurated = true;
        descriptor.currentValueNormalized = 0.25;
        hosted.param_descriptors.add(descriptor);
        return static_cast<TestPlugin&>(*hosted.instance)
            .add_test_parameter(7, 0.25f);
    };
    controller.bind();
    const auto* parameter = add_parameter();
    controller.turn(127);
    PT_REQUIRE(parameter->getValue() == 1.0f);
    controller.before_dispatch = [&] {
        (void) apply(false);
        parameter = add_parameter();
    };
    controller.turn(64);
    PT_REQUIRE(!controller.before_dispatch);
    PT_REQUIRE(parameter->getValue() == 0.25f && silent());
    controller.bind();
    controller.turn(127);
    PT_REQUIRE(parameter->getValue() == 1.0f);
}

void test_switch_events_name_their_origin_and_order() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    impl.plugin_format_manager.addFormat(std::make_unique<TestPluginFormat>());
    impl.session_generation.store(41, std::memory_order_release);
    const auto outcome =
        apply_graph_async(impl, plugin_document(SavedState::absent), false);
    PT_REQUIRE_DETAIL(outcome.succeeded, outcome.error_message);
    MappedController controller{impl};
    controller.bind();
    (void) drain_events(engine);

    patchtray::CompiledMidiControlBinding binding;
    binding.node_id = "p";
    binding.action = patchtray::MidiRuntimeAction::Mute;
    const auto press = [&](bool value) {
        impl.dispatch_midi_runtime_control(binding, value);
    };
    const auto reported = [&](bool value, const char* origin,
                              int after_request, bool during_apply) {
        const auto events = drain_events(engine);
        if (events.size() != 1 ||
            events[0].kind != patchtray::EVENT_MIDI_RUNTIME_CONTROL) {
            return false;
        }
        const auto event = juce::JSON::parse(juce::String(events[0].message));
        return event["node_id"] == "p" && event["action"] == "mute" &&
               static_cast<bool>(event["value"]) == value &&
               event["origin"] == origin &&
               static_cast<int>(event["after_request"]) == after_request &&
               event["during_apply"].isBool() &&
               static_cast<bool>(event["during_apply"]) == during_apply;
    };

    press(true);
    PT_REQUIRE(reported(true, "midi", 0, false));
    impl.set_node_runtime_control(
        R"({"node_id":"p","action":"mute","value":false,"request_id":7})");
    PT_REQUIRE(reported(false, "ui", 7, false));
    press(true);
    PT_REQUIRE(reported(true, "midi", 7, false));

    // A request that failed was handled too, so nothing waits for it.
    impl.set_node_runtime_control(
        R"({"node_id":"gone","action":"mute","value":true,"request_id":8})");
    PT_REQUIRE(contains_event(drain_events(engine), patchtray::EVENT_ERROR,
                              "target unavailable"));
    press(false);
    PT_REQUIRE(reported(false, "midi", 8, false));

    // The number is optional.
    impl.set_node_runtime_control(
        R"({"node_id":"p","action":"mute","value":true})");
    PT_REQUIRE(reported(true, "ui", 8, false));

    auto transaction =
        std::make_shared<AudioEngine::Impl::ApplyTransaction>();
    transaction->request_id = 900;
    transaction->session_generation = 42;
    impl.register_in_flight_apply(transaction);
    // Not the apply that is in progress for the current session.
    press(false);
    PT_REQUIRE(reported(false, "midi", 8, false));
    impl.session_generation.store(42, std::memory_order_release);
    press(true);
    PT_REQUIRE(reported(true, "midi", 8, true));
    impl.complete_apply_once(transaction, patchtray::ApplyResult{});
    press(false);
    PT_REQUIRE(reported(false, "midi", 8, false));
}

// --- Plug-in format across Stop and Start ----------------------------------

struct StreamFormat {
    double rate{};
    int block{};
};

// Real applies and the real Stop for one document with one plug-in. Only the
// driver is replaced: it starts the engine's callback at the requested format.
struct FormatHarness {
    using Impl = AudioEngine::Impl;
    static constexpr StreamFormat kFirst{48'000.0, 256};

    std::unique_ptr<patchtray_test::FakeDevice> device;
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    Impl& impl = *engine.impl_;
    TestPluginFormat* format{};
    int opens{};
    bool supersede_open{};
    std::uint64_t next_request{1};

    FormatHarness() {
        auto owned = std::make_unique<TestPluginFormat>();
        format = owned.get();
        impl.plugin_format_manager.addFormat(std::move(owned));
        impl.test_open_hook = [this](const Impl::DeviceOpenParams& params,
                                     std::uint64_t) {
            halt();
            ++opens;
            patchtray_test::FakeDeviceConfig config;
            config.actual_rate = params.sample_rate;
            config.actual_buffer = params.buffer_size;
            device = std::make_unique<patchtray_test::FakeDevice>(config);
            impl.audio_callback.audioDeviceAboutToStart(device.get());
            // As when a newer request arrives while this one opens the driver.
            if (std::exchange(supersede_open, false)) {
                impl.session_generation.fetch_add(1, std::memory_order_acq_rel);
            }
            return Impl::DeviceOpenOutcome::ok();
        };
        // Nothing is hosted before the first start.
        PT_REQUIRE(start(kFirst, false).status ==
                   patchtray::ApplyResultStatus::applied);
        plugin().state = {9, 8, 7, 6};
        (void) drain_events(engine);
    }
    ~FormatHarness() {
        impl.test_open_hook = nullptr;
        halt();
    }
    FormatHarness(const FormatHarness&) = delete;
    FormatHarness& operator=(const FormatHarness&) = delete;

    // The document. "p" is what the tests are about, "s" stands next to it, and
    // `others` more fill the graph up.
    bool with_plugin{true};
    bool with_second{};
    std::size_t others{};
    bool bypassed{};
    int channels{2};
    std::string path{"fake://p"};

    std::string graph(bool buildable) const {
        std::string nodes =
            R"({"id":"in","type":"input","num_inputs":0,"num_outputs":2},)";
        std::string wires;
        const auto host = [&](const std::string& id, const std::string& file,
                              int width, bool skipped) {
            const auto count = std::to_string(width);
            nodes += R"({"id":")" + id + R"(","type":"plugin","path":")" + file +
                     R"(","num_inputs":)" + count + R"(,"num_outputs":)" + count +
                     (skipped ? R"(,"bypassed":true},)" : "},");
            wires += (wires.empty() ? "" : ",");
            wires += R"({"source":"in","source_channel":0,"target":")" + id +
                     R"(","target_channel":0},{"source":")" + id +
                     R"(","source_channel":0,"target":"out","target_channel":0})";
        };
        if (with_plugin) host("p", path, channels, bypassed);
        if (with_second) host("s", "fake://s", 2, false);
        for (std::size_t i = 0; i < others; ++i) {
            host("o" + std::to_string(i), "fake://o", 2, false);
        }
        if (!buildable) host("q", "missing://q", 2, false);
        return R"({"nodes":[)" + nodes +
               R"({"id":"out","type":"output","num_inputs":2,"num_outputs":0}],)" +
               R"("connections":[)" + wires + "]}";
    }

    patchtray::ApplyResult start(StreamFormat next, bool preserve = true,
                                 bool buildable = true) {
        const auto id = next_request++;
        impl.apply_audio_session(
            id,
            R"({"device":{"backend":"asio","juce_type_name":"ASIO",)"
            R"("display_name":"Fake","auto_reconnect":true,"sample_rate_hz":)" +
                std::to_string(static_cast<int>(next.rate)) +
                R"(,"buffer_size_samples":)" + std::to_string(next.block) +
                R"(},"preserve_plugin_instances":)" +
                (preserve ? "true" : "false") + R"(,"graph":)" +
                graph(buildable) + "}");
        patchtray::ApplyResult result;
        PT_REQUIRE(pump_messages_until([&] {
            return engine.poll_apply_result(result) && result.request_id == id;
        }, 5000ms));
        return result;
    }
    void apply(StreamFormat next, bool preserve = true) {
        const auto result = start(next, preserve);
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::applied,
                          result.error_message);
    }
    void stop() {
        impl.close_device(true);
        halt();
        PT_REQUIRE(!impl.audio_callback_registered.load());
        PT_REQUIRE(!impl.audio_callback.session_ready());
    }
    void halt() {
        if (!device) return;
        impl.audio_callback.audioDeviceStopped();
        device.reset();
    }

    PluginHandle handle(const char* id = "p") {
        return impl.plugin_cache.at(id).plugin;
    }
    TestPlugin& plugin(const char* id = "p") {
        return static_cast<TestPlugin&>(*handle(id)->instance);
    }
    // What the graph that is playing says, as the callback and the app read it.
    bool failed(const char* id) {
        return impl.active_graph->nodes.at(impl.active_graph->node_index.at(id))
            .failed.load(std::memory_order_acquire);
    }
    bool prepared_for(StreamFormat expected, const char* id = "p") {
        const auto hosted = handle(id);
        const auto& instance = plugin(id);
        return hosted->prepared_sample_rate.load() == expected.rate &&
               hosted->prepared_block_size.load() == expected.block &&
               instance.last_prepare_sample_rate.load() == expected.rate &&
               instance.last_prepare_block_size.load() == expected.block &&
               instance.getSampleRate() == expected.rate &&
               instance.getBlockSize() == expected.block &&
               !instance.isSuspended();
    }
    // One device block of the open stream. True if the plug-in processed it.
    bool renders(const char* id = "p") {
        const auto size = static_cast<std::size_t>(
            impl.audio_callback.buffer_size());
        const std::vector<float> input(size, 0.25f);
        std::vector<float> left(size), right(size);
        const float* inputs[] = {input.data(), input.data()};
        float* outputs[] = {left.data(), right.data()};
        const int before = plugin(id).process_calls.load();
        impl.audio_callback.audioDeviceIOCallbackWithContext(
            inputs, 2, outputs, 2, static_cast<int>(size), {});
        return plugin(id).process_calls.load() == before + 1;
    }
};

// Vendor lifecycle calls so far: prepare, release, reset, get and set state.
std::array<int, 5> lifecycle_calls(const TestPlugin& plugin) {
    return {plugin.prepare_calls.load(), plugin.release_calls.load(),
            plugin.reset_calls.load(), plugin.get_state_calls.load(),
            plugin.set_state_calls.load()};
}

// An edit removes "p" and joins the cables around it. If "p" is muted after the
// edit was made, the route it silences must not open.
void test_a_late_mute_stops_the_edit_that_removes_its_plugin() {
    // A document without "p". Listed means that the app thinks it is unmuted.
    const auto edit = [](FormatHarness& host, StreamFormat format,
                           bool listed, bool joined, bool preserve = true) {
        const auto id = host.next_request++;
        host.impl.apply_audio_session(
            id,
            R"({"device":{"backend":"asio","juce_type_name":"ASIO",)"
            R"("display_name":"Fake","auto_reconnect":true,"sample_rate_hz":)" +
                std::to_string(static_cast<int>(format.rate)) +
                R"(,"buffer_size_samples":)" + std::to_string(format.block) +
                R"(},"preserve_plugin_instances":)" +
                (preserve ? "true" : "false") + R"(,"graph":{)" +
                (listed ? R"("removed_unmuted":["p"],)" : "") +
                R"("nodes":[
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}],
                "connections":[)" +
                (joined ? R"({"source":"in","source_channel":0,
                              "target":"out","target_channel":0})"
                        : "") +
                "]}}");
        patchtray::ApplyResult result;
        PT_REQUIRE(pump_messages_until([&] {
            return host.engine.poll_apply_result(result) &&
                   result.request_id == id;
        }));
        return result;
    };
    // The loudest sample of the next blocks, which outlast the fade-in.
    const auto peak = [](FormatHarness& host) {
        const auto size = static_cast<std::size_t>(
            host.impl.audio_callback.buffer_size());
        const std::vector<float> input(size, 0.25f);
        std::vector<float> left(size), right(size);
        const float* inputs[] = {input.data(), input.data()};
        float* outputs[] = {left.data(), right.data()};
        float loudest = 0.0f;
        for (int block = 0; block < 8; ++block) {
            host.impl.audio_callback.audioDeviceIOCallbackWithContext(
                inputs, 2, outputs, 2, static_cast<int>(size), {});
            for (const float sample : left) {
                loudest = std::max(loudest, std::abs(sample));
            }
        }
        return loudest;
    };
    constexpr float audible = 0.2f;
    constexpr StreamFormat other{96'000.0, 512};

    // The same stream, and one that the refusal has to take back.
    enum class Press { none, before_acceptance, at_publication };
    for (const auto format : {FormatHarness::kFirst, other}) {
        for (const auto when : {Press::none, Press::before_acceptance,
                                Press::at_publication}) {
            FormatHarness host;
            auto& impl = host.impl;
            // Loading a document retires the previous document's bindings.
            // Bind the pedal to this one before sending any controller events.
            MappedController controller(impl);
            controller.bind();
            const auto original = host.handle();
            const auto* const graph = impl.active_graph.get();
            const auto retired = impl.retired_graphs.size();
            PT_REQUIRE(peak(host) > audible);

            if (when == Press::before_acceptance) {
                controller.press();
                PT_REQUIRE(peak(host) == 0.0f);
            }
            bool reached = false;
            impl.before_graph_publication_for_test = [&] {
                reached = true;
                PT_REQUIRE(!impl.audio_callback.session_ready());
                if (when == Press::at_publication) controller.press();
            };
            (void) drain_events(host.engine);
            const auto result = edit(host, format, true, true);
            impl.before_graph_publication_for_test = {};
            PT_REQUIRE(reached);
            if (when == Press::none) {
                PT_REQUIRE_DETAIL(
                    result.status == patchtray::ApplyResultStatus::applied,
                    result.error_message);
                PT_REQUIRE(!impl.plugin_cache.contains("p"));
                PT_REQUIRE(peak(host) > audible);
                continue;
            }

            PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
            PT_REQUIRE_DETAIL(result.error_code == "removed_plugin_muted:p",
                              result.error_code);
            // The app explains it, and nothing blames the plug-in.
            PT_REQUIRE(!contains_event(drain_events(host.engine),
                                       patchtray::EVENT_ERROR, "SetGraph"));
            // The old route plays on, still muted.
            const bool reopened = format.rate != FormatHarness::kFirst.rate;
            PT_REQUIRE(result.rollback_attempted == reopened);
            PT_REQUIRE(result.rollback_succeeded == reopened);
            PT_REQUIRE(result.active_session_available);
            PT_REQUIRE(impl.audio_callback.session_ready());
            PT_REQUIRE(host.prepared_for(FormatHarness::kFirst));
            PT_REQUIRE(impl.active_graph.get() == graph);
            PT_REQUIRE(impl.retired_graphs.size() == retired);
            PT_REQUIRE(host.handle() == original && !host.failed("p"));
            PT_REQUIRE(
                impl.active_graph->nodes.at(impl.active_graph->node_index.at("p"))
                    .muted);
            PT_REQUIRE(peak(host) == 0.0f);

            // The corrected edit leaves the route disconnected.
            const auto corrected = edit(host, format, false, false);
            PT_REQUIRE_DETAIL(
                corrected.status == patchtray::ApplyResultStatus::applied,
                corrected.error_message);
            PT_REQUIRE(!impl.plugin_cache.contains("p"));
            PT_REQUIRE(peak(host) == 0.0f);
        }
    }

    // No reason to refuse: the mute was taken back in time, the app knew about
    // it, or this is another document.
    enum class Reason { released, known, other_document };
    for (const auto reason :
         {Reason::released, Reason::known, Reason::other_document}) {
        FormatHarness host;
        MappedController controller(host.impl);
        controller.bind();
        host.impl.before_graph_publication_for_test = [&] {
            controller.press();
            if (reason == Reason::released) controller.press();
        };
        const auto result =
            edit(host, FormatHarness::kFirst, reason != Reason::known, true,
                   reason != Reason::other_document);
        host.impl.before_graph_publication_for_test = {};
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::applied,
                          result.error_message);
        PT_REQUIRE(peak(host) > audible);
    }

    // After Stop the engine still hosts the patch and its bindings. Start can
    // bring the edit then, and the mute can still beat it. There is no session
    // to go back to, so the refusal leaves audio stopped until the next Start.
    enum class Restart { without_press, disconnected, released };
    for (const auto format : {FormatHarness::kFirst, other}) {
        for (const auto restart : {Restart::without_press, Restart::disconnected,
                                   Restart::released}) {
            FormatHarness host;
            auto& impl = host.impl;
            MappedController controller(impl);
            controller.bind();
            const auto original = host.handle();
            const auto* const graph = impl.active_graph.get();
            const auto muted = [&] {
                return impl.active_graph->nodes
                    .at(impl.active_graph->node_index.at("p"))
                    .muted;
            };
            PT_REQUIRE(peak(host) > audible && !muted());

            (void) drain_events(host.engine);
            host.stop();
            PT_REQUIRE(contains_event(drain_events(host.engine),
                                      patchtray::EVENT_DEVICE_STATE, "Stopped"));
            PT_REQUIRE(impl.active_graph.get() == graph);
            PT_REQUIRE(host.handle() == original && !muted());
            const auto retired = impl.retired_graphs.size();
            const int opens = host.opens;

            bool reached = false;
            impl.before_graph_publication_for_test = [&] {
                // Start was accepted and has opened its stream, still silent.
                PT_REQUIRE(host.opens == opens + 1);
                PT_REQUIRE(impl.audio_callback_registered.load());
                PT_REQUIRE(impl.active_graph.get() == graph && !muted());
                if (restart != Restart::without_press) {
                    controller.press();
                    PT_REQUIRE(muted());
                }
                PT_REQUIRE(peak(host) == 0.0f);
                reached = true;
            };
            const auto result = edit(host, format, true, true);
            impl.before_graph_publication_for_test = {};
            PT_REQUIRE_DETAIL(reached, result.error_message);
            if (restart == Restart::without_press) {
                // This is the dry route that the mute has to keep shut.
                PT_REQUIRE_DETAIL(
                    result.status == patchtray::ApplyResultStatus::applied,
                    result.error_message);
                PT_REQUIRE(!impl.plugin_cache.contains("p"));
                PT_REQUIRE(peak(host) > audible);
                continue;
            }

            PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
            PT_REQUIRE_DETAIL(result.error_code == "removed_plugin_muted:p",
                              result.error_code);
            PT_REQUIRE(!result.rollback_attempted);
            PT_REQUIRE(!result.active_session_available);
            PT_REQUIRE(!impl.audio_callback_registered.load());
            PT_REQUIRE(!impl.audio_callback.session_ready());
            const auto events = drain_events(host.engine);
            PT_REQUIRE(!contains_event(events, patchtray::EVENT_ACK,
                                       "graph snapshot applied"));
            PT_REQUIRE(
                !contains_event(events, patchtray::EVENT_ERROR, "SetGraph"));
            // The edit never replaced the stopped patch, which is now muted.
            PT_REQUIRE(impl.active_graph.get() == graph);
            PT_REQUIRE(impl.retired_graphs.size() == retired);
            PT_REQUIRE(host.handle() == original && muted());
            PT_REQUIRE(peak(host) == 0.0f);

            const auto retry = [&](bool listed, bool joined) {
                const auto next = edit(host, format, listed, joined);
                PT_REQUIRE_DETAIL(
                    next.status == patchtray::ApplyResultStatus::applied,
                    next.error_message);
                PT_REQUIRE(impl.audio_callback.session_ready());
                PT_REQUIRE(!impl.plugin_cache.contains("p"));
            };
            if (restart == Restart::released) {
                // Unmuted again, still stopped: the same edit is fine now.
                controller.press();
                PT_REQUIRE(!muted());
                retry(true, true);
            } else {
                // The corrected edit starts with the route disconnected. Only
                // the missing cable silences it, not a stream left muted.
                retry(false, false);
                PT_REQUIRE(peak(host) == 0.0f);
                retry(false, true);
            }
            PT_REQUIRE(peak(host) > audible);
        }
    }
}

void test_start_after_stop_prepares_a_reused_plugin_for_the_new_format() {
    for (const StreamFormat next : {StreamFormat{96'000.0, 256},
                                    StreamFormat{48'000.0, 1024},
                                    StreamFormat{48'000.0, 128},
                                    StreamFormat{44'100.0, 512}}) {
        FormatHarness host;
        const auto original = host.handle();
        auto& plugin = host.plugin();
        PT_REQUIRE(host.prepared_for(FormatHarness::kFirst) && host.renders());
        const auto first = lifecycle_calls(plugin);

        host.stop();
        PT_REQUIRE(lifecycle_calls(plugin) == first);
        host.apply(next);
        PT_REQUIRE(host.impl.audio_callback.session_ready());

        // The same instance with its settings, prepared exactly once more.
        PT_REQUIRE(host.handle() == original && &host.plugin() == &plugin);
        PT_REQUIRE(host.format->created.size() == 1);
        PT_REQUIRE(host.prepared_for(next));
        const std::array<int, 5> once{first[0] + 1, first[1] + 1, first[2] + 1,
                                      first[3], first[4]};
        PT_REQUIRE(lifecycle_calls(plugin) == once);
        PT_REQUIRE((plugin.state == std::vector<std::uint8_t>{9, 8, 7, 6}));
        PT_REQUIRE(host.renders());
        // The user chose this format. Only an open stream can change its own.
        const auto events = drain_events(host.engine);
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_DEVICE_STATE,
                                   "Audio format changed"));
        PT_REQUIRE(!contains_event(events, patchtray::EVENT_ERROR));

        // A matching format costs the plug-in nothing: a live edit, and Stop
        // and Start without a change.
        const int opens = host.opens;
        host.apply(next);
        PT_REQUIRE(host.opens == opens);
        host.stop();
        host.apply(next);
        PT_REQUIRE(host.opens == opens + 1);
        PT_REQUIRE(lifecycle_calls(plugin) == once);
        PT_REQUIRE(host.handle() == original && host.renders());
    }

    // Another document does not reuse the instance, so it is not prepared again.
    FormatHarness host;
    const auto outgoing = host.handle();
    const auto& plugin = static_cast<TestPlugin&>(*outgoing->instance);
    const auto calls = lifecycle_calls(plugin);
    host.stop();
    host.apply({96'000.0, 1024}, false);
    PT_REQUIRE(host.handle() != outgoing);
    PT_REQUIRE(lifecycle_calls(plugin) == calls);
    PT_REQUIRE(host.prepared_for({96'000.0, 1024}) && host.renders());
}

void test_live_format_switches_prepare_a_reused_plugin_once() {
    constexpr StreamFormat next{96'000.0, 1024};
    // Where a newer request replaces the first one: nowhere, while it opens the
    // driver, or in its graph build before and after the plug-in was prepared.
    for (const std::string replaced_at :
         {"", "open", "prepare_reused_plugin", "insert_node"}) {
        FormatHarness host;
        const auto original = host.handle();
        const auto first = lifecycle_calls(host.plugin());
        if (!replaced_at.empty()) {
            host.supersede_open = replaced_at == "open";
            bool replaced = host.supersede_open;
            host.impl.graph_build_stage_for_test = [&](std::uint64_t,
                                                       const char* stage) {
                if (replaced || replaced_at != stage) return;
                replaced = true;
                host.impl.session_generation.fetch_add(
                    1, std::memory_order_acq_rel);
            };
            // It leaves the new stream open, and muted, without a graph for it.
            // The next request finds that stream already open.
            PT_REQUIRE(host.start(next).status ==
                       patchtray::ApplyResultStatus::superseded);
            host.impl.graph_build_stage_for_test = {};
            PT_REQUIRE(replaced);
            PT_REQUIRE(!host.impl.audio_callback.session_ready());
            PT_REQUIRE(host.prepared_for(replaced_at == "insert_node"
                                             ? next
                                             : FormatHarness::kFirst));
        }
        host.apply(next);
        PT_REQUIRE(host.opens == 2);
        PT_REQUIRE(host.handle() == original && host.prepared_for(next));
        PT_REQUIRE((lifecycle_calls(host.plugin()) ==
                    std::array<int, 5>{first[0] + 1, first[1] + 1, first[2] + 1,
                                       first[3], first[4]}));
        PT_REQUIRE(host.renders());
        PT_REQUIRE(contains_event(drain_events(host.engine),
                                  patchtray::EVENT_DEVICE_STATE,
                                  "Audio format changed"));
    }
}

void test_a_failed_start_leaves_a_plugin_that_the_next_one_prepares() {
    constexpr StreamFormat next{96'000.0, 1024};

    // A live session returns to its old format together with its plug-in.
    {
        FormatHarness host;
        const auto original = host.handle();
        const auto result = host.start(next, true, false);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(result.rollback_succeeded);
        PT_REQUIRE(host.impl.audio_callback.session_ready());
        PT_REQUIRE(host.handle() == original);
        PT_REQUIRE(host.prepared_for(FormatHarness::kFirst) && host.renders());
    }

    // After Stop there is no session to return to. The plug-in stays at the
    // format of the failed start, and the last format that played is no guide.
    {
        FormatHarness host;
        const auto original = host.handle();
        host.stop();
        const auto result = host.start(next, true, false);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(!result.rollback_attempted);
        PT_REQUIRE(!result.active_session_available);
        PT_REQUIRE(!host.impl.audio_callback.session_ready());
        host.apply(FormatHarness::kFirst);
        PT_REQUIRE(host.handle() == original);
        PT_REQUIRE(host.prepared_for(FormatHarness::kFirst) && host.renders());
    }

    // A plug-in that refuses the new format is bypassed and reported. It was
    // released for the attempt, so its old format has to be prepared again.
    for (const bool stopped : {true, false}) {
        FormatHarness host;
        const auto original = host.handle();
        host.plugin().refused_sample_rate.store(next.rate);
        if (stopped) host.stop();
        host.apply(next);
        PT_REQUIRE(contains_event(drain_events(host.engine),
                                  patchtray::EVENT_ERROR, "(V34)"));
        PT_REQUIRE(host.plugin().isSuspended() && !host.renders());

        if (stopped) host.stop();
        host.apply(FormatHarness::kFirst);
        PT_REQUIRE(!contains_event(drain_events(host.engine),
                                   patchtray::EVENT_ERROR));
        PT_REQUIRE(host.handle() == original);
        PT_REQUIRE((host.plugin().state ==
                    std::vector<std::uint8_t>{9, 8, 7, 6}));
        PT_REQUIRE(host.prepared_for(FormatHarness::kFirst) && host.renders());
    }
}

// --- Graph size in a session ----------------------------------------------

// A live edit and another document, on the open device and on one that has to be
// opened first: the engine's own limits are the only bound on their graph. One
// that is too large is refused before a plug-in is created for it, and the
// session that was playing goes on.
void test_a_session_takes_every_graph_within_the_native_limits() {
    for (const bool preserve : {true, false}) {
        for (const bool reopens : {false, true}) {
            FormatHarness host;
            auto& impl = host.impl;
            // "p" and both device nodes stand next to the others.
            for (const std::size_t others :
                 {std::size_t{4}, limits::kGraphNodes - 3}) {
                host.others = others;
                host.apply(FormatHarness::kFirst, preserve);
                PT_REQUIRE(impl.active_graph->nodes.size() == others + 3);
                PT_REQUIRE(host.renders());
            }

            const auto* const live = impl.active_graph.get();
            const auto original = host.handle();
            const auto created = host.format->created.size();
            const int opens = host.opens;
            (void) drain_events(host.engine);
            ++host.others;
            const auto refused = host.start(
                reopens ? StreamFormat{96'000.0, 1024} : FormatHarness::kFirst,
                preserve);
            PT_REQUIRE(refused.status == patchtray::ApplyResultStatus::failed);
            PT_REQUIRE(contains_event(drain_events(host.engine),
                                      patchtray::EVENT_ERROR,
                                      "graph node limit exceeded"));
            PT_REQUIRE(host.format->created.size() == created);

            // Once for the refused graph and once to go back.
            PT_REQUIRE(host.opens == opens + (reopens ? 2 : 0));
            PT_REQUIRE(refused.rollback_succeeded == reopens);
            PT_REQUIRE(refused.active_session_available);
            PT_REQUIRE(impl.active_graph.get() == live);
            PT_REQUIRE(host.handle() == original);
            PT_REQUIRE(impl.audio_callback.session_ready());
            PT_REQUIRE(host.prepared_for(FormatHarness::kFirst) &&
                       host.renders());
        }
    }
}

// --- Plug-in faults (EVENT_PLUGIN_FAULTS) ---------------------------------

// The app matches on this number.
static_assert(patchtray::EVENT_PLUGIN_FAULTS == 31);

// Two plug-ins in series, driven block by block through the real callback.
// The engine has no control thread here, so tick() stands in for its scan.
struct FaultHarness {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    AudioEngine::Impl& impl = *engine.impl_;
    TestPluginFormat* format{};

    FaultHarness() {
        auto owned = std::make_unique<TestPluginFormat>();
        format = owned.get();
        impl.plugin_format_manager.addFormat(std::move(owned));
        impl.session_generation.store(41, std::memory_order_release);
        patchtray::DeviceIoLayout layout;
        layout.generation = 1;
        layout.active_input_channels = {0, 1};
        layout.active_output_channels = {0, 1};
        layout.input_absolute_to_callback_slot = {0, 1};
        layout.output_absolute_to_callback_slot = {0, 1};
        impl.current_device_layout = layout;
        impl.audio_callback.set_device_layout(layout);
        impl.audio_callback.sample_rate_.store(48'000.0,
                                               std::memory_order_release);
        impl.audio_callback.buffer_size_.store(256, std::memory_order_release);
        apply(false);
        plugin("a").process_gain = 1.5f;
        plugin("b").process_gain = 0.5f;
        PT_REQUIRE(graph_scales_by(impl, 0.75f));
    }

    void apply(bool preserve) {
        const auto outcome = apply_graph_async(impl, R"({"nodes":[
            {"id":"in","type":"input","num_inputs":0,"num_outputs":2,
             "device_binding":{"mode":"stereo","channels":[0,1]}},
            {"id":"a","type":"plugin","path":"fake://a","num_inputs":2,"num_outputs":2},
            {"id":"b","type":"plugin","path":"fake://b","num_inputs":2,"num_outputs":2},
            {"id":"out","type":"output","num_inputs":2,"num_outputs":0,
             "device_binding":{"mode":"stereo","channels":[0,1]}}],
            "connections":[
              {"source":"in","source_channel":0,"target":"a","target_channel":0},
              {"source":"in","source_channel":1,"target":"a","target_channel":1},
              {"source":"a","source_channel":0,"target":"b","target_channel":0},
              {"source":"a","source_channel":1,"target":"b","target_channel":1},
              {"source":"b","source_channel":0,"target":"out","target_channel":0},
              {"source":"b","source_channel":1,"target":"out","target_channel":1}]})",
            preserve);
        PT_REQUIRE_DETAIL(outcome.succeeded, outcome.error_message);
    }
    TestPlugin& plugin(const char* id) {
        return static_cast<TestPlugin&>(
            *impl.plugin_cache.at(id).plugin->instance);
    }
    bool failed(const char* id) {
        return impl.active_graph->nodes.at(impl.active_graph->node_index.at(id))
            .failed.load(std::memory_order_acquire);
    }
    // Processes blocks until the callback has seen this plug-in throw.
    void break_plugin(const char* id) {
        plugin(id).throw_in_process.store(true);
        (void) graph_scales_by(impl, 1.0f);
        PT_REQUIRE(failed(id));
    }
    std::string tick() {
        impl.publish_plugin_faults();
        return reported(drain_events(engine));
    }
    // The faults in the one report among these events, as "node:serial ".
    static std::string reported(const std::vector<Event>& events) {
        std::string result = "no report";
        for (const auto& event : events) {
            if (event.kind != patchtray::EVENT_PLUGIN_FAULTS) continue;
            PT_REQUIRE(result == "no report");
            result.clear();
            const auto root = juce::JSON::parse(juce::String(event.message));
            PT_REQUIRE(root.getDynamicObject() != nullptr);
            PT_REQUIRE(root.getDynamicObject()->getProperties().size() == 1);
            const auto* nodes = root["nodes"].getArray();
            PT_REQUIRE(nodes != nullptr);
            for (const auto& node : *nodes) {
                // Nothing else: no path, plug-in name or exception text.
                PT_REQUIRE(node.getDynamicObject() != nullptr);
                PT_REQUIRE(
                    node.getDynamicObject()->getProperties().size() == 2);
                result += node["node_id"].toString().toStdString() + ':' +
                          node["fault"].toString().toStdString() + ' ';
            }
        }
        return result;
    }
};

void test_a_plugin_that_throws_is_reported_once_and_audio_goes_on() {
    FaultHarness host;
    (void) drain_events(host.engine);
    PT_REQUIRE(host.tick() == "no report");

    host.break_plugin("b");
    // The callback only raised the flag. The control thread reports it.
    PT_REQUIRE(host.reported(drain_events(host.engine)) == "no report");
    PT_REQUIRE(host.tick() == "b:1 ");
    PT_REQUIRE(!host.failed("a"));

    // The other plug-in still processes, and the failed one passes its input
    // through without being entered again.
    const int calls = host.plugin("b").process_calls.load();
    PT_REQUIRE(graph_scales_by(host.impl, 1.5f));
    PT_REQUIRE(host.plugin("b").process_calls.load() == calls);
    for (int i = 0; i < 3; ++i) PT_REQUIRE(host.tick() == "no report");

    // A second one keeps the first one's number.
    host.break_plugin("a");
    PT_REQUIRE(host.tick() == "a:2 b:1 ");
    PT_REQUIRE(graph_scales_by(host.impl, 1.0f));
    PT_REQUIRE(host.tick() == "no report");
}

void test_reload_reports_recovery_and_a_repeated_fault() {
    FaultHarness host;
    auto& impl = host.impl;

    // A healthy plug-in is kept out of the callback while it is reloaded.
    // That is not a fault, even when a scan runs in the middle.
    bool observed = false;
    bool parked = false;
    std::string during = "not scanned";
    host.format->state_observer = [&](TestPlugin&) {
        observed = true;
        parked = host.failed("a");
        during = host.tick();
    };
    impl.reload_plugin("a", true);
    PT_REQUIRE(observed && parked && !host.failed("a"));
    PT_REQUIRE(during == "no report");
    PT_REQUIRE(host.tick() == "no report");

    // A failed one stays reported until its replacement is in place.
    host.break_plugin("b");
    PT_REQUIRE(host.tick() == "b:1 ");
    observed = false;
    impl.reload_plugin("b", true);
    PT_REQUIRE(observed && during == "no report");
    PT_REQUIRE(host.tick() == "");
    PT_REQUIRE(host.tick() == "no report");

    // The replacement failing is news, also when no scan ran in between.
    host.break_plugin("b");
    PT_REQUIRE(host.tick() == "b:2 ");
    impl.reload_plugin("b", true);
    host.break_plugin("b");
    PT_REQUIRE(host.tick() == "b:3 ");

    // A reload that could not finish leaves a slot that is really out.
    host.format->state_observer = [](TestPlugin&) {
        throw std::runtime_error("state fault");
    };
    (void) drain_events(host.engine);
    impl.reload_plugin("a", true);
    impl.publish_plugin_faults();
    const auto events = drain_events(host.engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, "(V34)"));
    PT_REQUIRE(host.failed("a"));
    PT_REQUIRE(host.reported(events) == "a:4 b:3 ");
}

void test_a_new_graph_clears_the_faults_of_the_old_one_first() {
    FaultHarness host;
    host.break_plugin("b");
    PT_REQUIRE(host.tick() == "b:1 ");

    // The same instance is kept, and the new graph tries it again.
    auto& broken = host.plugin("b");
    host.apply(true);
    PT_REQUIRE(&host.plugin("b") == &broken && !host.failed("b"));
    const auto events = drain_events(host.engine);
    PT_REQUIRE(host.reported(events) == "");
    const auto position = [&](std::uint32_t kind, const std::string& text) {
        return std::find_if(events.begin(), events.end(), [&](const Event& event) {
            return event.kind == kind &&
                   event.message.find(text) != std::string::npos;
        });
    };
    const auto applied =
        position(patchtray::EVENT_ACK, "graph snapshot applied");
    PT_REQUIRE(applied != events.end());
    PT_REQUIRE(position(patchtray::EVENT_PLUGIN_FAULTS, "nodes") < applied);

    host.break_plugin("b");
    PT_REQUIRE(host.tick() == "b:2 ");

    // A graph without faults has nothing to say about them.
    host.apply(false);
    (void) drain_events(host.engine);
    host.apply(true);
    PT_REQUIRE(host.reported(drain_events(host.engine)) == "no report");
}

void test_a_fault_report_waits_for_room_in_a_full_event_queue() {
    FaultHarness host;
    (void) drain_events(host.engine);
    host.break_plugin("b");
    while (host.impl.push_event(Event{patchtray::EVENT_ACK, 0, "filler"})) {
    }
    PT_REQUIRE(host.tick() == "no report");
    PT_REQUIRE(host.tick() == "b:1 ");
    PT_REQUIRE(host.tick() == "no report");
}

// --- Patch edits of a recovered Windows route ------------------------------

// What the app sends for a Windows route. The defaults are the saved device.
struct WindowsRoute {
    patchtray::DeviceBackend backend{patchtray::DeviceBackend::wasapi_shared};
    std::string display_name{"Interface"};
    std::string input{"capture-id"};
    std::string output{"render-id"};
    std::string container{"{33333333-3333-3333-3333-333333333333}"};
    std::string profile{"balanced"};
    int rate{48'000};
    int block{256};
    bool auto_reconnect{true};
};

struct RoutePatch {
    int target{};  // the device output that the plug-in feeds
    bool mono_output{};  // binds one device output instead of two
    bool buildable{true};
};

// Real applies, the real reconnect watchdog and a real split session. The hook
// stands in for the endpoint scan and otherwise follows the production open. It
// joins independent endpoints without their bridge, which has its own tests.
struct RecoveryHarness {
    using Impl = AudioEngine::Impl;
    static constexpr StreamFormat kSaved{48'000.0, 256};

    patchtray_test::FakeType type;  // outlives the engine
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    Impl& impl = *engine.impl_;
    WindowsRoute route;
    std::vector<Impl::DeviceOpenParams> opens;
    std::uint64_t next_request{1};

    explicit RecoveryHarness(WindowsRoute saved = {}, bool started = true)
        : route(std::move(saved)) {
        impl.plugin_format_manager.addFormat(
            std::make_unique<TestPluginFormat>());
        impl.test_open_hook = [this](const Impl::DeviceOpenParams& params,
                                     std::uint64_t request_id) {
            return open(params, request_id);
        };
        offer(kSaved);
        if (!started) return;
        const auto result = apply("");
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::applied,
                          result.error_message);
        PT_REQUIRE(opens.size() == 1 && runs_at(kSaved) && heard() == "0");
    }
    ~RecoveryHarness() { impl.test_open_hook = nullptr; }
    RecoveryHarness(const RecoveryHarness&) = delete;
    RecoveryHarness& operator=(const RecoveryHarness&) = delete;

    // From now on every open runs at this format, and one that asks for the
    // saved format fails unless it is this one.
    void offer(StreamFormat format) {
        type.config.actual_rate = format.rate;
        type.config.actual_buffer = format.block;
        type.config.fail_open_by_format[{48'000, 256}] =
            format.rate != kSaved.rate || format.block != kSaved.block;
    }

    Impl::DeviceOpenOutcome open(const Impl::DeviceOpenParams& params,
                                 std::uint64_t request_id) {
        opens.push_back(params);
        impl.split_session.reset();
        patchtray::SplitDuplexOpenParams request;
        request.device_type = &type;
        request.capture_device_name = "Capture Token";
        request.render_device_name = "Render Token";
        request.sample_rate = params.sample_rate;
        request.buffer_size = params.buffer_size;
        if (request_id == 0) {  // recovery
            request.preferred_sample_rate = params.preferred_sample_rate;
            request.preferred_buffer_size = params.preferred_buffer_size;
        }
        auto session = std::make_unique<patchtray::SplitDuplexSession>(
            impl.audio_callback);
        if (!session->open(request)) {
            return Impl::DeviceOpenOutcome::failure(
                patchtray::device_error_code::kDeviceOpenFailed,
                session->last_error().toStdString(), true);
        }
        if ((params.sample_rate > 0.0 &&
             session->sample_rate() != params.sample_rate) ||
            (params.buffer_size > 0 &&
             session->block_frames() != params.buffer_size)) {
            return Impl::DeviceOpenOutcome::failure(
                patchtray::device_error_code::kFormatNotAccepted,
                "fake format mismatch", false);
        }
        if (!session->start()) {
            return Impl::DeviceOpenOutcome::failure(
                patchtray::device_error_code::kDeviceOpenFailed,
                session->last_error().toStdString(), true);
        }
        impl.split_session = std::move(session);
        impl.split_open_state_pending = true;
        return Impl::DeviceOpenOutcome::ok();
    }

    patchtray::ApplyResult apply_to(const WindowsRoute& to,
                                    const std::string& scope,
                                    const RoutePatch& patch,
                                    const std::string& revision) {
        const std::string backend = patchtray::device_backend_wire_name(to.backend);
        const std::string type_name =
            patchtray::device_backend_juce_type_name(to.backend);
        const std::string output =
            patch.mono_output
                ? R"("num_inputs":1,"device_binding":{"mode":"mono","channels":[0]})"
                : R"("num_inputs":2,"device_binding":{"mode":"stereo","channels":[0,1]})";
        const std::string payload =
            R"({"device":{"backend":")" + backend +
            R"(","juce_type_name":")" + type_name +
            R"(","display_name":")" + to.display_name +
            R"(","input_endpoint_id":")" + to.input +
            R"(","output_endpoint_id":")" + to.output +
            R"(","container_id":")" + to.container +
            R"(","latency_profile":")" + to.profile +
            R"(","auto_reconnect":)" + (to.auto_reconnect ? "true" : "false") +
            R"(,"sample_rate_hz":)" + std::to_string(to.rate) +
            R"(,"buffer_size_samples":)" + std::to_string(to.block) +
            R"(},"capability_revision":)" + revision +
            R"(,"preserve_plugin_instances":true,"graph":{)" +
            (scope.empty() ? "" : R"("apply_scope":")" + scope + R"(",)") +
            R"("nodes":[
            {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
            {"id":"p","type":"plugin","path":"fake://p","num_inputs":2,"num_outputs":2},)" +
            (patch.buildable ? "" : R"(
            {"id":"q","type":"plugin","path":"missing://q","num_inputs":2,"num_outputs":2},)") +
            R"(
            {"id":"out","type":"output","num_outputs":0,)" + output + R"(}],
            "connections":[
            {"source":"in","source_channel":0,"target":"p","target_channel":0},
            {"source":"p","source_channel":0,"target":"out","target_channel":)" +
            std::to_string(patch.target) + "}]}}";

        (void) drain_events(engine);
        const auto id = next_request++;
        impl.apply_audio_session(id, payload);
        patchtray::ApplyResult result;
        PT_REQUIRE(pump_messages_until([&] {
            return engine.poll_apply_result(result) && result.request_id == id;
        }));
        return result;
    }
    patchtray::ApplyResult apply(const std::string& scope,
                                 const RoutePatch& patch = {},
                                 const std::string& revision = "null") {
        return apply_to(route, scope, patch, revision);
    }

    // The device stops by itself, and the watchdog reports it.
    void lose() {
        type.last_created->stop();
        impl.publish_telemetry();
        PT_REQUIRE(impl.reconnect_armed);
        PT_REQUIRE(!impl.audio_callback.session_ready());
    }
    // One attempt of the watchdog, due now. True if the session is live again.
    bool retry() {
        {
            const std::lock_guard<std::mutex> lock(impl.reconnect_mutex);
            impl.reconnect_at = {};
        }
        impl.publish_telemetry();
        if (!impl.split_session) return false;
        // The production open does this. The caller of the hook does not.
        Impl::settle_preferred_format(impl.active_device_identity,
                                      impl.audio_callback.sample_rate(),
                                      impl.audio_callback.buffer_size());
        return impl.audio_callback.session_ready();
    }
    void recover_at(StreamFormat format) {
        offer(format);
        lose();
        PT_REQUIRE(retry() && runs_at(format) && !heard().empty());
        PT_REQUIRE(selection_kept(impl.active_device_identity));
    }

    bool runs_at(StreamFormat expected) {
        return impl.audio_callback.sample_rate() == expected.rate &&
               impl.audio_callback.buffer_size() == expected.block;
    }
    // The saved format is still the selected one: required where the stream runs
    // at it, and otherwise a preference for the next recovery.
    bool selection_kept(const Impl::DeviceOpenParams& target) {
        const bool rate = impl.audio_callback.sample_rate() == kSaved.rate;
        const bool block = impl.audio_callback.buffer_size() == kSaved.block;
        return target.sample_rate == (rate ? kSaved.rate : 0.0) &&
               target.preferred_sample_rate == (rate ? 0.0 : kSaved.rate) &&
               target.buffer_size == (block ? kSaved.block : 0) &&
               target.preferred_buffer_size == (block ? 0 : kSaved.block);
    }
    // The device outputs that carry the input, once the fade-in is over.
    std::string heard() {
        auto& device = *type.last_created;
        const int frames = device.getCurrentBufferSizeSamples();
        const std::vector<float> input(static_cast<std::size_t>(frames), 0.25f);
        std::vector<float> left(input.size()), right(input.size());
        const float* inputs[] = {input.data(), input.data()};
        float* outputs[] = {left.data(), right.data()};
        for (int i = 0; i < 8; ++i) {
            device.last_callback->audioDeviceIOCallbackWithContext(
                inputs, 2, outputs, 2, frames, {});
        }
        std::string channels;
        if (left.back() == 0.25f) channels += '0';
        if (right.back() == 0.25f) channels += '1';
        return channels;
    }

    // A marked edit. The same stream and the same plug-in go on either way.
    void edit_in_place(const RoutePatch& patch) {
        const auto count = opens.size();
        auto* const device = type.last_created;
        const auto calls = [device] {
            return std::array<int, 4>{
                device->open_call_count, device->start_call_count,
                device->stop_call_count, device->close_call_count};
        };
        const auto device_calls = calls();
        const auto original = impl.plugin_cache.at("p").plugin;
        const auto& plugin = static_cast<TestPlugin&>(*original->instance);
        const int prepared = plugin.prepare_calls.load();

        const auto result = apply("graph", patch);
        PT_REQUIRE_DETAIL(
            (result.status == patchtray::ApplyResultStatus::applied) ==
                patch.buildable,
            result.error_message);
        PT_REQUIRE(result.active_session_available);
        PT_REQUIRE(!result.rollback_attempted);
        PT_REQUIRE(opens.size() == count && type.last_created == device);
        PT_REQUIRE(calls() == device_calls);
        PT_REQUIRE(impl.audio_callback.session_ready());
        PT_REQUIRE(impl.plugin_cache.at("p").plugin == original);
        PT_REQUIRE(plugin.prepare_calls.load() == prepared);
        PT_REQUIRE(selection_kept(impl.active_device_identity));
        PT_REQUIRE(selection_kept(impl.reconnect_device_identity));
    }

    // A marked edit that must not touch any device.
    void expect_refused(const WindowsRoute& to, bool available) {
        const auto count = opens.size();
        auto* const device = type.last_created;
        const auto result = apply_to(to, "graph", {1}, "null");
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.error_code ==
                              patchtray::apply_result_code::kDeviceReviewRequired,
                          result.error_code + ": " + result.error_message);
        PT_REQUIRE(result.active_session_available == available);
        PT_REQUIRE(!result.rollback_attempted);
        PT_REQUIRE(opens.size() == count && type.last_created == device);
    }
};

WindowsRoute independent_windows_route() {
    WindowsRoute route;
    route.container =
        patchtray::independent_route_container_id(route.input, route.output);
    route.profile = "safe";
    return route;
}

void test_a_patch_edit_keeps_a_windows_route_at_its_recovered_format() {
    std::vector<WindowsRoute> routes(4);
    routes[1].backend = patchtray::DeviceBackend::wasapi_low_latency;
    routes[2].backend = patchtray::DeviceBackend::wasapi_exclusive;
    routes[3].backend = patchtray::DeviceBackend::direct_sound;
    routes.push_back(independent_windows_route());
    for (const auto& route : routes) {
        for (const StreamFormat other : {StreamFormat{44'100.0, 256},
                                         StreamFormat{48'000.0, 480},
                                         StreamFormat{44'100.0, 480}}) {
            RecoveryHarness host(route);
            host.recover_at(other);
            host.edit_in_place({1});
            PT_REQUIRE(host.runs_at(other) && host.heard() == "1");
            // A patch that cannot be built leaves the last one playing.
            host.edit_in_place({0, false, false});
            PT_REQUIRE(host.runs_at(other) && host.heard() == "1");

            // The selection survived both, so the next recovery returns to it.
            host.recover_at(RecoveryHarness::kSaved);
            PT_REQUIRE(host.opens.size() == 3);
            host.edit_in_place({0});
            PT_REQUIRE(host.heard() == "0");
        }
    }
}

void test_only_a_marked_edit_keeps_a_recovered_windows_format() {
    struct Request {
        const char* scope;
        const char* revision;
    };
    constexpr StreamFormat other{44'100.0, 480};
    for (const Request request : {Request{"", "null"}, Request{"device", "null"},
                                  Request{"graph", "7"}}) {
        RecoveryHarness host;
        const auto asked_for_saved = [&](std::size_t index) {
            const auto& params = host.opens.at(index);
            return params.sample_rate == RecoveryHarness::kSaved.rate &&
                   params.buffer_size == RecoveryHarness::kSaved.block;
        };
        host.recover_at(other);

        // The device refuses the saved format, so the session goes back to the
        // one that it was running at. That one takes edits again.
        auto result = host.apply(request.scope, {1}, request.revision);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(result.rollback_succeeded, result.error_message);
        PT_REQUIRE(host.opens.size() == 4 && asked_for_saved(2));
        PT_REQUIRE(host.runs_at(other) && host.heard() == "0");
        host.edit_in_place({1});

        host.offer(RecoveryHarness::kSaved);
        result = host.apply(request.scope, {0}, request.revision);
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::applied,
                          result.error_message);
        PT_REQUIRE(host.opens.size() == 5 && asked_for_saved(4));
        PT_REQUIRE(host.runs_at(RecoveryHarness::kSaved) && host.heard() == "0");
    }
}

void test_a_channel_edit_reopens_a_recovered_windows_route_as_it_runs() {
    constexpr StreamFormat other{44'100.0, 480};
    for (const bool buildable : {true, false}) {
        RecoveryHarness host;
        host.recover_at(other);
        const auto result = host.apply("graph", {0, true, buildable});
        PT_REQUIRE_DETAIL(
            (result.status == patchtray::ApplyResultStatus::applied) == buildable,
            result.error_message);
        PT_REQUIRE(result.active_session_available);
        PT_REQUIRE(result.rollback_succeeded == !buildable);

        // One open for the new channels, and one more to go back. Neither asks
        // for the format that the device no longer has.
        PT_REQUIRE(host.opens.size() == (buildable ? 3u : 4u));
        for (std::size_t i = 2; i < host.opens.size(); ++i) {
            const auto& params = host.opens[i];
            PT_REQUIRE(params.input_endpoint_id == host.route.input);
            PT_REQUIRE(params.output_endpoint_id == host.route.output);
            PT_REQUIRE(params.sample_rate == 0.0 && params.buffer_size == 0);
        }
        PT_REQUIRE(host.opens.back().output_channels.size() ==
                   (buildable ? 1u : 2u));
        PT_REQUIRE(host.impl.audio_callback.session_ready());
        PT_REQUIRE(host.runs_at(other) && host.heard() == "0");
        PT_REQUIRE(host.selection_kept(host.impl.reconnect_device_identity));
        host.recover_at(RecoveryHarness::kSaved);
    }
}

void test_a_patch_edit_never_opens_another_windows_route() {
    constexpr StreamFormat other{44'100.0, 480};
    const std::vector<std::function<void(WindowsRoute&)>> changes{
        [](WindowsRoute& to) { to.input = "other-capture-id"; },
        [](WindowsRoute& to) { to.output = "other-render-id"; },
        [](WindowsRoute& to) {
            to.container = "{44444444-4444-4444-4444-444444444444}";
        },
        [](WindowsRoute& to) { to.display_name = "Other"; },
        [](WindowsRoute& to) {
            to.backend = patchtray::DeviceBackend::wasapi_exclusive;
        },
        // The stream runs at these, but they are not what was selected.
        [](WindowsRoute& to) { to.rate = 44'100; },
        [](WindowsRoute& to) { to.block = 480; },
    };
    RecoveryHarness host;
    host.recover_at(other);
    for (const auto& change : changes) {
        auto to = host.route;
        change(to);
        host.expect_refused(to, true);
        PT_REQUIRE(host.impl.audio_callback.session_ready());
        PT_REQUIRE(host.runs_at(other) && host.heard() == "0");
    }
    host.edit_in_place({1});
    PT_REQUIRE(host.heard() == "1");

    RecoveryHarness bridged(independent_windows_route());
    bridged.recover_at(other);
    auto to = bridged.route;
    to.profile = "balanced";
    bridged.expect_refused(to, true);
    PT_REQUIRE(bridged.runs_at(other) && bridged.heard() == "0");
}

void test_a_patch_edit_never_starts_a_windows_route() {
    // Nothing was ever open, or the user pressed Stop.
    for (const bool stopped : {false, true}) {
        RecoveryHarness host({}, stopped);
        if (stopped) host.impl.close_device(true);
        host.expect_refused(host.route, false);
        PT_REQUIRE(!host.impl.split_session);
        // The same request without the marker is an ordinary start.
        PT_REQUIRE(host.apply("").status ==
                   patchtray::ApplyResultStatus::applied);
        PT_REQUIRE(host.heard() == "0");
    }

    // The device stopped, and the user has to start it again.
    {
        WindowsRoute route;
        route.auto_reconnect = false;
        RecoveryHarness host(route);
        host.lose();
        host.expect_refused(host.route, true);
        PT_REQUIRE(!host.impl.audio_callback.session_ready());
    }

    // Between two reconnect attempts nothing is open. An edit for another route
    // does not replace the one that the watchdog is waiting for.
    {
        RecoveryHarness host;
        host.type.fail_create = true;
        host.lose();
        PT_REQUIRE(!host.retry() && !host.impl.split_session);
        auto to = host.route;
        to.output = "other-render-id";
        host.expect_refused(to, false);
        host.type.fail_create = false;
        PT_REQUIRE(host.retry() && host.runs_at(RecoveryHarness::kSaved));
        PT_REQUIRE(host.opens.back().output_endpoint_id == host.route.output);
        PT_REQUIRE(host.heard() == "0");
    }

    // A lost stream that reconnects by itself takes the edit and stays muted.
    // The watchdog then opens the route, and the edit is heard.
    {
        constexpr StreamFormat other{44'100.0, 480};
        RecoveryHarness host;
        host.lose();
        const auto result = host.apply("graph", {1});
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::applied,
                          result.error_message);
        PT_REQUIRE(host.opens.size() == 1);
        PT_REQUIRE(!host.impl.audio_callback.session_ready());
        host.offer(other);
        host.impl.publish_telemetry();  // reports the loss again
        PT_REQUIRE(host.opens.size() == 1);
        PT_REQUIRE(host.retry() && host.runs_at(other));
        PT_REQUIRE(host.opens.size() == 2 && host.heard() == "1");
    }
}

// --- A plug-in that refuses the format of the stream ----------------------

int v34_count(const std::vector<Event>& events) {
    return static_cast<int>(
        std::count_if(events.begin(), events.end(), [](const Event& event) {
            return event.kind == patchtray::EVENT_ERROR &&
                   event.message.find("(V34)") != std::string::npos;
        }));
}

std::string fault_tick(FormatHarness& host) {
    host.impl.publish_plugin_faults();
    return FaultHarness::reported(drain_events(host.engine));
}

void test_a_refused_format_stays_reported_through_unrelated_edits() {
    constexpr StreamFormat refused{96'000.0, 1024};
    for (const bool stopped : {true, false}) {
        for (const bool faulted_before : {true, false}) {
            FormatHarness host;
            const auto original = host.handle();
            auto& plugin = host.plugin();
            if (faulted_before) {
                plugin.throw_in_process.store(true);
                (void) host.renders();
                plugin.throw_in_process.store(false);
                PT_REQUIRE(fault_tick(host) == "p:1 ");
            }
            plugin.refused_sample_rate.store(refused.rate);
            if (stopped) host.stop();
            (void) drain_events(host.engine);
            const auto* const old_graph = host.impl.active_graph.get();
            host.apply(refused);

            // The new graph is live without the plug-in. Its flag, and not only
            // the instance, says so, and the app knew before the apply ended.
            PT_REQUIRE(host.impl.active_graph.get() != old_graph);
            PT_REQUIRE(host.impl.audio_callback.session_ready());
            PT_REQUIRE(host.handle() == original && host.failed("p"));
            PT_REQUIRE(!host.renders());
            const auto events = drain_events(host.engine);
            PT_REQUIRE(v34_count(events) == 1);
            PT_REQUIRE(FaultHarness::reported(events) ==
                       (faulted_before ? "no report" : "p:1 "));
            PT_REQUIRE(fault_tick(host) == "no report");

            // Edits elsewhere, a bypass of the plug-in itself, and the same
            // format after Stop neither call it nor warn again, and none of
            // them takes the fault back.
            const auto calls = lifecycle_calls(plugin);
            const int opens = host.opens;
            const auto edit = [&] {
                host.apply(refused);
                PT_REQUIRE(host.handle() == original && host.failed("p"));
                PT_REQUIRE(plugin.isSuspended() && !host.renders());
                PT_REQUIRE(lifecycle_calls(plugin) == calls);
                const auto after = drain_events(host.engine);
                PT_REQUIRE(v34_count(after) == 0);
                PT_REQUIRE(FaultHarness::reported(after) == "no report");
                PT_REQUIRE(fault_tick(host) == "no report");
            };
            edit();
            host.with_second = true;
            edit();
            auto& second = host.plugin("s");
            PT_REQUIRE(!host.failed("s") && second.process_calls.load() == 1);
            host.bypassed = true;
            edit();
            host.bypassed = false;
            edit();
            host.with_second = false;
            edit();
            PT_REQUIRE(host.opens == opens);
            host.stop();
            edit();
            PT_REQUIRE(host.opens == opens + 1);
        }
    }
}

void test_a_refused_format_recovers_by_reload_or_another_format() {
    constexpr StreamFormat refused{96'000.0, 1024};
    constexpr StreamFormat accepted{44'100.0, 512};
    const std::vector<std::uint8_t> settings{9, 8, 7, 6};
    {
        FormatHarness host;
        const auto original = host.handle();
        host.plugin().refused_sample_rate.store(refused.rate);
        host.stop();
        host.apply(refused);
        PT_REQUIRE(host.failed("p"));
        (void) drain_events(host.engine);

        host.impl.reload_plugin("p", true);
        PT_REQUIRE(host.handle() != original && !host.failed("p"));
        PT_REQUIRE(host.plugin().state == settings);
        PT_REQUIRE(fault_tick(host) == "");
        PT_REQUIRE(host.renders());
        // The replacement is an ordinary instance for the next edit.
        const auto replacement = host.handle();
        host.apply(refused);
        PT_REQUIRE(host.handle() == replacement && !host.failed("p"));
        PT_REQUIRE(host.renders());
    }
    for (const bool stopped : {true, false}) {
        FormatHarness host;
        const auto original = host.handle();
        host.plugin().refused_sample_rate.store(refused.rate);
        const auto change = [&](StreamFormat next) {
            if (stopped) host.stop();
            (void) drain_events(host.engine);
            host.apply(next);
            return drain_events(host.engine);
        };
        auto events = change(refused);
        PT_REQUIRE(v34_count(events) == 1);
        PT_REQUIRE(FaultHarness::reported(events) == "p:1 ");

        events = change(accepted);
        PT_REQUIRE(v34_count(events) == 0);
        PT_REQUIRE(FaultHarness::reported(events) == "");
        PT_REQUIRE(host.handle() == original && !host.failed("p"));
        PT_REQUIRE(host.plugin().state == settings);
        PT_REQUIRE(host.prepared_for(accepted) && host.renders());

        // Coming back is a real new attempt, whichever way it ends.
        const int attempts = host.plugin().prepare_calls.load();
        events = change(refused);
        PT_REQUIRE(host.plugin().prepare_calls.load() == attempts + 1);
        PT_REQUIRE(v34_count(events) == 1);
        PT_REQUIRE(FaultHarness::reported(events) == "p:2 ");
        (void) change(accepted);
        host.plugin().refused_sample_rate.store(-1.0);
        events = change(refused);
        PT_REQUIRE(v34_count(events) == 0 && !host.failed("p"));
        PT_REQUIRE(host.prepared_for(refused) && host.renders());
    }

    // The graph fails to build after the refusal, so the old one stays. With a
    // session to return to, the plug-in returns as well. Without one, its fault
    // is kept until a format that it accepts.
    for (const bool stopped : {true, false}) {
        FormatHarness host;
        const auto* const graph = host.impl.active_graph.get();
        host.plugin().refused_sample_rate.store(refused.rate);
        if (stopped) host.stop();
        PT_REQUIRE(host.start(refused, true, false).status ==
                   patchtray::ApplyResultStatus::failed);
        PT_REQUIRE(host.impl.active_graph.get() == graph);
        PT_REQUIRE(v34_count(drain_events(host.engine)) == 1);
        PT_REQUIRE(host.failed("p") == stopped);
        if (stopped) host.apply(FormatHarness::kFirst);
        PT_REQUIRE(!host.failed("p"));
        PT_REQUIRE(host.prepared_for(FormatHarness::kFirst) && host.renders());
    }
}

void test_a_new_format_leaves_plugins_alone_that_the_graph_does_not_reuse() {
    constexpr StreamFormat next{96'000.0, 1024};
    enum class Change { removed, other_plugin, other_channels, other_document };
    for (const bool stopped : {true, false}) {
        for (const auto change : {Change::removed, Change::other_plugin,
                                  Change::other_channels,
                                  Change::other_document}) {
            FormatHarness host;
            host.with_second = true;
            host.apply(FormatHarness::kFirst);
            const auto outgoing = host.handle();
            const auto kept = host.handle("s");
            auto& plugin = static_cast<TestPlugin&>(*outgoing->instance);
            auto& second = static_cast<TestPlugin&>(*kept->instance);
            // It would fail, so one attempt is enough to see a false warning.
            plugin.refused_sample_rate.store(next.rate);
            const auto calls = lifecycle_calls(plugin);
            const auto second_calls = lifecycle_calls(second);

            if (stopped) host.stop();
            (void) drain_events(host.engine);
            host.with_plugin = change != Change::removed;
            if (change == Change::other_plugin) host.path = "fake://other";
            if (change == Change::other_channels) host.channels = 1;
            host.apply(next, change != Change::other_document);

            PT_REQUIRE(lifecycle_calls(plugin) == calls);
            PT_REQUIRE(!plugin.isSuspended());
            const auto events = drain_events(host.engine);
            PT_REQUIRE(v34_count(events) == 0);
            PT_REQUIRE(FaultHarness::reported(events) == "no report");
            if (change == Change::removed) {
                PT_REQUIRE(!host.impl.plugin_cache.contains("p"));
            } else {
                PT_REQUIRE(host.handle() != outgoing && !host.failed("p"));
                PT_REQUIRE(host.prepared_for(next));
            }
            // The one next to it is still reused, and prepared once.
            const bool reused = change != Change::other_document;
            PT_REQUIRE((host.handle("s") == kept) == reused);
            PT_REQUIRE(host.prepared_for(next, "s") && !host.failed("s"));
            PT_REQUIRE(second.prepare_calls.load() ==
                       second_calls[0] + (reused ? 1 : 0));
            PT_REQUIRE(host.renders("s"));
        }
    }
}

}  // namespace

int patchtray_run_native_tests() {
    const std::array<NamedTest, 85> tests{{
        {"parameter metadata includes late inspector requests",
         test_late_controls_rebuild_the_parameter_metadata},
        {"01 graph-build failure preserves old graph and reusable owners",
         test_01_transactional_graph_failure},
        {"02 graph and standalone state restoration use fresh unpublished instances",
         test_02_state_uses_fresh_unpublished_instance},
        {"03 delayed discovery survives graph replacement",
         test_03_delayed_discovery_keeps_old_owner},
        {"04 delayed editor closure retains and matches the exact old processor",
         test_04_delayed_editor_close_is_identity_safe},
        {"05 stalled generations retire in order and enforce the fixed cap",
         test_05_retirement_generations_and_cap},
        {"06 latency stays off the callback and emits one changed update",
         test_06_latency_message_thread_and_single_update},
        {"07 delayed polling owns its plugin and suppresses stale results",
         test_07_delayed_poll_handle_and_stale_suppression},
        {"08 repeated discovery balances the VST3 controller reference",
         test_08_vst3_controller_reference_raii},
        {"09 payload and saturated queues obey count and byte limits",
         test_09_payload_and_queue_limits},
        {"10 JSON round-trips adversarial strings and rejects U+0000",
         test_10_json_roundtrip_and_nul_policy},
        {"11 graph validation rejects invalid input before plugin creation",
         test_11_graph_validation_precedes_plugin_creation},
        {"12 compiled routing matches a reference router without graph scans",
         test_12_compiled_routing_matches_reference},
        {"13 parameter maintenance is budgeted and emits no empty/unchanged event",
         test_13_parameter_budget_and_no_empty_events},
        {"14 only the native limits bound a graph",
         test_14_only_the_native_limits_bound_a_graph},
        {"15 non-contiguous absolute channels compile to dense slots and transitions mute",
         test_15_noncontiguous_absolute_slots_and_session_gate},
        {"16 format reprepare preserves instance identity and captures no state",
         test_16_format_reprepare_preserves_instance_without_state_capture},
        {"17 manual reload replaces one slot while other graph paths stay ready",
         test_17_manual_reload_isolates_target_slot},
        {"18 compiled device bindings reach a plug-in and hardware output",
         test_18_compiled_device_bindings_reach_plugin_and_output},
        {"19 reconnect relapse restarts short backoff",
         test_19_reconnect_relapse_restarts_short_backoff},
        {"20 self-restarted callback reprepares before unmute",
         test_20_self_restarted_callback_reprepares_before_unmute},
        {"21 reconnect preserves identity but adopts the live driver format",
         test_21_reconnect_preserves_identity_but_adopts_live_format},
        {"22 stopped VoiceMeeter engine mutes, holds identity, and does not reopen",
         test_22_voicemeeter_engine_stop_mutes_and_holds_identity},
        {"23 callback health authority is decoupled from the diagnostic grace window",
         test_23_callback_health_authority_decoupled_from_diagnostic_grace},
        {"24 split reconnect retry errors are diagnostic-only; manual errors stay device-state",
         test_24_split_reconnect_retry_errors_are_diagnostic_only},
        {"25 exclusive runtime health classifies cadence and native xrun bursts",
         test_25_exclusive_cadence_runtime_monitor},
        {"26 exclusive cadence warning stays active and emits once per format change",
         test_26_exclusive_cadence_warning_is_advisory_and_rate_limited},
        {"27 explicit-buffer native xruns remain advisory",
         test_27_native_device_xruns_stay_advisory_for_explicit_buffers},
        {"28 Device Default xrun bursts remain advisory and stay active",
         test_28_device_default_xrun_bursts_stay_advisory},
        {"29 MIDI callback routes filters and recovers bounded overflow",
         test_29_midi_callback_routing_and_bounded_recovery},
        {"30 MIDI registry retries transient open failures without a catalog change",
         test_midi_registry_retries_transient_errors},
        {"31 MIDI graph rejects incompatible plugins and invalid filters",
         test_30_midi_graph_rejects_capabilities_and_invalid_filters},
        {"32 parameter curation is deterministic, bounded, and preserves order",
         test_31_curation_is_deterministic_and_bounded},
        {"33 hydration honors the curated budget plus manual IDs",
         test_32_hydration_budget_and_manual_request},
        {"34 cached catalog avoids rediscovery and parses hydrate requests safely",
         test_33_cached_catalog_and_hydrate_request_parser},
        {"35 async discovery interleaves, coalesces, defers late ids, and suppresses stale jobs",
         test_34_async_discovery_pipeline_interleaves_and_coalesces},
        {"36 discovery terminal delivery retries queue pressure and reports oversize",
         test_35_discovery_typed_errors_and_commit_exception_cleanup},
        {"37 live playhead is playing and advances across plugin paths",
         test_36_live_playhead_context_advances_for_every_plugin_path},
        {"38 probe diagnostics are bounded and stale graph publication is rejected",
         test_38_probe_contract_and_stale_graph_publication_guard},
        {"39 metadata worker serializes copied values and shuts down safely",
         test_39_metadata_worker_value_contract_and_shutdown},
        {"40 graph construction yields vendor lifecycle and cancels post-call",
         test_40_graph_build_continuation_yields_and_cancels_after_vendor_call},
        {"41 graph construction supersedes at every continuation stage",
         test_41_graph_build_supersedes_at_every_yield_stage},
        {"engine restart reaps the stopped control thread before resuming",
         test_engine_restart_waits_for_stopped_control_thread},
        {"dedicated JUCE thread keeps host input and IPC live during two-second vendor calls",
         test_dedicated_juce_thread_keeps_host_dispatching_during_vendor_stalls},
        {"live plugin descriptions avoid reprobing loaded modules without persisting a path cache",
         test_live_plugin_description_avoids_reprobing_loaded_modules},
        {"plugin work services native timers and releases owners on shutdown",
         test_plugin_work_queue_services_native_timers_and_releases_on_shutdown},
        {"42 replacement graph jobs retain the stable MIDI rollback baseline",
         test_42_replacement_jobs_share_the_stable_midi_rollback_baseline},
        {"43 old MIDI plugin resets yield safely after publication",
         test_43_old_midi_plugin_resets_yield_one_per_ui_turn},
        {"44 superseded post-publication cleanup skips reused live handles",
         test_44_superseded_postpublication_cleanup_skips_reused_handles},
        {"45 MIDI control tap overflow is isolated from routing panic",
         test_midi_control_tap_isolated_from_routing_panic},
        {"46 MIDI control transforms, edges, and learn lifecycle are bounded",
         test_midi_control_transform_edges_and_learn_lifecycle},
        {"MIDI control pickup takes over a value outside its range at the nearest end",
         test_midi_control_pickup_meets_a_value_outside_its_range},
        {"47 MIDI control pickup and opaque ParamID dispatch use live node values",
         test_midi_control_parameter_pickup_uses_live_closed_editor_value},
        {"48 opening a document starts fresh while live edits keep instances",
         test_document_replacement_starts_fresh_and_live_edits_keep_instances},
        {"49 a document that fails to open leaves the live instance untouched",
         test_failed_document_replacement_keeps_the_live_instance},
        {"50 fixture VST3 audio, state, and bypass round-trip through the graph (opt-in)",
         test_fixture_vst3_audio_state_and_bypass_round_trip},
        {"51 capture delivers queued parameter changes without racing the callback",
         test_capture_delivers_queued_parameters_without_racing_the_callback},
        {"52 fixture VST3 capture includes changes not yet processed (opt-in)",
         test_fixture_vst3_capture_includes_changes_not_yet_processed},
        {"53 reload delivers queued parameter changes but never re-enters a faulted plug-in",
         test_reload_delivers_queued_parameters_but_never_reenters_a_faulted_plugin},
        {"54 standalone export waits for the callback and never processes",
         test_standalone_export_waits_for_the_callback_and_never_processes},
        {"55 fixture VST3 reload keeps changes not yet processed (opt-in)",
         test_fixture_vst3_reload_keeps_changes_not_yet_processed},
        {"56 fixture VST3 standalone export includes the last change (opt-in)",
         test_fixture_vst3_standalone_export_includes_the_last_change},
        {"57 parameter text is the plug-in's own, with bounded numeric stand-ins",
         test_parameter_text_is_the_plugins_own_with_numbers_standing_in},
        {"58 the first metadata after a restore reads Off",
         test_first_metadata_after_a_restore_reads_off},
        {"59 slow parameter text and its stand-in take separate turns",
         test_slow_parameter_text_and_its_stand_in_take_separate_turns},
        {"60 a bypass or mute switch during a live edit is kept by its graph",
         test_a_switch_during_a_live_edit_is_kept_by_its_graph},
        {"61 bypass and mute events name their origin and order",
         test_switch_events_name_their_origin_and_order},
        {"62 MIDI bindings end when another document goes live, not before",
         test_bindings_end_when_another_document_goes_live},
        {"late mute: an edit that removes its plug-in is refused before the dry route opens",
         test_a_late_mute_stops_the_edit_that_removes_its_plugin},
        {"plugin format: Start after Stop prepares a reused plug-in for the new format",
         test_start_after_stop_prepares_a_reused_plugin_for_the_new_format},
        {"plugin format: a live switch prepares a reused plug-in once",
         test_live_format_switches_prepare_a_reused_plugin_once},
        {"plugin format: a failed start leaves a plug-in that the next one prepares",
         test_a_failed_start_leaves_a_plugin_that_the_next_one_prepares},
        {"plugin format: a refused format stays reported through unrelated edits",
         test_a_refused_format_stays_reported_through_unrelated_edits},
        {"plugin format: a refused format recovers by reload or another format",
         test_a_refused_format_recovers_by_reload_or_another_format},
        {"plugin format: a new format leaves plug-ins alone that the graph does not reuse",
         test_a_new_format_leaves_plugins_alone_that_the_graph_does_not_reuse},
        {"graph size: a session takes every graph within the native limits",
         test_a_session_takes_every_graph_within_the_native_limits},
        {"plugin faults: a plug-in that throws is reported once and audio goes on",
         test_a_plugin_that_throws_is_reported_once_and_audio_goes_on},
        {"plugin faults: reload reports recovery and a repeated fault",
         test_reload_reports_recovery_and_a_repeated_fault},
        {"plugin faults: a new graph clears the faults of the old one first",
         test_a_new_graph_clears_the_faults_of_the_old_one_first},
        {"plugin faults: a report waits for room in a full event queue",
         test_a_fault_report_waits_for_room_in_a_full_event_queue},
        {"recovered route: a patch edit keeps a Windows route at its format",
         test_a_patch_edit_keeps_a_windows_route_at_its_recovered_format},
        {"recovered route: any other request asks for the saved format",
         test_only_a_marked_edit_keeps_a_recovered_windows_format},
        {"recovered route: a channel edit reopens it as it runs",
         test_a_channel_edit_reopens_a_recovered_windows_route_as_it_runs},
        {"recovered route: a patch edit never opens another route",
         test_a_patch_edit_never_opens_another_windows_route},
        {"recovered route: a patch edit never starts a stopped route",
         test_a_patch_edit_never_starts_a_windows_route},
    }};

    int passed = 0;
    int failed = 0;
    int skipped = 0;
    for (const auto& test : tests) {
        std::cout << "[ RUN      ] " << test.name << '\n';
        try {
            test.function();
            ++passed;
            std::cout << "[       OK ] " << test.name << '\n';
        } catch (const TestSkipped& reason) {
            ++skipped;
            std::cout << "[  SKIPPED ] " << test.name << "\n  "
                      << reason.what() << '\n';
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
    std::cout << "[==========] " << tests.size() << " audit cases: "
              << passed << " passed, " << failed << " failed, "
              << skipped << " skipped\n";
    return failed == 0 ? 0 : 1;
}
