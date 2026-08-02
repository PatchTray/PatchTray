#pragma once

// Internal engine header declaring the split-duplex session surface implemented
// by AudioEngineSplitDuplex.cpp (general-device-io plan section 4.1 item 4), so
// AudioEngine::Impl can hold a SplitDuplexSession and the engine device layer
// can fill SplitDuplexOpenParams. This header is the SINGLE definition site for
// the class below; every non-trivial member function is defined out-of-line in
// AudioEngineSplitDuplex.cpp, which includes this header. The SEH guard helpers
// are implementation details and live in the .cpp's anonymous namespace.
//
// "Split" refers to the two SEPARATE endpoint identities (a capture and a render
// IMMDevice sharing one container) that the catalog correlates — NOT to two
// runtime devices. The session opens ONE full-duplex juce::AudioIODevice that
// owns both the WASAPI/DirectSound capture and render clients on a single JUCE
// thread: juce_WASAPI_windows.cpp createDevice() takes both directional names
// and builds one device with both client IDs, and juce_DirectSound_windows.cpp
// does the same. The engine's AudioIODeviceCallback is attached directly to that
// one device, ASIO-style — JUCE owns the capture/render synchronization and
// services both directions from one callback. There is NO PatchTray FIFO bridging
// the directions and NO sample-rate conversion. The one-device path removes
// PatchTray's former bridge/FIFO clocking defect. WASAPI-exclusive sub-default
// periods are nevertheless driver-dependent and are empirically
// cadence-qualified before use (AudioEngineCadenceProbe).

#include <memory>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>

namespace patchtray {

// --- Split session -------------------------------------------------------------

struct SplitDuplexOpenParams {
    // Exact backend type (WASAPI shared/exclusive or DirectSound) that owns
    // both endpoints, matched by JUCE type name by the caller. Must not be
    // null for a real open.
    juce::AudioIODeviceType* device_type{};
    // JUCE device names for the two endpoints of one container. Identity was
    // established by WindowsEndpointIdentity (endpoint/container IDs); the
    // names are used only for the JUCE open call, never for pairing.
    juce::String capture_device_name;
    juce::String render_device_name;
    int capture_channels{2};
    int render_channels{2};
    // 0 selects the endpoint's default format.
    double sample_rate{0.0};
    int buffer_size{0};
};

class SplitDuplexSession {
public:
    // callback is the engine's AudioIODeviceCallback (the AudioEngineCallback in
    // production; a counting fake in tests). It is attached directly to the one
    // full-duplex device in start(), so it receives both directions in a single
    // callback exactly like the ASIO path.
    explicit SplitDuplexSession(juce::AudioIODeviceCallback& callback) noexcept
        : callback_(callback) {}

    ~SplitDuplexSession();

    SplitDuplexSession(const SplitDuplexSession&) = delete;
    SplitDuplexSession& operator=(const SplitDuplexSession&) = delete;

    // Message thread only. Creates ONE full-duplex device from both endpoint
    // tokens (render name = output, capture name = input) and opens it with both
    // directional masks. The requested rate/buffer are passed through unchanged
    // (0 selects the device's combined default). On any failure the session is
    // left fully closed and last_error() describes the step that failed. Does
    // NOT start the device; call start() once the caller has validated the
    // actual negotiated format.
    bool open(const SplitDuplexOpenParams& params);

    // Message thread only. Attaches the callback and starts the device. Returns
    // false (leaving last_error() set) if the device does not report playing;
    // the caller owns the subsequent close().
    bool start();

    // Message thread only. Stops the device once (if started) and closes it;
    // safe to call on an already-closed session.
    void close() noexcept;

    [[nodiscard]] bool is_open() const noexcept { return is_open_; }
    [[nodiscard]] bool is_playing() const noexcept;
    [[nodiscard]] const juce::String& last_error() const noexcept { return last_error_; }

    // Actual negotiated format/latency/masks (valid after a successful open).
    [[nodiscard]] double sample_rate() const noexcept;
    [[nodiscard]] int block_frames() const noexcept;
    [[nodiscard]] int input_latency_samples() const noexcept;
    [[nodiscard]] int output_latency_samples() const noexcept;
    // Native device-reported under/overruns. JUCE's WASAPI implementation
    // increments this when the capture client reports
    // AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY. Returns -1 when the backend does
    // not expose a native counter or after the session has closed.
    [[nodiscard]] int device_xrun_count() const noexcept;
    [[nodiscard]] juce::BigInteger active_input_channels() const noexcept;
    [[nodiscard]] juce::BigInteger active_output_channels() const noexcept;

private:
    juce::AudioIODeviceCallback& callback_;
    std::unique_ptr<juce::AudioIODevice> device_;
    juce::String last_error_;
    bool is_open_{};
    bool is_started_{};
};

}  // namespace patchtray
