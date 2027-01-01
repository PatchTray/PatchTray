// Bypass, mute and plug-in parameters changed by the application, by the
// plug-in and by MIDI controls in turn.
//
// Hardware-free and without timing: a fake MIDI backend delivers the messages,
// each test runs the 30 Hz control tick itself, and the switches go through
// the engine's own runtime control path to a graph that is never rendered.
// Parameters belong to an in-memory plug-in. Where the order of the control and
// the message thread matters, a test runs the one and then pumps the other.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on.
// TestMain.cpp calls patchtray_run_midi_toggle_tests().

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <exception>
#include <functional>
#include <iostream>
#include <memory>
#include <optional>
#include <random>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <thread>
#include <utility>
#include <vector>

#if defined(_WIN32)
 #ifndef NOMINMAX
  #define NOMINMAX
 #endif
 #include <windows.h>
#endif

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

// Access control is relaxed locally (same pattern as NativeTests.cpp) so the
// tests can install a graph and call the control thread's functions directly.
#define private public
#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#undef private

#include "GraphTypes.h"
#include "MidiControlTypes.h"
#include "MidiDeviceRegistry.h"
#include "ParameterTypes.h"
#include "SafetyLimits.h"
#include "../src/engine/AudioEngineImpl.h"
#include "../src/engine/MidiControlEngine.h"
#include "../src/engine/MidiParameterTracker.h"

namespace {

using namespace std::chrono_literals;
using patchtray::AudioEngine;
using patchtray::CompiledMidiControlBinding;
using patchtray::MidiControlEngine;
using patchtray::MidiControlTargetState;
using patchtray::MidiDeviceRegistry;
using patchtray::MidiParameterTracker;
using patchtray::MidiParameterWrite;
using patchtray::MidiSourceHandle;

using Switches = std::vector<std::string>;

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

// --- Fake controller ----------------------------------------------------------

struct Button {
    std::string message;
    juce::MidiMessage down;
    // A program change has no release.
    std::optional<juce::MidiMessage> up;
};

Button cc_button(int number) {
    return {R"({"kind":"cc","number":)" + std::to_string(number) + "}",
            juce::MidiMessage::controllerEvent(1, number, 127),
            juce::MidiMessage::controllerEvent(1, number, 0)};
}

Button note_button(int number) {
    return {R"({"kind":"note","number":)" + std::to_string(number) + "}",
            juce::MidiMessage::noteOn(1, number, static_cast<juce::uint8>(100)),
            juce::MidiMessage::noteOff(1, number)};
}

Button program_button(int number) {
    return {R"({"kind":"program_change","number":)" + std::to_string(number) +
                "}",
            juce::MidiMessage::programChange(1, number), std::nullopt};
}

std::string binding_with_target(const std::string& id, const Button& button,
                                const std::string& behavior,
                                const std::string& target) {
    return R"({"id":")" + id +
           R"(","enabled":true,"source":{"device_identifier":"pad","protocol":"midi1","device_name":"Pad"},"match":{"channel":1,"message":)" +
           button.message + R"(},"transform":{"behavior":")" + behavior +
           R"("},"target":)" + target + "}";
}

std::string binding(const std::string& id, const Button& button,
                    const std::string& behavior, const std::string& node,
                    const std::string& action) {
    return binding_with_target(id, button, behavior,
                               R"({"type":"node_action","node_id":")" + node +
                                   R"(","action":")" + action + R"("})");
}

std::string table(const std::vector<std::string>& bindings) {
    std::string json = R"({"bindings":[)";
    for (std::size_t index = 0; index < bindings.size(); ++index) {
        if (index != 0) json += ',';
        json += bindings[index];
    }
    return json + "]}";
}

MidiDeviceRegistry::TestBackend fake_backend() {
    return {[] {
                return std::vector<patchtray::MidiInputDescriptor>{
                    {"pad", "Pad"}};
            },
            [](const std::string&, MidiSourceHandle&) { return true; }};
}

// --- Harness ------------------------------------------------------------------

// The engine is its own sink, but only for the control table it owns, and that
// one is tied to the MIDI inputs of this computer.
class EngineSink final : public patchtray::MidiControlSink {
public:
    explicit EngineSink(AudioEngine::Impl& impl) : impl_(impl) {}
    MidiControlTargetState resolve_midi_control_target(
        const CompiledMidiControlBinding& target) override {
        return impl_.resolve_midi_control_target(target);
    }
    void dispatch_midi_control_parameter(
        const CompiledMidiControlBinding& target, double value) override {
        if (before_write) std::exchange(before_write, {})();
        impl_.dispatch_midi_control_parameter(target, value);
    }
    void dispatch_midi_control_step(const CompiledMidiControlBinding& target,
                                    double value, double step) override {
        if (before_write) std::exchange(before_write, {})();
        impl_.dispatch_midi_control_step(target, value, step);
    }
    void dispatch_midi_runtime_control(
        const CompiledMidiControlBinding& target, bool value) override {
        impl_.dispatch_midi_runtime_control(target, value);
    }
    void emit_midi_control_event(std::uint32_t kind,
                                 std::string payload) override {
        impl_.emit_midi_control_event(kind, std::move(payload));
    }

    // Runs once, after a control worked out a parameter's value and before the
    // engine gets it.
    std::function<void()> before_write;

private:
    AudioEngine::Impl& impl_;
};

// Plug-in nodes "a" and "b", and a controller with the given bindings.
struct Harness {
    AudioEngine engine{AudioEngine::MessageThread::current_for_tests};
    AudioEngine::Impl& impl = *engine.impl_;
    MidiDeviceRegistry registry{fake_backend()};
    EngineSink sink{impl};
    MidiControlEngine control;
    MidiControlEngine::Clock::time_point now{};

    explicit Harness(const std::vector<std::string>& bindings) {
        auto graph = std::make_unique<patchtray::GraphSnapshot>();
        for (const char* id : {"a", "b"}) {
            patchtray::NodeState node;
            node.id = id;
            node.type = "plugin";
            node.kind = patchtray::NodeKind::Plugin;
            node.num_inputs = 2;
            node.num_outputs = 2;
            graph->node_index.emplace(id, graph->nodes.size());
            graph->nodes.push_back(node);
        }
        impl.active_graph = std::move(graph);
        PT_REQUIRE(registry.refresh());
        control.apply_bindings(table(bindings), registry, sink);
        (void) pressed();
    }

    void send(const juce::MidiMessage& message) {
        const auto source = registry.source_for("pad");
        PT_REQUIRE(source != nullptr);
        source->handleIncomingMidiMessage(nullptr, message);
    }
    void tick() {
        control.process(registry, sink, now);
        now += 33ms;
    }
    // Queues a press and its release without running a tick.
    void tap(const Button& button) {
        send(button.down);
        if (button.up) send(*button.up);
    }
    // A press and its release, each seen by a tick of its own.
    void press(const Button& button) {
        send(button.down);
        tick();
        if (button.up) {
            send(*button.up);
            tick();
        }
    }
    // What the application sends when the user clicks bypass or mute.
    void ui(const std::string& node, const std::string& action, bool value) {
        impl.set_node_runtime_control(
            R"({"node_id":")" + node + R"(","action":")" + action +
            R"(","value":)" + (value ? "true" : "false") + "}");
    }
    bool on(const std::string& node, std::string_view action) const {
        const auto& state =
            impl.active_graph->nodes.at(impl.active_graph->node_index.at(node));
        return action == "mute" ? state.muted : state.bypassed;
    }
    // The switches the controller made since the last call, in order.
    Switches pressed() {
        Switches switches;
        patchtray::Event event;
        while (engine.poll_event(event)) {
            if (event.kind != patchtray::EVENT_MIDI_RUNTIME_CONTROL) continue;
            const auto json = juce::JSON::parse(juce::String(event.message));
            if (json["origin"].toString() != "midi") continue;
            switches.push_back(
                (json["node_id"].toString() + " " + json["action"].toString())
                    .toStdString() +
                (static_cast<bool>(json["value"]) ? " on" : " off"));
        }
        return switches;
    }
};

// --- Parameter harness --------------------------------------------------------

// A parameter that takes a value the way a plug-in does: as it is, rounded to a
// grid, or only when the plug-in gets to it.
class FakeParameter final : public juce::HostedAudioProcessorParameter {
public:
    enum class Mode {
        Direct,
        Rounds,       // reads back rounded at once
        RoundsLater,  // reads back as written until settle()
        Lags,         // reads back the old value until settle_one()
    };

    FakeParameter(std::uint32_t id, float initial) : id_(id), value_(initial) {}
    float getValue() const override {
        ++reads;
        return value_;
    }
    void setValue(float value) override {
        ++writes;
        if (mode == Mode::Lags) {
            pending_.push_back(value);
        } else {
            value_ = mode == Mode::Rounds ? rounded(value) : value;
        }
    }
    float getDefaultValue() const override { return 0.0f; }
    juce::String getName(int) const override { return "P" + juce::String(id_); }
    juce::String getLabel() const override { return {}; }
    float getValueForText(const juce::String& text) const override {
        return text.getFloatValue();
    }
    juce::String getText(float value, int) const override {
        return juce::String(value, 3);
    }
    juce::String getParameterID() const override { return juce::String(id_); }

    // What a change in the plug-in's own window does.
    void set_in_window(double value) { value_ = static_cast<float>(value); }
    void settle() { value_ = rounded(value_); }
    void settle_one() {
        PT_REQUIRE(!pending_.empty());
        value_ = pending_.front();
        pending_.pop_front();
    }

    Mode mode{Mode::Direct};
    float grid{0.1f};
    int writes{};
    mutable int reads{};

private:
    float rounded(float value) const { return std::round(value / grid) * grid; }

    std::uint32_t id_;
    float value_;
    std::deque<float> pending_;
};

class FakePlugin final : public juce::AudioPluginInstance {
public:
    FakePlugin()
        : juce::AudioPluginInstance(
              BusesProperties()
                  .withInput("In", juce::AudioChannelSet::stereo(), true)
                  .withOutput("Out", juce::AudioChannelSet::stereo(), true)) {}
    FakeParameter* add(std::uint32_t id, float value) {
        auto parameter = std::make_unique<FakeParameter>(id, value);
        auto* raw = parameter.get();
        addHostedParameter(std::move(parameter));
        return raw;
    }
    const juce::String getName() const override { return "Fake"; }
    void prepareToPlay(double, int) override {}
    void releaseResources() override {}
    void processBlock(juce::AudioBuffer<float>&, juce::MidiBuffer&) override {}
    double getTailLengthSeconds() const override { return 0.0; }
    bool acceptsMidi() const override { return false; }
    bool producesMidi() const override { return false; }
    juce::AudioProcessorEditor* createEditor() override { return nullptr; }
    bool hasEditor() const override { return false; }
    int getNumPrograms() override { return 1; }
    int getCurrentProgram() override { return 0; }
    void setCurrentProgram(int) override {}
    const juce::String getProgramName(int) override { return {}; }
    void changeProgramName(int, const juce::String&) override {}
    void getStateInformation(juce::MemoryBlock&) override {}
    void setStateInformation(const void*, int) override {}
    void fillInPluginDescription(
        juce::PluginDescription& description) const override {
        description.name = getName();
        description.pluginFormatName = "Fake";
    }
};

constexpr int kKnobCc = 21, kSecondKnobCc = 22, kFreeKnobCc = 23,
              kEncoderCc = 24, kOffsetEncoderCc = 25, kSwitchCc = 75,
              kHoldCc = 76, kOnCc = 77;
constexpr std::uint32_t kKnob = 10, kSecondKnob = 11, kFreeKnob = 12,
                        kEncoder = 13, kOffsetEncoder = 14, kSwitch = 15,
                        kHold = 16, kOn = 17, kUnmapped = 1000;

std::string parameter_target(std::uint32_t id) {
    return R"({"type":"node_param","node_id":"fx","param_id":)" +
           std::to_string(id) + "}";
}

std::string continuous_binding(const std::string& id, int cc, const char* mode,
                               bool pickup, std::uint32_t param) {
    return R"({"id":")" + id +
           R"(","enabled":true,"source":{"device_identifier":"pad","protocol":"midi1","device_name":"Pad"},"match":{"channel":1,"message":{"kind":"cc","number":)" +
           std::to_string(cc) + R"(}},"transform":{"mode":")" + mode +
           R"(","pickup":)" + (pickup ? "true" : "false") +
           R"(,"invert":false,"min":0.0,"max":1.0,"sensitivity":1.0},"target":)" +
           parameter_target(param) + "}";
}

#define PT_REQUIRE_VALUE(actual, expected)                                   \
    do {                                                                     \
        const double value_ = (actual);                                      \
        PT_REQUIRE_DETAIL(std::abs(value_ - (expected)) < 1.0e-5,            \
                          "is " + std::to_string(value_) + ", expected " +   \
                              std::to_string(expected));                     \
    } while (false)

// Plug-in node "fx" with one parameter for each kind of control. It can have
// more that no control is mapped to, and then its window is open: only so are
// they all polled, a few at a time.
struct ParameterHarness {
    AudioEngine engine{AudioEngine::MessageThread::current_for_tests};
    AudioEngine::Impl& impl = *engine.impl_;
    MidiDeviceRegistry registry{fake_backend()};
    EngineSink sink{impl};
    MidiControlEngine control;
    MidiControlEngine::Clock::time_point now{};
    std::shared_ptr<patchtray::HostedPlugin> hosted =
        std::make_shared<patchtray::HostedPlugin>();

    explicit ParameterHarness(int unmapped = 0) {
        auto plugin = std::make_unique<FakePlugin>();
        auto* raw = plugin.get();
        hosted->path = "fake://plugin";
        hosted->num_inputs = hosted->num_outputs = 2;
        hosted->editor_open.store(unmapped > 0);
        std::vector<std::uint32_t> ids{kKnob, kSecondKnob, kFreeKnob, kEncoder,
                                       kOffsetEncoder, kSwitch, kHold, kOn};
        for (int extra = 0; extra < unmapped; ++extra) {
            ids.push_back(kUnmapped + static_cast<std::uint32_t>(extra));
        }
        int index = 0;
        for (const auto id : ids) {
            const bool stepped = id >= kSwitch && id < kUnmapped;
            auto* parameter = raw->add(id, stepped ? 0.0f : 0.5f);
            patchtray::ParamDescriptor descriptor;
            descriptor.id = id;
            descriptor.currentValueNormalized = parameter->getValue();
            descriptor.flags = patchtray::vst3_param_flags::kCanAutomate;
            descriptor.stepCount = stepped ? 1 : 0;
            descriptor.isCurated = id < kUnmapped;
            hosted->param_descriptors.add(descriptor);
            hosted->last_param_values.push_back(parameter->getValue());
            hosted->non_meter_parameter_indices.push_back(index++);
        }
        hosted->instance = std::move(plugin);
        hosted->parameter_catalog_ready = true;
        impl.refresh_parameter_processor_indices_locked(*hosted);
        impl.plugin_cache.emplace("fx", patchtray::PluginCacheEntry{hosted});

        auto graph = std::make_unique<patchtray::GraphSnapshot>();
        patchtray::NodeState node;
        node.id = "fx";
        node.type = "plugin";
        node.kind = patchtray::NodeKind::Plugin;
        node.num_inputs = node.num_outputs = 2;
        node.plugin = raw;
        graph->node_index.emplace("fx", 0);
        graph->nodes.push_back(node);
        graph->incoming_midi_routes.resize(1);
        impl.active_graph = std::move(graph);
        impl.refresh_all_closed_editor_parameter_indices_locked();

        PT_REQUIRE(registry.refresh());
        apply_bindings();
    }

    void apply_bindings() {
        control.apply_bindings(
            table({continuous_binding("knob", kKnobCc, "absolute", true, kKnob),
                   continuous_binding("second", kSecondKnobCc, "absolute", true,
                                      kSecondKnob),
                   continuous_binding("free", kFreeKnobCc, "absolute", false,
                                      kFreeKnob),
                   continuous_binding("encoder", kEncoderCc,
                                      "relative_twos_complement", true,
                                      kEncoder),
                   continuous_binding("offset", kOffsetEncoderCc,
                                      "relative_binary_offset", true,
                                      kOffsetEncoder),
                   binding_with_target("switch", cc_button(kSwitchCc), "toggle",
                                       parameter_target(kSwitch)),
                   binding_with_target("hold", cc_button(kHoldCc), "momentary",
                                       parameter_target(kHold)),
                   binding_with_target("on", cc_button(kOnCc), "on_only",
                                       parameter_target(kOn))}),
            registry, sink);
    }

    FakeParameter& parameter(std::uint32_t id) {
        for (auto* entry : hosted->instance->getParameters()) {
            auto* fake = dynamic_cast<FakeParameter*>(entry);
            if (fake != nullptr && fake->getParameterID() == juce::String(id)) {
                return *fake;
            }
        }
        throw TestFailure("no such parameter");
    }
    double value(std::uint32_t id) { return parameter(id).getValue(); }

    void send(int cc, int value) {
        const auto source = registry.source_for("pad");
        PT_REQUIRE(source != nullptr);
        source->handleIncomingMidiMessage(
            nullptr, juce::MidiMessage::controllerEvent(1, cc, value));
    }
    // What the control loop does 30 times a second.
    void tick() {
        hold_echo_time();
        impl.poll_plugin_parameters();
        control.process(registry, sink, now);
        now += 33ms;
    }
    void cc(int number, int value) {
        send(number, value);
        tick();
    }
    void press(int number) {
        cc(number, 127);
        cc(number, 0);
    }
    // What the application sends when the user turns a control on a node.
    void app(std::uint32_t id, double value) {
        impl.set_param(R"({"node_id":"fx","param_id":)" + std::to_string(id) +
                       R"(,"value_norm":)" + std::to_string(value) + "}");
    }

    // Runs `work` as the control thread. Whatever it posts to the message
    // thread, this one, waits for pump() unless `dispatching`.
    template <typename Work>
    void on_control_thread(Work&& work, bool dispatching = false) {
        std::exception_ptr failure;
        std::atomic<bool> done{false};
        std::thread thread([&] {
            try {
                work();
            } catch (...) {
                failure = std::current_exception();
            }
            done.store(true);
        });
        while (dispatching && !done.load()) {
            dispatch_messages();
            std::this_thread::yield();
        }
        thread.join();
        if (failure) std::rethrow_exception(failure);
    }
    static void dispatch_messages() {
       #if defined(_WIN32)
        MSG message{};
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
       #endif
    }
    void pump() {
        dispatch_messages();
        PT_REQUIRE(!impl.param_poll_pending.load());
        for (const auto& [id, tracker] : hosted->midi_parameters) {
            PT_REQUIRE_DETAIL(tracker.writes_in_flight == 0, std::to_string(id));
        }
    }

    // Lets the time pass in which a plug-in may still answer a MIDI control.
    void wait_for_echoes() {
        skip_echo_time();
        tick();
    }
    // The same without a poll in all that time.
    void skip_echo_time() {
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        for (auto& entry : hosted->midi_parameters) {
            entry.second.written_at -= 24h;
        }
    }
    // Otherwise it does not pass, however slowly the test runs.
    void hold_echo_time() {
        const auto real = MidiParameterTracker::Clock::now();
        std::lock_guard<std::mutex> lock(impl.plugin_mutex);
        for (auto& entry : hosted->midi_parameters) {
            auto& written_at = entry.second.written_at;
            if (real - written_at < 12h) written_at = real;
        }
    }
    // Turns the knob and the encoder from 0.2 to 0.8.
    void sweep() {
        for (int position = 64; position >= 25; --position) {
            cc(kKnobCc, position);
        }
        app(kEncoder, 0.2);
        wait_for_echoes();
        for (int position = 26; position <= 102; ++position) {
            cc(kKnobCc, position);
        }
        for (int step = 0; step < 6; ++step) cc(kEncoderCc, 10);
        PT_REQUIRE_VALUE(value(kKnob), 102.0 / 127.0);
        PT_REQUIRE_VALUE(value(kEncoder), 0.8);
    }
};

// Ways to change a parameter other than by its MIDI control.
using Change = std::function<void(ParameterHarness&, std::uint32_t, double)>;

const std::array<std::pair<const char*, Change>, 3>& other_changes() {
    static const std::array<std::pair<const char*, Change>, 3> changes{{
        {"application",
         [](ParameterHarness& h, std::uint32_t id, double value) {
             h.app(id, value);
             h.tick();
         }},
        {"plug-in",
         [](ParameterHarness& h, std::uint32_t id, double value) {
             h.parameter(id).set_in_window(value);
             h.tick();
         }},
        // The control message comes before the next poll.
        {"plug-in, not polled yet",
         [](ParameterHarness& h, std::uint32_t id, double value) {
             h.parameter(id).set_in_window(value);
             h.impl.param_poll_pending.store(true);
         }},
    }};
    return changes;
}

// --- Tests --------------------------------------------------------------------

void test_01_no_press_is_skipped_after_the_application_switched() {
    for (const auto& button :
         {cc_button(75), note_button(60), program_button(5)}) {
        for (const std::string action : {"mute", "bypass"}) {
            Harness h{{binding("t", button, "toggle", "a", action)}};
            // The application goes first, before any press. Then it (U) and
            // the button (P) take turns, also several times in a row.
            const std::string steps = "UPUPPUUPUUUPPPUP";
            bool expected = false;
            for (std::size_t step = 0; step < steps.size(); ++step) {
                expected = !expected;
                if (steps[step] == 'U') {
                    h.ui("a", action, expected);
                    h.tick();
                } else {
                    h.press(button);
                }
                PT_REQUIRE_DETAIL(h.on("a", action) == expected,
                                  button.message + " " + action + " step " +
                                      std::to_string(step));
                PT_REQUIRE(h.pressed().size() == (steps[step] == 'P' ? 1u : 0u));
            }
        }
    }
}

void test_02_presses_in_one_tick_follow_on_from_the_application() {
    const auto button = cc_button(75);
    Harness h{{binding("t", button, "toggle", "a", "mute")}};
    h.press(button);
    PT_REQUIRE(h.pressed() == Switches{"a mute on"});
    h.ui("a", "mute", false);
    for (int press = 0; press < 3; ++press) h.tap(button);
    h.tick();
    PT_REQUIRE(h.pressed() ==
               (Switches{"a mute on", "a mute off", "a mute on"}));
    PT_REQUIRE(h.on("a", "mute"));

    // The application can also switch between a press and the next tick.
    h.tap(button);
    h.ui("a", "mute", false);
    h.tick();
    PT_REQUIRE(h.pressed() == Switches{"a mute on"});
}

void test_03_a_held_button_is_not_pressed_again_by_the_application() {
    const auto button = cc_button(75);
    Harness h{{binding("t", button, "toggle", "a", "bypass")}};
    h.send(button.down);
    h.tick();
    PT_REQUIRE(h.pressed() == Switches{"a bypass on"});
    h.ui("a", "bypass", false);
    // It has to fall below 32 before 64 or more counts as another press.
    for (const int value : {127, 40, 100}) {
        h.send(juce::MidiMessage::controllerEvent(1, 75, value));
        h.tick();
    }
    PT_REQUIRE(h.pressed().empty());
    PT_REQUIRE(!h.on("a", "bypass"));
    h.send(*button.up);
    h.tick();
    PT_REQUIRE(h.pressed().empty());
    h.press(button);
    PT_REQUIRE(h.pressed() == Switches{"a bypass on"});
}

void test_04_other_behaviors_do_not_depend_on_the_current_state() {
    const auto button = note_button(60);
    {
        Harness h{{binding("m", button, "momentary", "a", "mute")}};
        h.ui("a", "mute", true);
        h.press(button);
        PT_REQUIRE(h.pressed() == (Switches{"a mute on", "a mute off"}));
        // The release still comes through if the application was faster.
        h.send(button.down);
        h.tick();
        h.ui("a", "mute", false);
        h.send(*button.up);
        h.tick();
        PT_REQUIRE(h.pressed() == (Switches{"a mute on", "a mute off"}));
        h.tap(button);
        h.tick();
        PT_REQUIRE(h.pressed() == (Switches{"a mute on", "a mute off"}));
        PT_REQUIRE(!h.on("a", "mute"));
    }
    for (const bool value : {true, false}) {
        Harness h{{binding("o", button, value ? "on_only" : "off_only", "a",
                           "mute")}};
        const Switches expected{value ? "a mute on" : "a mute off"};
        for (const bool before : {!value, value, !value}) {
            h.ui("a", "mute", before);
            h.press(button);
            PT_REQUIRE(h.pressed() == expected);
            PT_REQUIRE(h.on("a", "mute") == value);
        }
    }
}

void test_05_bindings_keep_to_their_own_target() {
    const auto mute = cc_button(20);
    const auto bypass = cc_button(21);
    const auto other = cc_button(22);
    const auto duplicate = cc_button(23);
    Harness h{{binding("mute", mute, "toggle", "a", "mute"),
               binding("bypass", bypass, "toggle", "a", "bypass"),
               binding("other", other, "toggle", "b", "mute"),
               // One control per target, so this one is refused.
               binding("duplicate", duplicate, "toggle", "a", "mute")}};
    h.ui("a", "mute", true);
    h.press(bypass);
    h.press(other);
    PT_REQUIRE(h.pressed() == (Switches{"a bypass on", "b mute on"}));
    PT_REQUIRE(h.on("a", "mute"));

    // Both in one tick, after the application switched one of them back.
    h.ui("a", "bypass", false);
    h.tap(mute);
    h.tap(bypass);
    h.tick();
    PT_REQUIRE(h.pressed() == (Switches{"a mute off", "a bypass on"}));
    PT_REQUIRE(h.on("b", "mute"));

    h.press(duplicate);
    PT_REQUIRE(h.pressed().empty());
    h.ui("b", "mute", false);
    h.press(mute);
    h.press(other);
    PT_REQUIRE(h.pressed() == (Switches{"a mute on", "b mute on"}));
}

void test_06_dropped_presses_do_not_cost_the_next_one() {
    constexpr auto capacity = patchtray::safety_limits::kMidiControlEdgeFifo;
    const auto button = cc_button(75);
    Harness h{{binding("t", button, "toggle", "a", "mute")}};
    // One press more than a tick can hold.
    for (std::size_t press = 0; press <= capacity; ++press) h.tap(button);
    h.tick();
    PT_REQUIRE(h.pressed().size() == capacity);
    const bool before = h.on("a", "mute");
    PT_REQUIRE(before == (capacity % 2 != 0));
    h.press(button);
    PT_REQUIRE(h.on("a", "mute") == !before);
}

void test_07_a_parameter_toggle_does_not_wait_for_its_value() {
    // Its value is refreshed on the message thread, here never.
    class LaggingSink final : public patchtray::MidiControlSink {
    public:
        MidiControlTargetState resolve_midi_control_target(
            const CompiledMidiControlBinding& target) override {
            MidiControlTargetState state;
            state.available = true;
            state.continuous = target.continuous;
            return state;
        }
        void dispatch_midi_control_parameter(
            const CompiledMidiControlBinding&, double value) override {
            values.push_back(value);
        }
        void dispatch_midi_runtime_control(const CompiledMidiControlBinding&,
                                           bool) override {}
        void emit_midi_control_event(std::uint32_t, std::string) override {}

        std::vector<double> values;
    } sink;
    const auto button = cc_button(75);
    MidiDeviceRegistry registry{fake_backend()};
    PT_REQUIRE(registry.refresh());
    MidiControlEngine control;
    control.apply_bindings(
        table({binding_with_target(
            "p", button, "toggle",
            R"({"type":"node_param","node_id":"a","param_id":3})")}),
        registry, sink);
    const auto source = registry.source_for("pad");
    PT_REQUIRE(source != nullptr);
    for (int press = 0; press < 3; ++press) {
        source->handleIncomingMidiMessage(nullptr, button.down);
        source->handleIncomingMidiMessage(nullptr, *button.up);
        control.process(registry, sink, MidiControlEngine::Clock::time_point{});
    }
    PT_REQUIRE(sink.values == (std::vector<double>{1.0, 0.0, 1.0}));
}

void test_08_a_knob_waits_again_after_another_change() {
    for (const auto& [name, change] : other_changes()) {
        ParameterHarness h;
        h.cc(kKnobCc, 64);
        PT_REQUIRE_VALUE(h.value(kKnob), 64.0 / 127.0);
        h.cc(kKnobCc, 66);
        PT_REQUIRE_VALUE(h.value(kKnob), 66.0 / 127.0);
        change(h, kKnob, 0.9);
        const int writes = h.parameter(kKnob).writes;
        for (const int position : {67, 80, 100, 60}) {
            h.cc(kKnobCc, position);
            h.impl.param_poll_pending.store(false);
            PT_REQUIRE_DETAIL(std::abs(h.value(kKnob) - 0.9) < 1.0e-5, name);
        }
        PT_REQUIRE_DETAIL(h.parameter(kKnob).writes == writes, name);
        // Up to the value and past it. From there on it is in charge again.
        for (const int position : {116, 90, 20}) {
            h.cc(kKnobCc, position);
            PT_REQUIRE_VALUE(h.value(kKnob), position / 127.0);
        }
    }
}

void test_09_a_knob_remembers_its_position_after_another_change() {
    ParameterHarness h;
    h.cc(kKnobCc, 64);
    h.cc(kKnobCc, 70);
    // Between two positions of a knob that is turned quickly. Without the one
    // it had last, after pickup, the knob would have to come back once more.
    h.app(kKnob, 0.53);
    h.tick();
    h.cc(kKnobCc, 60);
    PT_REQUIRE_VALUE(h.value(kKnob), 60.0 / 127.0);
    h.app(kKnob, 0.6);
    h.tick();
    h.cc(kKnobCc, 90);
    PT_REQUIRE_VALUE(h.value(kKnob), 90.0 / 127.0);
    // All of it in one tick.
    h.app(kKnob, 0.3);
    for (const int position : {80, 60, 45, 30, 25}) h.send(kKnobCc, position);
    h.tick();
    PT_REQUIRE_VALUE(h.value(kKnob), 25.0 / 127.0);
}

void test_10_an_encoder_goes_on_from_another_change() {
    for (const auto& [name, change] : other_changes()) {
        for (const auto [cc, id, up, down] :
             {std::tuple{kEncoderCc, kEncoder, 1, 127},
              std::tuple{kOffsetEncoderCc, kOffsetEncoder, 65, 63}}) {
            ParameterHarness h;
            h.cc(cc, up);
            PT_REQUIRE_VALUE(h.value(id), 0.51);
            change(h, id, 0.9);
            h.cc(cc, up);
            h.impl.param_poll_pending.store(false);
            PT_REQUIRE_DETAIL(std::abs(h.value(id) - 0.91) < 1.0e-5, name);
            for (int step = 0; step < 5; ++step) h.cc(cc, up);
            PT_REQUIRE_VALUE(h.value(id), 0.96);
            h.cc(cc, down);
            PT_REQUIRE_VALUE(h.value(id), 0.95);
            // Several steps in one tick, right after a change.
            change(h, id, 0.2);
            for (int step = 0; step < 4; ++step) h.send(cc, up);
            h.tick();
            h.impl.param_poll_pending.store(false);
            PT_REQUIRE_DETAIL(std::abs(h.value(id) - 0.24) < 1.0e-5, name);
        }
    }
}

void test_11_a_parameter_toggle_goes_on_from_another_change() {
    for (const auto& [name, change] : other_changes()) {
        ParameterHarness h;
        const std::string steps = "PCPPCCPCPPPC";
        bool on = false;
        for (std::size_t step = 0; step < steps.size(); ++step) {
            on = !on;
            if (steps[step] == 'C') {
                change(h, kSwitch, on ? 1.0 : 0.0);
            } else {
                h.cc(kSwitchCc, 127);
                h.impl.param_poll_pending.store(false);
                h.cc(kSwitchCc, 0);
            }
            PT_REQUIRE_DETAIL(h.value(kSwitch) == (on ? 1.0 : 0.0),
                              std::string(name) + " step " +
                                  std::to_string(step));
        }
        // Several presses in one tick.
        change(h, kSwitch, 0.0);
        for (int press = 0; press < 3; ++press) {
            h.send(kSwitchCc, 127);
            h.send(kSwitchCc, 0);
        }
        h.tick();
        h.impl.param_poll_pending.store(false);
        PT_REQUIRE_DETAIL(h.value(kSwitch) == 1.0, name);
    }
}

void test_12_controls_with_fixed_values_ignore_other_changes() {
    for (const auto& [name, change] : other_changes()) {
        ParameterHarness h;
        h.cc(kFreeKnobCc, 10);
        change(h, kFreeKnob, 0.9);
        h.cc(kFreeKnobCc, 11);
        h.impl.param_poll_pending.store(false);
        PT_REQUIRE_DETAIL(std::abs(h.value(kFreeKnob) - 11.0 / 127.0) < 1.0e-5,
                          name);

        h.cc(kHoldCc, 127);
        PT_REQUIRE_DETAIL(h.value(kHold) == 1.0, name);
        change(h, kHold, 0.0);
        h.cc(kHoldCc, 0);
        h.impl.param_poll_pending.store(false);
        PT_REQUIRE_DETAIL(h.value(kHold) == 0.0, name);

        h.press(kOnCc);
        change(h, kOn, 0.0);
        h.cc(kOnCc, 127);
        h.impl.param_poll_pending.store(false);
        PT_REQUIRE_DETAIL(h.value(kOn) == 1.0, name);
    }
}

void test_13_a_change_only_affects_the_control_of_its_parameter() {
    ParameterHarness h;
    h.cc(kKnobCc, 64);
    h.cc(kSecondKnobCc, 64);
    h.cc(kEncoderCc, 1);
    h.app(kKnob, 0.9);
    h.tick();
    // A jump, which pickup would hold back.
    h.cc(kSecondKnobCc, 100);
    h.cc(kSecondKnobCc, 20);
    PT_REQUIRE_VALUE(h.value(kSecondKnob), 20.0 / 127.0);
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.52);
    h.cc(kKnobCc, 65);
    PT_REQUIRE_VALUE(h.value(kKnob), 0.9);
}

void test_14_writes_on_their_way_count_in_the_order_they_were_made() {
    // The message thread is busy: nothing is read back in between.
    ParameterHarness h;
    h.on_control_thread([&] {
        for (int step = 0; step < 5; ++step) h.cc(kEncoderCc, 1);
        for (int press = 0; press < 3; ++press) h.press(kSwitchCc);
        for (const int position : {64, 70, 80}) h.cc(kKnobCc, position);
    });
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.5);
    h.pump();
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.55);
    PT_REQUIRE(h.value(kSwitch) == 1.0);
    PT_REQUIRE_VALUE(h.value(kKnob), 80.0 / 127.0);

    // The application's change is on its way as well when the control moves.
    h.on_control_thread([&] {
        h.app(kEncoder, 0.9);
        for (int step = 0; step < 3; ++step) h.cc(kEncoderCc, 1);
        h.app(kSwitch, 0.0);
        h.press(kSwitchCc);
        h.app(kKnob, 0.9);
        for (const int position : {81, 90}) h.cc(kKnobCc, position);
    });
    h.pump();
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.93);
    PT_REQUIRE(h.value(kSwitch) == 1.0);
    PT_REQUIRE_VALUE(h.value(kKnob), 0.9);

    // Control, application, control.
    h.on_control_thread([&] {
        h.cc(kEncoderCc, 1);
        h.press(kSwitchCc);
        h.app(kEncoder, 0.2);
        h.app(kSwitch, 1.0);
        h.cc(kEncoderCc, 1);
        h.press(kSwitchCc);
        h.cc(kEncoderCc, 1);
    });
    h.pump();
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.22);
    PT_REQUIRE(h.value(kSwitch) == 0.0);
    // The control has the last word only if it moved last.
    h.on_control_thread([&] {
        h.cc(kEncoderCc, 1);
        h.app(kEncoder, 0.7);
    });
    h.pump();
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.7);
}

void test_15_writes_on_their_way_do_not_undo_a_change_in_the_plugin() {
    ParameterHarness h;
    h.cc(kKnobCc, 64);
    h.cc(kEncoderCc, 1);
    h.press(kSwitchCc);
    h.on_control_thread([&] {
        for (const int position : {65, 66, 67}) h.cc(kKnobCc, position);
        for (int step = 0; step < 4; ++step) h.cc(kEncoderCc, 1);
        for (int press = 0; press < 2; ++press) h.press(kSwitchCc);
    });
    // The user was in the plug-in's window before any of it arrived.
    h.parameter(kKnob).set_in_window(0.9);
    h.parameter(kEncoder).set_in_window(0.9);
    h.parameter(kSwitch).set_in_window(0.0);
    h.pump();
    PT_REQUIRE_VALUE(h.value(kKnob), 0.9);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.94);
    PT_REQUIRE(h.value(kSwitch) == 0.0);
    h.on_control_thread([&] {
        h.cc(kKnobCc, 68);
        h.cc(kEncoderCc, 1);
        h.press(kSwitchCc);
    });
    h.pump();
    PT_REQUIRE_VALUE(h.value(kKnob), 0.9);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.95);
    PT_REQUIRE(h.value(kSwitch) == 1.0);
}

void test_16_a_change_right_before_a_write_is_not_missed() {
    // Already polled, so that comparing values once more does not find it.
    ParameterHarness h;
    const auto change_before_write = [&](std::uint32_t id, double value) {
        h.sink.before_write = [&h, id, value] {
            h.parameter(id).set_in_window(value);
            h.impl.poll_plugin_parameters();
        };
    };
    h.cc(kKnobCc, 64);
    change_before_write(kKnob, 0.9);
    h.cc(kKnobCc, 65);
    PT_REQUIRE_VALUE(h.value(kKnob), 0.9);
    h.cc(kEncoderCc, 1);
    change_before_write(kEncoder, 0.9);
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.91);
    h.press(kSwitchCc);
    change_before_write(kSwitch, 0.0);
    h.press(kSwitchCc);
    PT_REQUIRE(h.value(kSwitch) == 1.0);
    h.press(kSwitchCc);
    PT_REQUIRE(h.value(kSwitch) == 0.0);
}

void test_17_the_message_threads_timing_does_not_matter() {
    // The application and the controls take turns at random while the message
    // thread keeps up as well as it can. The outcome has to be the one of doing
    // it all in order.
    for (unsigned seed = 1; seed <= 12; ++seed) {
        ParameterHarness h;
        std::mt19937 random(seed);
        const auto pick = [&](int count) {
            return static_cast<int>(random() % static_cast<unsigned>(count));
        };
        double encoder = 0.5, knob = 0.5, previous = -1.0;
        bool on = false, acquired = false;
        std::vector<std::function<void()>> queued;
        h.on_control_thread([&] {
            for (int tick = 0; tick < 150; ++tick) {
                for (int action = pick(6); action > 0; --action) {
                    switch (pick(6)) {
                        case 0:
                            encoder = (1 + pick(19)) / 20.0;
                            h.app(kEncoder, encoder);
                            break;
                        case 1:
                            on = pick(2) == 0;
                            h.app(kSwitch, on ? 1.0 : 0.0);
                            break;
                        case 2:
                            if (pick(4) != 0) break;
                            knob = (1 + pick(19)) / 20.0;
                            acquired = false;
                            h.app(kKnob, knob);
                            break;
                        case 3: {
                            const int step = pick(9) - 4;
                            h.send(kEncoderCc, step & 0x7f);
                            queued.push_back([&, step] {
                                encoder = std::clamp(encoder + step / 100.0,
                                                     0.0, 1.0);
                            });
                            break;
                        }
                        case 4:
                            h.send(kSwitchCc, 127);
                            h.send(kSwitchCc, 0);
                            queued.push_back([&] { on = !on; });
                            break;
                        case 5: {
                            const int position = pick(128);
                            h.send(kKnobCc, position);
                            queued.push_back([&, position] {
                                const double value = position / 127.0;
                                acquired = acquired ||
                                    std::abs(value - knob) <= 2.0 / 127.0 ||
                                    (previous >= 0.0 &&
                                     (previous - knob) * (value - knob) <= 0.0);
                                previous = value;
                                if (acquired) knob = value;
                            });
                            break;
                        }
                    }
                }
                // Messages are handled in the tick, the application's requests
                // at once.
                h.tick();
                for (const auto& message : queued) message();
                queued.clear();
                patchtray::Event event;
                while (h.engine.poll_event(event)) {}
            }
        }, true);
        h.pump();
        const auto detail = "seed " + std::to_string(seed);
        PT_REQUIRE_DETAIL(std::abs(h.value(kEncoder) - encoder) < 1.0e-5,
                          detail);
        PT_REQUIRE_DETAIL(h.value(kSwitch) == (on ? 1.0 : 0.0), detail);
        PT_REQUIRE_DETAIL(std::abs(h.value(kKnob) - knob) < 1.0e-5, detail);
    }
}

void test_18_rounded_values_do_not_hold_a_control_back() {
    for (const auto mode :
         {FakeParameter::Mode::Rounds, FakeParameter::Mode::RoundsLater}) {
        ParameterHarness h;
        auto& encoder = h.parameter(kEncoder);
        auto& knob = h.parameter(kKnob);
        encoder.mode = knob.mode = mode;
        const auto settle = [&] {
            encoder.settle();
            knob.settle();
            h.tick();
        };
        // Steps of 0.01 on a grid of 0.1, up and down again.
        for (int step = 1; step <= 20; ++step) {
            h.cc(kEncoderCc, 1);
            settle();
            if (step == 4) PT_REQUIRE_VALUE(h.value(kEncoder), 0.5);
            if (step == 6) PT_REQUIRE_VALUE(h.value(kEncoder), 0.6);
            // Time does not matter either.
            if (step % 7 == 0) h.wait_for_echoes();
        }
        PT_REQUIRE_VALUE(h.value(kEncoder), 0.7);
        for (int step = 0; step < 20; ++step) {
            h.cc(kEncoderCc, 127);
            settle();
        }
        PT_REQUIRE_VALUE(h.value(kEncoder), 0.5);

        // The knob stays picked up, although its value is somewhere else.
        for (int position = 64; position <= 120; ++position) {
            h.cc(kKnobCc, position);
            settle();
            PT_REQUIRE_VALUE(h.value(kKnob),
                             std::round(position / 127.0 * 10.0) / 10.0);
        }
        h.wait_for_echoes();
        h.cc(kKnobCc, 30);
        settle();
        PT_REQUIRE_VALUE(h.value(kKnob), 0.2);

        // Another change is still one.
        h.app(kEncoder, 0.9);
        h.app(kKnob, 0.9);
        settle();
        h.cc(kEncoderCc, 5);
        h.cc(kKnobCc, 31);
        settle();
        PT_REQUIRE_VALUE(h.value(kKnob), 0.9);
        for (int step = 0; step < 2; ++step) h.cc(kEncoderCc, 1);
        settle();
        PT_REQUIRE_VALUE(h.value(kEncoder), 1.0);

        // An encoder also gets past steps of 0.25, in both directions.
        encoder.grid = 0.25f;
        h.app(kEncoder, 0.5);
        for (const int step : {1, 127}) {
            for (int count = 0; count < 12; ++count) {
                h.cc(kEncoderCc, step);
                settle();
            }
            PT_REQUIRE_VALUE(h.value(kEncoder), 0.5);
            h.cc(kEncoderCc, step);
            settle();
            PT_REQUIRE_VALUE(h.value(kEncoder), step == 1 ? 0.75 : 0.25);
            h.app(kEncoder, 0.5);
        }
    }
}

void test_19_values_read_back_late_are_not_taken_for_another_change() {
    ParameterHarness h;
    auto& encoder = h.parameter(kEncoder);
    auto& button = h.parameter(kSwitch);
    encoder.mode = button.mode = FakeParameter::Mode::Lags;
    // Up, and back down before any of it shows.
    for (const int step : {1, 1, 1, 127, 127}) h.cc(kEncoderCc, step);
    for (int press = 0; press < 3; ++press) h.press(kSwitchCc);
    for (int arrived = 0; arrived < 5; ++arrived) {
        encoder.settle_one();
        h.tick();
    }
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.51);
    // A press while the earlier ones, on and off, are still showing up.
    button.settle_one();
    h.tick();
    PT_REQUIRE(h.value(kSwitch) == 1.0);
    h.press(kSwitchCc);
    for (int arrived = 0; arrived < 3; ++arrived) {
        button.settle_one();
        h.tick();
    }
    PT_REQUIRE(h.value(kSwitch) == 0.0);
    h.cc(kEncoderCc, 1);
    h.press(kSwitchCc);
    encoder.settle_one();
    button.settle_one();
    h.tick();
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.52);
    PT_REQUIRE(h.value(kSwitch) == 1.0);
}

void test_20_a_small_change_counts_once_the_control_rests() {
    ParameterHarness h;
    h.cc(kEncoderCc, 1);
    h.wait_for_echoes();
    // Less than the step before it, so right after that step it could have
    // been the plug-in rounding.
    h.parameter(kEncoder).set_in_window(0.505);
    h.tick();
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.515);
}

void test_21_a_value_that_was_never_reported_is_followed() {
    ParameterHarness h;
    h.cc(kEncoderCc, 1);
    h.app(kEncoder, 0.9);
    // Back at the last value the application was told, before the next poll.
    h.parameter(kEncoder).set_in_window(h.hosted->last_param_values[3]);
    h.tick();
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.52);
}

void test_22_a_change_counts_after_a_refresh_and_new_bindings() {
    ParameterHarness h;
    h.cc(kKnobCc, 64);
    h.cc(kEncoderCc, 1);
    h.app(kKnob, 0.9);
    h.app(kEncoder, 0.9);
    h.control.refresh_sources(h.registry, h.sink);
    h.tick();
    h.cc(kKnobCc, 65);
    PT_REQUIRE_VALUE(h.value(kKnob), 0.9);
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.91);
    h.app(kEncoder, 0.3);
    h.apply_bindings();
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.31);
    h.app(kEncoder, 0.6);
    h.control.mark_targets_dirty();
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.61);
}

void test_23_the_application_still_hears_of_every_change() {
    ParameterHarness h;
    const auto reported = [&] {
        std::vector<int> percent;
        patchtray::Event event;
        while (h.engine.poll_event(event)) {
            if (event.kind != patchtray::EVENT_PARAMETER_CHANGED) continue;
            const auto json = juce::JSON::parse(juce::String(event.message));
            percent.push_back(juce::roundToInt(
                static_cast<double>(json["value_norm"]) * 100.0));
        }
        return percent;
    };
    h.tick();
    (void) reported();
    h.cc(kEncoderCc, 1);
    PT_REQUIRE(reported() == std::vector<int>{51});
    h.app(kEncoder, 0.9);
    h.tick();
    PT_REQUIRE(reported() == std::vector<int>{90});
    h.parameter(kEncoder).set_in_window(0.4);
    h.tick();
    PT_REQUIRE(reported() == std::vector<int>{40});
    // Found by the knob, which then does not move it. The poll reports it.
    h.cc(kKnobCc, 64);
    (void) reported();
    h.parameter(kKnob).set_in_window(0.9);
    h.impl.param_poll_pending.store(true);
    h.cc(kKnobCc, 65);
    PT_REQUIRE(reported().empty());
    h.impl.param_poll_pending.store(false);
    h.tick();
    PT_REQUIRE(reported() == std::vector<int>{90});
    h.tick();
    PT_REQUIRE(reported().empty());
}

void test_24_answers_to_a_control_are_told_from_other_changes() {
    using Clock = MidiParameterTracker::Clock;
    const Clock::time_point start{};
    const auto changed = [](MidiParameterTracker tracker, double known,
                            double current, bool stepped,
                            Clock::time_point when) {
        const auto before = tracker.revision;
        tracker.observe(known, current, stepped, when);
        return tracker.revision != before;
    };
    MidiParameterTracker idle;
    PT_REQUIRE(!changed(idle, 0.5, 0.5, false, start));
    PT_REQUIRE(!changed(idle, 0.5, 0.5 + 1.0e-7, false, start));
    PT_REQUIRE(changed(idle, 0.5, 0.501, false, start));

    MidiParameterTracker moved;
    moved.control_wrote(0.5, 0.56, 0.56, start);
    PT_REQUIRE(!changed(moved, 0.56, 0.5, false, start));    // rounded down
    PT_REQUIRE(!changed(moved, 0.56, 0.6, false, start));    // rounded up
    PT_REQUIRE(changed(moved, 0.56, 0.45, false, start));
    PT_REQUIRE(changed(moved, 0.56, 0.7, false, start));
    // An answer comes soon. Only the value itself is never a change.
    PT_REQUIRE(!changed(moved, 0.56, 0.6, false, start + 250ms));
    PT_REQUIRE(changed(moved, 0.56, 0.6, false, start + 251ms));
    PT_REQUIRE(!changed(moved, 0.5, 0.56, false, start + 10s));
    moved.observe(0.56, 0.56, false, start + 251ms);
    PT_REQUIRE(changed(moved, 0.56, 0.6, false, start + 251ms));

    // A long move does not make more of a difference pass for rounding.
    MidiParameterTracker swept;
    swept.control_wrote(0.2, 0.4, 0.4, start);
    swept.control_wrote(0.4, 0.8, 0.8, start);
    PT_REQUIRE(!changed(swept, 0.8, 0.75, false, start));
    PT_REQUIRE(!changed(swept, 0.8, 0.85, false, start));
    for (const double value : {0.1, 0.21, 0.4, 0.5, 0.74, 0.86}) {
        PT_REQUIRE_DETAIL(changed(swept, 0.8, value, false, start),
                          std::to_string(value));
    }
    // On coarse steps a control goes nowhere until it is past the middle.
    PT_REQUIRE(!changed(swept, 0.8, 0.2, false, start));

    // Once a write shows at once, if rounded, no earlier one is on its way.
    MidiParameterTracker rounding;
    rounding.control_wrote(0.2, 0.44, 0.4, start);
    rounding.control_wrote(0.4, 0.803, 0.8, start);
    rounding.control_wrote(0.8, 0.811, 0.8, start);
    PT_REQUIRE(!changed(rounding, 0.8, 0.8, false, start));
    PT_REQUIRE(changed(rounding, 0.8, 0.6, false, start));
    MidiParameterTracker behind;
    behind.control_wrote(0.2, 0.44, 0.2, start);
    behind.control_wrote(0.2, 0.8, 0.2, start);
    PT_REQUIRE(!changed(behind, 0.2, 0.44, false, start));
    // That is no rule of the last run: it has to show again.
    rounding.observe(0.8, 0.8, false, start + 1s);
    rounding.control_wrote(0.8, 0.3, 0.8, start + 1s);
    PT_REQUIRE(!changed(rounding, 0.8, 0.5, false, start + 1s));

    // A switch that arrived is only moved by something else, however soon.
    MidiParameterTracker switched;
    switched.control_wrote(0.0, 1.0, 1.0, start);
    PT_REQUIRE(changed(switched, 1.0, 0.0, true, start));
    // One that did not arrive shows earlier presses until it does.
    MidiParameterTracker lagging;
    lagging.control_wrote(0.0, 1.0, 0.0, start);
    lagging.control_wrote(0.0, 0.0, 0.0, start);
    lagging.control_wrote(0.0, 1.0, 0.0, start);
    lagging.observe(0.0, 1.0, true, start + 40ms);
    PT_REQUIRE(lagging.revision == 0);
    // The plug-in never takes it: the next press must not assume that it did.
    MidiParameterTracker refused;
    refused.control_wrote(0.0, 1.0, 0.0, start);
    refused.observe(0.0, 0.0, true, start + 100ms);
    PT_REQUIRE(refused.revision == 0);
    refused.observe(0.0, 0.0, true, start + 300ms);
    PT_REQUIRE(refused.revision == 1);
    refused.observe(0.0, 0.0, true, start + 400ms);
    PT_REQUIRE(refused.revision == 1);
    // Nor if it went somewhere else instead.
    MidiParameterTracker elsewhere;
    elsewhere.control_wrote(0.0, 1.0, 0.25, start);
    PT_REQUIRE(!changed(elsewhere, 0.25, 0.25, true, start));
    PT_REQUIRE(changed(elsewhere, 0.25, 0.25, true, start + 300ms));
    // One that takes it late has not been switched by anything else.
    MidiParameterTracker late;
    late.control_wrote(0.0, 1.0, 0.0, start);
    PT_REQUIRE(!changed(late, 0.0, 1.0, true, start + 300ms));

    // A value on its way counts until something else changes the parameter.
    MidiParameterTracker posted;
    posted.write_posted(0.7, true);
    PT_REQUIRE(posted.revision == 0 && posted.upcoming(0.5) == 0.7);
    posted.observe(0.5, 0.2, false, start);
    PT_REQUIRE(posted.revision == 1 && posted.upcoming(0.2) == 0.2);
    posted.write_posted(0.7, true);  // still worked out from the old value
    PT_REQUIRE(posted.revision == 1 && posted.upcoming(0.2) == 0.2);
    posted.write_posted(0.9, false);
    PT_REQUIRE(posted.revision == 2 && posted.upcoming(0.2) == 0.9);
    posted.write_finished();
    posted.write_finished();
    posted.write_finished();
    PT_REQUIRE(posted.upcoming(0.2) == 0.2);

    MidiParameterWrite write;
    write.minimum = 0.2;
    write.maximum = 0.8;
    write.step = 0.05;
    PT_REQUIRE(write.rebased(0.3, 0.6) == 0.3);
    write.kind = MidiParameterWrite::Kind::Pickup;
    PT_REQUIRE(!write.rebased(0.3, 0.6));
    write.kind = MidiParameterWrite::Kind::Step;
    PT_REQUIRE_VALUE(*write.rebased(0.3, 0.6), 0.65);
    PT_REQUIRE(write.rebased(0.3, 0.9) == 0.8);
    write.kind = MidiParameterWrite::Kind::Toggle;
    PT_REQUIRE(write.rebased(0.2, 0.6) == 0.2);
    PT_REQUIRE(write.rebased(0.2, 0.4) == 0.8);
}

void test_25_a_change_in_the_plugin_counts_right_after_a_sweep() {
    // 2,000 more parameters take the poll about a second.
    for (const int unmapped : {0, 2000}) {
        for (const auto& [origin, change] : other_changes()) {
            // Less than the sweep, up to a bit more than rounding explains.
            for (const double target : {0.5, 0.3, 0.74, 0.86}) {
                ParameterHarness h{unmapped};
                h.sweep();
                const auto detail = std::string(origin) + ", " +
                                    std::to_string(unmapped) + " more, to " +
                                    std::to_string(target);
                change(h, kKnob, target);
                h.cc(kKnobCc, 103);
                PT_REQUIRE_DETAIL(std::abs(h.value(kKnob) - target) < 1.0e-5,
                                  "knob, " + detail);
                h.impl.param_poll_pending.store(false);
                change(h, kEncoder, target);
                h.cc(kEncoderCc, 1);
                PT_REQUIRE_DETAIL(
                    std::abs(h.value(kEncoder) - target - 0.01) < 1.0e-5,
                    "encoder, " + detail);
                h.impl.param_poll_pending.store(false);
                // The knob takes over again once it gets there.
                const int there = juce::roundToInt(target * 127.0);
                h.cc(kKnobCc, there);
                PT_REQUIRE_VALUE(h.value(kKnob), there / 127.0);
            }
        }
    }
}

void test_26_a_small_change_counts_when_the_poll_comes_late() {
    // No poll until long after the control: too late to be its answer.
    for (const int unmapped : {0, 2000}) {
        ParameterHarness h{unmapped};
        h.sweep();
        h.impl.param_poll_pending.store(true);
        h.skip_echo_time();
        h.parameter(kKnob).set_in_window(0.77);
        h.parameter(kEncoder).set_in_window(0.77);
        h.cc(kKnobCc, 103);
        h.cc(kEncoderCc, 1);
        PT_REQUIRE_VALUE(h.value(kKnob), 0.77);
        PT_REQUIRE_VALUE(h.value(kEncoder), 0.78);
    }
}

void test_27_answers_are_seen_in_time_among_many_parameters() {
    constexpr int budget = patchtray::safety_limits::kParameterPollBudget;
    ParameterHarness h{2000};
    auto& knob = h.parameter(kKnob);
    auto& encoder = h.parameter(kEncoder);
    // The poll gets past the mapped ones, which come first.
    h.tick();
    const auto polled = [&] {
        for (auto* entry : h.hosted->instance->getParameters()) {
            dynamic_cast<FakeParameter&>(*entry).reads = 0;
        }
        h.tick();
        int reads = 0;
        for (auto* entry : h.hosted->instance->getParameters()) {
            reads += dynamic_cast<FakeParameter&>(*entry).reads;
        }
        return reads;
    };
    PT_REQUIRE(polled() == budget);
    PT_REQUIRE(knob.reads == 0);

    // Rounded a moment later, and then nobody touches anything for a second.
    knob.mode = encoder.mode = FakeParameter::Mode::RoundsLater;
    for (int position = 64; position <= 102; ++position) {
        h.cc(kKnobCc, position);
    }
    for (int step = 0; step < 3; ++step) h.cc(kEncoderCc, 11);
    knob.settle();
    encoder.settle();
    // In addition to the others, so that those are not held up.
    PT_REQUIRE(polled() == budget + 2);
    PT_REQUIRE(knob.reads == 1 && encoder.reads == 1);
    h.wait_for_echoes();
    PT_REQUIRE(polled() == budget);
    PT_REQUIRE(knob.reads == 0 && encoder.reads == 0);
    h.cc(kKnobCc, 110);
    PT_REQUIRE_VALUE(h.value(kKnob), 110.0 / 127.0);
    h.cc(kEncoderCc, 1);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.84);

    // Each change is reported once, also when it is that parameter's turn.
    const auto reported = [&] {
        int count = 0;
        patchtray::Event event;
        while (h.engine.poll_event(event)) {
            if (event.kind == patchtray::EVENT_PARAMETER_CHANGED) ++count;
        }
        return count;
    };
    (void) reported();
    h.hosted->non_meter_poll_cursor = 0;
    knob.set_in_window(0.3);
    PT_REQUIRE(polled() == budget + 2);
    PT_REQUIRE(knob.reads == 1 && encoder.reads == 1);
    PT_REQUIRE(reported() == 1);
}

void test_28_a_change_just_before_a_control_is_mapped_is_not_lost() {
    // The poll was posted before a control was mapped to the parameter, and
    // finds the change when the first message has been handled already.
    ParameterHarness h;
    h.parameter(kKnob).set_in_window(0.9);
    h.parameter(kEncoder).set_in_window(0.9);
    h.parameter(kSwitch).set_in_window(1.0);
    h.on_control_thread([&] {
        h.hosted->midi_parameters.clear();
        h.impl.poll_plugin_parameters();
        h.apply_bindings();
        h.send(kKnobCc, 64);
        h.send(kEncoderCc, 1);
        h.send(kSwitchCc, 127);
        h.control.process(h.registry, h.sink, h.now);
    });
    h.pump();
    PT_REQUIRE_VALUE(h.value(kKnob), 0.9);
    PT_REQUIRE_VALUE(h.value(kEncoder), 0.91);
    PT_REQUIRE(h.value(kSwitch) == 0.0);
    // The knob takes over once it gets there.
    h.cc(kKnobCc, 115);
    PT_REQUIRE_VALUE(h.value(kKnob), 115.0 / 127.0);
}

void test_29_a_change_counts_after_values_rounded_at_once() {
    for (const auto& [origin, change] : other_changes()) {
        for (const bool rested : {false, true}) {
            ParameterHarness h;
            auto& knob = h.parameter(kKnob);
            auto& encoder = h.parameter(kEncoder);
            knob.mode = encoder.mode = FakeParameter::Mode::Rounds;
            for (int position = 64; position <= 102; ++position) {
                h.cc(kKnobCc, position);
            }
            h.app(kEncoder, 0.2);
            for (int step = 0; step < 4; ++step) h.cc(kEncoderCc, 12);
            PT_REQUIRE_VALUE(h.value(kKnob), 0.8);
            PT_REQUIRE_VALUE(h.value(kEncoder), 0.7);  // 0.68 was asked for
            const auto detail = std::string(origin) +
                                (rested ? ", after a rest" : ", at once");
            change(h, kKnob, 0.6);
            change(h, kEncoder, 0.4);
            if (rested) h.skip_echo_time();
            h.cc(kKnobCc, 103);
            h.cc(kEncoderCc, 7);
            PT_REQUIRE_DETAIL(std::abs(h.value(kKnob) - 0.6) < 1.0e-5,
                              "knob, " + detail);
            PT_REQUIRE_DETAIL(std::abs(h.value(kEncoder) - 0.5) < 1.0e-5,
                              "encoder, " + detail);
        }
    }
}

struct NamedTest {
    const char* name;
    void (*function)();
};

}  // namespace

int patchtray_run_midi_toggle_tests() {
    const std::array<NamedTest, 29> tests{{
        {"01 no press is skipped after the application switched",
         test_01_no_press_is_skipped_after_the_application_switched},
        {"02 presses in one tick follow on from the application",
         test_02_presses_in_one_tick_follow_on_from_the_application},
        {"03 a held button is not pressed again by the application",
         test_03_a_held_button_is_not_pressed_again_by_the_application},
        {"04 other behaviors do not depend on the current state",
         test_04_other_behaviors_do_not_depend_on_the_current_state},
        {"05 bindings keep to their own target",
         test_05_bindings_keep_to_their_own_target},
        {"06 dropped presses do not cost the next one",
         test_06_dropped_presses_do_not_cost_the_next_one},
        {"07 a parameter toggle does not wait for its value",
         test_07_a_parameter_toggle_does_not_wait_for_its_value},
        {"08 a knob waits again after another change",
         test_08_a_knob_waits_again_after_another_change},
        {"09 a knob remembers its position after another change",
         test_09_a_knob_remembers_its_position_after_another_change},
        {"10 an encoder goes on from another change",
         test_10_an_encoder_goes_on_from_another_change},
        {"11 a parameter toggle goes on from another change",
         test_11_a_parameter_toggle_goes_on_from_another_change},
        {"12 controls with fixed values ignore other changes",
         test_12_controls_with_fixed_values_ignore_other_changes},
        {"13 a change only affects the control of its parameter",
         test_13_a_change_only_affects_the_control_of_its_parameter},
        {"14 writes on their way count in the order they were made",
         test_14_writes_on_their_way_count_in_the_order_they_were_made},
        {"15 writes on their way do not undo a change in the plug-in",
         test_15_writes_on_their_way_do_not_undo_a_change_in_the_plugin},
        {"16 a change right before a write is not missed",
         test_16_a_change_right_before_a_write_is_not_missed},
        {"17 the message thread's timing does not matter",
         test_17_the_message_threads_timing_does_not_matter},
        {"18 rounded values do not hold a control back",
         test_18_rounded_values_do_not_hold_a_control_back},
        {"19 values read back late are not taken for another change",
         test_19_values_read_back_late_are_not_taken_for_another_change},
        {"20 a small change counts once the control rests",
         test_20_a_small_change_counts_once_the_control_rests},
        {"21 a value that was never reported is followed",
         test_21_a_value_that_was_never_reported_is_followed},
        {"22 a change counts after a refresh and new bindings",
         test_22_a_change_counts_after_a_refresh_and_new_bindings},
        {"23 the application still hears of every change",
         test_23_the_application_still_hears_of_every_change},
        {"24 answers to a control are told from other changes",
         test_24_answers_to_a_control_are_told_from_other_changes},
        {"25 a change in the plug-in counts right after a sweep",
         test_25_a_change_in_the_plugin_counts_right_after_a_sweep},
        {"26 a small change counts when the poll comes late",
         test_26_a_small_change_counts_when_the_poll_comes_late},
        {"27 answers are seen in time among many parameters",
         test_27_answers_are_seen_in_time_among_many_parameters},
        {"28 a change just before a control is mapped is not lost",
         test_28_a_change_just_before_a_control_is_mapped_is_not_lost},
        {"29 a change counts after values rounded at once",
         test_29_a_change_counts_after_values_rounded_at_once},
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
              << " MIDI toggle cases: " << passed << " passed, "
              << failed << " failed\n";
    return failed == 0 ? 0 : 1;
}
