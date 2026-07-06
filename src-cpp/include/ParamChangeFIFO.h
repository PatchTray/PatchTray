#pragma once

#include <array>
#include <atomic>
#include <cstddef>
#include <cstdint>

namespace patchtray {

// Lock-free single-producer/single-consumer ring buffer of parameter changes.
//
// Producer: the control thread (CMD_SET_PARAM handler) pushes host-initiated
//           parameter edits.
// Consumer: the ASIO real-time callback thread drains and applies them before
//           each plugin's processBlock.
//
// If full, the newest change is dropped instead of blocking the real-time
// thread (matching TelemetryFIFO's drop policy). Capacity 256 is ample for
// ~33ms of UI-driven edits at 30 Hz across a graph of plugins.
struct ParamChange {
    std::uint32_t param_id{};
    double value_normalized{};
};

template <std::size_t Capacity>
class ParamChangeFIFO {
public:
    bool push(std::uint32_t id, double value) noexcept {
        const auto write = write_index_.load(std::memory_order_relaxed);
        const auto next = increment(write);
        if (next == read_index_.load(std::memory_order_acquire)) {
            return false;  // full — drop
        }
        buffer_[write].param_id = id;
        buffer_[write].value_normalized = value;
        write_index_.store(next, std::memory_order_release);
        return true;
    }

    bool pop(std::uint32_t& id, double& value) noexcept {
        const auto read = read_index_.load(std::memory_order_relaxed);
        if (read == write_index_.load(std::memory_order_acquire)) {
            return false;  // empty
        }
        id = buffer_[read].param_id;
        value = buffer_[read].value_normalized;
        read_index_.store(increment(read), std::memory_order_release);
        return true;
    }

    std::size_t available() const noexcept {
        const auto w = write_index_.load(std::memory_order_acquire);
        const auto r = read_index_.load(std::memory_order_acquire);
        if (w >= r) {
            return w - r;
        }
        return Capacity - (r - w);
    }

    void reset() noexcept {
        read_index_.store(0, std::memory_order_release);
        write_index_.store(0, std::memory_order_release);
    }

private:
    static constexpr std::size_t increment(std::size_t value) noexcept {
        return (value + 1) % Capacity;
    }

    alignas(64) std::array<ParamChange, Capacity> buffer_{};
    alignas(64) std::atomic<std::size_t> read_index_{0};
    alignas(64) std::atomic<std::size_t> write_index_{0};
};

}  // namespace patchtray