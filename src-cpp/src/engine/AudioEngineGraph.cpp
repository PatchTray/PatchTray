#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "MessageThreadHelpers.h"
#include "JsonUtils.h"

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
using engine_detail::dbg_logf;
using engine_detail::safe_call_async_blocking;

std::unique_ptr<juce::AudioPluginInstance> AudioEngine::Impl::create_plugin_instance(const juce::String& path,
                                                                  int num_inputs,
                                                                  int num_outputs,
                                                                  double sr,
                                                                  int bs,
                                                                  juce::String& error) {
    juce::OwnedArray<juce::PluginDescription> descriptions;
    for (auto* format : plugin_format_manager.getFormats()) {
        if (format != nullptr) {
            format->findAllTypesForFile(descriptions, path);
        }
    }
    if (descriptions.isEmpty()) {
        error = "No VST3 plugin found at path";
        return nullptr;
    }

    auto plugin = plugin_format_manager.createPluginInstance(*descriptions[0], sr, bs, error);
    if (plugin != nullptr) {
        const int ins = std::max(1, num_inputs);
        const int outs = std::max(1, num_outputs);
        plugin->setPlayConfigDetails(ins, outs, sr, bs);
        plugin->prepareToPlay(sr, bs);
        plugin->suspendProcessing(false);
    }
    return plugin;
}

void AudioEngine::Impl::set_graph(const juce::String& graph_json) {
    juce::var parsed = juce::JSON::parse(graph_json);
    if (parsed.isVoid() || !parsed.isObject()) {
        push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: invalid JSON object"});
        return;
    }

    auto* root = parsed.getDynamicObject();
    auto* nodes_array = root->getProperty("nodes").getArray();
    auto* conns_array = root->getProperty("connections").getArray();
    if (nodes_array == nullptr || conns_array == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: expected nodes[] and connections[]"});
        return;
    }

    std::vector<NodeState> parsed_nodes;
    std::vector<Connection> parsed_connections;
    std::unordered_map<std::string, std::size_t> id_to_index;

    for (const auto& node_var : *nodes_array) {
        NodeState node;
        node.id = json_string(node_var, "id");
        node.type = json_string(node_var, "type");
        node.path = json_string(node_var, "path");
        node.state = json_string(node_var, "state");
        node.x = static_cast<double>(json_int(node_var, "x", 0));
        node.y = static_cast<double>(json_int(node_var, "y", 0));
        node.bypassed = json_bool(node_var, "bypassed", false);
        node.num_inputs = std::max(1, json_int(node_var, "num_inputs", node.type == "input" ? 0 : 2));
        node.num_outputs = std::max(1, json_int(node_var, "num_outputs", node.type == "output" ? 0 : 2));

        if (node.id.isEmpty() || node.type.isEmpty()) {
            push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: node missing id/type"});
            return;
        }
        const auto key = node.id.toStdString();
        if (id_to_index.contains(key)) {
            push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: duplicate node id " + key});
            return;
        }
        id_to_index[key] = parsed_nodes.size();
        parsed_nodes.push_back(std::move(node));
    }

    for (const auto& conn_var : *conns_array) {
        Connection c;
        c.source_node_id = json_string(conn_var, "source");
        c.source_node_id_str = c.source_node_id.toStdString();
        c.source_channel = json_int(conn_var, "source_channel", 0);
        c.target_node_id = json_string(conn_var, "target");
        c.target_node_id_str = c.target_node_id.toStdString();
        c.target_channel = json_int(conn_var, "target_channel", 0);
        if (!id_to_index.contains(c.source_node_id_str) ||
            !id_to_index.contains(c.target_node_id_str)) {
            push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: connection references unknown node"});
            return;
        }
        parsed_connections.push_back(std::move(c));
    }

    std::vector<std::vector<std::size_t>> adjacency(parsed_nodes.size());
    for (const auto& c : parsed_connections) {
        adjacency[id_to_index[c.source_node_id_str]].push_back(id_to_index[c.target_node_id_str]);
    }

    std::vector<int> colour(parsed_nodes.size(), 0);
    std::vector<std::size_t> topo;
    std::function<bool(std::size_t)> dfs = [&](std::size_t index) -> bool {
        colour[index] = 1;
        for (auto next : adjacency[index]) {
            if (colour[next] == 1) {
                return false;
            }
            if (colour[next] == 0 && !dfs(next)) {
                return false;
            }
        }
        colour[index] = 2;
        topo.push_back(index);
        return true;
    };
    for (std::size_t i = 0; i < parsed_nodes.size(); ++i) {
        if (colour[i] == 0 && !dfs(i)) {
            push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: cycle detected"});
            return;
        }
    }
    std::reverse(topo.begin(), topo.end());

    // Build the new graph off-callback, then atomically swap it in.
    // The callback reads graph_snapshot_ with std::memory_order_acquire each
    // invocation, so the atomic swap is safe without removing/re-adding the
    // audio callback. The previous remove/re-add cycle caused JUCE to call
    // audioDeviceAboutToStart (resetting the telemetry FIFO) and, on some
    // ASIO drivers, failed to restart the callback — resulting in
    // callback_count freezing and no telemetry flowing.
    // Use cached atomics from audio_callback instead of querying the live
    // device. device_manager.getCurrentAudioDevice() can UAF during a device
    // switch (the control thread races the message-thread close+reopen).
    const double sr = audio_callback.sample_rate() > 0.0 ? audio_callback.sample_rate() : 48000.0;
    // Allocate graph buffers to the device's MAXIMUM buffer size, not the current
    // size. This ensures setSize(avoidReallocating=true) in the real-time callback
    // always succeeds (numSamples <= max). See issue: plugin-audio-static.md (H1).
    // The callback only caches the current buffer size (not the max), so use a
    // safe upper bound when the cached value is unavailable.
    const int bs = [&] {
        const int cached_bs = audio_callback.buffer_size();
        if (cached_bs > 0) {
            // Round up to a power-of-two ceiling to cover the driver's max buffer
            // (JUCE reports available sizes as ascending powers of two; the cached
            // current size is one of them, but the max may be larger). Use 4096 as
            // the absolute ceiling — no common ASIO driver exposes a larger max.
            return std::max(cached_bs, 4096);
        }
        return 4096;  // safe fallback when device is not yet open
    }();

    auto graph = std::make_unique<GraphSnapshot>();

    graph->max_block_size = bs;
    std::unordered_map<std::string, PluginCacheEntry> next_cache;

    for (auto source_index : topo) {
        auto node = parsed_nodes[source_index];
        if (node.type == "plugin") {
            const auto key = node.id.toStdString();
            auto existing = plugin_cache.find(key);
            if (existing != plugin_cache.end() &&
                existing->second.path == node.path &&
                existing->second.num_inputs == node.num_inputs &&
                existing->second.num_outputs == node.num_outputs) {
                node.plugin = existing->second.instance.get();
                next_cache.emplace(key, std::move(existing->second));
            } else {
                juce::String error;
                PluginCacheEntry entry;
                entry.path = node.path;
                entry.num_inputs = node.num_inputs;
                entry.num_outputs = node.num_outputs;
                entry.instance = create_plugin_instance(node.path, node.num_inputs, node.num_outputs, sr, bs, error);
                if (entry.instance == nullptr) {
                    node.failed = true;
                    push_event(Event{EVENT_ERROR, 1, "Plugin node failed: " + key + " - " + error.toStdString()});
                } else {
                    node.plugin = entry.instance.get();
                }
                next_cache.emplace(key, std::move(entry));
            }

            if (node.plugin != nullptr) {
                node.reported_latency_samples.store(node.plugin->getLatencySamples());
            }

            if (node.plugin != nullptr && node.state.isNotEmpty()) {
                juce::MemoryBlock state_block;
                juce::MemoryOutputStream out(state_block, false);
                if (juce::Base64::convertFromBase64(out, node.state)) {
                    out.flush();
                    // Restore plugin state on the message thread. setStateInformation for hosted
                    // VST3 plugins asserts message-thread execution (JUCE_ASSERT_MESSAGE_THREAD +
                    // MessageManagerLock), so we must not call it synchronously on this control
                    // thread. Instead we acquire a MessageManagerLock, which blocks this (non-real-
                    // time) control thread until the message thread is idle, then call
                    // setStateInformation synchronously and safely. This eliminates the previous
                    // callAsync + wait(2000) race where a deferred lambda could fire after the
                    // graph was already published and the plugin was actively processing.
                    // See issue: plugin-audio-static.md (H4).
                    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
                    if (mm == nullptr) {
                        dbg_log("set_graph: WARNING MessageManager is null, skipping setStateInformation.");
                    } else if (mm->isThisTheMessageThread()) {
                        node.plugin->setStateInformation(state_block.getData(), static_cast<int>(state_block.getSize()));
                    } else {
                        const juce::MessageManagerLock mml;
                        if (mml.lockWasGained()) {
                            if (!*alive) {
                                dbg_log("set_graph: engine torn down during MessageManagerLock — skipping setStateInformation.");
                            } else {
                                node.plugin->setStateInformation(state_block.getData(), static_cast<int>(state_block.getSize()));
                            }
                        } else {
                            dbg_log("set_graph: WARNING MessageManagerLock failed — skipping setStateInformation.");
                        }
                    }
                } else {
                    push_event(Event{EVENT_ERROR, 1, "Plugin node state invalid base64: " + key});
                }
            }
        }

        graph->node_index[node.id.toStdString()] = graph->nodes.size();
        // LAYER 1: pre-allocate buffers using the SAME sizing formula as
        // process_graph (AudioEngineCallback.cpp), which includes
        // getTotalNumInputChannels()/getTotalNumOutputChannels(). This
        // guarantees the pre-allocated buffer is always >= what the RT
        // callback requests, so setSize(avoidReallocating=true) in the RT
        // callback NEVER reallocates — eliminating the RT malloc/free that
        // corrupted the Windows heap allocator metadata. See issue:
        // plugin-audio-static.md (heap corruption).
        int out_ch;
        if (node.type == "plugin") {
            out_ch = std::max({1, node.num_inputs, node.num_outputs});
            if (node.plugin != nullptr) {
                const int plugin_in = node.plugin->getTotalNumInputChannels();
                const int plugin_out = node.plugin->getTotalNumOutputChannels();
                if (plugin_in > 0) out_ch = std::max(out_ch, plugin_in);
                if (plugin_out > 0) out_ch = std::max(out_ch, plugin_out);
            }
        } else {
            out_ch = std::max(1, node.num_outputs);
        }
        graph->output_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(out_ch, bs));
        graph->input_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(std::max(1, node.num_inputs), bs));
        graph->nodes.push_back(node);
    }
    graph->connections = parsed_connections;

    std::vector<int> latency(graph->nodes.size(), 0);
    for (std::size_t i = 0; i < graph->nodes.size(); ++i) {
        int incoming = 0;
        for (const auto& c : graph->connections) {
            if (c.target_node_id == graph->nodes[i].id) {
                auto src = graph->node_index.find(c.source_node_id_str);
                if (src != graph->node_index.end()) {
                    incoming = std::max(incoming, latency[src->second]);
                }
            }
        }
        const int node_latency = graph->nodes[i].reported_latency_samples.load();
        latency[i] = incoming + node_latency;
        if (graph->nodes[i].type == "output") {
            graph->total_latency_samples = std::max(graph->total_latency_samples, latency[i]);
        }
    }

    {
        // RISK 6: close editors ONLY for plugins that are being retired,
        // not every open editor. A graph edit used to call
        // close_plugin_editor({}, false) which cleared ALL editor windows —
        // including those for plugins the new graph reuses — so users lost
        // their open editors on any change.
        //
        // Reuse detection: during the topo loop above, a reused plugin (node
        // id present with a matching path) has its PluginCacheEntry *moved*
        // out of plugin_cache into next_cache, leaving a moved-from entry
        // whose instance unique_ptr is null. Therefore the RETIRED plugins
        // are exactly the plugin_cache entries whose instance is still
        // non-null (node removed, or path changed so a fresh instance was
        // built under the same key). We close editors for those node ids
        // only; reused-plugin editors and the standalone "active" editor
        // stay open.
        //
        // This must run BEFORE we acquire plugin_mutex: close_editors_for_nodes
        // is a blocking marshal to the message thread, and acquiring
        // plugin_mutex first would risk the deadlock documented below. It
        // also runs before the retired processors are released further down,
        // so retired editors cannot outlive their backing plugin objects.
        std::vector<std::string> retired_editor_keys;
        for (const auto& entry : plugin_cache) {
            if (entry.second.instance != nullptr) {
                retired_editor_keys.push_back(entry.first);
            }
        }
        close_editors_for_nodes(retired_editor_keys);

        // RISK 4: the retire below move-assigns plugin_cache and releases
        // retired instances. open_plugin_editor's fire-and-forget callAsync
        // lambda reads plugin_cache under plugin_mutex, so guard the swap +
        // retire with plugin_mutex to prevent a concurrent read vs
        // move-assignment (torn read / UAF).
        //
        // Deadlock-safety: close_editors_for_nodes() above is a *blocking*
        // marshal that completes before we lock, so no pending editor lambda
        // that reads plugin_cache remains. We therefore acquire plugin_mutex
        // AFTER close_editors_for_nodes (never while marshalling to the message
        // thread). The quiesce wait below only touches audio_callback (atomic
        // callback_count + sleep) and the callback itself never takes
        // plugin_mutex, so holding it across the wait cannot deadlock — it
        // just briefly blocks other plugin_mutex users (e.g. get_graph),
        // which is a control-thread op serialized behind this one anyway.
        std::lock_guard<std::mutex> lock(plugin_mutex);

        auto retired_graph = std::move(active_graph);
        auto retired_cache = std::move(plugin_cache);

        active_graph = std::move(graph);
        plugin_cache = std::move(next_cache);

        const auto baseline = audio_callback.callback_count();
        audio_callback.set_graph_snapshot(active_graph.get());

        // Sample after publishing so a callback that starts in the swap
        // window is included in the quiesce target before we retire the
        // old graph and plugin cache.
        const auto quiesce_target = audio_callback.callback_count();

        bool quiesce_timed_out = false;
        if (retired_graph != nullptr && audio_callback.sample_rate() > 0.0) {
            // RISK 2: wait for TWO full callback cycles past the target
            // rather than one. With the acq_rel counter increment in the
            // callback, cycle T+1 is guaranteed to observe the newly
            // published graph_snapshot_ pointer; cycle T+2 guarantees that
            // any callback which may still have loaded the OLD pointer in the
            // swap window has fully completed processBlock before we release
            // the retired graph/plugins below. Two cycles at 44100Hz/256
            // samples is ~12ms, comfortably within the 100ms timeout.
            const auto quiesce_wait_target = quiesce_target + 2;
            dbg_logf("set_graph: quiesce wait start baseline_cb=%llu target_cb=%llu (waiting for +2 cycles -> %llu) sr=%.1f",
                     static_cast<unsigned long long>(baseline),
                     static_cast<unsigned long long>(quiesce_target),
                     static_cast<unsigned long long>(quiesce_wait_target),
                     audio_callback.sample_rate());

            const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(100);
            while (audio_callback.callback_count() < quiesce_wait_target &&
                   std::chrono::steady_clock::now() < deadline) {
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }

            const auto current_cb = audio_callback.callback_count();
            if (current_cb < quiesce_wait_target) {
                quiesce_timed_out = true;
                dbg_logf("set_graph: quiesce wait TIMED OUT after 100ms (baseline_cb=%llu target_cb=%llu need>=%llu current_cb=%llu) — deferring retirement",
                         static_cast<unsigned long long>(baseline),
                         static_cast<unsigned long long>(quiesce_target),
                         static_cast<unsigned long long>(quiesce_wait_target),
                         static_cast<unsigned long long>(current_cb));
            } else {
                dbg_logf("set_graph: quiesce wait complete after 2 cycles (baseline_cb=%llu target_cb=%llu need>=%llu current_cb=%llu)",
                         static_cast<unsigned long long>(baseline),
                         static_cast<unsigned long long>(quiesce_target),
                         static_cast<unsigned long long>(quiesce_wait_target),
                         static_cast<unsigned long long>(current_cb));
            }
        }

        // Drain a previously-deferred graph from a prior timed-out quiesce.
        // The RT callback is now guaranteed past 2 cycles on the NEW graph,
        // so the old graph's buffers are no longer referenced.
        pending_graph_retirement.reset();

        // Drain any previously-pending retirements from a prior timed-out quiesce.
        if (!pending_retirement.empty()) {
            for (auto& pending_entry : pending_retirement) {
                if (pending_entry.second.instance) {
                    pending_entry.second.instance->suspendProcessing(true);
                    pending_entry.second.instance->releaseResources();
                }
            }
            pending_retirement.clear();
        }

        if (quiesce_timed_out) {
            // Quiesce timed out — a callback may still be inside processBlock with the
            // old graph. Defer release to the next successful graph swap or shutdown.
            // See issue: plugin-audio-static.md (H6).
            for (auto& retired_entry : retired_cache) {
                pending_retirement.emplace(std::move(retired_entry.first),
                                           std::move(retired_entry.second));
            }
            // Defer the old graph's destruction too — its output_buffers/input_buffers
            // may still be in use by the RT callback. Drain on next successful quiesce.
            pending_graph_retirement = std::move(retired_graph);
        } else {
            for (auto& retired_entry : retired_cache) {
                if (retired_entry.second.instance) {
                    retired_entry.second.instance->suspendProcessing(true);
                    retired_entry.second.instance->releaseResources();
                }
            }
        }
    }

    // --- Diagnostic: dump the applied graph structure to stderr. ---
    // This reveals whether the frontend sent channel indices that match
    // the actual ASIO channel count (2 in / 2 out → channels 0 and 1).
    // The screenshot shows ports labeled "L (Ch 3)" / "R (Ch 4)" — if the
    // frontend sends source_channel=3/target_channel=3, the C++ graph
    // processor will skip them (only channels 0-1 exist), producing
    // silence and choppy output from unfilled buffers.
    {
        juce::String dump;
        dump << "set_graph applied: nodes=" << active_graph->nodes.size()
             << " connections=" << active_graph->connections.size();
        for (const auto& n : active_graph->nodes) {
            dump << "\n  node[" << n.id << "] type=" << n.type
                 << " num_in=" << n.num_inputs << " num_out=" << n.num_outputs
                 << " plugin=" << (n.plugin != nullptr ? "yes" : "no")
                 << " bypassed=" << (n.bypassed ? 1 : 0);
        }
        for (const auto& c : active_graph->connections) {
            dump << "\n  conn " << c.source_node_id << "[ch" << c.source_channel
                 << "] -> " << c.target_node_id << "[ch" << c.target_channel << "]";
        }
        dump << "\n  ASIO active channels: in=" << audio_callback.input_channels()
             << " out=" << audio_callback.output_channels();
        dbg_log(dump.toStdString());
    }

    {
        int current_total = active_graph->total_latency_samples;
        std::unordered_map<std::string, int> current_plugin_latencies;
        for (const auto& node : active_graph->nodes) {
            if (node.type == "plugin") {
                current_plugin_latencies[node.id.toStdString()] = node.reported_latency_samples.load();
            }
        }

        last_total_latency_samples = current_total;
        last_plugin_latency_samples = current_plugin_latencies;
        last_latency_samples = current_total;

        juce::String json;
        json << "{\"latency_samples\":" << current_total
             << ",\"sample_rate\":" << juce::String(sr, 1)
             << ",\"plugins\":[";
        bool first = true;
        for (const auto& node : active_graph->nodes) {
            if (node.type == "plugin") {
                if (!first) json << ",";
                first = false;
                json << "{\"node_id\":\"" << json_escape(node.id) << "\""
                     << ",\"latency_samples\":" << node.reported_latency_samples.load() << "}";
            }
        }
        json << "]}";

        push_event(Event{EVENT_LATENCY_CHANGED, current_total, json.toStdString()});
    }
    push_event(Event{EVENT_ACK, 0, "graph snapshot applied"});
}

void AudioEngine::Impl::get_graph() {
    // Pause 30Hz param polling for the duration of capture so callAsync work
    // does not compete with getStateInformation on the message thread.
    graph_capture_pending.store(true, std::memory_order_release);
    // Invalidate any in-flight fire-and-forget param poll lambdas.
    param_poll_generation.fetch_add(1, std::memory_order_acq_rel);

    auto build_graph_json = [this]() -> juce::String {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        juce::String graph_json;
        graph_json << "{\"nodes\":[";
        if (active_graph) {
            for (std::size_t i = 0; i < active_graph->nodes.size(); ++i) {
                const auto& node = active_graph->nodes[i];
                if (i > 0) graph_json << ",";
                graph_json << "{\"id\":\"" << json_escape(node.id) << "\""
                           << ",\"type\":\"" << json_escape(node.type) << "\""
                           << ",\"path\":\"" << json_escape(node.path) << "\""
                           << ",\"bypassed\":" << (node.bypassed ? "true" : "false")
                           << ",\"num_inputs\":" << node.num_inputs
                           << ",\"num_outputs\":" << node.num_outputs
                           << ",\"x\":" << juce::String(node.x, 1)
                           << ",\"y\":" << juce::String(node.y, 1);
                if (node.plugin != nullptr) {
                    juce::MemoryBlock state;
                    node.plugin->getStateInformation(state);
                    graph_json << ",\"state\":\""
                               << juce::Base64::toBase64(state.getData(), state.getSize())
                               << "\"";
                }
                graph_json << "}";
            }
        }
        graph_json << "],\"connections\":[";
        if (active_graph) {
            for (std::size_t i = 0; i < active_graph->connections.size(); ++i) {
                const auto& c = active_graph->connections[i];
                if (i > 0) graph_json << ",";
                graph_json << "{\"source\":\"" << json_escape(c.source_node_id) << "\""
                           << ",\"source_channel\":" << c.source_channel
                           << ",\"target\":\"" << json_escape(c.target_node_id) << "\""
                           << ",\"target_channel\":" << c.target_channel << "}";
            }
        }
        graph_json << "],\"latency_samples\":" << (active_graph ? active_graph->total_latency_samples : 0) << "}";
        return graph_json;
    };

    // Capture on the message thread via callAsync (getStateInformation is safest
    // there for hosted VST3). Do NOT use MessageManagerLock here: locking from the
    // control thread while the UI/message thread is busy freezes the app.
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    juce::String graph_json_out;
    if (mm == nullptr) {
        dbg_log("get_graph: WARNING MessageManager is null, skipping get_graph.");
        graph_json_out = "{}";
    } else if (mm->isThisTheMessageThread()) {
        graph_json_out = build_graph_json();
    } else {
        auto graph_json = std::make_shared<juce::String>();
        auto done = std::make_shared<juce::WaitableEvent>();
        auto completed = std::make_shared<std::atomic<bool>>(false);

        safe_call_async_blocking(mm, [alive = this->alive, build_graph_json, graph_json] {
            if (!*alive) return;
            *graph_json = build_graph_json();
        }, done, completed);

        const bool signaled = done->wait(3000);
        if (!signaled && !completed->load(std::memory_order_acquire)) {
            dbg_log("get_graph: WARNING wait(3000) TIMED OUT — callAsync never executed!");
            graph_json_out = "{}";
        } else {
            if (!signaled) {
                dbg_log("get_graph: wait timed out but lambda reports completed (race)");
            }
            graph_json_out = *graph_json;
        }
    }

    push_event(Event{EVENT_GRAPH_STATE, 0, graph_json_out.toStdString()});
    graph_capture_pending.store(false, std::memory_order_release);
}

void AudioEngine::Impl::re_evaluate_latency() {
    if (!active_graph) return;
    if (!active_graph->latency_dirty.load(std::memory_order_acquire)) return;

    // Collect current latency of each plugin
    std::unordered_map<std::string, int> per_plugin;
    for (const auto& node : active_graph->nodes) {
        if (node.type == "plugin") {
            per_plugin[node.id.toStdString()] = node.reported_latency_samples.load(std::memory_order_acquire);
        }
    }

    // Recompute the longest-path total latency to the output node
    int computed_total = 0;
    std::vector<int> latency(active_graph->nodes.size(), 0);
    for (std::size_t i = 0; i < active_graph->nodes.size(); ++i) {
        int incoming = 0;
        for (const auto& c : active_graph->connections) {
            if (c.target_node_id == active_graph->nodes[i].id) {
                auto src = active_graph->node_index.find(c.source_node_id_str);
                if (src != active_graph->node_index.end()) {
                    incoming = std::max(incoming, latency[src->second]);
                }
            }
        }
        int node_latency = 0;
        if (active_graph->nodes[i].type == "plugin") {
            node_latency = per_plugin[active_graph->nodes[i].id.toStdString()];
        }
        latency[i] = incoming + node_latency;
        if (active_graph->nodes[i].type == "output") {
            computed_total = std::max(computed_total, latency[i]);
        }
    }
    active_graph->total_latency_samples = computed_total;

    // Check if anything changed
    bool changed = (computed_total != last_total_latency_samples) || (per_plugin != last_plugin_latency_samples);
    if (changed || last_total_latency_samples == -1) {
        const double sr = audio_callback.sample_rate() > 0.0 ? audio_callback.sample_rate() : 48000.0;
        juce::String json;
        json << "{\"latency_samples\":" << computed_total
             << ",\"sample_rate\":" << juce::String(sr, 1)
             << ",\"plugins\":[";
        bool first = true;
        for (const auto& node : active_graph->nodes) {
            if (node.type == "plugin") {
                if (!first) json << ",";
                first = false;
                json << "{\"node_id\":\"" << json_escape(node.id) << "\""
                     << ",\"latency_samples\":" << node.reported_latency_samples.load(std::memory_order_acquire) << "}";
            }
        }
        json << "]}";

        push_event(Event{EVENT_LATENCY_CHANGED, computed_total, json.toStdString()});

        last_total_latency_samples = computed_total;
        last_plugin_latency_samples = per_plugin;
        last_latency_samples = computed_total;
    }

    active_graph->latency_dirty.store(false, std::memory_order_release);
}

}  // namespace patchtray
