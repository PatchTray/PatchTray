#pragma once

#include "MidiControlTypes.h"
#include "MidiDeviceRegistry.h"
#include "SafetyLimits.h"

#include <array>
#include <atomic>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <string>
#include <vector>

namespace patchtray {

class MidiControlSink {
public:
    virtual ~MidiControlSink() = default;
    virtual MidiControlTargetState resolve_midi_control_target(
        const CompiledMidiControlBinding& binding) = 0;
    virtual void dispatch_midi_control_parameter(
        const CompiledMidiControlBinding& binding, double value) = 0;
    // For relative controls: `step` is the part of `value` that was added since
    // the previous dispatch.
    virtual void dispatch_midi_control_step(
        const CompiledMidiControlBinding& binding, double value, double step) {
        (void)step;
        dispatch_midi_control_parameter(binding, value);
    }
    virtual void dispatch_midi_runtime_control(
        const CompiledMidiControlBinding& binding, bool value) = 0;
    virtual void emit_midi_control_event(std::uint32_t kind,
                                         std::string payload) = 0;
};

class MidiControlEngine {
public:
    using Clock = std::chrono::steady_clock;

    MidiControlEngine();

    void apply_bindings(const std::string& payload,
                        MidiDeviceRegistry& registry,
                        MidiControlSink& sink);
    std::uint64_t start_learn(const std::string& payload,
                              MidiDeviceRegistry& registry,
                              MidiControlSink& sink,
                              Clock::time_point now = Clock::now());
    void cancel_learn(const std::string& payload,
                      MidiDeviceRegistry& registry,
                      MidiControlSink& sink);
    void retry_learn(const std::string& payload,
                     MidiDeviceRegistry& registry,
                     MidiControlSink& sink,
                     Clock::time_point now = Clock::now());
    void refresh_sources(MidiDeviceRegistry& registry,
                         MidiControlSink& sink);
    void process(MidiDeviceRegistry& registry, MidiControlSink& sink,
                 Clock::time_point now = Clock::now());
    void mark_targets_dirty() noexcept {
        targets_dirty_.store(true, std::memory_order_release);
    }
    // Ends the current bindings, because the graph they were made for is being
    // replaced by another document's. That one can have the same node ids, and
    // apply_bindings() has yet to bring its bindings. Callable from any thread,
    // but only with the lock that guards the graph. Whoever carries out a
    // binding checks bindings_retired() with the same lock, so it acts on the
    // graph it was made for or not at all.
    void retire_bindings() noexcept {
        bindings_retired_.store(true, std::memory_order_release);
    }
    bool bindings_retired() const noexcept {
        return bindings_retired_.load(std::memory_order_acquire);
    }
    void shutdown(MidiDeviceRegistry& registry) noexcept;

    bool learn_active() const noexcept { return learn_active_; }
    std::uint64_t learn_token() const noexcept { return learn_token_; }

private:
    struct BindingTable {
        std::vector<CompiledMidiControlBinding> bindings;
        std::vector<MidiSourceRequest> sources;
        std::vector<std::pair<std::string, std::string>> rejected;
    };

    struct BindingRuntime {
        // MidiControlTargetState::change_revision that the rest is based on.
        bool has_change_revision{};
        std::uint64_t change_revision{};
        bool pickup_acquired{};
        // Where the control stood after its last message.
        bool has_pickup_previous{};
        double pickup_previous{};
        bool has_current{};
        double current{};
        bool edge_armed{true};
        // Toggled parameters only.
        bool toggle_initialized{};
        bool toggle_value{};

        // Starts over from the target's value if something else has set it.
        // What is known about the control itself still holds.
        void follow(const MidiControlTargetState& target) noexcept {
            if (has_change_revision &&
                change_revision != target.change_revision) {
                pickup_acquired = false;
                has_current = false;
                toggle_initialized = false;
            }
            change_revision = target.change_revision;
            has_change_revision = true;
        }
    };

    struct Candidate {
        bool valid{};
        std::string device_identifier;
        std::string device_name;
        MidiControlMessageKind kind{MidiControlMessageKind::Cc};
        std::int16_t number{-1};
        std::uint8_t channel{1};
        Clock::time_point changed_at{};
    };

    struct EdgeDispatch {
        std::size_t binding_index{};
        bool value{};
    };

    void emit_binding_state(MidiControlSink& sink,
                            const std::shared_ptr<const BindingTable>& table,
                            const char* source_error = nullptr);
    void emit_session(MidiControlSink& sink, const char* state,
                      const char* error_code = nullptr);
    void emit_candidate(MidiControlSink& sink, bool settled);
    std::vector<MidiSourceRequest> binding_source_requests(
        const BindingTable& table) const;
    std::vector<MidiSourceRequest> learn_source_requests(
        MidiDeviceRegistry& registry) const;
    bool install_learn_sources(MidiDeviceRegistry& registry,
                               MidiControlSink& sink);
    void end_learn(MidiDeviceRegistry& registry);

    std::atomic<std::shared_ptr<const BindingTable>> table_;
    std::shared_ptr<const BindingTable> runtime_table_;
    std::array<BindingRuntime, safety_limits::kMidiControlBindings> runtime_{};
    std::array<EdgeDispatch, safety_limits::kMidiControlEdgeFifo> edge_fifo_{};
    std::size_t edge_count_{};
    std::uint64_t edge_overflow_count_{};
    std::uint64_t last_reported_tap_overflow_{};
    std::uint64_t dispatched_count_{};

    std::uint64_t next_learn_token_{1};
    std::uint64_t learn_token_{};
    bool learn_active_{};
    bool learn_confirming_{};
    bool learn_all_available_{};
    std::vector<std::string> selected_learn_identifiers_;
    Candidate candidate_;
    Clock::time_point learn_last_activity_{};
    bool source_capacity_ok_{true};
    std::uint64_t last_auxiliary_drop_revision_{};
    std::vector<MidiControlSource> control_sources_;
    std::atomic<bool> targets_dirty_{false};
    std::atomic<bool> bindings_retired_{false};
};

}  // namespace patchtray
