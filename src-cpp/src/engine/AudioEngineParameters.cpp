#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "JsonUtils.h"
#include "MessageThreadHelpers.h"
#include "../ParameterDiscovery.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <memory>
#include <limits>
#include <mutex>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray {

using engine_detail::safe_call_async;

namespace {

bool parse_param_id_str(const juce::String& id_string, std::uint32_t& output) {
    if (id_string.isEmpty()) return false;
    try {
        const auto value = std::stoul(id_string.trim().toStdString());
        if (value > std::numeric_limits<std::uint32_t>::max()) return false;
        output = static_cast<std::uint32_t>(value);
        return true;
    } catch (...) {
        return false;
    }
}

juce::var make_object() {
    return juce::var(new juce::DynamicObject());
}

// EVENT_PLUGIN_PARAM_DISCOVERY payload: exactly a JSON object with node_id and
// status; an optional error string is present only on failures. There is no
// partial catalog and no progress percentage.
std::string discovery_status_json(const juce::String& node_id,
                                  const char* status,
                                  const std::string& error = {}) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", node_id);
    object->setProperty("status", juce::String(status));
    if (!error.empty()) {
        object->setProperty("error", juce::String::fromUTF8(
            error.data(), static_cast<int>(error.size())));
    }
    return json_to_string(root);
}

struct SelectedParameter {
    int index{};
    std::uint32_t id{};
    bool meter{};
    double previous{};
};

struct PollEntry {
    std::string node_id;
    PluginHandle plugin;
    std::vector<SelectedParameter> selected;
};

struct ChangedParameter {
    int index{};
    double value{};
    bool meter{};
    std::uint32_t id{};
    juce::String plain;
};

struct PollFlagReset {
    std::atomic<bool>& flag;
    ~PollFlagReset() { flag.store(false, std::memory_order_release); }
};

std::string parameter_change_json(const std::string& node_id,
                                  const ChangedParameter& change) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", juce::String::fromUTF8(
        node_id.data(), static_cast<int>(node_id.size())));
    object->setProperty("param_id", static_cast<juce::int64>(change.id));
    object->setProperty("value_norm", change.value);
    object->setProperty("plain", change.plain);
    return json_to_string(root);
}

std::string meter_change_json(const std::string& node_id,
                              const std::vector<ChangedParameter>& changes) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", juce::String::fromUTF8(
        node_id.data(), static_cast<int>(node_id.size())));
    juce::Array<juce::var> meters;
    for (const auto& change : changes) {
        if (!change.meter) continue;
        auto meter = make_object();
        auto* meter_object = meter.getDynamicObject();
        meter_object->setProperty("param_id", static_cast<juce::int64>(change.id));
        meter_object->setProperty("value_norm", change.value);
        meter_object->setProperty("plain", change.plain);
        meters.add(std::move(meter));
    }
    object->setProperty("meters", juce::var(std::move(meters)));
    return json_to_string(root);
}

std::string plugin_capabilities_json(const std::string& node_id,
                                     const HostedPlugin& plugin) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", juce::String::fromUTF8(
        node_id.data(), static_cast<int>(node_id.size())));
    object->setProperty("accepts_midi", plugin.accepts_midi);
    object->setProperty("produces_midi", plugin.produces_midi);
    object->setProperty("is_midi_effect", plugin.is_midi_effect);
    object->setProperty("supports_mpe", plugin.supports_mpe);
    object->setProperty("audio_inputs", plugin.instance != nullptr
                                            ? plugin.instance->getTotalNumInputChannels()
                                            : plugin.num_inputs);
    object->setProperty("audio_outputs", plugin.instance != nullptr
                                             ? plugin.instance->getTotalNumOutputChannels()
                                             : plugin.num_outputs);
    return json_to_string(root);
}

}  // namespace

bool AudioEngine::Impl::publish_plugin_param_invalidation_locked(
    const juce::String& node_id, const PluginHandle& stale_plugin) {
    if (stale_plugin && stale_plugin->parameter_invalidation_emitted) {
        return false;
    }

    const auto key = node_id.toStdString();
    const auto current_entry = plugin_cache.find(key);
    const auto current = current_entry == plugin_cache.end()
                             ? PluginHandle{}
                             : current_entry->second.plugin;
    if (stale_plugin && current && current != stale_plugin) {
        const auto current_job = param_discovery_jobs.find(key);
        const bool replacement_discovery_active =
            current_job != param_discovery_jobs.end() &&
            !current_job->second->cancelled() &&
            current_job->second->plugin_handle() == current;
        // A completed replacement catalog owns the newer lifecycle. A late
        // terminal callback for the old handle must not clear fresh metadata.
        if (current->parameter_catalog_ready) {
            stale_plugin->parameter_invalidation_emitted = true;
            return false;
        }
        // Do not publish behind a replacement job that is already active,
        // but also do not consume the old handle's one-shot invalidation. The
        // authoritative replacement helper may still need to cancel that job
        // and clear the old catalog before it starts the canonical request.
        if (replacement_discovery_active) return false;
    }

    // Callers hold plugin_mutex through the queue insertion. This serializes
    // invalidation before any replacement job registration or final params
    // emission (the established lock order is plugin_mutex -> evt_mutex).
    const bool queued = push_event(Event{
        EVENT_PLUGIN_PARAM_DISCOVERY, 0,
        discovery_status_json(node_id, "invalidated")});
    // Queue pressure must not consume the old handle's one-shot marker: a
    // later stale callback or replacement pass can retry the authoritative
    // invalidation instead of treating a dropped event as delivered.
    if (queued && stale_plugin) {
        stale_plugin->parameter_invalidation_emitted = true;
    }
    return queued;
}

bool AudioEngine::Impl::publish_plugin_param_invalidation(
    const juce::String& node_id, const PluginHandle& stale_plugin) {
    std::lock_guard<std::mutex> lock(plugin_mutex);
    return publish_plugin_param_invalidation_locked(node_id, stale_plugin);
}

void AudioEngine::Impl::get_plugin_params(const std::string& payload) {
    const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
        payload.data(), static_cast<int>(payload.size())));
    auto* object = parsed.getDynamicObject();
    if (object == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: expected JSON object"});
        return;
    }
    const auto node_id_value = object->getProperty("node_id");
    if (!node_id_value.isString() || node_id_value.toString().isEmpty()) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: missing node_id"});
        return;
    }
    const auto node_id = node_id_value.toString();
    const auto key = node_id.toStdString();

    // Optional "hydrate_param_ids" array: validated, deduped, malformed
    // entries ignored. These IDs get expensive detail work on later requests
    // even though they were not part of the curated top-N.
    const auto hydrate_ids =
        parseHydrateParamIds(object->getProperty("hydrate_param_ids"));

    // Shared terminal emission: capabilities always precede params.
    const auto emit_params = [this, node_id, key](
                                 const PluginHandle& current,
                                 const juce::Array<ParamDescriptor>& descriptors) {
        // Build payloads before taking plugin_mutex: capability getters may
        // touch the hosted instance, while the mutex is reserved strictly for
        // ownership/identity serialization.
        auto capabilities = plugin_capabilities_json(key, *current);
        auto parameters =
            serializeParamDescriptors(node_id, descriptors).toStdString();
        // Keep the final exact-handle check and both authoritative emissions
        // in one plugin-mutex section. A reload/replacement can otherwise
        // land after commit but before push_event and enqueue stale metadata
        // after the replacement's invalidation event.
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        if (entry == plugin_cache.end() || entry->second.plugin != current) {
            return false;
        }
        push_event(Event{EVENT_PLUGIN_CAPABILITIES, 0,
                         std::move(capabilities)});
        push_event(Event{EVENT_PLUGIN_PARAMS, 0,
                         std::move(parameters)});
        return true;
    };

    // ONE coherent plugin_mutex critical section decides everything a request
    // needs before any message-thread work: the exact plugin handle, the
    // in-flight job coalescing, the current parameter_catalog_ready flag, and
    // the cached descriptor snapshot. A job commit runs under the same mutex
    // and erases its registry entry atomically with the commit, so the flag
    // read here can never be stale relative to the registry: a request can
    // never observe "no job + catalog not ready" right after a commit, and a
    // second full catalog job is never started for a just-committed catalog.
    PluginHandle plugin;
    bool immediate = false;
    bool hydration_mode = false;
    juce::Array<ParamDescriptor> cached_descriptors;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        if (entry != plugin_cache.end() && entry->second.plugin != nullptr &&
            entry->second.plugin->instance != nullptr) {
            plugin = entry->second.plugin;
            // Coalesce with any in-flight job for this node. One job per
            // plugin node supports both the initial catalog mode and cached
            // hydration mode; concurrent requests append their hydrate IDs
            // and receive the result when that job commits (late IDs are
            // never lost).
            const auto existing = param_discovery_jobs.find(key);
            if (existing != param_discovery_jobs.end()) {
                auto& job = existing->second;
                if (!job->cancelled() && job->plugin_handle() == plugin) {
                    job->appendHydrateIds(hydrate_ids);
                    return;  // coalesced: no second discovering event, no new job
                }
                // Stale job (the plugin was replaced since it was posted):
                // cancel it and start a fresh job for the current handle. Its
                // queued cancellation is silent, so emit invalidation here
                // before the replacement job's discovering status.
                const auto stale_plugin = job->plugin_handle();
                job->cancel();
                param_discovery_jobs.erase(existing);
                publish_plugin_param_invalidation_locked(node_id,
                                                          stale_plugin);
            }
            const bool catalog_ready = plugin->parameter_catalog_ready;
            if (catalog_ready && hydrate_ids.empty()) {
                // Cached catalog and nothing to hydrate: emit the cached
                // payload immediately, without any message-thread round trip
                // or rediscovery. The snapshot is taken atomically with the
                // decision above.
                immediate = true;
                cached_descriptors = plugin->param_descriptors;
            } else if (catalog_ready) {
                // Hydration-mode job against the current cached catalog; the
                // snapshot is taken atomically with the decision above.
                hydration_mode = true;
                cached_descriptors = plugin->param_descriptors;
            }
        }
    }
    if (plugin == nullptr) {
        // Valid node_id but no hosted plugin: a typed discovery error lets
        // the frontend clear pending coordinator state and offer retry. The
        // generic EVENT_ERROR is kept for existing consumers.
        const auto error = "get_plugin_params: node not in cache: " + key;
        push_event(Event{EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                         discovery_status_json(node_id, "error", error)});
        push_event(Event{EVENT_ERROR, 1, error});
        return;
    }
    if (immediate) {
        if (!emit_params(plugin, cached_descriptors)) {
            publish_plugin_param_invalidation(node_id, plugin);
        }
        return;
    }

    // Asynchronous job path: get_plugin_params returns immediately and the
    // job's cooperative slices run on the JUCE message thread. No blocking
    // wait and no timeout here.
    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        push_event(Event{EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                         discovery_status_json(
                             node_id, "error",
                             "get_plugin_params: MessageManager is null")});
        return;
    }

    const auto alive = this->alive;
    const auto is_current = [alive, this, key, plugin]() {
        if (!alive->load(std::memory_order_acquire)) return false;
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        return entry != plugin_cache.end() && entry->second.plugin == plugin;
    };
    const auto commit =
        [alive, this, key, plugin, emit_params](
            ParameterDiscoveryJob* self,
            const juce::Array<ParamDescriptor>& descriptors,
            const std::vector<std::uint32_t>& hydrated_ids,
            bool catalog_mode, bool* deferred) {
            *deferred = false;
            if (!alive->load(std::memory_order_acquire)) return false;
            bool still_current = false;
            {
                // ONE atomic plugin_mutex critical section covers the
                // pending-ID deferral check, the exact node_id + PluginHandle
                // identity check, the commit, and the registry erase. A
                // coalesced request's appendHydrateIds runs under this same
                // mutex (lock order plugin_mutex -> job ids_mutex), so a late
                // ID can never fall between the deferral drain and the erase:
                // it is either drained here (commit defers) or appended after
                // the erase (the request starts a fresh job).
                std::lock_guard<std::mutex> lock(plugin_mutex);
                if (self->deferCommitForPendingIds()) {
                    // Late ids arrived: keep the job registered and resume
                    // hydration; the commit is retried on the next turn.
                    *deferred = true;
                    return false;
                }
                const auto entry = plugin_cache.find(key);
                still_current = entry != plugin_cache.end() &&
                                entry->second.plugin == plugin;
                if (still_current) {
                    if (catalog_mode) {
                        plugin->param_descriptors = descriptors;
                        plugin->last_param_values.assign(
                            static_cast<std::size_t>(descriptors.size()), 0.0);
                        plugin->meter_parameter_indices.clear();
                        plugin->non_meter_parameter_indices.clear();
                        plugin->meter_parameter_indices.reserve(
                            static_cast<std::size_t>(descriptors.size()));
                        plugin->non_meter_parameter_indices.reserve(
                            static_cast<std::size_t>(descriptors.size()));
                        for (int i = 0; i < descriptors.size(); ++i) {
                            const auto& descriptor = descriptors.getReference(i);
                            plugin->last_param_values[static_cast<std::size_t>(i)] =
                                descriptor.currentValueNormalized;
                            if (descriptor.widgetType == WidgetType::Meter) {
                                plugin->meter_parameter_indices.push_back(i);
                            } else {
                                plugin->non_meter_parameter_indices.push_back(i);
                            }
                        }
                        plugin->meter_poll_cursor = 0;
                        plugin->non_meter_poll_cursor = 0;
                        plugin->parameter_catalog_ready = true;
                    } else {
                        // Cached catalog: swap the enriched copy back and
                        // refresh the poll baseline for exactly the
                        // descriptors hydrated in this job.
                        plugin->param_descriptors = descriptors;
                        for (const auto id : hydrated_ids) {
                            for (int i = 0; i < descriptors.size(); ++i) {
                                if (descriptors.getReference(i).id == id) {
                                    if (static_cast<std::size_t>(i) <
                                        plugin->last_param_values.size()) {
                                        plugin->last_param_values[
                                            static_cast<std::size_t>(i)] =
                                            descriptors.getReference(i).currentValueNormalized;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
                const auto it = param_discovery_jobs.find(key);
                if (it != param_discovery_jobs.end() &&
                    it->second.get() == self) {
                    param_discovery_jobs.erase(it);
                }
            }
            if (!still_current) return false;
            return emit_params(plugin, descriptors);
        };
    const auto on_finished = [alive, this, key](ParameterDiscoveryJob* self) {
        if (!alive->load(std::memory_order_acquire)) return;
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto it = param_discovery_jobs.find(key);
        if (it != param_discovery_jobs.end() && it->second.get() == self) {
            param_discovery_jobs.erase(it);
        }
    };
    const auto on_error = [alive, this, node_id, key, plugin](
                              const std::string& error) {
        if (!alive->load(std::memory_order_acquire)) return;
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        if (entry == plugin_cache.end() || entry->second.plugin != plugin) {
            // A controller/plugin failure can race replacement after the
            // slice's initial identity check. Do not attach the old job's
            // error to the replacement node; release the old lifecycle
            // through the same ordered invalidation path instead.
            publish_plugin_param_invalidation_locked(node_id, plugin);
            return;
        }
        push_event(Event{EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                         discovery_status_json(node_id, "error", error)});
    };
    const auto on_invalidated = [alive, this, node_id, plugin]() {
        if (!alive->load(std::memory_order_acquire)) return;
        publish_plugin_param_invalidation(node_id, plugin);
    };

    auto job = std::make_shared<ParameterDiscoveryJob>(
        key, plugin, plugin->instance.get(),
        hydration_mode ? ParameterDiscoveryJob::Mode::HydrateCached
                       : ParameterDiscoveryJob::Mode::Catalog,
        hydrate_ids, std::move(cached_descriptors),
        ParameterDiscoveryJob::Callbacks{std::move(is_current),
                                         std::move(commit),
                                         std::move(on_finished),
                                         std::move(on_error),
                                         std::move(on_invalidated)});
    bool registered = false;
    bool coalesced = false;
    {
        // Revalidate the exact handle and registry after allocating the job.
        // Reload runs on the message thread while GET_PARAMS is accepted on
        // the control thread, so the earlier snapshot cannot authorize this
        // insertion by itself.
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto current_entry = plugin_cache.find(key);
        if (current_entry == plugin_cache.end() ||
            current_entry->second.plugin != plugin) {
            publish_plugin_param_invalidation_locked(node_id, plugin);
        } else {
            const auto existing = param_discovery_jobs.find(key);
            if (existing != param_discovery_jobs.end()) {
                auto& current_job = existing->second;
                if (!current_job->cancelled() &&
                    current_job->plugin_handle() == plugin) {
                    current_job->appendHydrateIds(hydrate_ids);
                    coalesced = true;
                } else {
                    const auto stale_plugin = current_job->plugin_handle();
                    current_job->cancel();
                    param_discovery_jobs.erase(existing);
                    publish_plugin_param_invalidation_locked(node_id,
                                                              stale_plugin);
                }
            }
            if (!coalesced) {
                registered = param_discovery_jobs.emplace(key, job).second;
                if (registered) {
                    // Publish acceptance while replacement/cancellation is
                    // excluded. A reload can now only enqueue invalidated
                    // after discovering, never strand the frontend with an
                    // invalidated -> discovering sequence for a cancelled job.
                    push_event(Event{
                        EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                        discovery_status_json(node_id, "discovering")});
                }
            }
        }
    }
    if (coalesced || !registered) return;
    job->start();
}

void AudioEngine::Impl::refresh_plugin_params_after_replacement(
    const juce::String& node_id, const PluginHandle& replaced_plugin) {
    const auto key = node_id.toStdString();
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto existing = param_discovery_jobs.find(key);
        if (existing != param_discovery_jobs.end()) {
            existing->second->cancel();
            param_discovery_jobs.erase(existing);
        }
        // Queue the old-handle invalidation while registration/commit is
        // excluded. Any concurrent GET_PARAMS job for the replacement must
        // therefore publish discovering/params after this event.
        publish_plugin_param_invalidation_locked(node_id, replaced_plugin);
    }

    auto request = make_object();
    request.getDynamicObject()->setProperty("node_id", node_id);
    get_plugin_params(json_to_string(request));
}

void AudioEngine::Impl::set_param(const std::string& payload) {
    const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
        payload.data(), static_cast<int>(payload.size())));
    auto* object = parsed.getDynamicObject();
    if (object == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "set_param: expected JSON object"});
        return;
    }
    const auto node_value = object->getProperty("node_id");
    const auto id_value = object->getProperty("param_id");
    const auto normalized_value = object->getProperty("value_norm");
    if (!node_value.isString() || node_value.toString().isEmpty() ||
        !(id_value.isInt() || id_value.isInt64()) ||
        !(normalized_value.isInt() || normalized_value.isInt64() ||
          normalized_value.isDouble())) {
        push_event(Event{EVENT_ERROR, 1,
                         "set_param: missing or invalid node_id/param_id/value_norm"});
        return;
    }
    const auto id_number = static_cast<juce::int64>(id_value);
    const double value = static_cast<double>(normalized_value);
    if (id_number < 0 || id_number > std::numeric_limits<std::uint32_t>::max() ||
        !std::isfinite(value) || value < 0.0 || value > 1.0) {
        push_event(Event{EVENT_ERROR, 1,
                         "set_param: param_id/value_norm is out of range"});
        return;
    }

    const auto key = node_value.toString().toStdString();
    const auto param_id = static_cast<std::uint32_t>(id_number);
    PluginHandle plugin;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        if (entry != plugin_cache.end()) plugin = entry->second.plugin;
    }
    if (!plugin || !plugin->instance) {
        push_event(Event{EVENT_ERROR, 1,
                         "set_param: node not in cache: " + key});
        return;
    }

    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        push_event(Event{EVENT_ERROR, 1,
                         "set_param: MessageManager is null"});
        return;
    }

    auto apply = [alive = this->alive, this, key, plugin, param_id, value] {
        if (!alive->load(std::memory_order_acquire)) return;
        bool applied = false;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            const auto current = plugin_cache.find(key);
            if (current == plugin_cache.end() || current->second.plugin != plugin ||
                !plugin->instance) {
                return;
            }
            auto& parameters = plugin->instance->getParameters();
            for (auto* parameter : parameters) {
                if (parameter == nullptr) continue;
                if (auto* hosted =
                        dynamic_cast<juce::HostedAudioProcessorParameter*>(parameter)) {
                    std::uint32_t parsed_id = 0;
                    if (parse_param_id_str(hosted->getParameterID(), parsed_id) &&
                        parsed_id == param_id) {
                        parameter->setValue(static_cast<float>(value));
                        applied = true;
                        break;
                    }
                }
            }
            if (!applied && param_id < static_cast<std::uint32_t>(parameters.size()) &&
                parameters[static_cast<int>(param_id)] != nullptr) {
                parameters[static_cast<int>(param_id)]->setValue(
                    static_cast<float>(value));
                applied = true;
            }
        }
        if (applied) {
            push_event(Event{EVENT_ACK, 0, "set_param applied"});
        } else {
            push_event(Event{EVENT_ERROR, 1, "set_param: parameter not found"});
        }
    };

    if (message_manager->isThisTheMessageThread()) {
        apply();
    } else {
        if (!safe_call_async(message_manager, std::move(apply))) {
            push_event(Event{EVENT_ERROR, 1,
                             "set_param: failed to post to the message thread"});
        }
    }
}

void AudioEngine::Impl::poll_plugin_parameters() {
    if (graph_capture_pending.load(std::memory_order_acquire)) return;
    bool expected = false;
    if (!param_poll_pending.compare_exchange_strong(
            expected, true, std::memory_order_acq_rel)) {
        return;
    }

    std::vector<PollEntry> entries;
    try {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        std::vector<std::pair<std::string, PluginHandle>> plugins;
        plugins.reserve(plugin_cache.size());
        for (const auto& [node_id, entry] : plugin_cache) {
            if (entry.plugin && entry.plugin->instance) {
                plugins.emplace_back(node_id, entry.plugin);
            }
        }
        std::sort(plugins.begin(), plugins.end(),
            [](const auto& left, const auto& right) { return left.first < right.first; });
        if (plugins.empty()) {
            param_poll_pending.store(false, std::memory_order_release);
            return;
        }

        const auto start = param_poll_plugin_cursor % plugins.size();
        entries.reserve(plugins.size());
        for (std::size_t offset = 0; offset < plugins.size(); ++offset) {
            auto& [node_id, plugin] = plugins[(start + offset) % plugins.size()];
            entries.push_back(PollEntry{node_id, plugin, {}});
        }
        param_poll_plugin_cursor = (start + 1) % plugins.size();

        std::size_t budget = safety_limits::kParameterPollBudget;
        auto select_group = [&](bool meters) {
            std::vector<std::size_t> taken(entries.size(), 0);
            bool progressed = true;
            while (budget > 0 && progressed) {
                progressed = false;
                for (std::size_t i = 0; i < entries.size() && budget > 0; ++i) {
                    auto& plugin = entries[i].plugin;
                    if (!meters && !plugin->editor_open.load(std::memory_order_acquire)) {
                        continue;
                    }
                    auto& indices = meters ? plugin->meter_parameter_indices
                                           : plugin->non_meter_parameter_indices;
                    if (taken[i] >= indices.size() || indices.empty()) continue;
                    auto& cursor = meters ? plugin->meter_poll_cursor
                                          : plugin->non_meter_poll_cursor;
                    const int index = indices[cursor % indices.size()];
                    cursor = (cursor + 1) % indices.size();
                    ++taken[i];
                    if (index < 0 || index >= plugin->param_descriptors.size()) continue;
                    const auto& descriptor =
                        plugin->param_descriptors.getReference(index);
                    const auto previous =
                        static_cast<std::size_t>(index) < plugin->last_param_values.size()
                            ? plugin->last_param_values[static_cast<std::size_t>(index)]
                            : descriptor.currentValueNormalized;
                    entries[i].selected.push_back(SelectedParameter{
                        index, descriptor.id, meters, previous});
                    --budget;
                    progressed = true;
                }
            }
        };
        select_group(true);
        select_group(false);
    } catch (...) {
        param_poll_pending.store(false, std::memory_order_release);
        throw;
    }

    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        param_poll_pending.store(false, std::memory_order_release);
        return;
    }
    const auto poll_generation =
        param_poll_generation.fetch_add(1, std::memory_order_acq_rel) + 1;

    auto poll = [alive = this->alive, this, poll_generation,
                 entries = std::move(entries)]() mutable {
        PollFlagReset reset{param_poll_pending};
        if (!alive->load(std::memory_order_acquire)) return;
        if (param_poll_generation.load(std::memory_order_acquire) != poll_generation ||
            graph_capture_pending.load(std::memory_order_acquire)) {
            return;
        }

        for (auto& entry : entries) {
            if (!entry.plugin || !entry.plugin->instance) continue;

            const int latency = std::max(
                0, entry.plugin->instance->getLatencySamples());
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                const auto current = plugin_cache.find(entry.node_id);
                if (current != plugin_cache.end() &&
                    current->second.plugin == entry.plugin &&
                    param_poll_generation.load(std::memory_order_acquire) == poll_generation) {
                    const int previous = entry.plugin->latency_samples.exchange(
                        latency, std::memory_order_acq_rel);
                    if (previous != latency) {
                        latency_dirty.store(true, std::memory_order_release);
                    }
                }
            }

            std::vector<ChangedParameter> changed;
            changed.reserve(entry.selected.size());
            auto& parameters = entry.plugin->instance->getParameters();
            for (const auto& selected : entry.selected) {
                if (selected.index < 0 || selected.index >= parameters.size()) continue;
                auto* parameter = parameters[selected.index];
                if (parameter == nullptr) continue;
                const double current = static_cast<double>(parameter->getValue());
                if (!std::isfinite(current) ||
                    (std::isfinite(selected.previous) &&
                     std::abs(current - selected.previous) <= 1.0e-6)) {
                    continue;
                }
                changed.push_back(ChangedParameter{
                    selected.index, current, selected.meter, selected.id,
                    parameter->getText(static_cast<float>(current), 1024)});
            }
            if (changed.empty()) continue;

            std::vector<ChangedParameter> meter_changes;
            meter_changes.reserve(changed.size());
            for (const auto& change : changed) {
                if (change.meter) meter_changes.push_back(change);
            }
            const auto meter_payload = meter_changes.empty()
                ? std::string{} : meter_change_json(entry.node_id, meter_changes);

            std::lock_guard<std::mutex> lock(plugin_mutex);
            const auto current = plugin_cache.find(entry.node_id);
            if (current == plugin_cache.end() || current->second.plugin != entry.plugin ||
                param_poll_generation.load(std::memory_order_acquire) != poll_generation ||
                graph_capture_pending.load(std::memory_order_acquire)) {
                continue;
            }

            if (!meter_changes.empty() && push_event(
                    Event{EVENT_METER_UPDATE, 0, meter_payload})) {
                for (const auto& change : meter_changes) {
                    if (change.index >= 0 &&
                        static_cast<std::size_t>(change.index) <
                            entry.plugin->last_param_values.size()) {
                        entry.plugin->last_param_values[
                            static_cast<std::size_t>(change.index)] = change.value;
                    }
                }
            }
            for (const auto& change : changed) {
                if (change.meter) continue;
                if (push_event(Event{EVENT_PARAMETER_CHANGED, 0,
                        parameter_change_json(entry.node_id, change)}) &&
                    change.index >= 0 &&
                    static_cast<std::size_t>(change.index) <
                        entry.plugin->last_param_values.size()) {
                    entry.plugin->last_param_values[
                        static_cast<std::size_t>(change.index)] = change.value;
                }
            }
        }
    };

    try {
        if (message_manager->isThisTheMessageThread()) {
            poll();
        } else {
            if (!safe_call_async(message_manager, std::move(poll))) {
                param_poll_pending.store(false, std::memory_order_release);
            }
        }
    } catch (...) {
        param_poll_pending.store(false, std::memory_order_release);
        throw;
    }
}

}  // namespace patchtray
