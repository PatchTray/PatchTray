#pragma once

#include <atomic>
#include <cstdint>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>

#include "GraphTypes.h"
#include "TelemetryFIFO.h"

namespace patchtray {

class AudioEngineCallback final : public juce::AudioIODeviceCallback {
public:
    explicit AudioEngineCallback(TelemetryFIFO<4096>& telemetry_fifo);

    void set_active_plugin(juce::AudioPluginInstance* plugin) noexcept;
    void set_graph_snapshot(GraphSnapshot* snapshot) noexcept;

    void audioDeviceAboutToStart(juce::AudioIODevice* device) override;
    void audioDeviceStopped() override;
    void audioDeviceIOCallbackWithContext(const float* const* inputChannelData,
                                          int numInputChannels,
                                          float* const* outputChannelData,
                                          int numOutputChannels,
                                          int numSamples,
                                          const juce::AudioIODeviceCallbackContext&) override;

    std::uint64_t xrun_count() const noexcept;
    double sample_rate() const noexcept;
    int buffer_size() const noexcept;
    int input_channels() const noexcept;
    int output_channels() const noexcept;

private:
    void process_graph(GraphSnapshot& graph,
                       const float* const* inputChannelData,
                       int numInputChannels,
                       float* const* outputChannelData,
                       int numOutputChannels,
                       int numSamples) noexcept;

    TelemetryFIFO<4096>& telemetry_fifo_;
    std::atomic<juce::AudioPluginInstance*> active_plugin_{nullptr};
    std::atomic<GraphSnapshot*> graph_snapshot_{nullptr};
    std::atomic<double> sample_rate_{0.0};
    std::atomic<int> buffer_size_{0};
    std::atomic<int> input_channels_{0};
    std::atomic<int> output_channels_{0};
    std::atomic<std::uint64_t> xrun_count_{0};
};

}  // namespace patchtray
