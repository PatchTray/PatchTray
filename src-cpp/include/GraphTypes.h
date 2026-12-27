#pragma once

#include <cstddef>
#include <cstdint>
#include <array>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>
#include <atomic>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>

#include "MidiTypes.h"
#include "ParameterTypes.h"

namespace patchtray {

namespace voice { struct IVoiceRouting; }
struct HostedPlugin;
using PluginHandle = std::shared_ptr<HostedPlugin>;

enum class NodeKind {
    Input,
    MidiInput,
    Plugin,
    Output,
};

enum class ConnectionKind {
    Audio,
    Midi,
};

struct CompiledRoute {
    std::size_t source_node{};
    int source_channel{};
    int target_channel{};
};

struct CompiledMidiRoute {
    std::size_t source_node{};
    std::size_t source_index{};
    std::uint16_t channel_mask{0xffffu};
};

enum class DeviceBindingMode {
    Mono,
    Stereo,
};

struct DeviceBinding {
    DeviceBindingMode mode{DeviceBindingMode::Stereo};
    // Absolute, zero-based hardware channel indices. These are never rebased
    // during persistence or migration.
    std::vector<int> channels;
};

struct DeviceIoLayout {
    std::uint64_t generation{};
    std::vector<int> active_input_channels;
    std::vector<int> active_output_channels;
    std::vector<int> input_absolute_to_callback_slot;
    std::vector<int> output_absolute_to_callback_slot;
};

struct CompiledDeviceOutput {
    std::size_t node{};
    int local_channel{};
    int callback_slot{};
};

struct Connection {
    ConnectionKind kind{ConnectionKind::Audio};
    juce::String source_node_id;
    std::string source_node_id_str;
    int source_channel{};
    juce::String target_node_id;
    std::string target_node_id_str;
    int target_channel{};
    std::uint16_t midi_channel_mask{0xffffu};
};

struct NodeState {
    juce::String id;
    juce::String type;
    juce::String path;
    juce::String state;
    NodeKind kind{NodeKind::Plugin};
    double x{};
    double y{};
    bool bypassed{};
    bool muted{};
    // Runtime controls mutate the requested booleans on the control thread;
    // the callback reads only these atomics. A pending hard transition gives a
    // MIDI-routed plug-in one final panic/reset block before it becomes silent.
    std::atomic<bool> bypass_active{false};
    std::atomic<bool> mute_active{false};
    std::atomic<bool> bypass_pending{false};
    std::atomic<bool> mute_pending{false};
    std::atomic<bool> runtime_reset_required{false};
    DeviceBinding device_binding;
    MidiBinding midi_binding;
    int num_inputs{};
    int num_outputs{};
    bool accepts_midi{};
    bool produces_midi{};
    bool is_midi_effect{};
    bool supports_mpe{};
    std::array<std::uint32_t,
               safety_limits::kMidiControlAssignedParametersPerNode>
        assigned_param_ids{};
    std::uint8_t assigned_param_count{};
    std::atomic<bool> failed{false};
    std::atomic<bool> midi_panic_required{false};
    juce::AudioPluginInstance* plugin{};
    // Same lifetime as plugin. Its owning reference lives in the graph's HostedPlugin.
    voice::IVoiceRouting* voice_routing{};
    bool delayed_voice() const noexcept {
        return voice_routing != nullptr && plugin != nullptr && plugin->getLatencySamples() > 0;
    }
    std::shared_ptr<MidiSourceHandle> midi_source;

    NodeState() = default;
    NodeState(const NodeState& other) {
        id = other.id;
        type = other.type;
        path = other.path;
        state = other.state;
        kind = other.kind;
        x = other.x;
        y = other.y;
        bypassed = other.bypassed;
        muted = other.muted;
        bypass_active.store(other.bypass_active.load(std::memory_order_acquire),
                            std::memory_order_release);
        mute_active.store(other.mute_active.load(std::memory_order_acquire),
                          std::memory_order_release);
        bypass_pending.store(
            other.bypass_pending.load(std::memory_order_acquire),
            std::memory_order_release);
        mute_pending.store(other.mute_pending.load(std::memory_order_acquire),
                           std::memory_order_release);
        runtime_reset_required.store(
            other.runtime_reset_required.load(std::memory_order_acquire),
            std::memory_order_release);
        device_binding = other.device_binding;
        midi_binding = other.midi_binding;
        num_inputs = other.num_inputs;
        num_outputs = other.num_outputs;
        accepts_midi = other.accepts_midi;
        produces_midi = other.produces_midi;
        is_midi_effect = other.is_midi_effect;
        supports_mpe = other.supports_mpe;
        assigned_param_ids = other.assigned_param_ids;
        assigned_param_count = other.assigned_param_count;
        failed.store(other.failed.load(std::memory_order_acquire), std::memory_order_release);
        midi_panic_required.store(
            other.midi_panic_required.load(std::memory_order_acquire),
            std::memory_order_release);
        plugin = other.plugin;
        voice_routing = other.voice_routing;
        midi_source = other.midi_source;
    }
    NodeState& operator=(const NodeState& other) {
        if (this != &other) {
            id = other.id;
            type = other.type;
            path = other.path;
            state = other.state;
            kind = other.kind;
            x = other.x;
            y = other.y;
            bypassed = other.bypassed;
            muted = other.muted;
            bypass_active.store(
                other.bypass_active.load(std::memory_order_acquire),
                std::memory_order_release);
            mute_active.store(other.mute_active.load(std::memory_order_acquire),
                              std::memory_order_release);
            bypass_pending.store(
                other.bypass_pending.load(std::memory_order_acquire),
                std::memory_order_release);
            mute_pending.store(
                other.mute_pending.load(std::memory_order_acquire),
                std::memory_order_release);
            runtime_reset_required.store(
                other.runtime_reset_required.load(std::memory_order_acquire),
                std::memory_order_release);
            device_binding = other.device_binding;
            midi_binding = other.midi_binding;
            num_inputs = other.num_inputs;
            num_outputs = other.num_outputs;
            accepts_midi = other.accepts_midi;
            produces_midi = other.produces_midi;
            is_midi_effect = other.is_midi_effect;
            supports_mpe = other.supports_mpe;
            assigned_param_ids = other.assigned_param_ids;
            assigned_param_count = other.assigned_param_count;
            failed.store(other.failed.load(std::memory_order_acquire), std::memory_order_release);
            midi_panic_required.store(
                other.midi_panic_required.load(std::memory_order_acquire),
                std::memory_order_release);
            plugin = other.plugin;
            voice_routing = other.voice_routing;
            midi_source = other.midi_source;
        }
        return *this;
    }
    NodeState(NodeState&& other) noexcept {
        id = std::move(other.id);
        type = std::move(other.type);
        path = std::move(other.path);
        state = std::move(other.state);
        kind = other.kind;
        x = other.x;
        y = other.y;
        bypassed = other.bypassed;
        muted = other.muted;
        bypass_active.store(other.bypass_active.load(std::memory_order_acquire),
                            std::memory_order_release);
        mute_active.store(other.mute_active.load(std::memory_order_acquire),
                          std::memory_order_release);
        bypass_pending.store(
            other.bypass_pending.load(std::memory_order_acquire),
            std::memory_order_release);
        mute_pending.store(other.mute_pending.load(std::memory_order_acquire),
                           std::memory_order_release);
        runtime_reset_required.store(
            other.runtime_reset_required.load(std::memory_order_acquire),
            std::memory_order_release);
        device_binding = std::move(other.device_binding);
        midi_binding = std::move(other.midi_binding);
        num_inputs = other.num_inputs;
        num_outputs = other.num_outputs;
        accepts_midi = other.accepts_midi;
        produces_midi = other.produces_midi;
        is_midi_effect = other.is_midi_effect;
        supports_mpe = other.supports_mpe;
        assigned_param_ids = other.assigned_param_ids;
        assigned_param_count = other.assigned_param_count;
        failed.store(other.failed.load(std::memory_order_acquire), std::memory_order_release);
        midi_panic_required.store(
            other.midi_panic_required.load(std::memory_order_acquire),
            std::memory_order_release);
        plugin = other.plugin;
        voice_routing = other.voice_routing;
        midi_source = std::move(other.midi_source);
    }
    NodeState& operator=(NodeState&& other) noexcept {
        if (this != &other) {
            id = std::move(other.id);
            type = std::move(other.type);
            path = std::move(other.path);
            state = std::move(other.state);
            kind = other.kind;
            x = other.x;
            y = other.y;
            bypassed = other.bypassed;
            muted = other.muted;
            bypass_active.store(
                other.bypass_active.load(std::memory_order_acquire),
                std::memory_order_release);
            mute_active.store(other.mute_active.load(std::memory_order_acquire),
                              std::memory_order_release);
            bypass_pending.store(
                other.bypass_pending.load(std::memory_order_acquire),
                std::memory_order_release);
            mute_pending.store(
                other.mute_pending.load(std::memory_order_acquire),
                std::memory_order_release);
            runtime_reset_required.store(
                other.runtime_reset_required.load(std::memory_order_acquire),
                std::memory_order_release);
            device_binding = std::move(other.device_binding);
            midi_binding = std::move(other.midi_binding);
            num_inputs = other.num_inputs;
            num_outputs = other.num_outputs;
            accepts_midi = other.accepts_midi;
            produces_midi = other.produces_midi;
            is_midi_effect = other.is_midi_effect;
            supports_mpe = other.supports_mpe;
            assigned_param_ids = other.assigned_param_ids;
            assigned_param_count = other.assigned_param_count;
            failed.store(other.failed.load(std::memory_order_acquire), std::memory_order_release);
            midi_panic_required.store(
                other.midi_panic_required.load(std::memory_order_acquire),
                std::memory_order_release);
            plugin = other.plugin;
            voice_routing = other.voice_routing;
            midi_source = std::move(other.midi_source);
        }
        return *this;
    }
};

struct GraphSnapshot {
    std::uint64_t generation{};
    std::vector<NodeState> nodes;
    std::vector<PluginHandle> plugin_handles;
    std::vector<Connection> connections;
    std::unordered_map<std::string, std::size_t> node_index;
    std::vector<std::vector<CompiledRoute>> incoming_routes;
    std::vector<std::vector<CompiledMidiRoute>> incoming_midi_routes;
    std::vector<std::shared_ptr<MidiSourceHandle>> midi_sources;
    std::vector<int> midi_source_index_by_node;
    // Per-node input local-channel -> dense callback slot. Empty for all
    // non-input nodes.
    std::vector<std::vector<int>> compiled_input_slots;
    // Output-node local channels compiled directly to dense callback slots.
    std::vector<CompiledDeviceOutput> compiled_device_outputs;
    std::vector<std::unique_ptr<juce::AudioBuffer<float>>> output_buffers;
    std::vector<std::unique_ptr<juce::AudioBuffer<float>>> input_buffers;
    std::vector<std::unique_ptr<juce::MidiBuffer>> midi_source_buffers;
    std::vector<std::unique_ptr<juce::MidiBuffer>> midi_work_buffers;
    int total_latency_samples{};
    int max_block_size{};
    std::uint64_t device_layout_generation{};

    GraphSnapshot() = default;
    GraphSnapshot(const GraphSnapshot&) = delete;
    GraphSnapshot& operator=(const GraphSnapshot&) = delete;
    GraphSnapshot(GraphSnapshot&& other) noexcept {
        generation = other.generation;
        nodes = std::move(other.nodes);
        plugin_handles = std::move(other.plugin_handles);
        connections = std::move(other.connections);
        node_index = std::move(other.node_index);
        incoming_routes = std::move(other.incoming_routes);
        incoming_midi_routes = std::move(other.incoming_midi_routes);
        midi_sources = std::move(other.midi_sources);
        midi_source_index_by_node = std::move(other.midi_source_index_by_node);
        compiled_input_slots = std::move(other.compiled_input_slots);
        compiled_device_outputs = std::move(other.compiled_device_outputs);
        output_buffers = std::move(other.output_buffers);
        input_buffers = std::move(other.input_buffers);
        midi_source_buffers = std::move(other.midi_source_buffers);
        midi_work_buffers = std::move(other.midi_work_buffers);
        total_latency_samples = other.total_latency_samples;
        max_block_size = other.max_block_size;
        device_layout_generation = other.device_layout_generation;
    }
    GraphSnapshot& operator=(GraphSnapshot&& other) noexcept {
        if (this != &other) {
            generation = other.generation;
            nodes = std::move(other.nodes);
            plugin_handles = std::move(other.plugin_handles);
            connections = std::move(other.connections);
            node_index = std::move(other.node_index);
            incoming_routes = std::move(other.incoming_routes);
            incoming_midi_routes = std::move(other.incoming_midi_routes);
            midi_sources = std::move(other.midi_sources);
            midi_source_index_by_node = std::move(other.midi_source_index_by_node);
            compiled_input_slots = std::move(other.compiled_input_slots);
            compiled_device_outputs = std::move(other.compiled_device_outputs);
            output_buffers = std::move(other.output_buffers);
            input_buffers = std::move(other.input_buffers);
            midi_source_buffers = std::move(other.midi_source_buffers);
            midi_work_buffers = std::move(other.midi_work_buffers);
            total_latency_samples = other.total_latency_samples;
            max_block_size = other.max_block_size;
            device_layout_generation = other.device_layout_generation;
        }
        return *this;
    }
};

}  // namespace patchtray
