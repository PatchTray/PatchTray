#include "MidiDeviceRegistry.h"
#include "SafetyLimits.h"

#include <juce_core/juce_core.h>

#include <algorithm>
#include <unordered_map>
#include <unordered_set>
#include <utility>

namespace patchtray {
namespace {

juce::String jstr(const std::string& value) {
    return juce::String::fromUTF8(value.data(),
                                  static_cast<int>(value.size()));
}

juce::var object_value() {
    return juce::var(new juce::DynamicObject());
}

bool catalogs_equal(const std::vector<MidiInputDescriptor>& lhs,
                    const std::vector<MidiInputDescriptor>& rhs) {
    if (lhs.size() != rhs.size()) return false;
    for (std::size_t index = 0; index < lhs.size(); ++index) {
        if (lhs[index].identifier != rhs[index].identifier ||
            lhs[index].name != rhs[index].name) {
            return false;
        }
    }
    return true;
}

std::string bounded_name(juce::String value) {
    value = value.substring(
        0, std::min<int>(value.length(),
                         static_cast<int>(safety_limits::kMidiNameBytes)));
    while (value.isNotEmpty() &&
           static_cast<std::size_t>(value.getNumBytesAsUTF8()) >
               safety_limits::kMidiNameBytes) {
        value = value.dropLastCharacters(1);
    }
    return value.toStdString();
}

}  // namespace

MidiDeviceRegistry::~MidiDeviceRegistry() {
    close_all();
}

std::vector<MidiInputDescriptor> MidiDeviceRegistry::enumerate_inputs() const {
#if PATCHTRAY_NATIVE_TESTS
    if (test_backend_.enumerate_inputs) {
        return test_backend_.enumerate_inputs();
    }
#endif
    std::vector<MidiInputDescriptor> result;
    for (const auto& info : juce::MidiInput::getAvailableDevices()) {
        if (result.size() >= safety_limits::kMidiCatalogEntries) break;
        if (info.identifier.isEmpty() ||
            static_cast<std::size_t>(info.identifier.getNumBytesAsUTF8()) >
                safety_limits::kMidiIdentifierBytes) {
            continue;
        }
        result.push_back(
            {info.identifier.toStdString(), bounded_name(info.name)});
    }
    std::sort(result.begin(), result.end(), [](const auto& lhs, const auto& rhs) {
        if (lhs.name != rhs.name) return lhs.name < rhs.name;
        return lhs.identifier < rhs.identifier;
    });
    return result;
}

void MidiDeviceRegistry::close_input(Entry& entry) {
    if (entry.input) {
        entry.input->stop();
        entry.input.reset();
    }
    entry.connection_active = false;
}

void MidiDeviceRegistry::set_required_sources(
    const std::vector<MidiSourceRequest>& requests) {
    std::unordered_map<std::string, MidiSourceRequest> requested;
    for (const auto& request : requests) {
        auto [iterator, inserted] = requested.emplace(request.identifier, request);
        if (!inserted) {
            auto& node_ids = iterator->second.node_ids;
            node_ids.insert(node_ids.end(), request.node_ids.begin(),
                            request.node_ids.end());
        }
    }

    bool requirements_changed = false;
    {
        std::lock_guard lock(mutex_);
        for (auto iterator = entries_.begin(); iterator != entries_.end();) {
            if (!requested.contains(iterator->first)) {
                close_input(iterator->second);
                iterator->second.handle->set_state(MidiSourceState::Missing,
                                                   "not_required");
                iterator = entries_.erase(iterator);
                requirements_changed = true;
            } else {
                ++iterator;
            }
        }

        for (auto& [identifier, request] : requested) {
            auto iterator = entries_.find(identifier);
            if (iterator == entries_.end()) {
                Entry entry;
                entry.handle = std::make_shared<MidiSourceHandle>(identifier);
                entry.requested_name = request.name;
                entry.node_ids = std::move(request.node_ids);
                entries_.emplace(identifier, std::move(entry));
                requirements_changed = true;
                continue;
            }
            if (iterator->second.requested_name != request.name) {
                requirements_changed = true;
                iterator->second.requested_name = request.name;
            }
            iterator->second.node_ids = std::move(request.node_ids);
        }

        refresh_locked(requirements_changed);
    }
}

bool MidiDeviceRegistry::refresh(bool force_retry) {
    std::lock_guard lock(mutex_);
    return refresh_locked(force_retry);
}

bool MidiDeviceRegistry::refresh_locked(bool force_retry) {
    auto next_catalog = enumerate_inputs();
    const bool catalog_changed = catalog_revision_ == 0 ||
                                 !catalogs_equal(catalog_, next_catalog);
    if (catalog_changed) {
        catalog_ = std::move(next_catalog);
        ++catalog_revision_;
    }

    std::unordered_set<std::string> available;
    available.reserve(catalog_.size());
    for (const auto& descriptor : catalog_) available.insert(descriptor.identifier);

    bool source_state_changed = false;
    for (auto& [identifier, entry] : entries_) {
        const auto previous_state = entry.handle->state();
        const auto previous_error = entry.handle->error_code;
        if (!available.contains(identifier)) {
            close_input(entry);
            entry.handle->set_state(MidiSourceState::Missing, "MIDI-01");
            entry.last_attempt_revision = catalog_revision_;
        } else if (entry.connection_active &&
                   entry.handle->state() == MidiSourceState::Connected) {
            // A connected input is stable until JUCE/device enumeration tells
            // us otherwise; force_retry is only for unresolved sources.
        } else if (!force_retry &&
                   entry.handle->state() != MidiSourceState::Error &&
                   entry.last_attempt_revision == catalog_revision_) {
            // Missing sources remain revision-gated. Error sources are
            // transient open/start failures and get one attempt per refresh;
            // the control loop bounds this to its one-second polling cadence.
        } else {
            close_input(entry);
            entry.last_attempt_revision = catalog_revision_;
            entry.handle->set_state(MidiSourceState::Opening);
            try {
#if PATCHTRAY_NATIVE_TESTS
                if (test_backend_.open_and_start) {
                    if (!test_backend_.open_and_start(identifier,
                                                      *entry.handle)) {
                        entry.handle->set_state(MidiSourceState::Error,
                                                "MIDI-02");
                    } else {
                        entry.connection_active = true;
                        entry.handle->set_state(MidiSourceState::Connected);
                    }
                } else
#endif
                {
                    auto input = juce::MidiInput::openDevice(
                        jstr(identifier), entry.handle.get());
                    if (!input) {
                        entry.handle->set_state(MidiSourceState::Error,
                                                "MIDI-02");
                    } else {
                        input->start();
                        entry.input = std::move(input);
                        entry.connection_active = true;
                        entry.handle->set_state(MidiSourceState::Connected);
                    }
                }
            } catch (...) {
                close_input(entry);
                entry.handle->set_state(MidiSourceState::Error, "MIDI-02");
            }
        }

        source_state_changed = source_state_changed ||
            entry.handle->state() != previous_state ||
            entry.handle->error_code != previous_error;
    }
    return catalog_changed || source_state_changed;
}

void MidiDeviceRegistry::close_all() {
    std::lock_guard lock(mutex_);
    for (auto& [_, entry] : entries_) {
        close_input(entry);
        entry.handle->set_state(MidiSourceState::Missing, "engine_stopped");
    }
    entries_.clear();
}

std::shared_ptr<MidiSourceHandle> MidiDeviceRegistry::source_for(
    const std::string& identifier) const {
    std::lock_guard lock(mutex_);
    const auto iterator = entries_.find(identifier);
    return iterator == entries_.end() ? nullptr : iterator->second.handle;
}

std::vector<MidiSourceRequest> MidiDeviceRegistry::required_sources() const {
    std::lock_guard lock(mutex_);
    std::vector<MidiSourceRequest> result;
    result.reserve(entries_.size());
    for (const auto& [identifier, entry] : entries_) {
        result.push_back({identifier, entry.requested_name, entry.node_ids});
    }
    std::sort(result.begin(), result.end(), [](const auto& lhs, const auto& rhs) {
        return lhs.identifier < rhs.identifier;
    });
    return result;
}

bool MidiDeviceRegistry::has_required_sources() const {
    std::lock_guard lock(mutex_);
    return !entries_.empty();
}

std::uint64_t MidiDeviceRegistry::catalog_revision() const {
    std::lock_guard lock(mutex_);
    return catalog_revision_;
}

std::string MidiDeviceRegistry::catalog_json() const {
    std::lock_guard lock(mutex_);
    auto root = object_value();
    auto* object = root.getDynamicObject();
    object->setProperty("revision", static_cast<juce::int64>(catalog_revision_));
    juce::Array<juce::var> inputs;
    for (const auto& descriptor : catalog_) {
        auto item = object_value();
        auto* value = item.getDynamicObject();
        value->setProperty("identifier", jstr(descriptor.identifier));
        value->setProperty("name", jstr(descriptor.name));
        value->setProperty("protocol", "midi1");
        value->setProperty("available", true);
        inputs.add(std::move(item));
    }
    object->setProperty("inputs", inputs);
    return juce::JSON::toString(root, true).toStdString();
}

std::string MidiDeviceRegistry::source_states_json() const {
    std::lock_guard lock(mutex_);
    auto root = object_value();
    auto* object = root.getDynamicObject();
    object->setProperty("revision", static_cast<juce::int64>(catalog_revision_));
    juce::Array<juce::var> sources;
    std::vector<std::string> identifiers;
    identifiers.reserve(entries_.size());
    for (const auto& [identifier, _] : entries_) identifiers.push_back(identifier);
    std::sort(identifiers.begin(), identifiers.end());
    for (const auto& identifier : identifiers) {
        const auto& entry = entries_.at(identifier);
        auto item = object_value();
        auto* value = item.getDynamicObject();
        value->setProperty("identifier", jstr(identifier));
        value->setProperty("name", jstr(entry.requested_name));
        value->setProperty("state", midi_source_state_name(entry.handle->state()));
        value->setProperty("error_code", entry.handle->error_code.empty()
                                             ? juce::var()
                                             : juce::var(jstr(entry.handle->error_code)));
        juce::Array<juce::var> node_ids;
        for (const auto& node_id : entry.node_ids) node_ids.add(jstr(node_id));
        value->setProperty("node_ids", node_ids);
        sources.add(std::move(item));
    }
    object->setProperty("sources", sources);
    return juce::JSON::toString(root, true).toStdString();
}

std::string MidiDeviceRegistry::activity_json() {
    std::lock_guard lock(mutex_);
    auto root = object_value();
    auto* object = root.getDynamicObject();
    juce::Array<juce::var> sources;
    const auto now_ns = midi_monotonic_time_ns();
    std::vector<std::string> identifiers;
    identifiers.reserve(entries_.size());
    for (const auto& [identifier, _] : entries_) identifiers.push_back(identifier);
    std::sort(identifiers.begin(), identifiers.end());
    for (const auto& identifier : identifiers) {
        auto& entry = entries_.at(identifier);
        auto item = object_value();
        auto* value = item.getDynamicObject();
        value->setProperty("identifier", jstr(identifier));
        const auto message_count = entry.handle->message_count();
        const auto overflow_count = entry.handle->overflow_count();
        value->setProperty("recent_message_count",
                           static_cast<juce::int64>(
                               message_count - entry.last_reported_message_count));
        value->setProperty("message_count",
                           static_cast<juce::int64>(message_count));
        value->setProperty("overflow_delta",
                           static_cast<juce::int64>(
                               overflow_count - entry.last_reported_overflow_count));
        value->setProperty("overflow_count",
                           static_cast<juce::int64>(overflow_count));
        value->setProperty("sysex_drop_count",
                           static_cast<juce::int64>(entry.handle->sysex_drop_count()));
        const auto last_event_ns = entry.handle->last_event_ns();
        value->setProperty(
            "last_event_age_ms",
            last_event_ns == 0
                ? juce::var()
                : juce::var(static_cast<double>(now_ns - last_event_ns) /
                            1'000'000.0));
        entry.last_reported_message_count = message_count;
        entry.last_reported_overflow_count = overflow_count;
        sources.add(std::move(item));
    }
    object->setProperty("sources", sources);
    return juce::JSON::toString(root, true).toStdString();
}

}  // namespace patchtray
