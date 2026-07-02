#include "AudioEngine.h"

#include "AudioEngineCallback.h"
#include "CrashHandler.h"
#include "GraphTypes.h"
#include "JsonUtils.h"
#include "PluginEditorWindow.h"
#include "TelemetryFIFO.h"
#include "TestWindow.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray {

namespace cmd_kind {
constexpr std::uint32_t kNoop = 0;
constexpr std::uint32_t kPing = 1;
constexpr std::uint32_t kSetGain = 2;
constexpr std::uint32_t kEnumerateDevices = 3;
constexpr std::uint32_t kOpenDevice = 4;
constexpr std::uint32_t kCloseDevice = 5;
constexpr std::uint32_t kLoadPlugin = 8;
constexpr std::uint32_t kGetPluginState = 9;
constexpr std::uint32_t kSetPluginState = 10;
constexpr std::uint32_t kOpenPluginEditor = 11;
constexpr std::uint32_t kClosePluginEditor = 12;
constexpr std::uint32_t kSetGraph = 13;
constexpr std::uint32_t kGetGraph = 15;
}  // namespace cmd_kind

namespace {

constexpr auto kAsioTypeName = "ASIO";

}  // namespace

struct AudioEngine::Impl {
    // JUCE/COM initialisation is owned by the engine lifetime. The engine object
    // is constructed before the control thread starts and destroyed after stop().
    juce::ScopedJuceInitialiser_GUI juce_init;

    std::atomic<bool> running{false};
    std::thread control_thread;

    std::mutex cmd_mutex;
    std::condition_variable cmd_cv;
    std::deque<Command> cmd_queue;

    std::mutex evt_mutex;
    std::deque<Event> evt_queue;

    TelemetryFIFO<4096> telemetry_fifo;
    AudioEngineCallback audio_callback{telemetry_fifo};
    juce::AudioDeviceManager device_manager;
    bool audio_callback_registered{false};
    juce::String active_driver_name;

    juce::AudioPluginFormatManager plugin_format_manager;
    std::mutex plugin_mutex;
    std::unique_ptr<juce::AudioPluginInstance> active_plugin;
    juce::String active_plugin_path;
    std::unordered_map<std::string, std::unique_ptr<PluginEditorWindow>> editor_windows;
    std::unordered_map<std::string, PluginCacheEntry> plugin_cache;
    std::unique_ptr<GraphSnapshot> active_graph;
    int last_latency_samples{0};

    Impl() {
        plugin_format_manager.addFormat(std::make_unique<juce::VST3PluginFormat>());
    }

    void push_event(Event ev) {
        std::lock_guard<std::mutex> lock(evt_mutex);
        evt_queue.push_back(std::move(ev));
    }

    void control_loop() {
        push_event(Event{EVENT_STATUS, 0, "engine control thread started"});
        auto next_telemetry = std::chrono::steady_clock::now() + std::chrono::milliseconds(33);

        while (running.load(std::memory_order_acquire)) {
            std::deque<Command> drained;
            {
                std::unique_lock<std::mutex> lock(cmd_mutex);
                cmd_cv.wait_until(lock, next_telemetry, [this] {
                    return !cmd_queue.empty() || !running.load(std::memory_order_acquire);
                });
                drained.swap(cmd_queue);
            }

            for (auto& c : drained) {
                handle_command(c);
            }

            const auto now = std::chrono::steady_clock::now();
            if (now >= next_telemetry) {
                publish_telemetry();
                next_telemetry = now + std::chrono::milliseconds(33);
            }
        }

        close_device();
        push_event(Event{EVENT_STATUS, 0, "engine control thread stopped"});
    }

    void handle_command(const Command& c) {
        switch (c.kind) {
            case cmd_kind::kPing:
                push_event(Event{EVENT_ACK, 0, "pong: " + c.payload});
                break;
            case cmd_kind::kSetGain:
                push_event(Event{EVENT_ACK, 0, "set_gain ignored in ASIO bypass mode"});
                break;
            case cmd_kind::kEnumerateDevices:
                enumerate_asio_devices();
                break;
            case cmd_kind::kOpenDevice:
                open_device(juce::String(c.payload));
                break;
            case cmd_kind::kCloseDevice:
                close_device();
                break;
            case cmd_kind::kLoadPlugin:
                load_plugin(juce::String(c.payload));
                break;
            case cmd_kind::kGetPluginState:
                get_plugin_state();
                break;
            case cmd_kind::kSetPluginState:
                set_plugin_state(juce::String(c.payload));
                break;
            case cmd_kind::kOpenPluginEditor:
                open_plugin_editor(juce::String(c.payload));
                break;
            case cmd_kind::kClosePluginEditor:
                close_plugin_editor(juce::String(c.payload));
                break;
            case cmd_kind::kSetGraph:
                set_graph(juce::String(c.payload));
                break;
            case cmd_kind::kGetGraph:
                get_graph();
                break;
            case cmd_kind::kNoop:
            default:
                push_event(Event{EVENT_ACK, static_cast<std::int32_t>(c.kind),
                                 "noop/unknown command kind"});
                break;
        }
    }

    juce::AudioIODeviceType* asio_type() {
        for (auto* type : device_manager.getAvailableDeviceTypes()) {
            if (type != nullptr && type->getTypeName().equalsIgnoreCase(kAsioTypeName)) {
                return type;
            }
        }
        return nullptr;
    }

    void enumerate_asio_devices() {
        auto* type = asio_type();
        if (type == nullptr) {
            push_event(Event{EVENT_DEVICES_LIST, 1, "[]"});
            push_event(Event{EVENT_ERROR, 1, "ASIO device type is unavailable"});
            return;
        }

        type->scanForDevices();
        const auto names = type->getDeviceNames(false);
        juce::String json("[");
        for (int i = 0; i < names.size(); ++i) {
            if (i > 0) {
                json << ",";
            }
            json << "\"" << json_escape(names[i]) << "\"";
        }
        json << "]";
        push_event(Event{EVENT_DEVICES_LIST, 0, json.toStdString()});
    }

    void open_device(const juce::String& requested_name) {
        close_device(false);

        auto* type = asio_type();
        if (type == nullptr) {
            push_event(Event{EVENT_DEVICE_STATE, 1,
                             device_state_json("Error", requested_name, 0.0, 0,
                                               "ASIO device type is unavailable")});
            return;
        }

        type->scanForDevices();
        const auto names = type->getDeviceNames(false);
        if (!names.contains(requested_name)) {
            push_event(Event{EVENT_DEVICE_STATE, 1,
                             device_state_json("Error", requested_name, 0.0, 0,
                                               "ASIO device was not found")});
            return;
        }

        device_manager.setCurrentAudioDeviceType(kAsioTypeName, true);

        juce::AudioDeviceManager::AudioDeviceSetup setup;
        setup.inputDeviceName = requested_name;
        setup.outputDeviceName = requested_name;
        setup.useDefaultInputChannels = true;
        setup.useDefaultOutputChannels = true;

        const auto init_error = device_manager.initialise(64, 64, nullptr, false,
                                                          juce::String(), &setup);
        if (init_error.isNotEmpty()) {
            push_event(Event{EVENT_DEVICE_STATE, 1,
                             device_state_json("Error", requested_name, 0.0, 0, init_error)});
            return;
        }

        device_manager.addAudioCallback(&audio_callback);
        audio_callback_registered = true;
        active_driver_name = requested_name;

        auto* device = device_manager.getCurrentAudioDevice();
        const double sr = device != nullptr ? device->getCurrentSampleRate() : audio_callback.sample_rate();
        const int bs = device != nullptr ? device->getCurrentBufferSizeSamples() : audio_callback.buffer_size();
        push_event(Event{EVENT_DEVICE_STATE, 0,
                         device_state_json("Running", active_driver_name, sr, bs)});
    }

    void close_device(bool emit_state = true) {
        if (audio_callback_registered) {
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered = false;
        }
        device_manager.closeAudioDevice();
        const auto previous = active_driver_name;
        active_driver_name = {};
        if (emit_state) {
            push_event(Event{EVENT_DEVICE_STATE, 0,
                             device_state_json("Stopped", previous, 0.0, 0)});
        }
    }

    void load_plugin(const juce::String& path) {
        if (path.isEmpty()) {
            unload_plugin();
            return;
        }

        const bool was_registered = audio_callback_registered;
        if (was_registered) {
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered = false;
        }
        audio_callback.set_active_plugin(nullptr);
        close_plugin_editor({}, false);

        juce::OwnedArray<juce::PluginDescription> descriptions;
        for (auto* format : plugin_format_manager.getFormats()) {
            if (format != nullptr) {
                format->findAllTypesForFile(descriptions, path);
            }
        }

        if (descriptions.isEmpty()) {
            if (was_registered) {
                device_manager.addAudioCallback(&audio_callback);
                audio_callback_registered = true;
            }
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path, "No VST3 plugin found at path")});
            return;
        }

        auto description = *descriptions[0];
        auto* device = device_manager.getCurrentAudioDevice();
        const double sr = device != nullptr ? device->getCurrentSampleRate() : 48000.0;
        const int bs = device != nullptr ? device->getCurrentBufferSizeSamples() : 512;
        juce::String error;
        auto plugin = plugin_format_manager.createPluginInstance(description, sr, bs, error);

        if (plugin == nullptr) {
            if (was_registered) {
                device_manager.addAudioCallback(&audio_callback);
                audio_callback_registered = true;
            }
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path, error.isNotEmpty() ? error : "Plugin load failed")});
            return;
        }

        const int ins = std::max(1, audio_callback.input_channels());
        const int outs = std::max(1, audio_callback.output_channels());
        plugin->setPlayConfigDetails(ins, outs, sr, bs);
        plugin->prepareToPlay(sr, bs);
        plugin->suspendProcessing(false);

        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin) {
                active_plugin->suspendProcessing(true);
                active_plugin->releaseResources();
            }
            active_plugin = std::move(plugin);
            active_plugin_path = path;
            audio_callback.set_active_plugin(active_plugin.get());
        }

        if (was_registered) {
            device_manager.addAudioCallback(&audio_callback);
            audio_callback_registered = true;
        }

        push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Loaded", path)});
    }

    void unload_plugin() {
        const bool was_registered = audio_callback_registered;
        if (was_registered) {
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered = false;
        }
        audio_callback.set_active_plugin(nullptr);
        close_plugin_editor({}, false);
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin) {
                active_plugin->suspendProcessing(true);
                active_plugin->releaseResources();
                active_plugin.reset();
            }
            active_plugin_path = {};
        }
        if (was_registered) {
            device_manager.addAudioCallback(&audio_callback);
            audio_callback_registered = true;
        }
        push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Unloaded")});
    }

    void get_plugin_state() {
        juce::MessageManager::callAsync([this] {
            juce::MemoryBlock state;
            juce::String path;
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                if (active_plugin == nullptr) {
                    push_event(Event{EVENT_PLUGIN_STATE, 1,
                                     plugin_status_json("Error", {}, "No plugin loaded")});
                    return;
                }
                active_plugin->getStateInformation(state);
                path = active_plugin_path;
            }

            const auto b64 = juce::Base64::toBase64(state.getData(), state.getSize()).toStdString();
            push_event(Event{EVENT_PLUGIN_STATE, 0, b64});
            push_event(Event{EVENT_ACK, 0, "plugin state exported"});
        });
    }

    void set_plugin_state(const juce::String& base64_state) {
        juce::MessageManager::callAsync([this, base64_state] {
            juce::MemoryBlock state;
            juce::MemoryOutputStream out(state, false);
            if (!juce::Base64::convertFromBase64(out, base64_state)) {
                push_event(Event{EVENT_PLUGIN_STATE, 1,
                                 plugin_status_json("Error", active_plugin_path, "Invalid base64 plugin state")});
                return;
            }
            out.flush();

            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin == nullptr) {
                push_event(Event{EVENT_PLUGIN_STATE, 1,
                                 plugin_status_json("Error", {}, "No plugin loaded")});
                return;
            }
            active_plugin->setStateInformation(state.getData(), static_cast<int>(state.getSize()));
            push_event(Event{EVENT_ACK, 0, "plugin state restored"});
        });
    }

    void open_plugin_editor(const juce::String& payload) {
        const auto parsed = juce::JSON::parse(payload);
        const auto node_id = json_string(parsed, "node_id");
        const auto parent_text = json_string(parsed, "parent_hwnd", "0").toStdString();
        const auto parent_hwnd = static_cast<std::size_t>(std::stoull(parent_text.empty() ? "0" : parent_text));
        juce::MessageManager::callAsync([this, node_id, parent_hwnd] {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            auto it = plugin_cache.find(node_id.toStdString());
            auto* plugin = it != plugin_cache.end() ? it->second.instance.get() : active_plugin.get();
            if (plugin == nullptr) {
                push_event(Event{EVENT_WINDOW, 1, "no plugin loaded for node " + node_id.toStdString()});
                return;
            }
            if (!plugin->hasEditor()) {
                push_event(Event{EVENT_WINDOW, 1, "plugin does not provide an editor"});
                return;
            }
            const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
            editor_windows.erase(key);
            auto* editor = plugin->createEditorIfNeeded();
            if (editor == nullptr) {
                push_event(Event{EVENT_WINDOW, 1, "failed to create plugin editor"});
                return;
            }
            editor_windows[key] = std::make_unique<PluginEditorWindow>(editor, parent_hwnd, [this, key] {
                editor_windows.erase(key);
                push_event(Event{EVENT_WINDOW, 0, "plugin editor closed:" + key});
            });
            push_event(Event{EVENT_WINDOW, 0, "plugin editor opened:" + key});
        });
    }

    void close_plugin_editor(const juce::String& node_id = {}, bool emit = true) {
        juce::MessageManager::callAsync([this, node_id, emit] {
            const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
            if (node_id.isEmpty()) {
                editor_windows.clear();
            } else {
                editor_windows.erase(key);
            }
            if (emit) {
                push_event(Event{EVENT_WINDOW, 0, "plugin editor closed:" + key});
            }
        });
    }

    std::unique_ptr<juce::AudioPluginInstance> create_plugin_instance(const juce::String& path,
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
            plugin->setPlayConfigDetails(2, 2, sr, bs);
            plugin->prepareToPlay(sr, bs);
            plugin->suspendProcessing(false);
        }
        return plugin;
    }

    void set_graph(const juce::String& graph_json) {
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
            c.source_channel = json_int(conn_var, "source_channel", 0);
            c.target_node_id = json_string(conn_var, "target");
            c.target_channel = json_int(conn_var, "target_channel", 0);
            if (!id_to_index.contains(c.source_node_id.toStdString()) ||
                !id_to_index.contains(c.target_node_id.toStdString())) {
                push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: connection references unknown node"});
                return;
            }
            parsed_connections.push_back(std::move(c));
        }

        std::vector<std::vector<std::size_t>> adjacency(parsed_nodes.size());
        for (const auto& c : parsed_connections) {
            adjacency[id_to_index[c.source_node_id.toStdString()]].push_back(id_to_index[c.target_node_id.toStdString()]);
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

        const bool was_registered = audio_callback_registered;
        if (was_registered) {
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered = false;
        }
        audio_callback.set_graph_snapshot(nullptr);
        std::this_thread::sleep_for(std::chrono::milliseconds(20));

        auto* device = device_manager.getCurrentAudioDevice();
        const double sr = device != nullptr ? device->getCurrentSampleRate() : 48000.0;
        const int bs = device != nullptr ? device->getCurrentBufferSizeSamples() : 512;

        auto graph = std::make_unique<GraphSnapshot>();
        graph->max_block_size = bs;
        std::unordered_map<std::string, PluginCacheEntry> next_cache;

        for (auto old = plugin_cache.begin(); old != plugin_cache.end();) {
            bool keep = false;
            for (const auto& node : parsed_nodes) {
                if (node.type == "plugin" && node.id.toStdString() == old->first && node.path == old->second.path) {
                    keep = true;
                    break;
                }
            }
            if (!keep && old->second.instance) {
                old->second.instance->suspendProcessing(true);
                old->second.instance->releaseResources();
            }
            ++old;
        }

        for (auto source_index : topo) {
            auto node = parsed_nodes[source_index];
            if (node.type == "plugin") {
                const auto key = node.id.toStdString();
                auto existing = plugin_cache.find(key);
                if (existing != plugin_cache.end() && existing->second.path == node.path) {
                    node.plugin = existing->second.instance.get();
                    next_cache.emplace(key, std::move(existing->second));
                } else {
                    juce::String error;
                    PluginCacheEntry entry;
                    entry.path = node.path;
                    entry.instance = create_plugin_instance(node.path, sr, bs, error);
                    if (entry.instance == nullptr) {
                        node.failed = true;
                        push_event(Event{EVENT_ERROR, 1, "Plugin node failed: " + key + " - " + error.toStdString()});
                    } else {
                        node.plugin = entry.instance.get();
                    }
                    next_cache.emplace(key, std::move(entry));
                }

                if (node.plugin != nullptr && node.state.isNotEmpty()) {
                    juce::MemoryBlock state_block;
                    juce::MemoryOutputStream out(state_block, false);
                    if (juce::Base64::convertFromBase64(out, node.state)) {
                        out.flush();
                        juce::WaitableEvent done;
                        juce::MessageManager::callAsync([plugin = node.plugin, state_block, &done] {
                            plugin->setStateInformation(state_block.getData(), static_cast<int>(state_block.getSize()));
                            done.signal();
                        });
                        done.wait(5000);
                    } else {
                        push_event(Event{EVENT_ERROR, 1, "Plugin node state invalid base64: " + key});
                    }
                }
            }

            graph->node_index[node.id.toStdString()] = graph->nodes.size();
            graph->output_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(std::max(1, node.num_outputs), bs));
            graph->input_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(std::max(1, node.num_inputs), bs));
            graph->nodes.push_back(node);
        }
        graph->connections = parsed_connections;
        plugin_cache = std::move(next_cache);

        std::vector<int> latency(graph->nodes.size(), 0);
        for (std::size_t i = 0; i < graph->nodes.size(); ++i) {
            int incoming = 0;
            for (const auto& c : graph->connections) {
                if (c.target_node_id == graph->nodes[i].id) {
                    auto src = graph->node_index.find(c.source_node_id.toStdString());
                    if (src != graph->node_index.end()) {
                        incoming = std::max(incoming, latency[src->second]);
                    }
                }
            }
            const int node_latency = graph->nodes[i].plugin != nullptr ? graph->nodes[i].plugin->getLatencySamples() : 0;
            latency[i] = incoming + node_latency;
            if (graph->nodes[i].type == "output") {
                graph->total_latency_samples = std::max(graph->total_latency_samples, latency[i]);
            }
        }

        active_graph = std::move(graph);
        audio_callback.set_graph_snapshot(active_graph.get());
        if (was_registered) {
            device_manager.addAudioCallback(&audio_callback);
            audio_callback_registered = true;
        }

        if (active_graph->total_latency_samples != last_latency_samples) {
            last_latency_samples = active_graph->total_latency_samples;
            juce::String json;
            json << "{\"latency_samples\":" << last_latency_samples
                 << ",\"sample_rate\":" << juce::String(sr, 1) << "}";
            push_event(Event{EVENT_LATENCY_CHANGED, last_latency_samples, json.toStdString()});
        }
        push_event(Event{EVENT_ACK, 0, "graph snapshot applied"});
    }

    void get_graph() {
        juce::String graph_json;
        juce::WaitableEvent done;

        juce::MessageManager::callAsync([this, &graph_json, &done] {
            std::lock_guard<std::mutex> lock(plugin_mutex);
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
            done.signal();
        });

        done.wait(5000);
        push_event(Event{EVENT_GRAPH_STATE, 0, graph_json.toStdString()});
    }

    void publish_telemetry() {
        TelemetryRecord r;
        int count = 0;
        double cpu_sum = 0.0;
        double headroom_sum = 0.0;
        double peak_load = 0.0;
        bool saw_xrun = false;

        while (telemetry_fifo.pop(r)) {
            ++count;
            cpu_sum += r.cpu_load;
            headroom_sum += r.headroom_us;
            peak_load = std::max(peak_load, r.cpu_load);
            saw_xrun = saw_xrun || r.xrun;
        }

        if (count == 0) {
            return;
        }

        const double cpu_avg = cpu_sum / static_cast<double>(count);
        const double headroom_avg = headroom_sum / static_cast<double>(count);
        const auto xruns = audio_callback.xrun_count();
        juce::String json;
        json << "{\"cpu_load\":" << juce::String(cpu_avg, 6)
             << ",\"headroom_us\":" << juce::String(headroom_avg, 1)
             << ",\"peak_load\":" << juce::String(peak_load, 6)
             << ",\"xrun_count\":" << juce::String(static_cast<juce::int64>(xruns))
             << ",\"xrun\":" << (saw_xrun ? "true" : "false") << "}";
        push_event(Event{EVENT_TELEMETRY, static_cast<std::int32_t>(xruns), json.toStdString()});
    }
};

AudioEngine::AudioEngine() : impl_(std::make_unique<Impl>()) {
    install_crash_handler_once();
}

AudioEngine::~AudioEngine() {
    stop();
}

bool AudioEngine::start() {
    bool expected = false;
    if (!impl_->running.compare_exchange_strong(expected, true)) {
        return false;
    }
    impl_->control_thread = std::thread([this] { impl_->control_loop(); });
    return true;
}

void AudioEngine::stop() {
    bool expected = true;
    if (!impl_->running.compare_exchange_strong(expected, false)) {
        return;
    }
    impl_->cmd_cv.notify_all();
    if (impl_->control_thread.joinable()) {
        impl_->control_thread.join();
    }
}

void AudioEngine::send_command(Command cmd) {
    {
        std::lock_guard<std::mutex> lock(impl_->cmd_mutex);
        impl_->cmd_queue.push_back(std::move(cmd));
    }
    impl_->cmd_cv.notify_one();
}

bool AudioEngine::poll_event(Event& out) {
    std::lock_guard<std::mutex> lock(impl_->evt_mutex);
    if (impl_->evt_queue.empty()) {
        return false;
    }
    out = std::move(impl_->evt_queue.front());
    impl_->evt_queue.pop_front();
    return true;
}

bool AudioEngine::show_test_window(std::size_t parent_hwnd) {
    const bool ok = spawn_owned_test_window(parent_hwnd);
    impl_->push_event(Event{EVENT_WINDOW, ok ? 0 : 1,
                           ok ? "native owned window spawned"
                              : "failed to spawn native owned window"});
    return ok;
}

bool AudioEngine::is_running() const {
    return impl_->running.load(std::memory_order_acquire);
}

}  // namespace patchtray
