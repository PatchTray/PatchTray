#pragma once

#include <cstddef>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>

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
};

struct GraphSnapshot {
    std::vector<NodeState> nodes;
    std::vector<Connection> connections;
    std::unordered_map<std::string, std::size_t> node_index;
    std::vector<std::unique_ptr<juce::AudioBuffer<float>>> output_buffers;
    std::vector<std::unique_ptr<juce::AudioBuffer<float>>> input_buffers;
    int total_latency_samples{};
    int max_block_size{};
};

struct PluginCacheEntry {
    juce::String path;
    int num_inputs{};
    int num_outputs{};
    std::unique_ptr<juce::AudioPluginInstance> instance;
};

}  // namespace patchtray
