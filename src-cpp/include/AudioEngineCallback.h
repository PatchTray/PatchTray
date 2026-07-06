#pragma once

#include <atomic>
#include <cstdint>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>

#include "GraphTypes.h"
#include "ParamChangeFIFO.h"
#include "TelemetryFIFO.h"

namespace patchtray {

class AudioEngineCallback final : public juce::AudioIODeviceCallback {
public:
    AudioEngineCallback(TelemetryFIFO<4096>& telemetry_fifo,
                        std::atomic<double>& input_gain,
                        std::atomic<double>& output_gain);

    void set_active_plugin(juce::AudioPluginInstance* plugin) noexcept;
    // Sets the ParamChangeFIFO for the standalone active_plugin path (non-owning).
    // Pass nullptr when no plugin is active. Graph-mode plugins use the
    // per-node NodeState::paramChanges pointer instead.
    void set_active_plugin_param_changes(ParamChangeFIFO<256>* fifo) noexcept;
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
    std::uint64_t callback_count() const noexcept;
    double sample_rate() const noexcept;
    int buffer_size() const noexcept;
    int input_channels() const noexcept;
    int output_channels() const noexcept;

    // --- Diagnostic accessors (debug logging only) -------------------------
    // about_to_start_called_ is set when JUCE invokes audioDeviceAboutToStart.
    // If it stays false while isPlaying reports true, JUCE never started the
    // callback lifecycle (H1/H5). stopped_called_ is set when audioDeviceStopped
    // fires; if it flips to true shortly after open, the device was torn down
    // by a reset request (H4).
    bool about_to_start_called() const noexcept;
    bool stopped_called() const noexcept;
    std::uint64_t last_callback_time_ms() const noexcept;

private:
    void process_graph(GraphSnapshot& graph,
                       const float* const* inputChannelData,
                       int numInputChannels,
                       float* const* outputChannelData,
                       int numOutputChannels,
                       int numSamples,
                       float input_gain) noexcept;

    TelemetryFIFO<4096>& telemetry_fifo_;
    std::atomic<double>& input_gain_;
    std::atomic<double>& output_gain_;
    std::atomic<juce::AudioPluginInstance*> active_plugin_{nullptr};
    std::atomic<ParamChangeFIFO<256>*> active_plugin_param_changes_{nullptr};
    std::atomic<GraphSnapshot*> graph_snapshot_{nullptr};
    std::atomic<double> sample_rate_{0.0};
    std::atomic<int> buffer_size_{0};
    std::atomic<int> input_channels_{0};
    std::atomic<int> output_channels_{0};
    std::atomic<std::uint64_t> xrun_count_{0};
    std::atomic<std::uint64_t> callback_count_{0};  // diagnostic: incremented each callback invocation
    std::atomic<std::uint64_t> pg_count_{0};  // process_graph call counter, resets per device session

    // --- Diagnostic state (debug logging only) -----------------------------
    std::atomic<bool> about_to_start_called_{false};
    std::atomic<bool> stopped_called_{false};
    std::atomic<std::uint64_t> last_callback_time_ms_{0};
};

}  // namespace patchtray
