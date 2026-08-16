#include "MidiDeviceRegistry.h"
#include "SafetyLimits.h"

#include <juce_core/juce_core.h>

#include <algorithm>
#include <stdexcept>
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
    std::lock_guard lock(mutex_);
    route_requests_.clear();
    route_requests_.reserve(requests.size());
    for (const auto& request : requests) {
        const auto existing = std::find_if(
            route_requests_.begin(), route_requests_.end(),
            [&request](const auto& value) {
                return value.identifier == request.identifier;
            });
        if (existing == route_requests_.end()) {
            route_requests_.push_back(request);
        } else {
            existing->node_ids.insert(existing->node_ids.end(),
                                      request.node_ids.begin(),
                                      request.node_ids.end());
            if (existing->name.empty()) existing->name = request.name;
        }
    }

    std::unordered_set<std::string> route_identifiers;
    for (const auto& request : route_requests_) {
        if (!request.identifier.empty()) {
            route_identifiers.insert(request.identifier);
        }
    }
    if (route_identifiers.size() > safety_limits::kMidiControlSources) {
        throw std::runtime_error("MIDI source union limit exceeded");
    }

    const auto union_size = [this] {
        std::unordered_set<std::string> identifiers;
        for (const auto* subset : {&route_requests_, &control_requests_,
                                   &learn_requests_}) {
            for (const auto& request : *subset) {
                if (!request.identifier.empty()) {
                    identifiers.insert(request.identifier);
                }
            }
        }
        return identifiers.size();
    };
    // Graph routing is authoritative and must never be altered by host
    // controls. A graph change that consumes the remaining capacity releases
    // temporary learn sources first, then makes bindings explicitly inert;
    // MidiControlEngine reports/retries the rejected auxiliary set.
    bool auxiliary_dropped = false;
    if (union_size() > safety_limits::kMidiControlSources) {
        auxiliary_dropped = auxiliary_dropped || !learn_requests_.empty();
        learn_requests_.clear();
    }
    if (union_size() > safety_limits::kMidiControlSources) {
        auxiliary_dropped = auxiliary_dropped || !control_requests_.empty();
        control_requests_.clear();
    }
    if (auxiliary_dropped) ++auxiliary_drop_revision_;
    reconcile_requirements_locked();
    refresh_locked(true);
}

bool MidiDeviceRegistry::set_auxiliary_requirements_locked(
    std::vector<MidiSourceRequest>& subset,
    const std::vector<MidiSourceRequest>& requests) {
    const bool unchanged = subset.size() == requests.size() &&
        std::equal(subset.begin(), subset.end(), requests.begin(),
                   [](const auto& lhs, const auto& rhs) {
                       return lhs.identifier == rhs.identifier &&
                              lhs.name == rhs.name &&
                              lhs.node_ids == rhs.node_ids;
                   });
    if (unchanged) return true;
    std::unordered_set<std::string> identifiers;
    const auto append = [&identifiers](
                            const std::vector<MidiSourceRequest>& values) {
        for (const auto& request : values) {
            if (request.identifier.empty() ||
                request.identifier.size() >
                    safety_limits::kMidiIdentifierBytes) {
                return false;
            }
            identifiers.insert(request.identifier);
        }
        return true;
    };
    if (!append(route_requests_)) return false;
    if (&subset != &control_requests_ && !append(control_requests_)) {
        return false;
    }
    if (&subset != &learn_requests_ && !append(learn_requests_)) {
        return false;
    }
    if (!append(requests) ||
        identifiers.size() > safety_limits::kMidiControlSources) {
        return false;
    }
    subset = requests;
    reconcile_requirements_locked();
    refresh_locked(true);
    return true;
}

bool MidiDeviceRegistry::set_control_required_sources(
    const std::vector<MidiSourceRequest>& requests) {
    std::lock_guard lock(mutex_);
    return set_auxiliary_requirements_locked(control_requests_, requests);
}

bool MidiDeviceRegistry::set_learn_required_sources(
    const std::vector<MidiSourceRequest>& requests) {
    std::lock_guard lock(mutex_);
    return set_auxiliary_requirements_locked(learn_requests_, requests);
}

void MidiDeviceRegistry::clear_control_required_sources() {
    std::lock_guard lock(mutex_);
    control_requests_.clear();
    reconcile_requirements_locked();
}

void MidiDeviceRegistry::clear_learn_required_sources() {
    std::lock_guard lock(mutex_);
    learn_requests_.clear();
    reconcile_requirements_locked();
}

void MidiDeviceRegistry::reconcile_requirements_locked() {
    struct UnionRequest {
        std::string name;
        std::vector<std::string> node_ids;
        bool route{};
        bool binding{};
        bool learn{};
    };
    std::unordered_map<std::string, UnionRequest> requested;
    const auto append = [&requested](
                            const std::vector<MidiSourceRequest>& values,
                            int reason) {
        for (const auto& request : values) {
            if (request.identifier.empty()) continue;
            auto& merged = requested[request.identifier];
            if (merged.name.empty() && !request.name.empty()) {
                merged.name = request.name;
            }
            if (reason == 0) {
                merged.route = true;
                merged.node_ids.insert(merged.node_ids.end(),
                                       request.node_ids.begin(),
                                       request.node_ids.end());
            } else if (reason == 1) {
                merged.binding = true;
            } else {
                merged.learn = true;
            }
        }
    };
    append(route_requests_, 0);
    append(control_requests_, 1);
    append(learn_requests_, 2);

    for (auto iterator = entries_.begin(); iterator != entries_.end();) {
        if (!requested.contains(iterator->first)) {
            close_input(iterator->second);
            iterator->second.handle->set_control_tap_armed(false);
            iterator->second.handle->set_routing_armed(false);
            iterator->second.handle->set_state(MidiSourceState::Missing,
                                               "not_required");
            iterator = entries_.erase(iterator);
        } else {
            ++iterator;
        }
    }

    for (auto& [identifier, request] : requested) {
        auto iterator = entries_.find(identifier);
        if (iterator == entries_.end()) {
            Entry entry;
            entry.handle = std::make_shared<MidiSourceHandle>(identifier,
                                                              request.route);
            iterator = entries_.emplace(identifier, std::move(entry)).first;
        }
        auto& entry = iterator->second;
        entry.requested_name = request.name;
        entry.node_ids = std::move(request.node_ids);
        entry.route_required = request.route;
        entry.binding_required = request.binding;
        entry.learn_required = request.learn;
        entry.handle->set_routing_armed(entry.route_required);
        entry.handle->set_control_tap_armed(
            entry.binding_required || entry.learn_required);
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
        entry.handle->set_control_tap_armed(false);
        entry.handle->set_routing_armed(false);
        entry.handle->set_state(MidiSourceState::Missing, "engine_stopped");
    }
    entries_.clear();
    route_requests_.clear();
    control_requests_.clear();
    learn_requests_.clear();
}

std::shared_ptr<MidiSourceHandle> MidiDeviceRegistry::source_for(
    const std::string& identifier) const {
    std::lock_guard lock(mutex_);
    const auto iterator = entries_.find(identifier);
    return iterator == entries_.end() ? nullptr : iterator->second.handle;
}

std::vector<MidiSourceRequest> MidiDeviceRegistry::required_sources() const {
    std::lock_guard lock(mutex_);
    auto result = route_requests_;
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

std::uint64_t MidiDeviceRegistry::auxiliary_drop_revision() const {
    std::lock_guard lock(mutex_);
    return auxiliary_drop_revision_;
}

std::vector<MidiInputDescriptor> MidiDeviceRegistry::catalog_inputs() const {
    std::lock_guard lock(mutex_);
    return catalog_;
}

std::vector<MidiControlSource> MidiDeviceRegistry::control_sources() const {
    std::lock_guard lock(mutex_);
    std::vector<MidiControlSource> result;
    result.reserve(entries_.size());
    for (const auto& [identifier, entry] : entries_) {
        if (!entry.binding_required && !entry.learn_required) continue;
        result.push_back({identifier, entry.requested_name, entry.handle,
                          entry.binding_required, entry.learn_required});
    }
    std::sort(result.begin(), result.end(), [](const auto& lhs, const auto& rhs) {
        return lhs.identifier < rhs.identifier;
    });
    return result;
}

void MidiDeviceRegistry::discard_control_taps() {
    std::lock_guard lock(mutex_);
    for (auto& [_, entry] : entries_) {
        entry.handle->reset_control_tap();
    }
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
        juce::Array<juce::var> reasons;
        if (entry.route_required) reasons.add("graph_route");
        if (entry.binding_required) reasons.add("enabled_binding");
        if (entry.learn_required) reasons.add("active_learn");
        value->setProperty("reference_reasons", reasons);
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
        value->setProperty(
            "control_tap_overflow_count",
            static_cast<juce::int64>(entry.handle->control_overflow_count()));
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
