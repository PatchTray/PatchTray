#pragma once

#include <array>
#include <atomic>
#include <cstddef>

namespace patchtray {

struct TelemetryRecord {
    double cpu_load{};
    double headroom_us{};
    bool xrun{};
    double in_peak_l{};
    double in_peak_r{};
    double in_rms_l{};
    double in_rms_r{};
    double out_peak_l{};
    double out_peak_r{};
    double out_rms_l{};
    double out_rms_r{};
};

// Lock-free single-producer/single-consumer ring buffer. The ASIO callback is
// the only producer; the control thread is the only consumer. If full, newest
// telemetry is dropped instead of blocking the real-time thread.
template <std::size_t Capacity>
class TelemetryFIFO {
public:
    bool push(const TelemetryRecord& record) noexcept {
        const auto write = write_index_.load(std::memory_order_relaxed);
        const auto next = increment(write);
        if (next == read_index_.load(std::memory_order_acquire)) {
            return false;
        }
        buffer_[write] = record;
        write_index_.store(next, std::memory_order_release);
        return true;
    }

    bool pop(TelemetryRecord& record) noexcept {
        const auto read = read_index_.load(std::memory_order_relaxed);
        if (read == write_index_.load(std::memory_order_acquire)) {
            return false;
        }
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

    std::array<TelemetryRecord, Capacity> buffer_{};
    std::atomic<std::size_t> read_index_{0};
    std::atomic<std::size_t> write_index_{0};
};

}  // namespace patchtray
