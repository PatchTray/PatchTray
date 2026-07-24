#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "MessageThreadHelpers.h"
#include "JsonUtils.h"
#include "../ParameterDiscovery.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>
namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::safe_call_async;
using engine_detail::safe_call_async_blocking;

namespace {

bool parse_param_id_str(const juce::String& idStr, std::uint32_t& out) {
    if (idStr.isEmpty()) {
        return false;
    }
    try {
        const auto v = std::stoul(idStr.trim().toStdString());
        out = static_cast<std::uint32_t>(v);
        return true;
    } catch (...) {
        return false;
    }
}

}  // namespace

void AudioEngine::Impl::get_plugin_params(const std::string& payload) {
    const auto parsed = juce::JSON::parse(juce::String(payload));
    auto* obj = parsed.getDynamicObject();
    if (obj == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: expected JSON object"});
        return;
    }
    const auto node_id = obj->getProperty("node_id").toString();
    if (node_id.isEmpty()) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: missing node_id"});
        return;
    }
    const auto key = node_id.toStdString();

    juce::AudioPluginInstance* plugin = nullptr;
    PluginCacheEntry* entry = nullptr;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        auto it = plugin_cache.find(key);
        if (it == plugin_cache.end()) {
            push_event(Event{EVENT_ERROR, 1, "get_plugin_params: node not in cache: " + key});
            return;
        }
        entry = &it->second;
        plugin = it->second.instance.get();
    }
    if (plugin == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: plugin instance is null: " + key});
        return;
    }

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: MessageManager is null"});
        return;
    }

    // Marshal discovery to the message thread (getParameterInfo etc. are
    // UI-thread & connected APIs). Use the blocking-safe wrapper so the
    // control thread waits for the result before emitting the event.
    auto descriptors = std::make_shared<juce::Array<ParamDescriptor>>();
    auto done = std::make_shared<juce::WaitableEvent>();
    auto completed = std::make_shared<std::atomic<bool>>(false);
    auto plugin_raw = plugin;

    safe_call_async_blocking(mm, [alive = this->alive, plugin_raw, descriptors] {
        if (!*alive) return;
        *descriptors = discoverParameters(plugin_raw);
    }, done, completed);

    const bool signaled = done->wait(2000);
    if (!signaled && !completed->load(std::memory_order_acquire)) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: discovery timed out for " + key});
        return;
    }

    // Cache descriptors + initialize lastParamValues for the polling fallback.
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        auto it = plugin_cache.find(key);
        if (it != plugin_cache.end()) {
            it->second.paramDescriptors = *descriptors;
            it->second.lastParamValues.assign(static_cast<std::size_t>(descriptors->size()), 0.0);
            // Seed lastParamValues with current values so the first poll
            // doesn't emit a change event for every parameter.
            for (int i = 0; i < descriptors->size(); ++i) {
                it->second.lastParamValues[static_cast<std::size_t>(i)] = (*descriptors)[i].currentValueNormalized;
            }
        }
    }

    push_event(Event{EVENT_PLUGIN_PARAMS, 0, serializeParamDescriptors(node_id, *descriptors).toStdString()});
}

void AudioEngine::Impl::set_param(const std::string& payload) {
    const auto parsed = juce::JSON::parse(juce::String(payload));
    auto* obj = parsed.getDynamicObject();
    if (obj == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "set_param: expected JSON object"});
        return;
    }
    const auto node_id = obj->getProperty("node_id").toString();
    const auto param_id_var = obj->getProperty("param_id");
    const auto value_var = obj->getProperty("value_norm");
    if (node_id.isEmpty() || param_id_var.isVoid() || value_var.isVoid()) {
        push_event(Event{EVENT_ERROR, 1, "set_param: missing node_id/param_id/value_norm"});
        return;
    }
    const auto param_id = static_cast<std::uint32_t>(static_cast<int>(param_id_var));
    const double value_norm = static_cast<double>(value_var);
    const auto key = node_id.toStdString();

    bool plugin_exists = false;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        auto it = plugin_cache.find(key);
        if (it == plugin_cache.end()) {
            push_event(Event{EVENT_ERROR, 1, "set_param: node not in cache: " + key});
            return;
        }
        plugin_exists = it->second.instance != nullptr;
    }
    if (!plugin_exists) {
        push_event(Event{EVENT_ERROR, 1, "set_param: plugin instance is null: " + key});
        return;
    }

    // Marshal setParamNormalized to the message thread. JUCE's VST3 wrapper
    // asserts message-thread execution for setParamNormalized.
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr) {
        safe_call_async(mm, [alive = this->alive, this, key, param_id, value_norm] {
            if (!*alive) return;
            std::lock_guard<std::mutex> lock(plugin_mutex);
            auto it = plugin_cache.find(key);
            if (it == plugin_cache.end() || it->second.instance == nullptr) {
                return;
            }
            auto* plugin = it->second.instance.get();
            auto& params = plugin->getParameters();
            // Find the parameter by VST3 id (via HostedAudioProcessorParameter)
            // or by index fallback.
            for (int i = 0; i < params.size(); ++i) {
                auto* p = params[i];
                if (p == nullptr) continue;
                if (auto* hosted = dynamic_cast<juce::HostedAudioProcessorParameter*>(p)) {
                    std::uint32_t parsed = 0;
                    if (parse_param_id_str(hosted->getParameterID(), parsed) && parsed == param_id) {
                        p->setValue(static_cast<float>(value_norm));
                        return;
                    }
                }
            }
            // Fallback: if param_id is a valid index, use it directly.
            if (param_id < static_cast<std::uint32_t>(params.size())) {
                params[static_cast<int>(param_id)]->setValue(static_cast<float>(value_norm));
            }
        });
    }

    push_event(Event{EVENT_ACK, 0, "set_param applied"});
}

void AudioEngine::Impl::poll_plugin_parameters() {
    if (graph_capture_pending.load(std::memory_order_acquire)) {
        return;
    }

    // Snapshot under lock, then release before posting to the message thread.
    // Descriptors are copied so the lambda never holds pointers into cache
    // that set_graph may relocate. lastValues is written back under the lock.
    struct PollEntry {
        std::string node_id;
        juce::AudioPluginInstance* plugin = nullptr;
        juce::Array<ParamDescriptor> descriptors;
        std::vector<double> lastValuesSnapshot;
    };
    std::vector<PollEntry> entries;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        entries.reserve(plugin_cache.size());
        for (auto& kv : plugin_cache) {
            if (kv.second.instance != nullptr && !kv.second.paramDescriptors.isEmpty()) {
                PollEntry e;
                e.node_id = kv.first;
                e.plugin = kv.second.instance.get();
                e.descriptors = kv.second.paramDescriptors;
                e.lastValuesSnapshot = kv.second.lastParamValues;
                entries.push_back(std::move(e));
            }
        }
    }
    if (entries.empty()) {
        return;
    }

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        return;
    }

    const auto poll_gen = param_poll_generation.fetch_add(1, std::memory_order_acq_rel) + 1;

    // Fire-and-forget: control thread must not wait. Capture entries by value
    // (no stack refs). Generation + graph_capture_pending drop superseded work.
    safe_call_async(mm, [alive = this->alive, this, poll_gen, entries = std::move(entries)]() mutable {
        if (!*alive) return;
        if (param_poll_generation.load(std::memory_order_acquire) != poll_gen) return;
        if (graph_capture_pending.load(std::memory_order_acquire)) return;

        for (auto& e : entries) {
            if (e.plugin == nullptr) continue;

            auto& params = e.plugin->getParameters();
            juce::String meters;
            meters << "{\"node_id\":\"" << juce::String(e.node_id) << "\",\"meters\":[";
            bool first_meter = true;
            juce::StringArray changed;

            for (int i = 0; i < e.descriptors.size() && i < static_cast<int>(params.size()); ++i) {
                const auto& d = e.descriptors.getReference(i);
                auto* p = params[i];
                if (p == nullptr) continue;
                const double current = static_cast<double>(p->getValue());

                if (d.widgetType == WidgetType::Meter) {
                    if (!first_meter) meters << ",";
                    first_meter = false;
                    meters << "{\"param_id\":" << static_cast<juce::int64>(d.id)
                           << ",\"value_norm\":" << juce::String(current, 6)
                           << ",\"plain\":\"" << p->getText(static_cast<float>(current), 1024).replace("\"", "\\\"")
                           << "\"}";
                }

                if (i < static_cast<int>(e.lastValuesSnapshot.size())) {
                    const double prev = e.lastValuesSnapshot[static_cast<std::size_t>(i)];
                    if (std::abs(current - prev) > 1e-6) {
                        e.lastValuesSnapshot[static_cast<std::size_t>(i)] = current;
                        juce::String c;
                        c << "{\"node_id\":\"" << juce::String(e.node_id)
                          << "\",\"param_id\":" << static_cast<juce::int64>(d.id)
                          << ",\"value_norm\":" << juce::String(current, 6)
                          << ",\"plain\":\"" << p->getText(static_cast<float>(current), 1024).replace("\"", "\\\"")
                          << "\"}";
                        changed.add(c);
                    }
                }
            }
            meters << "]}";

            // Write lastValues back under the cache lock (control thread may mutate cache).
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                auto it = plugin_cache.find(e.node_id);
                if (it != plugin_cache.end()) {
                    auto& stored = it->second.lastParamValues;
                    if (stored.size() < e.lastValuesSnapshot.size()) {
                        stored.resize(e.lastValuesSnapshot.size(), 0.0);
                    }
                    for (std::size_t i = 0; i < e.lastValuesSnapshot.size() && i < stored.size(); ++i) {
                        stored[i] = e.lastValuesSnapshot[i];
                    }
                }
            }

            if (!*alive) return;
            if (param_poll_generation.load(std::memory_order_acquire) != poll_gen) return;
            if (graph_capture_pending.load(std::memory_order_acquire)) return;

            if (meters.isNotEmpty()) {
                push_event(Event{EVENT_METER_UPDATE, 0, meters.toStdString()});
            }
            for (const auto& c : changed) {
                push_event(Event{EVENT_PARAMETER_CHANGED, 0, c.toStdString()});
            }
        }
    });
}

}  // namespace patchtray
