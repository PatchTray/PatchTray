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
#include <iostream>
#include <limits>
#include <memory>
#include <mutex>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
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
#include "SafetyLimits.h"
#include "../src/ParameterDiscovery.h"
#include "../src/engine/AudioEngineImpl.h"

namespace {

using namespace std::chrono_literals;
using patchtray::AudioEngine;
using patchtray::Command;
using patchtray::CompiledRoute;
using patchtray::Connection;
using patchtray::EditorCloseRequest;
using patchtray::EditorEntry;
using patchtray::Event;
using patchtray::GraphSnapshot;
using patchtray::HostedPlugin;
using patchtray::NodeKind;
using patchtray::NodeState;
using patchtray::ParamDescriptor;
using patchtray::PluginCacheEntry;
using patchtray::PluginHandle;
using patchtray::RetiredGraph;

namespace limits = patchtray::safety_limits;

constexpr std::uint32_t kPing = 1;
constexpr std::uint32_t kSetGraph = 13;

// The entitlement limit a Pro installation authorizes: the native safety cap.
// Tests that are not about entitlement pass this so the tier check never
// shadows the validation failure they are actually asserting.
constexpr std::uint32_t kUnlimitedPlugins =
    static_cast<std::uint32_t>(limits::kGraphNodes);

static_assert(limits::kGraphJsonBytes == 16u * limits::kMiB);
static_assert(limits::kGraphNodes == 128);
static_assert(limits::kGraphConnections == 512);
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
    TestParameter(std::uint32_t id, float initial)
        : id_(id), value_(initial) {}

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
    juce::String getParameterID() const override { return juce::String(id_); }

    mutable std::atomic<int> reads{0};

private:
    std::uint32_t id_{};
    std::atomic<float> value_{0.0f};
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
    void prepareToPlay(double, int) override { ++prepare_calls; }
    void releaseResources() override { ++release_calls; }
    void processBlock(juce::AudioBuffer<float>& buffer, juce::MidiBuffer&) override {
        ++process_calls;
        {
            std::unique_lock<std::mutex> lock(process_gate_mutex_);
            if (process_gate_enabled_) {
                process_gate_entered_ = true;
                process_gate_cv_.notify_all();
                process_gate_cv_.wait(lock, [this] { return process_gate_released_; });
            }
        }
        if (process_gain != 1.0f) buffer.applyGain(process_gain);
    }
    double getTailLengthSeconds() const override { return 0.0; }
    bool acceptsMidi() const override { return false; }
    bool producesMidi() const override { return false; }
    juce::AudioProcessorEditor* createEditor() override { return nullptr; }
    bool hasEditor() const override { return false; }
    int getNumPrograms() override { return 1; }
    int getCurrentProgram() override { return 0; }
    void setCurrentProgram(int) override {}
    const juce::String getProgramName(int) override { return "Default"; }
    void changeProgramName(int, const juce::String&) override {}
    void getStateInformation(juce::MemoryBlock& destination) override {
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

    TestParameter* add_test_parameter(std::uint32_t id, float value) {
        auto parameter = std::make_unique<TestParameter>(id, value);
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
    std::atomic<int> release_calls{0};
    std::atomic<int> process_calls{0};
    std::atomic<int> set_state_calls{0};
    float process_gain{1.0f};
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
class FakeEditController final : public Steinberg::Vst::IEditController {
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

void test_01_transactional_graph_failure() {
    AudioEngine engine;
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
    impl.set_graph(plugin_graph("missing://reusable", false), kUnlimitedPlugins);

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
    AudioEngine engine;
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
    impl.set_graph(plugin_graph(plugin_path.toStdString(), true), kUnlimitedPlugins);
    PT_REQUIRE(impl.active_graph.get() != original_graph);
    PT_REQUIRE(impl.plugin_cache.at("p").plugin != old);
    PT_REQUIRE(old_raw->set_state_calls.load() == 0);
    auto graph_replacement = impl.plugin_cache.at("p").plugin;
    auto* graph_replacement_raw =
        static_cast<TestPlugin*>(graph_replacement->instance.get());
    PT_REQUIRE(graph_replacement_raw->set_state_calls.load() == 1);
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
    PT_REQUIRE(standalone_state_was_unpublished);
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ACK,
                              "plugin state restored"));
}

void test_03_delayed_discovery_keeps_old_owner() {
    AudioEngine engine;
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

    const bool completed = pump_messages_until(
        [&] { return worker_done.load(std::memory_order_acquire); });
    if (worker.joinable()) worker.join();
    PT_REQUIRE(completed);
    PT_REQUIRE(old_weak.expired());
    PT_REQUIRE(replacement->param_descriptors.isEmpty());
    const auto events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_PLUGIN_PARAMS));
}

void test_04_delayed_editor_close_is_identity_safe() {
    AudioEngine engine;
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
        AudioEngine engine;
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
        graph_a->input_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(1, 64));
        graph_a->output_buffers.push_back(
            std::make_unique<juce::AudioBuffer<float>>(1, 64));
        auto* const graph_a_raw = graph_a.get();
        impl.active_graph = std::move(graph_a);
        impl.next_graph_generation = 2;
        impl.audio_callback.set_graph_snapshot(impl.active_graph.get());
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

        impl.set_graph(valid_io_graph(), kUnlimitedPlugins);
        auto* const graph_b_raw = impl.active_graph.get();
        const bool b_published = graph_b_raw != nullptr &&
                                 graph_b_raw != graph_a_raw &&
                                 graph_b_raw->generation == 2;
        impl.set_graph(valid_io_graph(), kUnlimitedPlugins);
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
    AudioEngine engine;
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
    impl.set_graph(valid_io_graph(), kUnlimitedPlugins);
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

    AudioEngine engine;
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
    AudioEngine engine;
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
        AudioEngine engine;
        for (std::size_t i = 0; i < limits::kQueuedCommands; ++i) {
            PT_REQUIRE(engine.send_command(Command{kPing, i, {}}));
        }
        PT_REQUIRE(!engine.send_command(Command{kPing, 999, {}}));
        PT_REQUIRE(engine.impl_->cmd_queue.size() <= limits::kQueuedCommands);
        PT_REQUIRE(engine.impl_->outstanding_command_count == limits::kQueuedCommands);
        PT_REQUIRE(engine.impl_->queued_command_bytes <= limits::kQueuedCommandBytes);
    }
    {
        AudioEngine engine;
        PT_REQUIRE(!engine.send_command(Command{
            kPing, 0, std::string(limits::kCommandPayloadBytes + 1, 'x')}));
    }
    {
        AudioEngine engine;
        PT_REQUIRE(engine.send_command(Command{
            kPing, 1, std::string(limits::kCommandPayloadBytes, 'a')}));
        PT_REQUIRE(engine.send_command(Command{
            kPing, 2, std::string(limits::kCommandPayloadBytes, 'b')}));
        PT_REQUIRE(!engine.send_command(Command{kPing, 3, "x"}));
        PT_REQUIRE(engine.impl_->queued_command_bytes == limits::kQueuedCommandBytes);
    }
    {
        AudioEngine engine;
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
        AudioEngine engine;
        auto& impl = *engine.impl_;
        PT_REQUIRE(!impl.push_event(Event{
            patchtray::EVENT_ACK, 0,
            std::string(limits::kEventPayloadBytes + 1, 'x')}));
        PT_REQUIRE(impl.evt_queue.empty());
    }
    {
        AudioEngine engine;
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
        AudioEngine engine;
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

    AudioEngine engine;
    std::string raw_nul = valid_io_graph();
    raw_nul.insert(raw_nul.begin() + 2, '\0');
    engine.impl_->set_graph(raw_nul, kUnlimitedPlugins);
    auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, "embedded NUL byte"));
    engine.impl_->set_graph(
        R"({"nodes":[{"id":"bad\u0000id","type":"input","num_inputs":0,"num_outputs":1}],"connections":[]})",
        kUnlimitedPlugins);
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
    AudioEngine engine;
    PT_REQUIRE(engine.start());
    PT_REQUIRE(engine.send_command(
        Command{kSetGraph, 1, valid_io_graph(), kUnlimitedPlugins}));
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
        PT_REQUIRE_DETAIL(engine.send_command(
                              Command{kSetGraph, id++, item.json, kUnlimitedPlugins}),
                          item.name);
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
        kSetGraph, id,
        std::string(limits::kGraphJsonBytes + 1, ' '), kUnlimitedPlugins}));
    engine.stop();
}

void test_12_compiled_routing_matches_reference() {
    patchtray::TelemetryFIFO<4096> telemetry;
    std::atomic<double> input_gain{0.5};
    std::atomic<double> output_gain{1.0};
    patchtray::AudioEngineCallback callback(telemetry, input_gain, output_gain);

    constexpr int samples = 64;
    GraphSnapshot graph;
    graph.max_block_size = samples;
    graph.nodes.push_back(make_node("in-a", NodeKind::Input, 0, 1));
    graph.nodes.push_back(make_node("in-b", NodeKind::Input, 0, 1));
    graph.nodes.push_back(make_node("out", NodeKind::Output, 1, 0));
    graph.incoming_routes.resize(3);
    graph.incoming_routes[2] = {
        CompiledRoute{0, 0, 0}, CompiledRoute{1, 0, 0}};
    graph.device_output_routes = {
        CompiledRoute{0, 0, 0}, CompiledRoute{1, 0, 0}};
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
    AudioEngine engine;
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
}

struct NamedTest {
    const char* name;
    void (*function)();
};

// A graph of `count` plug-in nodes pointing at a path that must never be
// openable.  The entitlement check runs before any instantiation, so an
// over-limit graph must be rejected without this path ever being touched.
std::string plugin_count_graph(std::size_t count) {
    std::string json = R"({"nodes":[)";
    for (std::size_t i = 0; i < count; ++i) {
        if (i != 0) json += ',';
        json += R"({"id":"p)" + std::to_string(i) +
                R"(","type":"plugin","path":"Z:\\PATCHTRAY_MUST_NOT_OPEN\\limit.vst3","num_inputs":1,"num_outputs":1})";
    }
    json += R"(],"connections":[]})";
    return json;
}

// The entitlement limit decided by the licensing layer is revalidated natively,
// independently of the absolute safety cap.
void test_14_authorized_plugin_node_limit() {
    AudioEngine engine;
    auto& impl = *engine.impl_;
    const std::string limit_error = "authorized plugin node limit exceeded";

    // An IO-only graph is unaffected by the entitlement limit, even at zero.
    impl.set_graph(valid_io_graph(), 0);
    auto events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ACK, "graph snapshot applied"));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_ERROR, limit_error));

    // Free tier authorizes four plug-in nodes: four clears the entitlement gate
    // (it fails afterwards, at instantiation, which is not what this asserts).
    impl.set_graph(plugin_count_graph(4), 4);
    events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_ERROR, limit_error));

    // Five does not, and is rejected before any plug-in is created.
    impl.set_graph(plugin_count_graph(5), 4);
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, limit_error));
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_ERROR, "plugin node failed"));

    // Zero is fail-closed: a graph that arrived without authorization hosts
    // nothing at all.
    impl.set_graph(plugin_count_graph(1), 0);
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, limit_error));

    // The gate is entitlement, not the safety cap: Pro's limit admits five.
    impl.set_graph(plugin_count_graph(5), kUnlimitedPlugins);
    events = drain_events(engine);
    PT_REQUIRE(!contains_event(events, patchtray::EVENT_ERROR, limit_error));

    // An entitlement claim above the native cap cannot raise it.
    impl.set_graph(plugin_count_graph(limits::kGraphNodes + 1),
                   std::numeric_limits<std::uint32_t>::max());
    events = drain_events(engine);
    PT_REQUIRE(contains_event(events, patchtray::EVENT_ERROR, "graph node limit exceeded"));
}

}  // namespace

int patchtray_run_native_tests() {
    const std::array<NamedTest, 14> tests{{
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
        {"14 authorized plug-in node limit is revalidated natively",
         test_14_authorized_plugin_node_limit},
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
