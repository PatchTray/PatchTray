open#include "AudioEngineCallback.h"

#include <algorithm>
#include <cstddef>
#include <vector>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_core/juce_core.h>

namespace patchtray {

AudioEngineCallback::AudioEngineCallback(TelemetryFIFO<4096>& telemetry_fifo)
    : telemetry_fifo_(telemetry_fifo) {}

void AudioEngineCallback::set_active_plugin(juce::AudioPluginInstance* plugin) noexcept {
    active_plugin_.store(plugin, std::memory_order_release);
}

void AudioEngineCallback::set_graph_snapshot(GraphSnapshot* snapshot) noexcept {
    graph_snapshot_.store(snapshot, std::memory_order_release);
}

void AudioEngineCallback::audioDeviceAboutToStart(juce::AudioIODevice* device) {
    const double sr = device != nullptr ? device->getCurrentSampleRate() : 0.0;
    const int bs = device != nullptr ? device->getCurrentBufferSizeSamples() : 0;
    sample_rate_.store(sr, std::memory_order_release);
    buffer_size_.store(bs, std::memory_order_release);
    input_channels_.store(device != nullptr ? device->getActiveInputChannels().countNumberOfSetBits() : 0,
                          std::memory_order_release);
    output_channels_.store(device != nullptr ? device->getActiveOutputChannels().countNumberOfSetBits() : 0,
                           std::memory_order_release);
    xrun_count_.store(0, std::memory_order_release);
    telemetry_fifo_.reset();
}

void AudioEngineCallback::audioDeviceStopped() {
    sample_rate_.store(0.0, std::memory_order_release);
    buffer_size_.store(0, std::memory_order_release);
    input_channels_.store(0, std::memory_order_release);
    output_channels_.store(0, std::memory_order_release);
}

void AudioEngineCallback::audioDeviceIOCallbackWithContext(const float* const* inputChannelData,
                                                           int numInputChannels,
                                                           float* const* outputChannelData,
                                                           int numOutputChannels,
                                                           int numSamples,
                                                           const juce::AudioIODeviceCallbackContext&) {
    const auto start = juce::Time::getHighResolutionTicks();

    const int passthrough_channels = std::min(numInputChannels, numOutputChannels);
    for (int ch = 0; ch < passthrough_channels; ++ch) {
        auto* out = outputChannelData[ch];
        const auto* in = inputChannelData[ch];
        if (out == nullptr) {
            continue;
        }
        if (in != nullptr) {
            std::copy(in, in + numSamples, out);
        } else {
            juce::FloatVectorOperations::clear(out, numSamples);
        }
    }

    for (int ch = passthrough_channels; ch < numOutputChannels; ++ch) {
        if (auto* out = outputChannelData[ch]) {
            juce::FloatVectorOperations::clear(out, numSamples);
        }
    }

    if (auto* plugin = active_plugin_.load(std::memory_order_acquire);
        graph_snapshot_.load(std::memory_order_acquire) == nullptr &&
        plugin != nullptr && !plugin->isSuspended() && numOutputChannels > 0) {
        bool all_outputs_valid = outputChannelData != nullptr;
        for (int ch = 0; ch < numOutputChannels; ++ch) {
            all_outputs_valid = all_outputs_valid && outputChannelData[ch] != nullptr;
        }

        if (all_outputs_valid) {
            juce::AudioBuffer<float> buffer(outputChannelData, numOutputChannels, numSamples);
            juce::MidiBuffer midi_messages;
            plugin->processBlock(buffer, midi_messages);
        }
    }

    if (auto* graph = graph_snapshot_.load(std::memory_order_acquire)) {
        process_graph(*graph, inputChannelData, numInputChannels,
                      outputChannelData, numOutputChannels, numSamples);
    }

    const auto end = juce::Time::getHighResolutionTicks();
    const double elapsed_seconds =
        juce::Time::highResolutionTicksToSeconds(end - start);
    const double sr = sample_rate_.load(std::memory_order_acquire);
    const double budget_seconds = sr > 0.0 && numSamples > 0
                                      ? static_cast<double>(numSamples) / sr
                                      : 0.0;
    const bool xrun = budget_seconds > 0.0 && elapsed_seconds > budget_seconds;
    if (xrun) {
        xrun_count_.fetch_add(1, std::memory_order_relaxed);
    }

    const double cpu_load = budget_seconds > 0.0 ? elapsed_seconds / budget_seconds : 0.0;
    const double headroom_us =
        budget_seconds > 0.0 ? (budget_seconds - elapsed_seconds) * 1'000'000.0 : 0.0;
    telemetry_fifo_.push(TelemetryRecord{cpu_load, headroom_us, xrun});
}

std::uint64_t AudioEngineCallback::xrun_count() const noexcept {
    return xrun_count_.load(std::memory_order_acquire);
}

double AudioEngineCallback::sample_rate() const noexcept {
    return sample_rate_.load(std::memory_order_acquire);
}

int AudioEngineCallback::buffer_size() const noexcept {
    return buffer_size_.load(std::memory_order_acquire);
}

int AudioEngineCallback::input_channels() const noexcept {
    return input_channels_.load(std::memory_order_acquire);
}

int AudioEngineCallback::output_channels() const noexcept {
    return output_channels_.load(std::memory_order_acquire);
}

void AudioEngineCallback::process_graph(GraphSnapshot& graph,
                                        const float* const* inputChannelData,
                                        int numInputChannels,
                                        float* const* outputChannelData,
                                        int numOutputChannels,
                                        int numSamples) noexcept {
    juce::MidiBuffer midi;

    for (std::size_t i = 0; i < graph.nodes.size(); ++i) {
        auto& node = graph.nodes[i];
        auto& in_buf = *graph.input_buffers[i];
        auto& out_buf = *graph.output_buffers[i];
        in_buf.setSize(std::max(1, node.num_inputs), numSamples, false, false, true);
        out_buf.setSize(std::max(1, node.num_outputs), numSamples, false, false, true);
        in_buf.clear();
        out_buf.clear();

        if (node.type == "input") {
            for (int ch = 0; ch < std::min(numInputChannels, node.num_outputs); ++ch) {
                if (inputChannelData != nullptr && inputChannelData[ch] != nullptr) {
                    out_buf.copyFrom(ch, 0, inputChannelData[ch], numSamples);
                }
            }
            continue;
        }

        for (const auto& c : graph.connections) {
            if (c.target_node_id != node.id || c.target_channel < 0 || c.target_channel >= in_buf.getNumChannels()) {
                continue;
            }
            auto it = graph.node_index.find(c.source_node_id.toStdString());
            if (it == graph.node_index.end()) {
                continue;
            }
            auto& src = *graph.output_buffers[it->second];
            if (c.source_channel >= 0 && c.source_channel < src.getNumChannels()) {
                in_buf.addFrom(c.target_channel, 0, src, c.source_channel, 0, numSamples);
            }
        }

        if (node.type == "plugin") {
            const int copy_channels = std::min(in_buf.getNumChannels(), out_buf.getNumChannels());
            for (int ch = 0; ch < copy_channels; ++ch) {
                out_buf.copyFrom(ch, 0, in_buf, ch, 0, numSamples);
            }
            if (!node.bypassed && !node.failed && node.plugin != nullptr && !node.plugin->isSuspended()) {
                node.plugin->processBlock(out_buf, midi);
                midi.clear();
            }
        } else if (node.type == "output") {
            const int copy_channels = std::min(in_buf.getNumChannels(), out_buf.getNumChannels());
            for (int ch = 0; ch < copy_channels; ++ch) {
                out_buf.copyFrom(ch, 0, in_buf, ch, 0, numSamples);
            }
        }
    }

    std::vector<bool> targeted(static_cast<std::size_t>(std::max(0, numOutputChannels)), false);
    for (const auto& c : graph.connections) {
        auto target_it = graph.node_index.find(c.target_node_id.toStdString());
        if (target_it == graph.node_index.end() || graph.nodes[target_it->second].type != "output") {
            continue;
        }
        if (c.target_channel < 0 || c.target_channel >= numOutputChannels || outputChannelData[c.target_channel] == nullptr) {
            continue;
        }
        auto src_it = graph.node_index.find(c.source_node_id.toStdString());
        if (src_it == graph.node_index.end()) {
            continue;
        }
        auto& src = *graph.output_buffers[src_it->second];
        if (c.source_channel >= 0 && c.source_channel < src.getNumChannels()) {
            std::copy(src.getReadPointer(c.source_channel),
                      src.getReadPointer(c.source_channel) + numSamples,
                      outputChannelData[c.target_channel]);
            targeted[static_cast<std::size_t>(c.target_channel)] = true;
        }
    }

    // Bypass-by-default for untargeted ASIO outputs.
    for (int ch = 0; ch < numOutputChannels; ++ch) {
        if (!targeted[static_cast<std::size_t>(ch)] && outputChannelData[ch] != nullptr) {
            if (ch < numInputChannels && inputChannelData != nullptr && inputChannelData[ch] != nullptr) {
                std::copy(inputChannelData[ch], inputChannelData[ch] + numSamples, outputChannelData[ch]);
            } else {
                juce::FloatVectorOperations::clear(outputChannelData[ch], numSamples);
            }
        }
    }
}

}  // namespace patchtray
