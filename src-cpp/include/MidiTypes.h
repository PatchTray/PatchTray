#pragma once

#include "SafetyLimits.h"

#include <juce_audio_devices/juce_audio_devices.h>

#include <array>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <limits>
#include <string>

namespace patchtray {

enum class MidiSourceState : std::uint8_t {
    Missing,
    Opening,
    Connected,
    Error,
};

inline const char* midi_source_state_name(MidiSourceState state) noexcept {
    switch (state) {
        case MidiSourceState::Missing: return "missing";
        case MidiSourceState::Opening: return "opening";
        case MidiSourceState::Connected: return "connected";
        case MidiSourceState::Error: return "error";
    }
    return "error";
}

inline std::uint64_t midi_monotonic_time_ns() noexcept {
    return static_cast<std::uint64_t>(
        juce::Time::getMillisecondCounterHiRes() * 1'000'000.0);
}

struct MidiBinding {
    std::string identifier;
    std::string name;
    std::string protocol{"midi1"};
};

struct MidiPacket {
    std::uint64_t timestamp_ns{0};
    std::array<std::uint8_t, 3> data{};
    std::uint8_t size{0};
};

// One handle is shared by every graph node bound to the same physical input.
// The JUCE MIDI thread is the sole producer and the audio callback is the sole
// consumer. All queue storage is fixed at construction time.
class MidiSourceHandle final : public juce::MidiInputCallback {
public:
    explicit MidiSourceHandle(std::string identifier_value)
        : identifier(std::move(identifier_value)) {}

    void handleIncomingMidiMessage(juce::MidiInput*,
                                   const juce::MidiMessage& message) override {
        const auto raw_size = message.getRawDataSize();
        const auto* raw = message.getRawData();
        if (message.isSysEx() || raw_size <= 0 || raw_size > 3 ||
            raw == nullptr) {
            sysex_drop_count_.fetch_add(1, std::memory_order_relaxed);
            return;
        }

        const auto write = write_sequence_.load(std::memory_order_relaxed);
        const auto read = read_sequence_.load(std::memory_order_acquire);
        if (write - read >= queue_.size()) {
            overflow_count_.fetch_add(1, std::memory_order_relaxed);
            panic_requested_.store(true, std::memory_order_release);
            return;
        }

        MidiPacket packet;
        const auto now_ns = midi_monotonic_time_ns();
        const auto timestamp_seconds = message.getTimeStamp();
        constexpr auto max_timestamp_seconds =
            static_cast<double>(std::numeric_limits<std::uint64_t>::max()) /
            1'000'000'000.0;
        if (std::isfinite(timestamp_seconds) && timestamp_seconds > 0.0 &&
            timestamp_seconds <= max_timestamp_seconds) {
            const auto candidate = static_cast<std::uint64_t>(
                timestamp_seconds * 1'000'000'000.0);
            const auto distance = candidate > now_ns ? candidate - now_ns
                                                     : now_ns - candidate;
            packet.timestamp_ns = distance <= 1'000'000'000ULL
                                      ? candidate
                                      : now_ns;
        } else {
            packet.timestamp_ns = now_ns;
        }
        // The FIFO's producer order is the equal-time ordering authority. A
        // defensive monotonic clamp also keeps MidiBuffer appends ordered when
        // a driver reports a slightly regressing timestamp.
        if (last_producer_timestamp_ns_ > now_ns + 1'000'000'000ULL) {
            last_producer_timestamp_ns_ = now_ns;
        }
        if (packet.timestamp_ns < last_producer_timestamp_ns_) {
            packet.timestamp_ns = last_producer_timestamp_ns_;
        }
        last_producer_timestamp_ns_ = packet.timestamp_ns;
        packet.size = static_cast<std::uint8_t>(raw_size);
        for (int index = 0; index < raw_size; ++index) {
            packet.data[static_cast<std::size_t>(index)] = raw[index];
        }

        queue_[static_cast<std::size_t>(write % queue_.size())] = packet;
        write_sequence_.store(write + 1, std::memory_order_release);
        message_count_.fetch_add(1, std::memory_order_relaxed);
        last_event_ns_.store(now_ns, std::memory_order_relaxed);
    }

    bool peek(MidiPacket& packet) const noexcept {
        const auto read = read_sequence_.load(std::memory_order_relaxed);
        if (read == write_sequence_.load(std::memory_order_acquire)) return false;
        packet = queue_[static_cast<std::size_t>(read % queue_.size())];
        return true;
    }

    void pop() noexcept {
        const auto read = read_sequence_.load(std::memory_order_relaxed);
        if (read != write_sequence_.load(std::memory_order_acquire)) {
            read_sequence_.store(read + 1, std::memory_order_release);
        }
    }

    void discard_queued() noexcept {
        read_sequence_.store(write_sequence_.load(std::memory_order_acquire),
                             std::memory_order_release);
    }

    void request_panic() noexcept {
        panic_requested_.store(true, std::memory_order_release);
    }

    bool consume_panic_request() noexcept {
        return panic_requested_.exchange(false, std::memory_order_acq_rel);
    }

    void set_state(MidiSourceState next, std::string error = {}) {
        const auto previous = state_.exchange(next, std::memory_order_acq_rel);
        if (previous == MidiSourceState::Connected &&
            next != MidiSourceState::Connected) {
            request_panic();
        }
        error_code = std::move(error);
    }

    MidiSourceState state() const noexcept {
        return state_.load(std::memory_order_acquire);
    }

    std::uint64_t message_count() const noexcept {
        return message_count_.load(std::memory_order_relaxed);
    }
    std::uint64_t overflow_count() const noexcept {
        return overflow_count_.load(std::memory_order_relaxed);
    }
    std::uint64_t sysex_drop_count() const noexcept {
        return sysex_drop_count_.load(std::memory_order_relaxed);
    }
    std::uint64_t last_event_ns() const noexcept {
        return last_event_ns_.load(std::memory_order_relaxed);
    }

    const std::string identifier;
    std::string error_code;

private:
    std::array<MidiPacket, safety_limits::kQueuedMidiPacketsPerSource> queue_{};
    alignas(64) std::atomic<std::uint64_t> write_sequence_{0};
    alignas(64) std::atomic<std::uint64_t> read_sequence_{0};
    std::atomic<MidiSourceState> state_{MidiSourceState::Missing};
    std::atomic<bool> panic_requested_{false};
    std::atomic<std::uint64_t> message_count_{0};
    std::atomic<std::uint64_t> overflow_count_{0};
    std::atomic<std::uint64_t> sysex_drop_count_{0};
    std::atomic<std::uint64_t> last_event_ns_{0};
    std::uint64_t last_producer_timestamp_ns_{0};
};

}  // namespace patchtray
