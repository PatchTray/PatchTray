#pragma once

#include "MidiTypes.h"

#include <juce_audio_devices/juce_audio_devices.h>

#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <unordered_map>
#include <vector>

namespace patchtray {

struct MidiInputDescriptor {
    std::string identifier;
    std::string name;
};

struct MidiSourceRequest {
    std::string identifier;
    std::string name;
    std::vector<std::string> node_ids;
};

struct MidiControlSource {
    std::string identifier;
    std::string name;
    std::shared_ptr<MidiSourceHandle> handle;
    bool binding_required{};
    bool learn_required{};
};

class MidiDeviceRegistry {
public:
    MidiDeviceRegistry() = default;
#if PATCHTRAY_NATIVE_TESTS
    struct TestBackend {
        std::function<std::vector<MidiInputDescriptor>()> enumerate_inputs;
        std::function<bool(const std::string&, MidiSourceHandle&)>
            open_and_start;
    };

    explicit MidiDeviceRegistry(TestBackend backend)
        : test_backend_(std::move(backend)) {}
#endif
    ~MidiDeviceRegistry();

    MidiDeviceRegistry(const MidiDeviceRegistry&) = delete;
    MidiDeviceRegistry& operator=(const MidiDeviceRegistry&) = delete;

    // Reconciles graph requirements and opens each exact identifier at most
    // once. This method owns only the graph-route subset; binding and learn
    // requirements are reconciled independently and cannot be clobbered by a
    // graph apply/rollback.
    void set_required_sources(const std::vector<MidiSourceRequest>& requests);
    bool set_control_required_sources(
        const std::vector<MidiSourceRequest>& requests);
    bool set_learn_required_sources(
        const std::vector<MidiSourceRequest>& requests);
    void clear_control_required_sources();
    void clear_learn_required_sources();
    bool refresh(bool force_retry = false);
    void close_all();

    std::shared_ptr<MidiSourceHandle> source_for(
        const std::string& identifier) const;
    std::vector<MidiSourceRequest> required_sources() const;
    bool has_required_sources() const;
    std::uint64_t catalog_revision() const;
    std::uint64_t auxiliary_drop_revision() const;
    std::vector<MidiInputDescriptor> catalog_inputs() const;
    std::vector<MidiControlSource> control_sources() const;
    void discard_control_taps();

    std::string catalog_json() const;
    std::string source_states_json() const;
    std::string activity_json();

private:
    struct Entry {
        std::shared_ptr<MidiSourceHandle> handle;
        std::unique_ptr<juce::MidiInput> input;
        std::string requested_name;
        std::vector<std::string> node_ids;
        bool route_required{};
        bool binding_required{};
        bool learn_required{};
        bool connection_active{false};
        std::uint64_t last_attempt_revision{0};
        std::uint64_t last_reported_message_count{0};
        std::uint64_t last_reported_overflow_count{0};
    };

    std::vector<MidiInputDescriptor> enumerate_inputs() const;
    static void close_input(Entry& entry);
    bool set_auxiliary_requirements_locked(
        std::vector<MidiSourceRequest>& subset,
        const std::vector<MidiSourceRequest>& requests);
    void reconcile_requirements_locked();
    bool refresh_locked(bool force_retry);

    mutable std::mutex mutex_;
    std::unordered_map<std::string, Entry> entries_;
    std::vector<MidiInputDescriptor> catalog_;
    std::vector<MidiSourceRequest> route_requests_;
    std::vector<MidiSourceRequest> control_requests_;
    std::vector<MidiSourceRequest> learn_requests_;
    std::uint64_t catalog_revision_{0};
    std::uint64_t auxiliary_drop_revision_{0};
#if PATCHTRAY_NATIVE_TESTS
    TestBackend test_backend_;
#endif
};

}  // namespace patchtray
