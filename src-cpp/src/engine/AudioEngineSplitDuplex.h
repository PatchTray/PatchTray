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
//
// The callback goes through a pass-through (StatusCallback) that also publishes
// the device's discontinuity count and latencies as atomics. JUCE deletes and
// recreates a WASAPI device's clients on the message thread when an endpoint
// changes format, so only the device's own callback may read those values while
// the session runs. The control thread reads the published copies.
//
// The one exception is the explicitly requested INDEPENDENT route (WASAPI
// shared only), whose endpoints live in different containers and therefore run
// on different clocks. The session then owns an IndependentDuplexDevice, which
// converts capture into the render clock domain (IndependentInputBridge) and
// still presents one device with one callback to the engine.

#include "IndependentInputBridge.h"

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <mutex>
#include <utility>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>

namespace patchtray {

class IndependentDuplexDevice;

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
    // 0 selects the endpoint's default format. For an independent route these
    // apply to the render endpoint; capture always uses its native format.
    double sample_rate{0.0};
    int buffer_size{0};
    // Used only when sample_rate or buffer_size is 0: the value to open at if
    // the device offers and accepts it. Otherwise the device default is used, so
    // a format that has gone away can never block recovery. When the device
    // takes only one of the two, the rate wins. Compare sample_rate() and
    // block_frames() afterwards.
    double preferred_sample_rate{0.0};
    int preferred_buffer_size{0};
    // Joins two separately clocked endpoints through the drift-corrected bridge.
    bool independent{false};
    BridgeLatencyProfile latency_profile{BridgeLatencyProfile::balanced};
};

// Plain copies for telemetry, taken together so one tick sees one state.
struct IndependentRouteSnapshot {
    bool active{};
    bool running{};
    double capture_rate{};
    double render_rate{};
    int capture_block{};
    int render_block{};
    double fill{};
    double target{};
    double correction_ppm{};
    std::uint64_t primes{};
    std::uint64_t underruns{};
    std::uint64_t overflows{};
    std::uint64_t recenters{};
    std::uint64_t capture_restarts{};

    [[nodiscard]] std::uint64_t discontinuities() const noexcept {
        return underruns + overflows + recenters;
    }
};

struct SplitSessionSample {
    bool present{};
    bool open{};
    bool playing{};
    int device_xruns{-1};  // -1 means the backend has no counter
    int input_latency{};
    int output_latency{};
    IndependentRouteSnapshot route;
};

class SplitDuplexSession {
public:
    // callback is the engine's AudioIODeviceCallback (the AudioEngineCallback in
    // production; a counting fake in tests). start() attaches it to the one
    // full-duplex device, so it receives both directions in a single callback
    // exactly like the ASIO path.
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

    // The only member the control thread may use, and only through
    // SplitSessionSlot. Reads atomics and isPlaying(); never blocks.
    [[nodiscard]] SplitSessionSample sample() const noexcept;

    // --- Independent route only ----------------------------------------------
    [[nodiscard]] bool is_independent() const noexcept {
        return independent_device_ != nullptr;
    }
    [[nodiscard]] const IndependentRouteStats& route_stats() const noexcept {
        return route_stats_;
    }
    // The last open() failed because the two formats cannot be combined, which
    // retrying the same devices cannot fix.
    [[nodiscard]] bool route_format_rejected() const noexcept {
        return route_format_rejected_;
    }
    // True from start() until captured audio has reached the engine. Never true
    // for a paired session, whose device delivers both directions together.
    [[nodiscard]] bool awaiting_input() const noexcept;

private:
    // Forwards every notification unchanged. No locks and no allocation.
    class StatusCallback final : public juce::AudioIODeviceCallback {
    public:
        explicit StatusCallback(SplitDuplexSession& owner) noexcept
            : owner_(owner) {}
        void audioDeviceAboutToStart(juce::AudioIODevice* device) override;
        void audioDeviceStopped() override;
        void audioDeviceError(const juce::String& message) override;
        void audioDeviceIOCallbackWithContext(
            const float* const* input, int input_channels, float* const* output,
            int output_channels, int frames,
            const juce::AudioIODeviceCallbackContext& context) override;

    private:
        void publish() noexcept;

        SplitDuplexSession& owner_;
        // Set before the first callback of each start.
        juce::AudioIODevice* device_{};
    };

    juce::AudioIODeviceCallback& callback_;
    std::atomic<int> published_xruns_{-1};
    std::atomic<int> published_input_latency_{0};
    std::atomic<int> published_output_latency_{0};
    // The device calls into both of these, so they must outlive device_.
    StatusCallback status_callback_{*this};
    IndependentRouteStats route_stats_;
    std::unique_ptr<juce::AudioIODevice> device_;
    // Non-owning view of device_; null for a paired session.
    IndependentDuplexDevice* independent_device_{};
    bool route_format_rejected_{};
    juce::String last_error_;
    bool is_open_{};
    bool is_started_{};
};

// Holds the one active session. The message thread owns it: only that thread may
// assign, reset, or use operator->. The control thread may only call sample().
//
// The mutex covers the pointer swap and the sample, nothing else. A session is
// detached under the lock and closed after it is released, so telemetry never
// sees a device that is being torn down and never waits for a slow driver. No
// audio callback takes this lock, and neither critical section calls into code
// that takes another one, so it cannot take part in a deadlock.
class SplitSessionSlot {
public:
    SplitSessionSlot() = default;
    ~SplitSessionSlot() { reset(); }
    SplitSessionSlot(const SplitSessionSlot&) = delete;
    SplitSessionSlot& operator=(const SplitSessionSlot&) = delete;

    // Publishes an opened and started session and closes the previous one.
    SplitSessionSlot& operator=(
        std::unique_ptr<SplitDuplexSession> next) noexcept {
        replace(std::move(next));
        return *this;
    }
    // Detaches the session, then stops and closes its device.
    void reset() noexcept { replace(nullptr); }

    [[nodiscard]] SplitDuplexSession* operator->() const noexcept {
        return session_.get();
    }
    [[nodiscard]] explicit operator bool() const noexcept {
        return session_ != nullptr;
    }
    friend bool operator==(const SplitSessionSlot& slot,
                           std::nullptr_t) noexcept {
        return slot.session_ == nullptr;
    }

    // Any thread. `present` is false when no session is published.
    [[nodiscard]] SplitSessionSample sample() const noexcept;

private:
    void replace(std::unique_ptr<SplitDuplexSession> next) noexcept;

    mutable std::mutex mutex_;
    std::unique_ptr<SplitDuplexSession> session_;
};

}  // namespace patchtray
