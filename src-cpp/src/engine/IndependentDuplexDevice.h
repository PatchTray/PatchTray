#pragma once

// One juce::AudioIODevice built from two independently selected endpoints
// (docs/independent-device-routing-spec.md). SplitDuplexSession holds it in the
// same slot as the paired full-duplex device, so layout, telemetry, reconnect,
// and rollback need no second code path.
//
// The render endpoint is the clock authority. Its callback pulls converted
// input from IndependentInputBridge and then runs the engine callback, so
// plugins still execute once, in one device callback. The capture callback only
// copies samples into the bridge.
//
// FAIL-CLOSED: both endpoints are opened by the exact JUCE tokens the caller
// resolved from endpoint IDs. If either one fails, stops delivering audio, or
// changes to a format the bridge cannot carry, isPlaying() turns false and the
// engine's exact-identity reconnect takes over. Nothing here selects another
// device.
//
// THREADING: open/start/stop/close and both audioDeviceAboutToStart()
// notifications run on the message thread. isPlaying() is also called from the
// control thread and reads only atomics and the child's own atomic state.
// getXRunCount() and the latency getters are also called from the render
// callback. JUCE may be rebuilding the capture device at that moment, so
// capture values are published as atomics and never read across threads.

#include "IndependentInputBridge.h"

#include <atomic>
#include <cstdint>
#include <memory>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>

namespace patchtray {

class IndependentDuplexDevice final : public juce::AudioIODevice {
public:
    // Input is considered lost after this long without a capture callback. It
    // is a timestamp rather than the capture device's isPlaying() so a short
    // self-restart on a format change is not reported as a disconnect.
    static constexpr std::uint32_t kCaptureTimeoutMs = 750;

    // Returns nullptr when either endpoint cannot be created; `error` then
    // names the failed side.
    [[nodiscard]] static std::unique_ptr<IndependentDuplexDevice> create(
        juce::AudioIODeviceType& type, const juce::String& capture_name,
        const juce::String& render_name, BridgeLatencyProfile profile,
        IndependentRouteStats& stats, juce::String& error);

    ~IndependentDuplexDevice() override;

    // True when the last open() failed because the bridge cannot carry the
    // negotiated formats, as opposed to a device failure worth retrying.
    [[nodiscard]] bool format_rejected() const noexcept { return format_rejected_; }

    // --- juce::AudioIODevice -------------------------------------------------
    juce::StringArray getOutputChannelNames() override;
    juce::StringArray getInputChannelNames() override;
    // Rates and buffers describe the render endpoint, which clocks the graph.
    // The capture endpoint always runs at its own native format.
    juce::Array<double> getAvailableSampleRates() override;
    juce::Array<int> getAvailableBufferSizes() override;
    int getDefaultBufferSize() override;
    juce::String open(const juce::BigInteger& input_channels,
                      const juce::BigInteger& output_channels,
                      double sample_rate, int buffer_size) override;
    void close() override;
    bool isOpen() override;
    void start(juce::AudioIODeviceCallback* callback) override;
    void stop() override;
    bool isPlaying() override;
    juce::String getLastError() override { return last_error_; }
    int getCurrentBufferSizeSamples() override;
    double getCurrentSampleRate() override;
    int getCurrentBitDepth() override;
    juce::BigInteger getActiveOutputChannels() const override;
    juce::BigInteger getActiveInputChannels() const override;
    int getOutputLatencyInSamples() override;
    // Includes the time input spends in the bridge.
    int getInputLatencyInSamples() override;
    int getXRunCount() const noexcept override;

private:
    class CaptureCallback final : public juce::AudioIODeviceCallback {
    public:
        explicit CaptureCallback(IndependentDuplexDevice& owner) : owner_(owner) {}
        void audioDeviceAboutToStart(juce::AudioIODevice*) override;
        void audioDeviceStopped() override {}
        void audioDeviceError(const juce::String& message) override;
        void audioDeviceIOCallbackWithContext(
            const float* const* input, int input_channels, float* const* output,
            int output_channels, int frames,
            const juce::AudioIODeviceCallbackContext& context) override;

    private:
        IndependentDuplexDevice& owner_;
    };

    class RenderCallback final : public juce::AudioIODeviceCallback {
    public:
        explicit RenderCallback(IndependentDuplexDevice& owner) : owner_(owner) {}
        void audioDeviceAboutToStart(juce::AudioIODevice*) override;
        void audioDeviceStopped() override;
        void audioDeviceError(const juce::String& message) override;
        void audioDeviceIOCallbackWithContext(
            const float* const* input, int input_channels, float* const* output,
            int output_channels, int frames,
            const juce::AudioIODeviceCallbackContext& context) override;

    private:
        IndependentDuplexDevice& owner_;
    };

    IndependentDuplexDevice(std::unique_ptr<juce::AudioIODevice> capture,
                            std::unique_ptr<juce::AudioIODevice> render,
                            BridgeLatencyProfile profile,
                            IndependentRouteStats& stats);

    [[nodiscard]] BridgeFormat current_format() const;
    [[nodiscard]] bool open_endpoint(juce::AudioIODevice& device, bool is_input,
                                     const juce::BigInteger& channels,
                                     double sample_rate, int buffer_size);
    // Re-reads both endpoint formats after one of them restarted itself.
    void refresh_format();
    void publish_input_latency();
    void allocate_input(int frames);

    const BridgeLatencyProfile profile_;
    IndependentRouteStats& stats_;
    IndependentInputBridge bridge_;
    CaptureCallback capture_callback_{*this};
    RenderCallback render_callback_{*this};

    // Written by start() before either endpoint runs.
    juce::AudioIODeviceCallback* engine_callback_{};
    juce::String last_error_;
    bool format_rejected_{};
    bool open_{};
    bool capture_ran_{};
    bool render_ran_{};
    std::atomic<bool> started_{false};
    // The bridge no longer matches the endpoint formats. Input stays silent
    // until the session is reopened.
    std::atomic<bool> faulted_{false};
    std::atomic<int> input_latency_{0};
    // Published by the capture callback, the only safe reader while running.
    std::atomic<int> capture_xruns_{0};

    // Converted input handed to the engine callback. Resized only while the
    // render callback is stopped.
    int input_frames_{};
    std::vector<std::vector<float>> input_;
    std::vector<float*> input_write_;
    std::vector<const float*> input_read_;
    std::vector<const float*> input_silent_;  // null pointers: no input

    // Declared last so both endpoints stop before anything they call into.
    std::unique_ptr<juce::AudioIODevice> capture_;
    std::unique_ptr<juce::AudioIODevice> render_;
};

}  // namespace patchtray
