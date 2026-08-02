#pragma once

#include <array>
#include <atomic>
#include <cstddef>
#include <cstdint>

#include "SafetyLimits.h"

namespace patchtray {

struct IOMeterValue {
    std::int32_t channel{-1};
    float peak{};
    float rms{};
    bool clipped{};
};

struct IOMeterRecord {
    std::uint64_t layout_generation{};
    std::uint32_t input_count{};
    std::uint32_t output_count{};
    std::array<IOMeterValue, safety_limits::kDeviceChannelsPerDirection> inputs{};
    std::array<IOMeterValue, safety_limits::kDeviceChannelsPerDirection> outputs{};
};

/** Separate, bounded SPSC path for per-channel meters. Full means drop-new. */
template <std::size_t Capacity>
class IOMeterFIFO {
public:
    bool push(const IOMeterRecord& record) noexcept {
        const auto write = write_index_.load(std::memory_order_relaxed);
        const auto next = increment(write);
        if (next == read_index_.load(std::memory_order_acquire)) return false;
        buffer_[write] = record;
        write_index_.store(next, std::memory_order_release);
        return true;
    }

    bool pop(IOMeterRecord& record) noexcept {
        const auto read = read_index_.load(std::memory_order_relaxed);
        if (read == write_index_.load(std::memory_order_acquire)) return false;
        record = buffer_[read];
        read_index_.store(increment(read), std::memory_order_release);
        return true;
    }

    void reset() noexcept {
        read_index_.store(0, std::memory_order_release);
        write_index_.store(0, std::memory_order_release);
    }

private:
    static constexpr std::size_t increment(std::size_t value) noexcept {
        return (value + 1) % Capacity;
    }
    std::array<IOMeterRecord, Capacity> buffer_{};
    std::atomic<std::size_t> read_index_{0};
    std::atomic<std::size_t> write_index_{0};
};

}  // namespace patchtray
