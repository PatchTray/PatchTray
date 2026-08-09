#pragma once

#include <atomic>
#include <chrono>
#include <cstddef>
#include <cstdint>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>

#include "CallbackArrivalTracker.h"
#include "GraphTypes.h"
#include "IOMeterFIFO.h"
#include "TelemetryFIFO.h"
#include "WindowsRtBoost.h"

namespace patchtray {

class AudioEngineCallback final : public juce::AudioIODeviceCallback {
public:
    AudioEngineCallback(TelemetryFIFOBase& telemetry_fifo,
                        IOMeterFIFOBase& io_meter_fifo,
                        std::atomic<double>& input_gain,
                        std::atomic<double>& output_gain);

    void set_active_plugin(juce::AudioPluginInstance* plugin) noexcept;
    void set_graph_snapshot(GraphSnapshot* snapshot) noexcept;
    void set_session_ready(bool ready) noexcept;
    void set_device_layout(const DeviceIoLayout& layout) noexcept;
    bool session_ready() const noexcept;
    bool wait_until_quiescent(std::chrono::milliseconds timeout) const noexcept;

    void audioDeviceAboutToStart(juce::AudioIODevice* device) override;
    void audioDeviceStopped() override;
    void audioDeviceError(const juce::String& errorMessage) override;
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
    std::uint64_t completed_graph_generation() const noexcept;
    std::uint64_t completed_callback_count() const noexcept;

    // --- Diagnostic accessors (debug logging only) -------------------------
    // about_to_start_called_ is set when JUCE invokes audioDeviceAboutToStart.
    // If it stays false while isPlaying reports true, JUCE never started the
    // callback lifecycle (H1/H5). stopped_called_ is set when audioDeviceStopped
    // fires; if it flips to true shortly after open, the device was torn down
    // by a reset request (H4).
    bool about_to_start_called() const noexcept;
    bool stopped_called() const noexcept;
    std::uint64_t start_generation() const noexcept;
    std::uint64_t last_callback_time_ms() const noexcept;
    bool consume_device_error() noexcept;

    // --- Advisory callback-arrival diagnostics (telemetry only) ------------
    // Start-to-start arrival gap statistics for the current device session,
    // converted to microseconds for the ~1 Hz telemetry/stderr reporting.
    // These values are advisory ONLY: they feed no health, reconnect, or
    // cadence decision.
    std::int64_t arrival_latest_gap_us() const noexcept;
    std::int64_t arrival_max_gap_us() const noexcept;
    std::uint64_t arrival_late_count() const noexcept;

    // --- Opt-in MMCSS experiment (default off) -----------------------------
    // rt_boost_requested reflects the last audioDeviceAboutToStart decision
    // (env PATCHTRAY_RT_MMCSS affirmative AND ASIO device). The status is the
    // latched per-OS-thread one-shot registration outcome; error is the
    // latched GetLastError (0 when none). While the experiment is not
    // requested, status/error are reset to disabled/0 at every device start
    // and the callback never touches the thread-local gate. Advisory
    // telemetry only.
    bool rt_boost_requested() const noexcept;
    RtBoostStatus rt_boost_status() const noexcept;
    unsigned long rt_boost_error() const noexcept;

#if PATCHTRAY_NATIVE_TESTS
    void process_graph_for_test(GraphSnapshot& graph,
                                int numSamples,
                                std::uint64_t blockStartNs,
                                std::int64_t blockStartSamples,
                                double sampleRate) noexcept;
#endif

private:
    void process_graph(GraphSnapshot& graph,
                       const float* const* inputChannelData,
                       int numInputChannels,
                       float* const* outputChannelData,
                       int numOutputChannels,
                       int numSamples,
                       float input_gain,
                       std::uint64_t block_start_ns,
                       std::int64_t block_start_samples,
                       double sample_rate) noexcept;

    TelemetryFIFOBase& telemetry_fifo_;
    IOMeterFIFOBase& io_meter_fifo_;
    std::atomic<double>& input_gain_;
    std::atomic<double>& output_gain_;
    // Constructed and fully reserved on the control thread. The legacy
    // standalone path must never construct a MidiBuffer in the callback.
    juce::MidiBuffer standalone_midi_buffer_;
    std::atomic<juce::AudioPluginInstance*> active_plugin_{nullptr};
    std::atomic<GraphSnapshot*> graph_snapshot_{nullptr};
    std::atomic<bool> session_ready_{false};
    std::atomic<std::uint32_t> callbacks_in_flight_{0};
    std::atomic<std::uint64_t> completed_graph_generation_{0};
    std::atomic<std::uint64_t> completed_callback_count_{0};
    std::atomic<double> sample_rate_{0.0};
    std::atomic<int> buffer_size_{0};
    std::atomic<int> input_channels_{0};
    std::atomic<int> output_channels_{0};
    std::atomic<std::uint64_t> xrun_count_{0};
    std::atomic<std::uint64_t> callback_count_{0};  // diagnostic: incremented each callback invocation
    std::atomic<std::uint64_t> pg_count_{0};  // process_graph call counter, resets per device session
    // Audio-thread-owned live-host timeline. It advances for every device
    // callback, including transaction-muted blocks, and resets when a new
    // device stream starts. Hosted plug-ins receive the block-start value via
    // AudioPlayHead so VST3 processors can observe a running transport.
    std::int64_t transport_sample_position_{};

    // --- Diagnostic state (debug logging only) -----------------------------
    std::atomic<bool> about_to_start_called_{false};
    std::atomic<bool> stopped_called_{false};
    std::atomic<std::uint64_t> start_generation_{0};
    std::atomic<std::uint64_t> last_callback_time_ms_{0};
    std::atomic<bool> device_error_{false};
    std::uint64_t layout_generation_{};
    std::array<int, safety_limits::kDeviceChannelsPerDirection> input_absolute_channels_{};
    std::array<int, safety_limits::kDeviceChannelsPerDirection> output_absolute_channels_{};
    int input_absolute_count_{};
    int output_absolute_count_{};
    std::size_t midi_source_drain_cursor_{};

#if PATCHTRAY_NATIVE_TESTS
    // Exact algorithmic work from the most recently processed plug-in node.
    // Tests use this to pin the duplicate-route fan-in ceiling without timing.
    std::size_t midi_fan_in_events_for_test_{};
    std::size_t midi_fan_in_cursor_inspections_for_test_{};
#endif

    // --- Advisory callback-arrival diagnostics (relaxed atomics only) ------
    CallbackArrivalTracker arrival_;
    // --- Opt-in MMCSS experiment (default off; telemetry only) -------------
    // requested is decided in audioDeviceAboutToStart (non-RT) and status/
    // error are reset to disabled/0 there; the status is latched by the first
    // requested callback on each OS thread, and default-off sessions never
    // touch the gate (see WindowsRtBoost.h).
    std::atomic<bool> rt_boost_requested_{false};
    std::atomic<RtBoostStatus> rt_boost_status_{RtBoostStatus::disabled};
    std::atomic<unsigned long> rt_boost_error_{0};
};

}  // namespace patchtray
