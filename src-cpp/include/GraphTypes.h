#pragma once

#include <cstddef>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>
#include <atomic>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>

#include "ParameterTypes.h"

namespace patchtray {

struct Connection {
    juce::String source_node_id;
    std::string source_node_id_str;
    int source_channel{};
    juce::String target_node_id;
    std::string target_node_id_str;
    int target_channel{};
};

struct NodeState {
    juce::String id;
    juce::String type;
    juce::String path;
    juce::String state;
    double x{};
    double y{};
    bool bypassed{};
    int num_inputs{};
    int num_outputs{};
    bool failed{};
    juce::AudioPluginInstance* plugin{};
    std::atomic<int> reported_latency_samples{0};

    NodeState() = default;
    NodeState(const NodeState& other) {
        id = other.id;
        type = other.type;
        path = other.path;
        state = other.state;
        x = other.x;
        y = other.y;
        bypassed = other.bypassed;
        num_inputs = other.num_inputs;
        num_outputs = other.num_outputs;
        failed = other.failed;
        plugin = other.plugin;
        reported_latency_samples.store(other.reported_latency_samples.load(std::memory_order_acquire));
    }
    NodeState& operator=(const NodeState& other) {
        if (this != &other) {
            id = other.id;
            type = other.type;
            path = other.path;
            state = other.state;
            x = other.x;
            y = other.y;
            bypassed = other.bypassed;
            num_inputs = other.num_inputs;
            num_outputs = other.num_outputs;
            failed = other.failed;
            plugin = other.plugin;
            reported_latency_samples.store(other.reported_latency_samples.load(std::memory_order_acquire));
        }
        return *this;
    }
    NodeState(NodeState&& other) noexcept {
        id = std::move(other.id);
        type = std::move(other.type);
        path = std::move(other.path);
        state = std::move(other.state);
        x = other.x;
        y = other.y;
        bypassed = other.bypassed;
        num_inputs = other.num_inputs;
        num_outputs = other.num_outputs;
        failed = other.failed;
        plugin = other.plugin;
        reported_latency_samples.store(other.reported_latency_samples.load(std::memory_order_acquire));
    }
    NodeState& operator=(NodeState&& other) noexcept {
        if (this != &other) {
            id = std::move(other.id);
            type = std::move(other.type);
            path = std::move(other.path);
            state = std::move(other.state);
            x = other.x;
            y = other.y;
            bypassed = other.bypassed;
            num_inputs = other.num_inputs;
            num_outputs = other.num_outputs;
            failed = other.failed;
            plugin = other.plugin;
            reported_latency_samples.store(other.reported_latency_samples.load(std::memory_order_acquire));
        }
        return *this;
    }
};

struct GraphSnapshot {
    std::vector<NodeState> nodes;
    std::vector<Connection> connections;
    std::unordered_map<std::string, std::size_t> node_index;
    std::vector<std::unique_ptr<juce::AudioBuffer<float>>> output_buffers;
    std::vector<std::unique_ptr<juce::AudioBuffer<float>>> input_buffers;
    int total_latency_samples{};
    int max_block_size{};
    std::atomic<bool> latency_dirty{false};

    GraphSnapshot() = default;
    GraphSnapshot(const GraphSnapshot&) = delete;
    GraphSnapshot& operator=(const GraphSnapshot&) = delete;
    GraphSnapshot(GraphSnapshot&& other) noexcept {
        nodes = std::move(other.nodes);
        connections = std::move(other.connections);
        node_index = std::move(other.node_index);
        output_buffers = std::move(other.output_buffers);
        input_buffers = std::move(other.input_buffers);
        total_latency_samples = other.total_latency_samples;
        max_block_size = other.max_block_size;
        latency_dirty.store(other.latency_dirty.load(std::memory_order_acquire));
    }
    GraphSnapshot& operator=(GraphSnapshot&& other) noexcept {
        if (this != &other) {
            nodes = std::move(other.nodes);
            connections = std::move(other.connections);
            node_index = std::move(other.node_index);
            output_buffers = std::move(other.output_buffers);
            input_buffers = std::move(other.input_buffers);
            total_latency_samples = other.total_latency_samples;
            max_block_size = other.max_block_size;
            latency_dirty.store(other.latency_dirty.load(std::memory_order_acquire));
        }
        return *this;
    }
};

struct PluginCacheEntry {
    juce::String path;
    int num_inputs{};
    int num_outputs{};
    std::unique_ptr<juce::AudioPluginInstance> instance;
    // Cached parameter descriptors from the last discovery (for meter polling
    // and the performEdit polling fallback). Populated by CMD_GET_PLUGIN_PARAMS.
    juce::Array<ParamDescriptor> paramDescriptors;
    // Last-seen normalized values for the performEdit polling fallback. Indexed
    // in lockstep with paramDescriptors. Updated on each 30 Hz rescan.
    std::vector<double> lastParamValues;
};

}  // namespace patchtray
