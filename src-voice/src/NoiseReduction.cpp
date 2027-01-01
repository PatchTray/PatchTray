#include "NoiseReduction.h"
#include "RNNoiseBridge.h"

#include <algorithm>
#include <cmath>
#include <new>
#include <numbers>
#include <numeric>

#include <xmmintrin.h>

namespace patchtray::voice {
namespace {
using Stereo = std::array<float, 2>;
constexpr int kNativeRate = 48000;
constexpr float kScale = 32768.0f;

// One collected hop, two inside RNNoise, plus a fixed allowance per converter in
// host samples. At 96 kHz the output converter shares its allowance with inference.
constexpr int side_budget(int rate) noexcept {
    return rate == kNativeRate ? 0 : (3 * rate + 1999) / 2000;
}

// The 96 kHz output filter leaves 68 host samples for inference. Put the
// second convolution and first two GRUs 64 samples after analysis, and
// synthesis 64 after the first convolution. A 64-sample call can contain
// at most two adjacent stages, regardless of its starting offset.
constexpr int kOutputDelay96 = 76;
constexpr int kProcessingDelay96 = (side_budget(96000) - kOutputDelay96) / 2;
constexpr int kDetectionOffset96 = 64 / 2; // 32 samples on the 48 kHz model clock.
constexpr int kConvolutionOffset96 = kProcessingDelay96 - kDetectionOffset96;
static_assert(kConvolutionOffset96 > 0 && kConvolutionOffset96 < kDetectionOffset96);
static_assert(kOutputDelay96 + 2 * kProcessingDelay96 == side_budget(96000));

double bessel_i0(double x) noexcept {
    double sum = 1.0, term = 1.0;
    for (int k = 1; k <= 28; ++k) {
        term *= x * x / (4.0 * k * k);
        sum += term;
    }
    return sum;
}

// Rational polyphase windowed sinc. The channels share a phase clock and coefficients.
// Mirrored histories allow one contiguous dot product, including across wraparound.
class Converter {
public:
    bool prepare(int from, int to, double delay, double cutoff) noexcept {
        const int divisor = std::gcd(from, to);
        step_ = from / divisor;
        phases_ = to / divisor;
        taps_ = (static_cast<int>(2 * delay) + 4) & ~3;
        if (taps_ > kMaxTaps) return false;
        table_.reset(new (std::nothrow) float[phases_ * taps_]{});
        if (!table_) return false;
        const double beta = to == 96000 ? 9.8 : 8.6;
        const double scale = bessel_i0(beta);
        for (int p = 0; p < phases_; ++p) {
            float* row = table_.get() + p * taps_;
            double sum = 0.0;
            for (int j = 0; j < taps_; ++j) {
                const double t = j + static_cast<double>(p) / phases_ - delay;
                if (std::abs(t) > delay + 1e-9) continue;
                const double z = t / delay;
                const double window = bessel_i0(beta * std::sqrt(std::max(0.0, 1.0 - z * z))) / scale;
                const double angle = std::numbers::pi * t;
                const double h = window * (std::abs(t) < 1e-10 ? 2.0 * cutoff / from
                                             : std::sin(2.0 * angle * cutoff / from) / angle);
                row[j] = static_cast<float>(h);
                sum += h;
            }
            for (int j = 0; j < taps_; ++j) row[j] = static_cast<float>(row[j] / sum);
        }
        return true;
    }

    void reset() noexcept {
        phase_ = index_ = 0;
        ahead_ = -1;
        history_ = {};
    }

    void push(const Stereo& sample) noexcept {
        ++ahead_;
        if (--index_ < 0) index_ = taps_ - 1;
        for (std::size_t c = 0; c < 2; ++c)
            history_[c][index_] = history_[c][index_ + taps_] = sample[c];
    }
    bool needs_input() const noexcept { return ahead_ < 0; }

    Stereo pop() noexcept {
        // The two clocks are reciprocal. At the supported ratios the required input
        // is either the newest sample or its predecessor. Counters never grow over time.
        const float* row = table_.get() + phase_ * taps_;
        // Both channels use the same coefficients. Interleave the two independent
        // sums without changing the accumulation order within either channel.
        const float* left = history_[0].data() + index_ + ahead_;
        const float* right = history_[1].data() + index_ + ahead_;
        __m128 l = _mm_setzero_ps(), r = _mm_setzero_ps();
        for (int j = 0; j < taps_; j += 4) {
            const __m128 coeff = _mm_loadu_ps(row + j);
            l = _mm_add_ps(l, _mm_mul_ps(_mm_loadu_ps(left + j), coeff));
            r = _mm_add_ps(r, _mm_mul_ps(_mm_loadu_ps(right + j), coeff));
        }
        const auto sum = [](__m128 lanes) {
            float v[4];
            _mm_storeu_ps(v, lanes);
            return (v[0] + v[1]) + (v[2] + v[3]);
        };
        const Stereo result{sum(l), sum(r)};
        phase_ += step_;
        ahead_ -= phase_ / phases_;
        phase_ %= phases_;
        return result;
    }

private:
    static constexpr int kMaxTaps = 2 * side_budget(96000) + 4;
    std::array<std::array<float, kMaxTaps * 2>, 2> history_{};
    std::unique_ptr<float[]> table_;
    int phase_ = 0, index_ = 0, ahead_ = -1;
    int phases_ = 0, taps_ = 0, step_ = 0;
};
}  // namespace

struct NoiseReduction::Stream {
    std::unique_ptr<VoiceNetwork, decltype(&voice_network_destroy)> network{
        voice_network_create(), voice_network_destroy};
    Converter down, up;
    bool convert = false, pending = false;
    float input[2][voice_hop]{}, output[2][voice_hop]{};
    int next = 0, processingDelay = 0;

    Stereo native(const Stereo& sample, bool& failed) noexcept {
        // Input collection can overlap the end of the previous output hop. Read
        // its last sample before synthesis replaces the buffer. All offsets count
        // 48 kHz samples, regardless of where the host starts or ends a block.
        int read = next - processingDelay;
        if (read < 0) read += voice_hop;
        const Stereo result{output[0][read], output[1][read]};
        input[0][next] = sample[0] * kScale;
        input[1][next] = sample[1] * kScale;
        // The previous hop is complete. Do its two independent sets of
        // history products at different points on the 48 kHz clock.
        ++next;
        if (next == voice_hop / 4) voice_network_prepare_convolution(network.get());
        if (next == voice_hop / 2) voice_network_prepare_recurrent(network.get());
        if (next == voice_hop) {
            next = 0;
            voice_network_analyze(network.get(), input);
            pending = true;
        }
        // At 44.1 and 48 kHz the remaining stages run as soon as the hop fills.
        if (!pending) return result;
        if (next == (processingDelay ? kConvolutionOffset96 : 0)) voice_network_convolve(network.get());
        if (next == (processingDelay ? kDetectionOffset96 : 0)) voice_network_detect(network.get());
        if (next == processingDelay) {
            voice_network_synthesize(network.get(), output);
            pending = false;
            for (auto& channel : output) {
                for (float& value : channel) {
                    value /= kScale;
                    if (!std::isfinite(value)) failed = true;
                }
            }
        }
        return result;
    }
};

NoiseReduction::NoiseReduction() noexcept = default;
NoiseReduction::~NoiseReduction() = default;

int NoiseReduction::latency(double rate) noexcept {
    if (rate != 44100.0 && rate != 48000.0 && rate != 96000.0) return 0;
    const int hz = static_cast<int>(rate);
    return 3 * voice_hop * hz / kNativeRate + 2 * side_budget(hz);
}

std::unique_ptr<NoiseReduction> NoiseReduction::create(double rate) noexcept {
    const int delay = latency(rate);
    if (!delay) return {};
    std::unique_ptr<NoiseReduction> result(new (std::nothrow) NoiseReduction);
    if (!result) return {};
    result->delay_ = delay;
    result->ring_.reset(new (std::nothrow) Slot[delay]{});
    result->stream_.reset(new (std::nothrow) Stream);
    if (!result->ring_ || !result->stream_ || !result->stream_->network) return {};
    auto& stream = *result->stream_;
    if (rate != kNativeRate) {
        const int hz = static_cast<int>(rate);
        const double delay_in = side_budget(hz);
        const double delay_out = hz == 96000 ? kOutputDelay96 : delay_in;
        const double cutoff = hz == 44100 ? 21025.0 : 22000.0;
        if (!stream.down.prepare(hz, kNativeRate, delay_in, cutoff) ||
            !stream.up.prepare(kNativeRate, hz, delay_out * kNativeRate / hz, cutoff)) return {};
        stream.convert = true;
        if (hz == 96000) stream.processingDelay = kProcessingDelay96;
    }
    return result;
}

void NoiseReduction::reset() noexcept {
    position_ = pending_ = 0;
    primed_ = faulted_ = false; // Every old slot is overwritten before it can be read.
    stream_->next = 0;
    stream_->pending = false;
    // The input hop is always overwritten in full before analysis.
    for (auto& channel : stream_->output) std::fill_n(channel, voice_hop, 0.0f);
    stream_->down.reset();
    stream_->up.reset();
    voice_network_reset(stream_->network.get());
}

void NoiseReduction::schedule(Param param, double target) noexcept {
    pending_ |= 1u << param;
    targets_[param] = target;
}

NoiseReduction::Pair NoiseReduction::filter(const Pair& cut) noexcept {
    if (faulted_) return {};
    const auto bounded = [](double x) { return static_cast<float>(std::clamp(x, -16.0, 16.0)); };
    const Stereo input{bounded(cut[0]), bounded(cut[1])};
    Stereo output;
    auto& s = *stream_;
    if (s.convert) {
        s.down.push(input);
        // 0, 1 or 2 samples due. The 44.1 kHz ratio never rounds at block boundaries.
        while (s.up.needs_input()) s.up.push(s.native(s.down.pop(), faulted_));
        output = s.up.pop();
    } else {
        output = s.native(input, faulted_);
    }
    if (!std::isfinite(output[0]) || !std::isfinite(output[1])) faulted_ = true;
    return {output[0], output[1]};
}

}  // namespace patchtray::voice
