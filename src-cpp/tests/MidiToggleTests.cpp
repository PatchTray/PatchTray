// Bypass and mute switched by the application and by MIDI buttons in turn.
//
// Hardware-free and without timing: a fake MIDI backend delivers the messages,
// each test runs the 30 Hz control tick itself, and the switches go through
// the engine's own runtime control path to a graph that is never rendered.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on.
// TestMain.cpp calls patchtray_run_midi_toggle_tests().

#include <array>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <iostream>
#include <memory>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_core/juce_core.h>

// Access control is relaxed locally (same pattern as NativeTests.cpp) so the
// tests can install a graph and call the control thread's functions directly.
#define private public
#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#undef private

#include "GraphTypes.h"
#include "MidiControlTypes.h"
#include "MidiDeviceRegistry.h"
#include "SafetyLimits.h"
#include "../src/engine/AudioEngineImpl.h"
#include "../src/engine/MidiControlEngine.h"

namespace {

using namespace std::chrono_literals;
using patchtray::AudioEngine;
using patchtray::CompiledMidiControlBinding;
using patchtray::MidiControlEngine;
using patchtray::MidiControlTargetState;
using patchtray::MidiDeviceRegistry;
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
        impl_.dispatch_midi_control_parameter(target, value);
    }
    void dispatch_midi_runtime_control(
        const CompiledMidiControlBinding& target, bool value) override {
        impl_.dispatch_midi_runtime_control(target, value);
    }
    void emit_midi_control_event(std::uint32_t kind,
                                 std::string payload) override {
        impl_.emit_midi_control_event(kind, std::move(payload));
    }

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

struct NamedTest {
    const char* name;
    void (*function)();
};

}  // namespace

int patchtray_run_midi_toggle_tests() {
    const std::array<NamedTest, 7> tests{{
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
