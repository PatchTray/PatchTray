#pragma once

#include <cstddef>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>

#include "ParameterTypes.h"
#include "ParamChangeFIFO.h"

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
    // Pointer to the matching PluginCacheEntry::paramChanges FIFO (non-owning).
    // nullptr for non-plugin nodes. Set by set_graph when wiring the graph.
    ParamChangeFIFO<256>* paramChanges{};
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
    // Host-initiated parameter edits queued for the audio thread to apply.
    std::unique_ptr<ParamChangeFIFO<256>> paramChanges;
    // Cached parameter descriptors from the last discovery (for meter polling
    // and the performEdit polling fallback). Populated by CMD_GET_PLUGIN_PARAMS.
    juce::Array<ParamDescriptor> paramDescriptors;
    // Last-seen normalized values for the performEdit polling fallback. Indexed
    // in lockstep with paramDescriptors. Updated on each 30 Hz rescan.
    std::vector<double> lastParamValues;
};

}  // namespace patchtray
