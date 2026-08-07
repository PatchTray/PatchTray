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
using engine_detail::safe_call_async_blocking;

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

    PluginHandle plugin;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        if (entry != plugin_cache.end()) {
            plugin = entry->second.plugin;
        }
    }
    if (!plugin || !plugin->instance) {
        push_event(Event{EVENT_ERROR, 1,
                         "get_plugin_params: node not in cache: " + key});
        return;
    }

    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        push_event(Event{EVENT_ERROR, 1,
                         "get_plugin_params: MessageManager is null"});
        return;
    }

    auto descriptors = std::make_shared<juce::Array<ParamDescriptor>>();
    auto discovery_error = std::make_shared<std::string>();
    auto discover = [alive = this->alive, plugin, descriptors, discovery_error] {
        if (!alive->load(std::memory_order_acquire)) return;
        try {
            *descriptors = discoverParameters(plugin->instance.get());
        } catch (const std::exception& error) {
            *discovery_error = error.what();
        } catch (...) {
            *discovery_error = "unknown discovery error";
        }
    };

    bool completed_in_time = true;
    if (message_manager->isThisTheMessageThread()) {
        discover();
    } else {
        auto done = std::make_shared<juce::WaitableEvent>();
        auto completed = std::make_shared<std::atomic<bool>>(false);
        const bool posted = safe_call_async_blocking(
            message_manager, discover, done, completed);
        const bool signaled = posted && done->wait(2000);
        completed_in_time = posted &&
            (signaled || completed->load(std::memory_order_acquire));
    }

    if (!completed_in_time) {
        push_event(Event{EVENT_ERROR, 1,
                         "get_plugin_params: discovery timed out for " + key});
        return;
    }
    if (!discovery_error->empty()) {
        push_event(Event{EVENT_ERROR, 1,
                         "get_plugin_params: " + *discovery_error});
        return;
    }

    bool still_current = false;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        still_current = entry != plugin_cache.end() &&
                        entry->second.plugin == plugin;
        if (still_current) {
            plugin->param_descriptors = *descriptors;
            plugin->last_param_values.assign(
                static_cast<std::size_t>(descriptors->size()), 0.0);
            plugin->meter_parameter_indices.clear();
            plugin->non_meter_parameter_indices.clear();
            plugin->meter_parameter_indices.reserve(
                static_cast<std::size_t>(descriptors->size()));
            plugin->non_meter_parameter_indices.reserve(
                static_cast<std::size_t>(descriptors->size()));
            for (int i = 0; i < descriptors->size(); ++i) {
                const auto& descriptor = descriptors->getReference(i);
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
        }
    }
    if (!still_current) {
        return;
    }

    // Parameter discovery is also the renderer's explicit metadata refresh
    // after a preset load. Re-emit runtime-only MIDI facts here so a graph
    // publication event cannot be lost while React is replacing the canvas.
    push_event(Event{EVENT_PLUGIN_CAPABILITIES, 0,
        plugin_capabilities_json(key, *plugin)});
    push_event(Event{EVENT_PLUGIN_PARAMS, 0,
        serializeParamDescriptors(node_id, *descriptors).toStdString()});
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
