#pragma once

#include "VoiceParameters.h"

#include <array>
#include <bit>
#include <cstdint>
#include <memory>
#include <utility>

namespace patchtray::voice {

// One activation, one timeline. Audio and downstream control targets spend the exact
// same number of host samples in this delay, independent of process() boundaries.
class NoiseReduction final {
public:
    using Pair = std::array<double, 2>;

    // Zero means that the model is unavailable at this rate.
    static int latency(double rate) noexcept;
    static std::unique_ptr<NoiseReduction> create(double rate) noexcept;
    ~NoiseReduction();

    void reset() noexcept;
    void schedule(Param param, double target) noexcept;
    bool faulted() const noexcept { return faulted_; }
    int delay() const noexcept { return delay_; }

    // Feed the denoiser, exchange both references with their delayed versions and
    // deliver the targets belonging to the emitted sample. False during priming.
    template <class Sample, class Apply>
    bool tick(std::array<Sample, 2>& original, Pair& cut, Pair& clean, Apply apply) noexcept {
        using Bits = std::conditional_t<sizeof(Sample) == 4, std::uint32_t, std::uint64_t>;
        clean = filter(cut);
        auto& slot = ring_[position_];
        const bool ready = primed_ && slot.width == sizeof(Sample);
        for (std::size_t c = 0; c < 2; ++c) {
            // DAZ can discard a float subnormal on conversion to double. Preserve bytes instead.
            const Bits past = static_cast<Bits>(slot.bits[c]);
            slot.bits[c] = std::bit_cast<Bits>(original[c]);
            original[c] = std::bit_cast<Sample>(past);
        }
        slot.width = sizeof(Sample);
        std::swap(cut, slot.cut);
        if (ready && slot.changed != 0) {
            for (std::size_t p = 0; p < kParamCount; ++p)
                if (slot.changed & (1u << p)) apply(static_cast<Param>(p), slot.targets[p]);
        }
        slot.changed = pending_;
        if (pending_ != 0) {
            slot.targets = targets_;
            pending_ = 0;
        }
        if (++position_ == delay_) {
            position_ = 0;
            primed_ = true;
        }
        if (faulted_) clean = cut;
        return ready;
    }

private:
    NoiseReduction() noexcept;
    Pair filter(const Pair& cut) noexcept;

    struct Slot {
        std::array<std::uint64_t, 2> bits{};
        Pair cut{};
        Values targets{};
        unsigned int changed{};
        unsigned int width{};
    };
    struct Stream;
    std::unique_ptr<Stream> stream_;
    std::unique_ptr<Slot[]> ring_;
    Values targets_{};
    unsigned int pending_ = 0;
    int delay_ = 0, position_ = 0;
    bool primed_ = false, faulted_ = false;
};

}  // namespace patchtray::voice
