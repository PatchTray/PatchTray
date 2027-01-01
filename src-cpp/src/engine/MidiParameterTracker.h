#pragma once

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <optional>

namespace patchtray {

// A parameter value on its way from a MIDI control to the message thread.
struct MidiParameterWrite {
    enum class Kind : std::uint8_t {
        Set,     // the value, wherever the parameter is
        Pickup,  // nothing, if something else moved the parameter meanwhile
        Step,    // `step` from wherever the parameter is
        Toggle,  // the end that the parameter is not at
    };

    Kind kind{Kind::Set};
    double step{};
    double minimum{};
    double maximum{1.0};
    // The MidiParameterTracker::revision that the value was worked out from.
    std::uint64_t revision{};

    // What to write instead of `value` when something else has moved the
    // parameter to `current` since `value` was worked out.
    std::optional<double> rebased(double value, double current) const noexcept {
        switch (kind) {
            case Kind::Set: return value;
            case Kind::Pickup: return std::nullopt;
            case Kind::Step:
                return std::clamp(current + step, minimum, maximum);
            case Kind::Toggle:
                return current >= (minimum + maximum) / 2.0 ? minimum : maximum;
        }
        return value;
    }
};

// Tells the changes that a MIDI control made to a plug-in parameter from those
// made by the application, by the plug-in or in its window. One per mapped
// parameter. AudioEngine::Impl::plugin_mutex guards it.
//
// A write goes from the control thread to the message thread, so its value is
// read back later. The plug-in may also round it, at once or some blocks later.
// None of that may look like a change by someone else: an encoder would never
// get past the first step of a plug-in that rounds.
struct MidiParameterTracker {
    using Clock = std::chrono::steady_clock;

    static constexpr double kSameValue = 1.0e-6;
    // How long a plug-in may take to answer a write with another value.
    static constexpr std::chrono::milliseconds kEchoTime{250};
    // How far off that value may be: half a step if there are ten of them.
    static constexpr double kRounding = 0.05;

    // Goes up with every change that no MIDI control made.
    std::uint64_t revision{};
    // `revision` when the control thread last asked for the value. Whatever a
    // control writes after that was worked out from this one.
    std::uint64_t seen_revision{};

    // Writes posted to the message thread and not carried out yet.
    std::uint32_t writes_in_flight{};
    double requested{};
    std::uint64_t requested_revision{};

    // The latest writes of the control, for as long as they can be answered.
    bool echo_expected{};
    bool landed{};  // the last one has been read back as it was written
    bool shows_at_once{};  // if rounded, so none of them is still on its way
    double before_writes{};
    double lowest{};
    double highest{};
    double written{};
    Clock::time_point written_at{};
    int descriptor_index{-1};  // where to poll for the answer

    static bool same(double left, double right) noexcept {
        return std::abs(left - right) <= kSameValue;
    }

    // The value the parameter is about to have. `known` was read last.
    double upcoming(double known) const noexcept {
        return writes_in_flight > 0 && requested_revision == revision
                   ? requested
                   : known;
    }

    void write_posted(double value, bool by_control) noexcept {
        if (!by_control) ++revision;
        requested = value;
        requested_revision = by_control ? seen_revision : revision;
        ++writes_in_flight;
    }

    void write_finished() noexcept {
        if (writes_in_flight > 0) --writes_in_flight;
    }

    void application_wrote() noexcept { echo_expected = false; }

    void control_wrote(double before, double value, double read_back,
                       Clock::time_point now) noexcept {
        if (!echo_expected) {
            before_writes = lowest = highest = before;
            echo_expected = true;
            shows_at_once = false;
        }
        shows_at_once = shows_at_once || !same(read_back, before);
        lowest = std::min(lowest, value);
        highest = std::max(highest, value);
        written = value;
        written_at = now;
        landed = same(read_back, value);
    }

    // The parameter was at `known` when it was last read and is now at
    // `current`. A `stepped` parameter only has controls that switch it.
    void observe(double known, double current, bool stepped,
                 Clock::time_point now) noexcept {
        bool echo = false;
        if (echo_expected) {
            echo = same(current, written);
            landed = landed || echo;
            if (now - written_at > kEchoTime) {
                echo_expected = false;
                // The plug-in did not take the switch. The next press starts
                // from where the parameter really is.
                if (stepped && !landed) {
                    ++revision;
                    return;
                }
            } else if (!landed && (stepped ||
                                   (!shows_at_once &&
                                    current >= lowest - kSameValue &&
                                    current <= highest + kSameValue))) {
                // Until the last write shows, what shows is an earlier one.
                echo = true;
            } else if (!stepped) {
                // After that a switch stays put, but other values can still be
                // rounded: back to where they were, or no further than the
                // control moved them. A long move is no excuse for more.
                const double most = std::min(
                    std::abs(written - before_writes), kRounding);
                echo = echo || same(current, before_writes) ||
                       std::abs(current - written) <= most + kSameValue;
            }
        }
        if (echo || same(current, known)) return;
        echo_expected = false;
        ++revision;
    }
};

}  // namespace patchtray
