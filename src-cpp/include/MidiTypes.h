#pragma once

#include "SafetyLimits.h"

#include <juce_audio_devices/juce_audio_devices.h>

#include <array>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <limits>
#include <memory>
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
    // Used only by the independently armed control tap. This occupies the
    // packet's former alignment padding, so the fixed queue footprint does not
    // grow. Routing consumers ignore it.
    std::uint32_t control_generation{0};
};
static_assert(sizeof(MidiPacket) == 16,
              "fixed MIDI queues rely on the 16-byte short-packet layout");
static_assert(sizeof(MidiPacket) *
                      safety_limits::kMidiControlTapPacketsPerSource *
                      safety_limits::kMidiControlSources <=
                  safety_limits::kMiB / 2,
              "control-tap storage must remain at or below 512 KiB");

// One handle is shared by every graph node bound to the same physical input.
// The JUCE MIDI thread is the sole producer and the audio callback is the sole
// consumer. All queue storage is fixed at construction time.
class MidiSourceHandle final : public juce::MidiInputCallback {
public:
    explicit MidiSourceHandle(std::string identifier_value,
                              bool routing_armed = true)
        : identifier(std::move(identifier_value)),
          queue_(routing_armed ? std::make_unique<RoutingQueue>() : nullptr),
          routing_armed_(routing_armed) {}

    void handleIncomingMidiMessage(juce::MidiInput*,
                                   const juce::MidiMessage& message) override {
        const auto raw_size = message.getRawDataSize();
        const auto* raw = message.getRawData();
        if (message.isSysEx() || raw_size <= 0 || raw_size > 3 ||
            raw == nullptr) {
            sysex_drop_count_.fetch_add(1, std::memory_order_relaxed);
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

        if (routing_armed_.load(std::memory_order_acquire)) {
            auto* queue = queue_.get();
            if (queue == nullptr) {
                panic_requested_.store(true, std::memory_order_release);
            } else {
                const auto write =
                    write_sequence_.load(std::memory_order_relaxed);
                const auto read =
                    read_sequence_.load(std::memory_order_acquire);
                if (write - read >= queue->size()) {
                    overflow_count_.fetch_add(1,
                                              std::memory_order_relaxed);
                    panic_requested_.store(true, std::memory_order_release);
                } else {
                    (*queue)[static_cast<std::size_t>(
                        write % queue->size())] = packet;
                    write_sequence_.store(write + 1,
                                          std::memory_order_release);
                }
            }
        }

        // The control tap is deliberately independent from the routing FIFO.
        // Its overflow drops only host-control intent and can never request a
        // routing panic. System messages are routed above but are not useful
        // host-control input; excluding them prevents MIDI clock and active
        // sensing from starving channel-voice controls. Snapshot the generation
        // before observing the armed flag so a producer racing a reset cannot
        // label an old-session packet with the new session's generation.
        const auto status = packet.data[0];
        if (status >= 0x80U && status <= 0xEFU) {
            const auto control_generation =
                control_generation_.load(std::memory_order_acquire);
            if (control_tap_armed_.load(std::memory_order_acquire)) {
                packet.control_generation = control_generation;
                const auto tap_write =
                    control_write_sequence_.load(std::memory_order_relaxed);
                const auto tap_read =
                    control_read_sequence_.load(std::memory_order_acquire);
                if (tap_write - tap_read >= control_queue_.size()) {
                    control_overflow_count_.fetch_add(
                        1, std::memory_order_relaxed);
                } else {
                    control_queue_[static_cast<std::size_t>(
                        tap_write % control_queue_.size())] = packet;
                    control_write_sequence_.store(tap_write + 1,
                                                  std::memory_order_release);
                }
            }
        }
        message_count_.fetch_add(1, std::memory_order_relaxed);
        last_event_ns_.store(now_ns, std::memory_order_relaxed);
    }

    bool peek(MidiPacket& packet) const noexcept {
        const auto* queue = queue_.get();
        if (queue == nullptr) return false;
        const auto read = read_sequence_.load(std::memory_order_relaxed);
        if (read == write_sequence_.load(std::memory_order_acquire)) return false;
        packet = (*queue)[static_cast<std::size_t>(read % queue->size())];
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

    void set_control_tap_armed(bool armed) noexcept {
        const auto previous =
            control_tap_armed_.load(std::memory_order_acquire);
        if (previous == armed) return;
        control_tap_armed_.store(false, std::memory_order_release);
        control_generation_.fetch_add(1, std::memory_order_acq_rel);
        discard_control_queued();
        if (armed) control_tap_armed_.store(true, std::memory_order_release);
    }

    void reset_control_tap() noexcept {
        const bool armed =
            control_tap_armed_.exchange(false, std::memory_order_acq_rel);
        control_generation_.fetch_add(1, std::memory_order_acq_rel);
        discard_control_queued();
        if (armed) control_tap_armed_.store(true, std::memory_order_release);
    }

    void set_routing_armed(bool armed) noexcept {
        if (armed && queue_ == nullptr) {
            // Control/registry thread only, before the release-store arms the
            // ingress producer and before a route publishes this handle.
            try {
                queue_ = std::make_unique<RoutingQueue>();
            } catch (...) {
                routing_armed_.store(false, std::memory_order_release);
                panic_requested_.store(true, std::memory_order_release);
                return;
            }
        }
        routing_armed_.store(armed, std::memory_order_release);
        if (!armed) {
            discard_queued();
            panic_requested_.store(false, std::memory_order_release);
        }
    }

    bool routing_armed() const noexcept {
        return routing_armed_.load(std::memory_order_acquire);
    }

    bool control_tap_armed() const noexcept {
        return control_tap_armed_.load(std::memory_order_acquire);
    }

    bool control_peek(MidiPacket& packet) noexcept {
        auto read = control_read_sequence_.load(std::memory_order_relaxed);
        const auto generation =
            control_generation_.load(std::memory_order_acquire);
        while (read !=
               control_write_sequence_.load(std::memory_order_acquire)) {
            packet = control_queue_[static_cast<std::size_t>(
                read % control_queue_.size())];
            if (packet.control_generation == generation &&
                control_tap_armed_.load(std::memory_order_acquire)) {
                return true;
            }
            ++read;
            control_read_sequence_.store(read, std::memory_order_release);
        }
        return false;
    }

    void control_pop() noexcept {
        const auto read =
            control_read_sequence_.load(std::memory_order_relaxed);
        if (read !=
            control_write_sequence_.load(std::memory_order_acquire)) {
            control_read_sequence_.store(read + 1,
                                         std::memory_order_release);
        }
    }

    void discard_control_queued() noexcept {
        control_read_sequence_.store(
            control_write_sequence_.load(std::memory_order_acquire),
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
            next != MidiSourceState::Connected &&
            routing_armed_.load(std::memory_order_acquire)) {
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
    std::uint64_t control_overflow_count() const noexcept {
        return control_overflow_count_.load(std::memory_order_relaxed);
    }
    std::uint64_t last_event_ns() const noexcept {
        return last_event_ns_.load(std::memory_order_relaxed);
    }

    const std::string identifier;
    std::string error_code;

private:
    using RoutingQueue =
        std::array<MidiPacket, safety_limits::kQueuedMidiPacketsPerSource>;
    std::unique_ptr<RoutingQueue> queue_;
    alignas(64) std::atomic<std::uint64_t> write_sequence_{0};
    alignas(64) std::atomic<std::uint64_t> read_sequence_{0};
    std::array<MidiPacket,
               safety_limits::kMidiControlTapPacketsPerSource>
        control_queue_{};
    alignas(64) std::atomic<std::uint64_t> control_write_sequence_{0};
    alignas(64) std::atomic<std::uint64_t> control_read_sequence_{0};
    std::atomic<bool> control_tap_armed_{false};
    std::atomic<std::uint32_t> control_generation_{1};
    std::atomic<std::uint64_t> control_overflow_count_{0};
    std::atomic<MidiSourceState> state_{MidiSourceState::Missing};
    // Defaults on for directly constructed handles and existing routing tests;
    // the registry explicitly disarms binding/learn-only handles.
    std::atomic<bool> routing_armed_{true};
    std::atomic<bool> panic_requested_{false};
    std::atomic<std::uint64_t> message_count_{0};
    std::atomic<std::uint64_t> overflow_count_{0};
    std::atomic<std::uint64_t> sysex_drop_count_{0};
    std::atomic<std::uint64_t> last_event_ns_{0};
    std::uint64_t last_producer_timestamp_ns_{0};
};

}  // namespace patchtray
