#pragma once

// PatchTray Voice signal path, for one or two channels:
//
//   input -> low cut -> optional AI -> gate and compressor -> presence -> mix with input -> output -> bypass
//
// REAL-TIME CONTRACT: nothing in set(), reset() or process() allocates, locks, waits, logs or calls the OS. set() and
// process() have one caller, the audio thread; prepare() must not run at the same time.
//
// The result depends only on the samples and on when set() was called, never on how the host
// divides the audio into blocks.

#include "VoiceParameters.h"
#if PATCHTRAY_VOICE_AI
#include "NoiseReduction.h"
#endif

#include <array>
#include <cstdint>

namespace patchtray::voice {

inline constexpr int kMaxChannels = 2;

// Processed samples stay within +/-16 (+24 dBFS). Audio up to full scale never gets near it, even
// with every control at maximum. It keeps broken input from reaching the listener at any level.
inline constexpr double kLimit = 16.0;

class VoiceDsp {
public:
    VoiceDsp() noexcept { reset(48000.0, legacy_values()); }

    // Clears all history and starts at `values` without a fade.
    // Setup thread only. A failed allocation leaves the previous activation intact.
    bool prepare(double sample_rate, const Values& values) noexcept;
    void reset(double sample_rate, const Values& values) noexcept;
    int latency() const noexcept;
    bool faulted() const noexcept;

    // Moves one control. The sound follows smoothly from the next sample.
    void set(Param param, double normalized) noexcept;

    // Processes `frames` samples. `in` and `out` may be the same buffers. Mono input can feed
    // stereo output. Null input channels (host silence flags) and non-finite samples count
    // as silence. Silent channels still advance the filters and delay. Returns one bit per output
    // channel that carries anything other than silence.
    template <class Sample>
    std::uint32_t process(const Sample* const* in, int in_channels, Sample* const* out,
                          int out_channels, int frames) noexcept;

private:
    // Moves in a straight line and lands exactly on its target.
    class Ramp {
    public:
        void jump(double target) noexcept;
        void aim(double target, int samples) noexcept;
        bool advance() noexcept;  // true if the value changed
        double value() const noexcept { return value_; }

    private:
        double value_ = 0.0;
        double target_ = 0.0;
        double step_ = 0.0;
        int remaining_ = 0;
    };

    // State-variable filter in the topology-preserving form, which stays stable while it moves.
    struct Filter {
        double a1 = 0.0, a2 = 0.0, a3 = 0.0, k = 0.0, bell = 0.0;
        std::array<double, kMaxChannels> s1{}, s2{};

        void tune(double g, double damping) noexcept;
        // Runs one sample and returns the band and low outputs.
        void run(int channel, double input, double& band, double& low) noexcept;
    };

    void apply(Param param, double normalized, bool jump) noexcept;
    void tune_low_cut() noexcept;
    void tune_presence() noexcept;
    double dynamics_gain(double peak) noexcept;

    double sample_rate_ = 0.0;
    int ramp_samples_ = 1;

#if PATCHTRAY_VOICE_AI
    std::unique_ptr<NoiseReduction> noise_;
    Ramp noise_amount_;
#endif
    Ramp low_cut_hz_, low_cut_amount_, presence_db_, mix_, output_db_, bypass_;
    double output_gain_ = 1.0;
    Filter low_cut_, presence_;

    // Shared level detector, then gain reductions in positive dB.
    double envelope_ = 0.0, envelope_decay_ = 0.0;
    bool gate_on_ = false;
    double gate_threshold_ = 0.0, gate_reduction_ = 0.0, gate_open_ = 0.0, gate_close_ = 0.0;
    int gate_hold_samples_ = 0, gate_hold_ = 0;
    double comp_threshold_ = 0.0, comp_slope_ = 0.0, comp_reduction_ = 0.0;
    double comp_attack_ = 0.0, comp_release_ = 0.0;
};

}  // namespace patchtray::voice
