#pragma once

// Advisory callback-arrival gap tracker for the real-time audio callback.
//
// Measures the start-to-start interval between consecutive callback entries
// (the "arrival gap") and classifies late arrivals against a conservative
// >1.5x expected-period threshold. This is DIAGNOSTIC data only: it feeds no
// health, reconnect, or cadence decision.
//
// Real-time contract: no locks, no allocations, no logging, no OS calls, no
// getenv on the steady-state callback path. All state is relaxed atomics —
// the single producer is the audio thread; the consumer is the ~1 Hz control
// thread reading advisory snapshots.
//
// Deterministic by construction: it classifies synthetic tick values exactly
// (no sleeps), so the unit suite drives it with crafted entry ticks.

#include <atomic>
#include <cstdint>

namespace patchtray {

// Reusable, lock-free, allocation-free classifier. The tracker is re-armed
// (reset()) at every device start; the first callback after a reset has no
// predecessor and is excluded from measurement (its gap is undefined).
class CallbackArrivalTracker {
public:
    using Tick = std::int64_t;

    // True when `gap` exceeds 1.5x `expected_period` (strictly greater). An
    // unknown (<= 0) expected period never classifies as late. Exact integer
    // arithmetic: gap > (3 * expected) / 2  <=>  gap > 1.5 * expected.
    static constexpr bool is_late(Tick gap, Tick expected_period) noexcept {
        return expected_period > 0 && gap > (expected_period * 3) / 2;
    }

    // Anchors the >1.5x threshold for the current session. Set at device
    // start from numSamples / sample_rate (in high-resolution ticks).
    void set_expected_period(Tick period_ticks) noexcept {
        expected_period_.store(period_ticks, std::memory_order_relaxed);
    }

    Tick expected_period() const noexcept {
        return expected_period_.load(std::memory_order_relaxed);
    }

    // Feed one callback entry tick. Returns the gap since the previous entry
    // (0 when this entry has no predecessor, or when the tick is not ahead of
    // the previous one). Updates latest/max gap and the late-arrival count.
    // Safe to call from the audio thread; never blocks.
    Tick observe_entry(Tick entry_ticks) noexcept {
        Tick gap = 0;
        if (have_previous_.load(std::memory_order_relaxed)) {
            const Tick previous = previous_entry_.load(std::memory_order_relaxed);
            gap = entry_ticks > previous ? entry_ticks - previous : 0;
            gap_count_.fetch_add(1, std::memory_order_relaxed);
            latest_gap_.store(gap, std::memory_order_relaxed);
            Tick observed_max = max_gap_.load(std::memory_order_relaxed);
            if (gap > observed_max) {
                max_gap_.store(gap, std::memory_order_relaxed);
            }
            if (is_late(gap, expected_period_.load(std::memory_order_relaxed))) {
                late_count_.fetch_add(1, std::memory_order_relaxed);
            }
        }
        previous_entry_.store(entry_ticks, std::memory_order_relaxed);
        have_previous_.store(true, std::memory_order_relaxed);
        return gap;
    }

    // Re-arm for a new device session: the next observe_entry() is treated as
    // the first callback (undefined gap) and all session aggregates reset.
    void reset() noexcept {
        previous_entry_.store(0, std::memory_order_relaxed);
        latest_gap_.store(0, std::memory_order_relaxed);
        max_gap_.store(0, std::memory_order_relaxed);
        gap_count_.store(0, std::memory_order_relaxed);
        late_count_.store(0, std::memory_order_relaxed);
        have_previous_.store(false, std::memory_order_relaxed);
        // expected_period_ intentionally survives: it is re-set at the same
        // device start that re-arms the tracker.
    }

    Tick latest_gap() const noexcept {
        return latest_gap_.load(std::memory_order_relaxed);
    }

    Tick max_gap() const noexcept {
        return max_gap_.load(std::memory_order_relaxed);
    }

    std::uint64_t gap_count() const noexcept {
        return gap_count_.load(std::memory_order_relaxed);
    }

    std::uint64_t late_count() const noexcept {
        return late_count_.load(std::memory_order_relaxed);
    }

private:
    std::atomic<Tick> expected_period_{0};
    std::atomic<Tick> previous_entry_{0};
    std::atomic<Tick> latest_gap_{0};
    std::atomic<Tick> max_gap_{0};
    std::atomic<std::uint64_t> gap_count_{0};
    std::atomic<std::uint64_t> late_count_{0};
    std::atomic<bool> have_previous_{false};
};

}  // namespace patchtray
