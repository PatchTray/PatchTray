#include "VoiceDsp.h"

#include <algorithm>
#include <bit>
#include <cmath>
#include <numbers>
#include <type_traits>

#include <xmmintrin.h>

namespace patchtray::voice {
namespace {

constexpr double kRampSeconds = 0.020;

constexpr double kLowCutQ = std::numbers::sqrt2 / 2.0;  // Butterworth, 12 dB per octave
constexpr double kPresenceHz = 4000.0;
constexpr double kPresenceQ = 0.7;

// Peak detector. It falls slowly enough to bridge the cycles of a low voice.
constexpr double kEnvelopeSeconds = 0.030;
constexpr double kFloor = 1.0e-6;  // -120 dB

// Gate: a 2:1 downward expander that never removes more than 18 dB.
constexpr double kGateKneeDb = 6.0;
constexpr double kGateRangeDb = 18.0;
constexpr double kGateOpenSeconds = 0.003;
constexpr double kGateHoldSeconds = 0.120;
constexpr double kGateCloseSeconds = 0.200;

// Compressor: the threshold falls from -14 to -28 dB and the ratio rises from 1:1 to 4:1.
constexpr double kCompKneeDb = 8.0;
constexpr double kCompAttackSeconds = 0.008;
constexpr double kCompReleaseSeconds = 0.120;

// Reductions below this are inaudible. Dropping them lets the gain return to exactly 1.
constexpr double kSettledDb = 1.0e-5;

double db_to_gain(double db) noexcept { return std::exp(db * (std::numbers::ln10 / 20.0)); }

double smoothing(double seconds, double sample_rate) noexcept {
    return std::exp(-1.0 / (seconds * sample_rate));
}

// How far `distance` is past a threshold with a soft knee: 0 below it, `distance` above it.
double soft_knee(double distance, double knee) noexcept {
    if (distance <= -0.5 * knee) return 0.0;
    if (distance >= 0.5 * knee) return distance;
    const double into = distance + 0.5 * knee;
    return into * into / (2.0 * knee);
}

double approach(double current, double target, double coefficient) noexcept {
    const double next = target + coefficient * (current - target);
    return std::abs(next - target) < kSettledDb ? target : next;
}

// Decaying filters produce denormal numbers, which are slow. Restores the host's setting.
class ScopedFlushToZero {
public:
    ScopedFlushToZero() noexcept : saved_(_mm_getcsr()) { _mm_setcsr(saved_ | 0x8040u); }
    ~ScopedFlushToZero() { _mm_setcsr(saved_); }
    ScopedFlushToZero(const ScopedFlushToZero&) = delete;
    ScopedFlushToZero& operator=(const ScopedFlushToZero&) = delete;

private:
    unsigned int saved_;
};

}  // namespace

void VoiceDsp::Ramp::jump(double target) noexcept {
    value_ = target_ = target;
    remaining_ = 0;
}

void VoiceDsp::Ramp::aim(double target, int samples) noexcept {
    if (target == target_) return;  // already there or on the way
    target_ = target;
    step_ = (target - value_) / samples;
    remaining_ = samples;
}

bool VoiceDsp::Ramp::advance() noexcept {
    if (remaining_ == 0) return false;
    value_ = --remaining_ == 0 ? target_ : value_ + step_;
    return true;
}

void VoiceDsp::Filter::tune(double g, double damping) noexcept {
    k = damping;
    a1 = 1.0 / (1.0 + g * (g + k));
    a2 = g * a1;
    a3 = g * a2;
}

void VoiceDsp::Filter::run(int channel, double input, double& band, double& low) noexcept {
    const auto c = static_cast<std::size_t>(channel);
    const double v3 = input - s2[c];
    band = a1 * s1[c] + a2 * v3;
    low = s2[c] + a2 * s1[c] + a3 * v3;
    s1[c] = 2.0 * band - s1[c];
    s2[c] = 2.0 * low - s2[c];
}

bool VoiceDsp::prepare(double sample_rate, const Values& values) noexcept {
#if PATCHTRAY_VOICE_AI
    const int delay = values[kNoiseReduction] >= 0.5 ? NoiseReduction::latency(sample_rate) : 0;
    if (delay != latency()) {
        if (delay != 0) {
            auto prepared = NoiseReduction::create(sample_rate);
            if (!prepared) return false;
            noise_ = std::move(prepared);
        } else {
            noise_.reset();
        }
    }
#endif
    reset(sample_rate, values);
    return true;
}

int VoiceDsp::latency() const noexcept {
#if PATCHTRAY_VOICE_AI
    if (noise_) return noise_->delay();
#endif
    return 0;
}

bool VoiceDsp::faulted() const noexcept {
#if PATCHTRAY_VOICE_AI
    if (noise_) return noise_->faulted();
#endif
    return false;
}

void VoiceDsp::reset(double sample_rate, const Values& values) noexcept {
#if PATCHTRAY_VOICE_AI
    if (noise_) noise_->reset();
#endif
    sample_rate_ = sample_rate;
    ramp_samples_ = std::max(1, static_cast<int>(kRampSeconds * sample_rate));
    envelope_decay_ = smoothing(kEnvelopeSeconds, sample_rate);
    gate_open_ = smoothing(kGateOpenSeconds, sample_rate);
    gate_close_ = smoothing(kGateCloseSeconds, sample_rate);
    gate_hold_samples_ = static_cast<int>(kGateHoldSeconds * sample_rate);
    comp_attack_ = smoothing(kCompAttackSeconds, sample_rate);
    comp_release_ = smoothing(kCompReleaseSeconds, sample_rate);

    low_cut_ = {};
    presence_ = {};
    envelope_ = gate_reduction_ = comp_reduction_ = 0.0;
    gate_hold_ = gate_hold_samples_;  // start open

    low_cut_hz_.jump(kSpecs[kLowCut].minimum);  // used if the low cut starts off
    for (std::size_t i = 0; i < kParamCount; ++i) apply(static_cast<Param>(i), values[i], true);
    tune_low_cut();
    tune_presence();
    output_gain_ = db_to_gain(output_db_.value());
}

void VoiceDsp::set(Param param, double normalized) noexcept {
    if (param == kNoiseReduction) return; // fixed until the next prepare
#if PATCHTRAY_VOICE_AI
    if (noise_ && param != kLowCut) {
        noise_->schedule(param, normalized);
        return;
    }
#endif
    apply(param, normalized, false);
}

void VoiceDsp::apply(Param param, double normalized, bool jump) noexcept {
    const auto move = [&](Ramp& ramp, double target) {
        if (jump) ramp.jump(target);
        else ramp.aim(target, ramp_samples_);
    };
    const double plain = to_plain(param, normalized);
    const bool off = is_off(param, normalized);
    switch (param) {
        case kLowCut:
            move(low_cut_amount_, off ? 0.0 : 1.0);
            if (!off) move(low_cut_hz_, plain);
            break;
        // The gate and compressor smooth their own gain, so their settings can change at once.
        case kGate:
            gate_on_ = !off;
            gate_threshold_ = plain;
            break;
        case kCompress: {
            const double amount = plain / 100.0;
            comp_threshold_ = -14.0 - 14.0 * amount;
            comp_slope_ = 0.75 * amount * (2.0 - amount);  // 1 - 1/ratio, so 0.75 is 4:1
            break;
        }
        case kPresence: move(presence_db_, plain); break;
        case kMix: move(mix_, plain / 100.0); break;
        case kOutputLevel: move(output_db_, plain); break;
        case kBypass: move(bypass_, plain >= 0.5 ? 1.0 : 0.0); break;
        case kNoiseAmount:
#if PATCHTRAY_VOICE_AI
            move(noise_amount_, plain / 100.0);
#endif
            break;
        case kNoiseReduction:
        case kParamCount: break;
    }
}

void VoiceDsp::tune_low_cut() noexcept {
    const double hz = std::min(low_cut_hz_.value(), 0.45 * sample_rate_);
    low_cut_.tune(std::tan(std::numbers::pi * hz / sample_rate_), 1.0 / kLowCutQ);
}

void VoiceDsp::tune_presence() noexcept {
    const double hz = std::min(kPresenceHz, 0.45 * sample_rate_);
    const double a = db_to_gain(0.5 * presence_db_.value());
    presence_.tune(std::tan(std::numbers::pi * hz / sample_rate_), 1.0 / (kPresenceQ * a));
    presence_.bell = presence_.k * (a * a - 1.0);  // exactly 0 at 0 dB
}

// One gain for all channels, so the stereo image does not move. Never above 1.
double VoiceDsp::dynamics_gain(double peak) noexcept {
    envelope_ = std::max(peak, envelope_ * envelope_decay_);
    const double level = 20.0 * std::log10(std::max(envelope_, kFloor));

    const double gate_target =
        gate_on_ ? std::min(soft_knee(gate_threshold_ - level, kGateKneeDb), kGateRangeDb) : 0.0;
    if (gate_target <= gate_reduction_) {
        gate_reduction_ = approach(gate_reduction_, gate_target, gate_open_);
        gate_hold_ = gate_hold_samples_;
    } else if (gate_hold_ > 0) {
        --gate_hold_;
    } else {
        gate_reduction_ = approach(gate_reduction_, gate_target, gate_close_);
    }

    const double comp_target = comp_slope_ * soft_knee(level - comp_threshold_, kCompKneeDb);
    comp_reduction_ = approach(comp_reduction_, comp_target,
                               comp_target > comp_reduction_ ? comp_attack_ : comp_release_);

    const double reduction = gate_reduction_ + comp_reduction_;
    return reduction > 0.0 ? db_to_gain(-reduction) : 1.0;
}

template <class Sample>
std::uint32_t VoiceDsp::process(const Sample* const* in, int in_channels, Sample* const* out,
                                int out_channels, int frames) noexcept {
    const ScopedFlushToZero no_denormals;
    const int channels = std::clamp(in_channels, 1, kMaxChannels);
    const int outputs = std::clamp(out_channels, 1, kMaxChannels);
    std::uint32_t audible = 0;

    for (int i = 0; i < frames; ++i) {
        if (low_cut_hz_.advance()) tune_low_cut();
        low_cut_amount_.advance();

        // Read the whole frame before writing any of it: the buffers may be shared.
        std::array<Sample, kMaxChannels> original{};
        std::array<double, kMaxChannels> dry{}, wet{};
        for (int c = 0; c < channels; ++c) {
            const auto n = static_cast<std::size_t>(c);
            const Sample sample = in[c] ? in[c][i] : Sample{0};
            original[n] = std::isfinite(sample) ? sample : Sample{0};
            dry[n] = std::clamp(static_cast<double>(original[n]), -kLimit, kLimit);
            double band = 0.0, low = 0.0;
            low_cut_.run(c, dry[n], band, low);
            const double cut = dry[n] - low_cut_.k * band - low;
            wet[n] = dry[n] + low_cut_amount_.value() * (cut - dry[n]);
        }

#if PATCHTRAY_VOICE_AI
        if (noise_) {
            if (channels == 1) {
                original[1] = original[0];
                wet[1] = wet[0];
            }
            NoiseReduction::Pair clean{};
            const bool ready = noise_->tick(original, wet, clean,
                [this](Param p, double value) { apply(p, value, false); });
            if (!ready) {
                for (int c = 0; c < outputs; ++c) out[c][i] = Sample{0};
                continue; // do not age the gate, compressor or ramps during priming
            }
            noise_amount_.advance();
            for (int c = 0; c < channels; ++c) {
                const auto n = static_cast<std::size_t>(c);
                dry[n] = std::clamp(static_cast<double>(original[n]), -kLimit, kLimit);
                wet[n] += noise_amount_.value() * (clean[n] - wet[n]);
            }
        }
#endif
        if (presence_db_.advance()) tune_presence();
        mix_.advance();
        if (output_db_.advance()) output_gain_ = db_to_gain(output_db_.value());
        bypass_.advance();
        const double peak = channels == 1 ? std::abs(wet[0])
                                          : std::max(std::abs(wet[0]), std::abs(wet[1]));

        // Everything keeps running while bypassed, so switching back does not start cold.
        const double gain = dynamics_gain(peak);
        const double bypass = bypass_.value();
        std::array<Sample, kMaxChannels> result{};
        for (int c = 0; c < channels; ++c) {
            const auto n = static_cast<std::size_t>(c);
            double band = 0.0, low = 0.0;
            wet[n] *= gain;
            presence_.run(c, wet[n], band, low);
            wet[n] += presence_.bell * band;
            const double mixed =
                std::clamp((dry[n] + mix_.value() * (wet[n] - dry[n])) * output_gain_, -kLimit, kLimit);
            // Fully bypassed audio is the host's own sample, never a computed one.
            result[n] = bypass == 1.0
                ? original[n]
                : static_cast<Sample>(mixed + bypass * (dry[n] - mixed));
        }
        for (int c = 0; c < outputs; ++c) {
            const Sample sample = result[static_cast<std::size_t>(std::min(c, channels - 1))];
            out[c][i] = sample;
            // Ignore the sign of zero. A floating comparison under DAZ would
            // mark a bit-exact bypassed subnormal as silence.
            using Bits = std::conditional_t<sizeof(Sample) == 4, std::uint32_t, std::uint64_t>;
            if ((std::bit_cast<Bits>(sample) << 1) != 0) audible |= 1u << c;
        }
    }
    return audible;
}

template std::uint32_t VoiceDsp::process(const float* const*, int, float* const*, int, int) noexcept;
template std::uint32_t VoiceDsp::process(const double* const*, int, double* const*, int, int) noexcept;

}  // namespace patchtray::voice
