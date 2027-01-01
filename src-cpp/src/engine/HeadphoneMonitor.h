#pragma once

// Optional headphone copy of the main output.
//
//   main callback --on_block()--> IndependentInputBridge --pull()--> headphone
//   (one bounded copy)            (ring, rate and drift)             callback
//
// The headphones are a second, output-only Windows Audio (shared) device with
// its own clock. The main callback only copies one or two channels into the
// ring; resampling, gain, and ramps run on the headphone thread. Every failure
// ends the copy and never the main route. Nothing restarts it automatically.
//
// The main route is Windows Audio (shared) or ASIO. "Headphones" is the usual
// case, not a requirement: any shared playback device works, such as the input
// of a virtual cable.
//
// JSON INTERFACE
//
// Command 28, SetHeadphoneMonitor. Every field is required:
//   {"enabled":true,"output_endpoint_id":"...","primary_output_endpoint_id":"...",
//    "source_channels":[0,1],"gain_db":-24.0,"muted":false,"safe_buffer":false,
//    "token":"17","update_only":false}
//   {"enabled":false,"token":"18"}
//  - primary_output_endpoint_id: the main output of a Windows Audio (shared)
//    route. An ASIO route has no endpoint ID, so there the command carries
//      "primary_asio_driver":"..."
//    in its place: the exact, case-sensitive driver name. An enabled command
//    with both fields or with neither is invalid. The VoiceMeeter Insert drivers
//    are refused, because their output returns to the mixer.
//  - source_channels: one or two absolute main-output channels. The first feeds
//    headphone channel 1, the second channel 2. [3,3] plays channel 3 on both.
//  - gain_db: -60 to 0. token: 1 to 20 decimal digits.
//  - A command that changes only gain_db, muted, or token takes effect in place.
//    Any other change reopens the headphone device, never the main one.
//  - The newest command always wins. An invalid one stops the monitor.
//  - Optional update_only (false by default) is true for gain or mute gestures.
//    It may update an existing stream but can never open a device after a loss.
//
// Event 30, sent only on changes. `token` is that of the newest applied command:
//   {"status":"Running","token":"17","output_endpoint_id":"...","message":"",
//    "error_code":"","sample_rate":48000,"buffer_size":480,"latency_ms":37.5,
//    "xruns":0}
//  - Running: the headphone device has started.
//  - Stopped: disabled, or the main route was stopped or replaced.
//  - Disconnected: the headphones are not connected, or they or the main stream
//    went away while running. A main driver that resets counts as gone, even if
//    it returns by itself in the same format.
//  - Error: the request was invalid or the headphones could not be used.
//  - error_code: a device_error_code when the headphone device was refused before
//    it was opened, such as "virtual_cable_loop". Otherwise empty.
//  - sample_rate, buffer_size, and latency_ms are 0 unless Running. latency_ms
//    estimates the delay after the main callback. xruns counts gaps in the copy.
//  - output_endpoint_id is empty after a disable command. No event is sent while
//    the engine itself shuts down.
//  - Changes of status, device, format, or message are sent within about 33 ms.
//    A new token alone is sent at most every 100 ms, so an intermediate one can
//    be skipped. A new xrun count alone is sent at most every 5 seconds.

#include "IndependentInputBridge.h"
#include "PostFaderTap.h"

#include <array>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <limits>
#include <memory>
#include <string>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>

namespace patchtray {

inline constexpr int kHeadphoneChannels = 2;

struct HeadphoneMonitorRequest {
    bool enabled{};
    std::string token;
    std::string output_endpoint_id;
    // An enabled request names its main route with exactly one of these.
    std::string primary_output_endpoint_id;
    std::string primary_asio_driver;
    std::vector<int> source_channels;
    double gain_db{};
    bool muted{};
    bool safe_buffer{};
    bool update_only{};

    // True when the two differ only in what can change while running.
    [[nodiscard]] bool same_route(
        const HeadphoneMonitorRequest& other) const noexcept;
};

// Returns why the request is invalid, or an empty string. A valid token is
// filled in even when the rest is not.
[[nodiscard]] std::string parse_headphone_monitor_request(
    const std::string& payload, HeadphoneMonitorRequest& request);

// The main stream that a monitor copies, as its open device describes it.
struct HeadphoneMainStream {
    double sample_rate{};
    int block_frames{};
    juce::BigInteger output_channels;
    // ASIO only: AudioEngineCallback::start_generation(). A restarted driver is
    // another stream, whatever its format.
    std::uint64_t start_generation{};

    bool operator==(const HeadphoneMainStream&) const = default;
};

namespace headphone_status {
inline constexpr const char* kRunning = "Running";
inline constexpr const char* kStopped = "Stopped";
inline constexpr const char* kDisconnected = "Disconnected";
inline constexpr const char* kError = "Error";
}  // namespace headphone_status

struct HeadphoneMonitorState {
    std::string status{headphone_status::kStopped};
    std::string token;
    std::string output_endpoint_id;
    std::string message;
    std::string error_code;
    int sample_rate{};
    int buffer_size{};
    double latency_ms{};
    std::uint64_t xruns{};

    bool operator==(const HeadphoneMonitorState&) const = default;
};

[[nodiscard]] std::string headphone_monitor_state_json(
    const HeadphoneMonitorState& state);

// Applies the event limits described above.
[[nodiscard]] bool headphone_event_due(
    const HeadphoneMonitorState& sent, const HeadphoneMonitorState& current,
    std::chrono::steady_clock::duration since_sent) noexcept;

// One run of the headphone copy: opened once, closed once, never reused.
//
// The message thread owns it. Before destroying it, that thread must detach it
// from the main callback and close it; those two steps end both audio threads'
// access.
class HeadphoneMonitor final : public PostFaderTap,
                               private juce::AudioIODeviceCallback {
public:
    // Length of every ramp: start, stop, gain, and mute.
    static constexpr double kRampSeconds = 0.010;

    // The monitor goes silent for good once `stop_epoch` no longer equals
    // `epoch`. That lets the control thread silence it without reaching the
    // object. `request` must be valid.
    HeadphoneMonitor(const HeadphoneMonitorRequest& request,
                     const std::atomic<std::uint64_t>& stop_epoch,
                     std::uint64_t epoch);
    ~HeadphoneMonitor();

    HeadphoneMonitor(const HeadphoneMonitor&) = delete;
    HeadphoneMonitor& operator=(const HeadphoneMonitor&) = delete;

    // --- Message thread -------------------------------------------------------
    // Opens the device at its own format. On failure see last_error().
    [[nodiscard]] bool open(juce::AudioIODeviceType& type,
                            const juce::String& device_name, double main_rate,
                            int main_block);
    [[nodiscard]] bool start();
    void set_level(double gain_db, bool muted) noexcept;

    // Starts the final ramp to silence. There is no way back.
    void begin_stop() noexcept;
    // Waits until the device has played that ramp, not only received it: closing
    // the device discards what it still holds. Returns sooner if the device has
    // stopped calling.
    void wait_until_silent(std::chrono::milliseconds timeout) const noexcept;
    // No headphone callback runs after this returns.
    void close() noexcept;

    enum class Health { running, headphones_lost, headphones_unusable, main_lost };
    // Call regularly. `now` comes from now_us().
    [[nodiscard]] Health check(std::uint64_t now) noexcept;
    [[nodiscard]] static std::uint64_t now_us() noexcept;

    // Fills in format, latency, and xruns.
    void describe(HeadphoneMonitorState& state) const;
    [[nodiscard]] std::uint64_t xruns() const noexcept {
        return stats_.discontinuity_count();
    }
    [[nodiscard]] std::uint64_t epoch() const noexcept { return epoch_; }
    // Headphone channels in use: 1 on a mono device, whatever was requested.
    [[nodiscard]] int device_channels() const noexcept { return device_channels_; }
    [[nodiscard]] const std::string& last_error() const noexcept {
        return last_error_;
    }

    // --- Main audio thread ------------------------------------------------------
    void on_block(const float* const* outputs, const int* channels,
                  int channel_count, int frames) noexcept override;
    void on_silent_block(int frames) noexcept override;
    void on_stream_stopped() noexcept override;

private:
    // --- Headphone device -------------------------------------------------------
    void audioDeviceAboutToStart(juce::AudioIODevice* device) override;
    void audioDeviceStopped() override;
    void audioDeviceError(const juce::String& message) override;
    void audioDeviceIOCallbackWithContext(
        const float* const* input, int input_channels, float* const* output,
        int output_channels, int frames,
        const juce::AudioIODeviceCallbackContext& context) override;

    [[nodiscard]] bool fail(std::string message);
    // Reads the device's format. The headphone callback must not be running.
    [[nodiscard]] BridgeFormat adopt_device_format();
    [[nodiscard]] bool stopping() const noexcept;

    const std::array<int, kHeadphoneChannels> sources_;
    const int source_count_;
    const BridgeLatencyProfile profile_;
    const std::atomic<std::uint64_t>& stop_epoch_;
    const std::uint64_t epoch_;

    IndependentRouteStats stats_;
    IndependentInputBridge bridge_{stats_};

    // --- Message thread ---------------------------------------------------------
    double main_rate_{};
    int main_block_{};
    double rate_{};
    int block_{};
    int device_channels_{};
    bool started_before_{};
    std::uint64_t not_playing_since_{};  // 0 while playing
    std::string last_error_;

    // --- Shared -----------------------------------------------------------------
    std::atomic<float> level_{0.0f};
    std::atomic<bool> stopping_{false};
    std::atomic<bool> main_stopped_{false};
    std::atomic<bool> device_error_{false};
    std::atomic<bool> unusable_{false};
    // The device holds nothing but silence.
    std::atomic<bool> silent_{true};
    std::atomic<std::uint64_t> last_main_us_{0};
    std::atomic<std::uint64_t> last_headphone_us_{0};

    // --- Headphone callback, or while it is stopped -------------------------------
    std::array<std::vector<float>, kHeadphoneChannels> scratch_;
    std::array<float*, kHeadphoneChannels> scratch_write_{};
    int scratch_frames_{};
    int ramp_frames_{1};
    int ramp_left_{};
    float gain_{};
    float ramp_step_{};
    float ramp_target_{};
    // Zero frames in a row, and how many push all earlier sound out of the
    // device. A new device has played nothing, so it starts out silent.
    std::int64_t silent_frames_{std::numeric_limits<int>::max()};
    std::int64_t drain_frames_{};

    // Last, so that it is gone before anything its callback uses.
    std::unique_ptr<juce::AudioIODevice> device_;
};

}  // namespace patchtray
