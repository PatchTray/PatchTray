#pragma once

// Clock-crossing input bridge for the independent Windows Audio route
// (docs/independent-device-routing-spec.md sections 4 and 5).
//
// Two endpoints in different containers have different clocks, even when both
// report 48 kHz. The render endpoint is the clock authority: its callback runs
// the graph, exactly as in the paired path. The capture endpoint therefore has
// to be converted into the render clock domain, and that is all this class does:
//
//   capture callback --push()--> bounded ring --pull()--> render callback
//                                 (capture rate)  adaptive band-limited SRC
//
// One streaming windowed-sinc converter handles the nominal ratio (44.1 -> 48)
// and the drift correction together, so 1:1 routes do not change delay or
// history when drift starts.
//
// REAL-TIME CONTRACT: push() and pull() never allocate, lock, wait, log, or
// call the OS. prepare()/reconfigure() allocate and belong to the message
// thread. push() has exactly one caller thread (capture) and pull() exactly one
// (render); neither ever touches the other's index. A live reconfigure()
// publishes one immutable Epoch pointer, so the consumer can never observe a
// half-updated format.
//
// This header is deliberately free of JUCE and Windows types so the clock and
// DSP behavior can be tested with synthetic time.

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <initializer_list>
#include <memory>
#include <vector>

namespace patchtray {

// Extra scheduling margin held in the ring. The wire names are "balanced" and
// "safe". Actual targets are reported in IndependentRouteStats, not implied by
// the profile name.
enum class BridgeLatencyProfile : std::uint8_t {
    balanced = 0,
    safe,
    // "balanced" for the headphone copy. Its producer pushes after the plug-ins
    // have run, so their varying run time makes blocks arrive late. Never used
    // for the main route.
    mirror,
};

enum class BridgeConfigResult : std::uint8_t {
    ok = 0,
    // A rate, block size, or channel count is outside the qualified range.
    unsupported_format,
    // The latency target or ring bound cannot be met. Never clamped down.
    buffer_limit,
    // A live format change no longer fits the storage allocated by prepare().
    // The caller must reopen the session.
    capacity_exceeded,
};

struct BridgeFormat {
    double capture_rate{};
    int capture_block{};
    double render_rate{};
    int render_block{};
    BridgeLatencyProfile profile{BridgeLatencyProfile::balanced};

    bool operator==(const BridgeFormat&) const = default;
};

namespace bridge_limits {
inline constexpr double kMinimumRate = 8'000.0;
inline constexpr double kMaximumRate = 384'000.0;
inline constexpr int kMaximumBlock = 8'192;
inline constexpr std::size_t kMinimumRingFrames = 32'768;
inline constexpr std::size_t kMaximumRingFrames = 131'072;
inline constexpr double kMaximumTargetSeconds = 0.100;
// Physical clocks at +500 and -500 ppm differ by about 1000.5 ppm, so the
// correction range needs headroom beyond 1000 ppm.
inline constexpr double kMaximumCorrectionPpm = 2'000.0;
// Live format changes retain their epochs until the session closes because the
// render thread may still be reading one. This bounds that retention.
inline constexpr std::size_t kMaximumEpochs = 16;
}  // namespace bridge_limits

// Lock-free counters shared with the control thread. Written by the audio
// threads, read for telemetry only.
struct IndependentRouteStats {
    std::atomic<double> capture_rate_hz{0.0};
    std::atomic<double> render_rate_hz{0.0};
    std::atomic<int> capture_block_frames{0};
    std::atomic<int> render_block_frames{0};
    // Ring occupancy and its set point, in capture frames.
    std::atomic<double> fill_frames{0.0};
    std::atomic<double> target_frames{0.0};
    std::atomic<double> correction_ppm{0.0};
    std::atomic<bool> running{false};
    // Times the ring reached its target and input audio started or resumed.
    std::atomic<std::uint64_t> prime_count{0};
    // The render callback needed input that had not arrived.
    std::atomic<std::uint64_t> underrun_count{0};
    // The ring was full and captured audio was dropped. One outage counts once,
    // however many blocks it lasts.
    std::atomic<std::uint64_t> overflow_count{0};
    // Excess latency was discarded after a render stall.
    std::atomic<std::uint64_t> recenter_count{0};
    // The capture endpoint restarted itself (for example on a format change).
    std::atomic<std::uint64_t> capture_restart_count{0};
    std::atomic<std::uint64_t> capture_callback_count{0};
    // Millisecond counter of the latest capture callback (wraps).
    std::atomic<std::uint32_t> last_capture_ms{0};

    [[nodiscard]] std::uint64_t discontinuity_count() const noexcept {
        return underrun_count.load(std::memory_order_relaxed) +
               overflow_count.load(std::memory_order_relaxed) +
               recenter_count.load(std::memory_order_relaxed);
    }

    // Neither audio callback may be running.
    void reset() noexcept {
        for (auto* value : {&capture_rate_hz, &render_rate_hz, &fill_frames,
                            &target_frames, &correction_ppm}) {
            value->store(0.0, std::memory_order_relaxed);
        }
        for (auto* value : {&capture_block_frames, &render_block_frames}) {
            value->store(0, std::memory_order_relaxed);
        }
        for (auto* value :
             {&prime_count, &underrun_count, &overflow_count, &recenter_count,
              &capture_restart_count, &capture_callback_count}) {
            value->store(0, std::memory_order_relaxed);
        }
        running.store(false, std::memory_order_relaxed);
        last_capture_ms.store(0, std::memory_order_relaxed);
    }
};

// Immutable polyphase Kaiser-windowed sinc bank. When the ratio decimates, the
// cutoff and support scale with it, so the filter is also the anti-alias filter.
class BridgeKernel {
public:
    static constexpr int kPhases = 512;

    // Capture frames consumed per rendered frame.
    explicit BridgeKernel(double base_ratio);

    [[nodiscard]] int half() const noexcept { return half_; }
    [[nodiscard]] int taps() const noexcept { return 2 * half_; }
    [[nodiscard]] const float* row(int phase) const noexcept {
        return rows_.data() + static_cast<std::size_t>(phase) *
                                  static_cast<std::size_t>(taps());
    }

    // Half support in frames for a ratio, without building the bank.
    [[nodiscard]] static int half_for_ratio(double base_ratio) noexcept;

private:
    int half_{};
    std::vector<float> rows_;  // (kPhases + 1) rows of taps() coefficients
};

class IndependentInputBridge {
public:
    explicit IndependentInputBridge(IndependentRouteStats& stats) noexcept
        : stats_(stats) {}

    IndependentInputBridge(const IndependentInputBridge&) = delete;
    IndependentInputBridge& operator=(const IndependentInputBridge&) = delete;

    // Allocates the ring and publishes the first epoch. Neither audio callback
    // may be running.
    [[nodiscard]] BridgeConfigResult prepare(const BridgeFormat& format,
                                             int channels);

    // Publishes a new epoch without touching the ring storage. Safe while
    // either callback runs. Frames already in the ring are never replayed.
    [[nodiscard]] BridgeConfigResult reconfigure(const BridgeFormat& format);

    // Capture thread. Missing channels are stored as silence.
    void push(const float* const* input, int input_channels, int frames,
              std::uint64_t now_us) noexcept;

    // Render thread. Always writes `frames` samples to every channel; silence
    // whenever the ring is priming or starved.
    void pull(float* const* output, int frames, std::uint64_t now_us) noexcept;

    [[nodiscard]] int channels() const noexcept { return channels_; }
    [[nodiscard]] const BridgeFormat& format() const noexcept { return format_; }
    // Capture-to-graph delay held by the ring at its set point.
    [[nodiscard]] double target_seconds() const noexcept { return target_seconds_; }

private:
    struct Epoch {
        std::shared_ptr<const BridgeKernel> kernel;
        double capture_rate{};
        double render_rate{};
        double capture_block{};
        double base_ratio{};
        double target{};
        double high_water{};
        // Frames before this index belong to an older stream.
        std::uint64_t start_index{};
    };

    struct Plan {
        double base_ratio{};
        double target{};
        double high_water{};
        std::size_t required_ring_frames{};
        int taps{};
    };

    [[nodiscard]] static BridgeConfigResult make_plan(const BridgeFormat& format,
                                                      Plan& plan) noexcept;
    void publish_epoch(const BridgeFormat& format, const Plan& plan);

    void begin_priming(std::uint64_t first_usable_index) noexcept;
    void release_through(std::uint64_t index) noexcept;
    [[nodiscard]] int producible_frames(std::uint64_t written, double ratio,
                                        int wanted, int half) const noexcept;
    void convert(float* const* output, int frames, double ratio,
                 const BridgeKernel& kernel) noexcept;
    void update_correction(double fill, int frames, const Epoch& epoch) noexcept;

    IndependentRouteStats& stats_;

    // --- Message thread ------------------------------------------------------
    BridgeFormat format_{};
    double target_seconds_{};
    std::vector<std::unique_ptr<const Epoch>> epochs_;

    // --- Fixed after prepare() -------------------------------------------------
    int channels_{};
    std::size_t capacity_{};  // power of two
    std::size_t mask_{};
    // The first `mirror_` frames are repeated after the ring so the converter
    // always reads one contiguous span.
    std::size_t mirror_{};
    std::vector<std::vector<float>> ring_;
    std::vector<float> weights_;

    // --- Shared ------------------------------------------------------------------
    std::atomic<const Epoch*> epoch_{nullptr};
    std::atomic<std::uint64_t> write_index_{0};     // capture thread writes
    std::atomic<std::uint64_t> released_index_{0};  // render thread writes
    // Low 32 bits: write index. High 32 bits: microseconds. One word, so the
    // consumer always sees a matching pair.
    std::atomic<std::uint64_t> write_stamp_{0};
    std::atomic<std::uint64_t> dropped_blocks_{0};  // capture thread writes

    // --- Capture thread ------------------------------------------------------------
    bool dropping_{};  // the previous block was dropped

    // --- Render thread -----------------------------------------------------------
    const Epoch* active_{};
    bool running_{};
    std::uint64_t start_index_{};
    std::uint64_t position_{};
    double fraction_{};
    std::uint64_t dropped_blocks_seen_{};
    double gain_{};
    double smoothed_error_{};
    double integral_ppm_{};
    double correction_ppm_{};
};

// Control-thread advisory for a route that keeps losing its input stream. Like
// the exclusive cadence warning, it never mutes, reroutes, or changes settings.
// It reports once per session generation.
struct RouteInstabilityMonitor {
    static constexpr std::uint64_t kWindowMs = 10'000;
    static constexpr std::uint64_t kThreshold = 5;

    std::uint64_t generation{};
    std::uint64_t window_start_ms{};
    std::uint64_t window_base_count{};
    bool armed{};
    bool reported{};

    [[nodiscard]] bool observe(std::uint64_t session_generation,
                               std::uint64_t discontinuity_count,
                               std::uint64_t now_ms) noexcept;
};

}  // namespace patchtray
