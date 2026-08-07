#pragma once

#include "MidiTypes.h"

#include <juce_audio_devices/juce_audio_devices.h>

#include <cstdint>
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

class MidiDeviceRegistry {
public:
    MidiDeviceRegistry() = default;
    ~MidiDeviceRegistry();

    MidiDeviceRegistry(const MidiDeviceRegistry&) = delete;
    MidiDeviceRegistry& operator=(const MidiDeviceRegistry&) = delete;

    // Reconciles graph requirements and opens each exact identifier at most
    // once. Missing devices remain valid silent sources.
    void set_required_sources(const std::vector<MidiSourceRequest>& requests);
    bool refresh(bool force_retry = false);
    void close_all();

    std::shared_ptr<MidiSourceHandle> source_for(
        const std::string& identifier) const;
    std::vector<MidiSourceRequest> required_sources() const;
    bool has_required_sources() const;
    std::uint64_t catalog_revision() const;

    std::string catalog_json() const;
    std::string source_states_json() const;
    std::string activity_json();

private:
    struct Entry {
        std::shared_ptr<MidiSourceHandle> handle;
        std::unique_ptr<juce::MidiInput> input;
        std::string requested_name;
        std::vector<std::string> node_ids;
        std::uint64_t last_attempt_revision{0};
        std::uint64_t last_reported_message_count{0};
        std::uint64_t last_reported_overflow_count{0};
    };

    static std::vector<MidiInputDescriptor> enumerate_inputs();
    static void close_input(Entry& entry);
    bool refresh_locked(bool force_retry);

    mutable std::mutex mutex_;
    std::unordered_map<std::string, Entry> entries_;
    std::vector<MidiInputDescriptor> catalog_;
    std::uint64_t catalog_revision_{0};
};

}  // namespace patchtray
