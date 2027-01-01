#include "IndependentInputBridge.h"

#include <algorithm>
#include <bit>
#include <cmath>
#include <cstring>
#include <utility>

#if defined(_M_X64) || defined(__x86_64__)
#define PATCHTRAY_BRIDGE_SSE 1
#include <xmmintrin.h>
#endif

namespace patchtray {

namespace {

constexpr double kPi = 3.14159265358979323846;

// --- Converter design --------------------------------------------------------
// Relative to the lower of the two rates: -6 dB at 0.45 fs, flat to about
// 0.407 fs, and in the stopband from about 0.493 fs. That keeps the passband
// through 17.6 kHz at 44.1 kHz and rejects everything that would fold back.
constexpr double kCutoff = 0.45;
constexpr double kHalfWidth = 36.0;
constexpr double kKaiserBeta = 9.62;  // 0.1102 * (96 dB - 8.7)

// --- Drift servo ---------------------------------------------------------------
// PI control of ring occupancy in seconds, natural frequency 0.2 rad/s with
// unity damping, behind a one second low-pass. The slew limit keeps pitch
// movement far below audibility.
constexpr double kSmoothingSeconds = 1.0;
constexpr double kProportionalPpm = 0.4e6;  // ppm per second of error
constexpr double kIntegralPpm = 0.04e6;     // ppm per second of error, per second
constexpr double kSlewPpmPerSecond = 500.0;

constexpr double kFadeSeconds = 0.010;

double bessel_i0(double x) noexcept {
    const double quarter = 0.25 * x * x;
    double term = 1.0;
    double sum = 1.0;
    for (int k = 1; k < 64; ++k) {
        term *= quarter / (static_cast<double>(k) * static_cast<double>(k));
        sum += term;
        if (term < sum * 1.0e-17) break;
    }
    return sum;
}

double sinc(double x) noexcept {
    if (std::abs(x) < 1.0e-9) return 1.0;
    const double px = kPi * x;
    return std::sin(px) / px;
}

double stretch_for_ratio(double base_ratio) noexcept {
    return std::max(1.0, base_ratio);
}

// weights = a + (b - a) * t
void interpolate_rows(const float* a, const float* b, float t, float* weights,
                      int taps) noexcept {
#if defined(PATCHTRAY_BRIDGE_SSE)
    const __m128 blend = _mm_set1_ps(t);
    for (int i = 0; i < taps; i += 4) {
        const __m128 low = _mm_loadu_ps(a + i);
        const __m128 high = _mm_loadu_ps(b + i);
        _mm_storeu_ps(weights + i,
                      _mm_add_ps(low, _mm_mul_ps(blend, _mm_sub_ps(high, low))));
    }
#else
    for (int i = 0; i < taps; ++i) weights[i] = a[i] + (b[i] - a[i]) * t;
#endif
}

float dot(const float* weights, const float* samples, int taps) noexcept {
#if defined(PATCHTRAY_BRIDGE_SSE)
    __m128 sum = _mm_setzero_ps();
    for (int i = 0; i < taps; i += 4) {
        sum = _mm_add_ps(sum, _mm_mul_ps(_mm_loadu_ps(weights + i),
                                         _mm_loadu_ps(samples + i)));
    }
    alignas(16) float lanes[4];
    _mm_store_ps(lanes, sum);
    return (lanes[0] + lanes[1]) + (lanes[2] + lanes[3]);
#else
    float sum = 0.0f;
    for (int i = 0; i < taps; ++i) sum += weights[i] * samples[i];
    return sum;
#endif
}

std::uint64_t pack_stamp(std::uint64_t index, std::uint64_t now_us) noexcept {
    return (static_cast<std::uint64_t>(static_cast<std::uint32_t>(now_us)) << 32) |
           static_cast<std::uint64_t>(static_cast<std::uint32_t>(index));
}

// Signed distance between two monotonic indices.
double distance(std::uint64_t later, std::uint64_t earlier) noexcept {
    return static_cast<double>(static_cast<std::int64_t>(later - earlier));
}

}  // namespace

// --- Kernel --------------------------------------------------------------------

int BridgeKernel::half_for_ratio(double base_ratio) noexcept {
    // Even, so taps() is a multiple of four for the vector loops.
    const int half = static_cast<int>(
        std::ceil(kHalfWidth * stretch_for_ratio(base_ratio)));
    return half + (half & 1);
}

BridgeKernel::BridgeKernel(double base_ratio) : half_(half_for_ratio(base_ratio)) {
    const int width = taps();
    rows_.resize(static_cast<std::size_t>(kPhases + 1) *
                 static_cast<std::size_t>(width));
    const double cutoff = 2.0 * kCutoff / stretch_for_ratio(base_ratio);
    const double window_scale = 1.0 / bessel_i0(kKaiserBeta);
    std::vector<double> row_values(static_cast<std::size_t>(width));

    for (int phase = 0; phase <= kPhases; ++phase) {
        const double fraction =
            static_cast<double>(phase) / static_cast<double>(kPhases);
        double sum = 0.0;
        for (int tap = 0; tap < width; ++tap) {
            const double x = static_cast<double>(tap - half_ + 1) - fraction;
            const double edge = x / static_cast<double>(half_);
            const double inside = std::max(0.0, 1.0 - edge * edge);
            const double value = sinc(cutoff * x) *
                                 bessel_i0(kKaiserBeta * std::sqrt(inside)) *
                                 window_scale;
            row_values[static_cast<std::size_t>(tap)] = value;
            sum += value;
        }
        // Unity DC gain in every phase; otherwise the residual ripple would
        // modulate the signal at the phase rate.
        float* destination = rows_.data() + static_cast<std::size_t>(phase) *
                                                static_cast<std::size_t>(width);
        for (int tap = 0; tap < width; ++tap) {
            destination[tap] = static_cast<float>(
                row_values[static_cast<std::size_t>(tap)] / sum);
        }
    }
}

// --- Configuration (message thread) ----------------------------------------------

BridgeConfigResult IndependentInputBridge::make_plan(const BridgeFormat& format,
                                                     Plan& plan) noexcept {
    const auto rate_valid = [](double rate) {
        return std::isfinite(rate) && rate >= bridge_limits::kMinimumRate &&
               rate <= bridge_limits::kMaximumRate;
    };
    const auto block_valid = [](int block) {
        return block > 0 && block <= bridge_limits::kMaximumBlock;
    };
    if (!rate_valid(format.capture_rate) || !rate_valid(format.render_rate) ||
        !block_valid(format.capture_block) || !block_valid(format.render_block)) {
        return BridgeConfigResult::unsupported_format;
    }

    double floor_seconds = 0.020;
    double jitter_seconds = 0.005;
    switch (format.profile) {
        case BridgeLatencyProfile::balanced:
            break;
        case BridgeLatencyProfile::safe:
            floor_seconds = 0.040;
            jitter_seconds = 0.020;
            break;
        case BridgeLatencyProfile::mirror:
            jitter_seconds = 0.010;
            break;
    }

    plan.base_ratio = format.capture_rate / format.render_rate;
    const int half = BridgeKernel::half_for_ratio(plan.base_ratio);
    plan.taps = 2 * half;

    // Occupancy is measured just before a pull and includes the part of the
    // next capture block that has elapsed but not arrived. The target must
    // therefore cover one capture block, one pull, the converter's look-ahead,
    // and scheduling jitter.
    const double capture_block = static_cast<double>(format.capture_block);
    const double pull = static_cast<double>(format.render_block) * plan.base_ratio;
    const double buffered = std::max(
        floor_seconds * format.capture_rate,
        capture_block + pull + jitter_seconds * format.capture_rate);
    if (buffered > bridge_limits::kMaximumTargetSeconds * format.capture_rate) {
        return BridgeConfigResult::buffer_limit;
    }
    plan.target = std::ceil(buffered) + static_cast<double>(half + 1);
    plan.high_water = plan.target + std::max(0.030 * format.capture_rate,
                                             2.0 * (capture_block + pull));

    const double required =
        std::max(4.0 * plan.target + 2.0 * capture_block,
                 plan.high_water + 2.0 * (capture_block + pull) +
                     static_cast<double>(plan.taps));
    if (required > static_cast<double>(bridge_limits::kMaximumRingFrames)) {
        return BridgeConfigResult::buffer_limit;
    }
    plan.required_ring_frames =
        std::bit_ceil(static_cast<std::size_t>(std::ceil(required)));
    return BridgeConfigResult::ok;
}

BridgeConfigResult IndependentInputBridge::prepare(const BridgeFormat& format,
                                                   int channels) {
    Plan plan;
    const auto result = make_plan(format, plan);
    if (result != BridgeConfigResult::ok) return result;
    if (channels <= 0) return BridgeConfigResult::unsupported_format;

    epoch_.store(nullptr, std::memory_order_release);
    epochs_.clear();
    active_ = nullptr;

    channels_ = channels;
    capacity_ = std::max(bridge_limits::kMinimumRingFrames,
                         plan.required_ring_frames);
    mask_ = capacity_ - 1;
    // Headroom lets a capture endpoint move to a higher rate without a reopen.
    mirror_ = std::max<std::size_t>(1024, static_cast<std::size_t>(plan.taps));
    ring_.assign(static_cast<std::size_t>(channels),
                 std::vector<float>(capacity_ + mirror_, 0.0f));
    weights_.assign(mirror_, 0.0f);

    write_index_.store(0, std::memory_order_relaxed);
    released_index_.store(0, std::memory_order_relaxed);
    write_stamp_.store(0, std::memory_order_relaxed);
    dropped_blocks_.store(0, std::memory_order_relaxed);
    dropping_ = false;
    running_ = false;
    start_index_ = 0;
    position_ = 0;
    fraction_ = 0.0;
    dropped_blocks_seen_ = 0;
    gain_ = 0.0;
    smoothed_error_ = 0.0;
    integral_ppm_ = 0.0;
    correction_ppm_ = 0.0;

    publish_epoch(format, plan);
    return BridgeConfigResult::ok;
}

BridgeConfigResult IndependentInputBridge::reconfigure(const BridgeFormat& format) {
    Plan plan;
    const auto result = make_plan(format, plan);
    if (result != BridgeConfigResult::ok) return result;
    if (epochs_.empty() || epochs_.size() >= bridge_limits::kMaximumEpochs ||
        plan.required_ring_frames > capacity_ ||
        static_cast<std::size_t>(plan.taps) > mirror_) {
        return BridgeConfigResult::capacity_exceeded;
    }
    publish_epoch(format, plan);
    return BridgeConfigResult::ok;
}

void IndependentInputBridge::publish_epoch(const BridgeFormat& format,
                                           const Plan& plan) {
    auto epoch = std::make_unique<Epoch>();
    if (!epochs_.empty() && epochs_.back()->base_ratio == plan.base_ratio) {
        epoch->kernel = epochs_.back()->kernel;
    } else {
        epoch->kernel = std::make_shared<const BridgeKernel>(plan.base_ratio);
    }
    epoch->capture_rate = format.capture_rate;
    epoch->render_rate = format.render_rate;
    epoch->capture_block = static_cast<double>(format.capture_block);
    epoch->base_ratio = plan.base_ratio;
    epoch->target = plan.target;
    epoch->high_water = plan.high_water;
    epoch->start_index = write_index_.load(std::memory_order_acquire);

    format_ = format;
    target_seconds_ = plan.target / format.capture_rate;
    stats_.capture_rate_hz.store(format.capture_rate, std::memory_order_relaxed);
    stats_.render_rate_hz.store(format.render_rate, std::memory_order_relaxed);
    stats_.capture_block_frames.store(format.capture_block,
                                      std::memory_order_relaxed);
    stats_.render_block_frames.store(format.render_block,
                                     std::memory_order_relaxed);
    stats_.target_frames.store(plan.target, std::memory_order_relaxed);

    const Epoch* published = epoch.get();
    epochs_.push_back(std::move(epoch));
    epoch_.store(published, std::memory_order_release);
}

// --- Capture thread ------------------------------------------------------------------

void IndependentInputBridge::push(const float* const* input, int input_channels,
                                  int frames, std::uint64_t now_us) noexcept {
    if (frames <= 0 || capacity_ == 0) return;
    const auto count = static_cast<std::size_t>(frames);
    const auto write = write_index_.load(std::memory_order_relaxed);
    const auto released = released_index_.load(std::memory_order_acquire);
    if (count > capacity_ || write - released > capacity_ - count) {
        // The reader owns its index, so the producer drops the new block and
        // reports the gap. The reader then discards everything before it.
        dropped_blocks_.fetch_add(1, std::memory_order_release);
        if (!std::exchange(dropping_, true)) {
            stats_.overflow_count.fetch_add(1, std::memory_order_relaxed);
        }
        return;
    }
    dropping_ = false;

    const auto begin = static_cast<std::size_t>(write) & mask_;
    const auto first = std::min(count, capacity_ - begin);
    const auto second = count - first;
    for (int channel = 0; channel < channels_; ++channel) {
        float* ring = ring_[static_cast<std::size_t>(channel)].data();
        const float* source = input != nullptr && channel < input_channels
                                  ? input[channel]
                                  : nullptr;
        const auto store = [&](std::size_t offset, std::size_t source_offset,
                               std::size_t length) noexcept {
            if (length == 0) return;
            if (source != nullptr) {
                std::memcpy(ring + offset, source + source_offset,
                            length * sizeof(float));
            } else {
                std::memset(ring + offset, 0, length * sizeof(float));
            }
            if (offset < mirror_) {
                const auto mirrored = std::min(length, mirror_ - offset);
                std::memcpy(ring + capacity_ + offset, ring + offset,
                            mirrored * sizeof(float));
            }
        };
        store(begin, 0, first);
        store(0, first, second);
    }

    const auto next = write + count;
    write_index_.store(next, std::memory_order_release);
    write_stamp_.store(pack_stamp(next, now_us), std::memory_order_release);
}

// --- Render thread -------------------------------------------------------------------

void IndependentInputBridge::release_through(std::uint64_t index) noexcept {
    if (index > released_index_.load(std::memory_order_relaxed)) {
        released_index_.store(index, std::memory_order_release);
    }
}

void IndependentInputBridge::begin_priming(
    std::uint64_t first_usable_index) noexcept {
    // Only frames that have never been rendered may be used again.
    running_ = false;
    start_index_ = std::max(start_index_, first_usable_index);
    release_through(start_index_);
}

int IndependentInputBridge::producible_frames(std::uint64_t written, double ratio,
                                              int wanted, int half) const noexcept {
    // An output frame at position p reads input frames up to floor(p) + half.
    const double last_position = distance(written, position_) -
                                 static_cast<double>(half) - 1.0;
    if (last_position < 0.0) return 0;
    const double limit = (last_position + 1.0 - fraction_) / ratio;
    if (limit <= 0.0) return 0;
    int count = limit >= static_cast<double>(wanted)
                    ? wanted
                    : static_cast<int>(std::ceil(limit));
    // Re-check with the exact expression convert() uses.
    while (count > 0 &&
           std::floor(fraction_ + static_cast<double>(count - 1) * ratio) >
               last_position) {
        --count;
    }
    return count;
}

void IndependentInputBridge::convert(float* const* output, int frames,
                                     double ratio,
                                     const BridgeKernel& kernel) noexcept {
    const int taps = kernel.taps();
    const std::uint64_t history = static_cast<std::uint64_t>(kernel.half() - 1);
    for (int frame = 0; frame < frames; ++frame) {
        const double offset = fraction_ + static_cast<double>(frame) * ratio;
        const double whole = std::floor(offset);
        const double phase =
            (offset - whole) * static_cast<double>(BridgeKernel::kPhases);
        const int row = std::min(static_cast<int>(phase), BridgeKernel::kPhases - 1);
        interpolate_rows(kernel.row(row), kernel.row(row + 1),
                         static_cast<float>(phase - static_cast<double>(row)),
                         weights_.data(), taps);
        const auto first = static_cast<std::size_t>(
            position_ + static_cast<std::uint64_t>(whole) - history) & mask_;
        for (int channel = 0; channel < channels_; ++channel) {
            output[channel][frame] =
                dot(weights_.data(),
                    ring_[static_cast<std::size_t>(channel)].data() + first, taps);
        }
    }
    const double advanced = fraction_ + static_cast<double>(frames) * ratio;
    const double whole = std::floor(advanced);
    position_ += static_cast<std::uint64_t>(whole);
    fraction_ = advanced - whole;
}

void IndependentInputBridge::update_correction(double fill, int frames,
                                               const Epoch& epoch) noexcept {
    const double elapsed = static_cast<double>(frames) / epoch.render_rate;
    const double error = (fill - epoch.target) / epoch.capture_rate;
    smoothed_error_ +=
        (error - smoothed_error_) * (elapsed / (kSmoothingSeconds + elapsed));

    // A fuller ring raises the ratio, which consumes capture frames faster.
    const double requested = kProportionalPpm * smoothed_error_ + integral_ppm_;
    const double limited =
        std::clamp(requested, -bridge_limits::kMaximumCorrectionPpm,
                   bridge_limits::kMaximumCorrectionPpm);
    const double step = kSlewPpmPerSecond * elapsed;
    const double change = limited - correction_ppm_;
    correction_ppm_ += std::clamp(change, -step, step);

    // Anti-windup covers both limits: hold the integral while the output is
    // limited and the error would push it further the same way.
    const bool constrained = requested != limited || std::abs(change) > step;
    const bool pushing_up = requested > limited || change > step;
    if (!constrained || (smoothed_error_ > 0.0) != pushing_up) {
        integral_ppm_ = std::clamp(
            integral_ppm_ + kIntegralPpm * smoothed_error_ * elapsed,
            -bridge_limits::kMaximumCorrectionPpm,
            bridge_limits::kMaximumCorrectionPpm);
    }
}

void IndependentInputBridge::pull(float* const* output, int frames,
                                  std::uint64_t now_us) noexcept {
    if (output == nullptr || frames <= 0) return;
    const auto silence_from = [&](int first) noexcept {
        if (first >= frames) return;
        for (int channel = 0; channel < channels_; ++channel) {
            std::memset(output[channel] + first, 0,
                        static_cast<std::size_t>(frames - first) * sizeof(float));
        }
    };

    const Epoch* epoch = epoch_.load(std::memory_order_acquire);
    if (epoch == nullptr) {
        silence_from(0);
        return;
    }
    if (epoch != active_) {
        active_ = epoch;
        smoothed_error_ = 0.0;
        integral_ppm_ = 0.0;
        correction_ppm_ = 0.0;
        begin_priming(epoch->start_index);
    }

    // Load the write index before the gap counter: if frames recorded after a
    // gap are visible here, the gap is visible too.
    const auto written = write_index_.load(std::memory_order_acquire);
    const auto dropped = dropped_blocks_.load(std::memory_order_acquire);
    if (dropped != dropped_blocks_seen_) {
        dropped_blocks_seen_ = dropped;
        begin_priming(written);
    }

    // Estimate the newest captured frame, including the part of the next block
    // that has elapsed. Without it, occupancy would be a sawtooth one capture
    // block tall and the servo would chase the callback phase.
    const auto stamp = write_stamp_.load(std::memory_order_acquire);
    const auto stamped_index =
        written + static_cast<std::uint64_t>(static_cast<std::int64_t>(
                      static_cast<std::int32_t>(static_cast<std::uint32_t>(stamp) -
                                                static_cast<std::uint32_t>(written))));
    const auto elapsed_us = static_cast<std::int32_t>(
        static_cast<std::uint32_t>(now_us) - static_cast<std::uint32_t>(stamp >> 32));
    const double pending =
        std::clamp(static_cast<double>(elapsed_us) * 1.0e-6 * epoch->capture_rate,
                   0.0, epoch->capture_block);

    const BridgeKernel& kernel = *epoch->kernel;
    const int half = kernel.half();

    if (!running_) {
        const double fresh = distance(stamped_index, start_index_) + pending;
        stats_.fill_frames.store(std::max(0.0, fresh), std::memory_order_relaxed);
        stats_.correction_ppm.store(correction_ppm_, std::memory_order_relaxed);
        if (written <= start_index_ ||
            fresh < epoch->target + static_cast<double>(half)) {
            stats_.running.store(false, std::memory_order_relaxed);
            silence_from(0);
            return;
        }
        const double origin = fresh - epoch->target;
        const double whole = std::floor(origin);
        position_ = start_index_ + static_cast<std::uint64_t>(whole);
        fraction_ = origin - whole;
        running_ = true;
        gain_ = 0.0;
        smoothed_error_ = 0.0;
        stats_.running.store(true, std::memory_order_relaxed);
        stats_.prime_count.fetch_add(1, std::memory_order_release);
    }

    const double fill =
        distance(stamped_index, position_) - fraction_ + pending;
    const double ratio = epoch->base_ratio * (1.0 + correction_ppm_ * 1.0e-6);
    const int available = producible_frames(written, ratio, frames, half);
    const bool starved = available < frames;
    const bool excessive = !starved && fill > epoch->high_water;

    convert(output, available, ratio, kernel);
    silence_from(available);
    release_through(position_ - static_cast<std::uint64_t>(half - 1));

    const int fade_frames =
        std::max(1, static_cast<int>(kFadeSeconds * epoch->render_rate));
    if (starved || excessive) {
        const int length = std::min(available, fade_frames);
        const int first = available - length;
        for (int channel = 0; channel < channels_; ++channel) {
            const float gain = static_cast<float>(gain_);
            for (int frame = 0; frame < first; ++frame) {
                output[channel][frame] *= gain;
            }
            for (int frame = 0; frame < length; ++frame) {
                output[channel][first + frame] *=
                    gain * static_cast<float>(length - 1 - frame) /
                    static_cast<float>(length);
            }
        }
        (starved ? stats_.underrun_count : stats_.recenter_count)
            .fetch_add(1, std::memory_order_relaxed);
        stats_.running.store(false, std::memory_order_relaxed);
        begin_priming(position_);
    } else {
        if (gain_ < 1.0) {
            const double step = 1.0 / static_cast<double>(fade_frames);
            for (int channel = 0; channel < channels_; ++channel) {
                double gain = gain_;
                for (int frame = 0; frame < frames; ++frame) {
                    gain = std::min(1.0, gain + step);
                    output[channel][frame] *= static_cast<float>(gain);
                }
            }
            gain_ = std::min(1.0, gain_ + step * static_cast<double>(frames));
        }
        update_correction(fill, frames, *epoch);
    }

    stats_.fill_frames.store(fill, std::memory_order_relaxed);
    stats_.correction_ppm.store(correction_ppm_, std::memory_order_relaxed);
}

// --- Advisory instability monitor (control thread) -------------------------------------

bool RouteInstabilityMonitor::observe(std::uint64_t session_generation,
                                      std::uint64_t discontinuity_count,
                                      std::uint64_t now_ms) noexcept {
    if (!armed || generation != session_generation) {
        generation = session_generation;
        armed = true;
        reported = false;
        window_start_ms = now_ms;
        window_base_count = discontinuity_count;
        return false;
    }
    if (discontinuity_count < window_base_count || now_ms < window_start_ms ||
        now_ms - window_start_ms > kWindowMs) {
        window_start_ms = now_ms;
        window_base_count = discontinuity_count;
        return false;
    }
    if (reported || discontinuity_count - window_base_count < kThreshold) {
        return false;
    }
    reported = true;
    return true;
}

}  // namespace patchtray
