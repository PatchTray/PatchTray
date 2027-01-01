// Hardware-free, sleep-free tests for the advisory callback-arrival
// diagnostics and the Windows callback scheduling policy.
//
// Every case is deterministic: synthetic tick streams classify arrival gaps
// exactly (no sleeps), the env policy is parsed from literal strings, and
// the one-shot RtBoostGate is driven through fake registrar/revert function
// pointers — no machine's MMCSS service is touched.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on.
// TestMain.cpp calls patchtray_run_arrival_diagnostics_tests().

#include <cstdint>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include "CallbackArrivalTracker.h"
#include "WindowsRtBoost.h"

namespace {

class TestFailure final : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

[[noreturn]] void fail(const char* expression, const char* file, int line,
                       const std::string& detail = {}) {
    std::ostringstream message;
    message << file << ':' << line << ": requirement failed: " << expression;
    if (!detail.empty()) message << " (" << detail << ')';
    throw TestFailure(message.str());
}

#define PT_REQUIRE(expression) \
    do { if (!(expression)) fail(#expression, __FILE__, __LINE__); } while (false)

#define PT_REQUIRE_DETAIL(expression, detail) \
    do { if (!(expression)) fail(#expression, __FILE__, __LINE__, (detail)); } while (false)

using patchtray::CallbackArrivalTracker;
using patchtray::RtBoostAttempt;
using patchtray::RtBoostGate;
using patchtray::RtBoostStatus;

// =================================================================================
// 01: first entry after reset has no gap and cannot be late
// =================================================================================
void test_01_first_entry_after_reset_has_no_gap() {
    CallbackArrivalTracker tracker;
    tracker.set_expected_period(1000);
    tracker.reset();
    PT_REQUIRE(tracker.observe_entry(0) == 0);
    PT_REQUIRE(tracker.gap_count() == 0);
    PT_REQUIRE(tracker.late_count() == 0);
    PT_REQUIRE(tracker.latest_gap() == 0);
    PT_REQUIRE(tracker.max_gap() == 0);
}

// =================================================================================
// 02: on-time gaps never count as late; latest/max track correctly
// =================================================================================
void test_02_on_time_gaps_are_clean() {
    CallbackArrivalTracker tracker;
    tracker.set_expected_period(1000);
    tracker.reset();
    PT_REQUIRE(tracker.observe_entry(0) == 0);     // first: undefined gap
    PT_REQUIRE(tracker.observe_entry(1000) == 1000);
    PT_REQUIRE(tracker.observe_entry(2000) == 1000);
    PT_REQUIRE(tracker.gap_count() == 2);
    PT_REQUIRE(tracker.late_count() == 0);
    PT_REQUIRE(tracker.latest_gap() == 1000);
    PT_REQUIRE(tracker.max_gap() == 1000);
}

// =================================================================================
// 03: exactly 1.5x the period is NOT late; 1.5x + 1 tick IS late
// =================================================================================
void test_03_1_5x_boundary_is_exact() {
    CallbackArrivalTracker tracker;
    tracker.set_expected_period(1000);
    tracker.reset();
    tracker.observe_entry(0);
    tracker.observe_entry(1000);
    tracker.observe_entry(2500);  // gap 1500 = exactly 1.5x: on time
    PT_REQUIRE(tracker.late_count() == 0);
    tracker.observe_entry(4001);  // gap 1501 > 1.5x: late
    PT_REQUIRE(tracker.late_count() == 1);
    PT_REQUIRE(tracker.latest_gap() == 1501);
    PT_REQUIRE(tracker.max_gap() == 1501);

    // Pure classifier spot checks, including odd periods.
    using Tracker = CallbackArrivalTracker;
    PT_REQUIRE(Tracker::is_late(1500, 1000) == false);
    PT_REQUIRE(Tracker::is_late(1501, 1000) == true);
    PT_REQUIRE(Tracker::is_late(0, 1000) == false);
    PT_REQUIRE(Tracker::is_late(2, 1) == true);    // 2 > 1.5
    PT_REQUIRE(Tracker::is_late(1, 1) == false);   // 1 <= 1.5
    PT_REQUIRE(Tracker::is_late(1000, 0) == false);  // unknown period
    PT_REQUIRE(Tracker::is_late(1000, -5) == false);
}

// =================================================================================
// 04: multiple late arrivals accumulate; max holds the largest, latest the last
// =================================================================================
void test_04_accumulation_and_max_latest_semantics() {
    CallbackArrivalTracker tracker;
    tracker.set_expected_period(1000);
    tracker.reset();
    tracker.observe_entry(0);
    tracker.observe_entry(1000);    // 1000 on time
    tracker.observe_entry(2600);    // 1600 late  -> max 1600
    tracker.observe_entry(3600);    // 1000 on time
    tracker.observe_entry(5200);    // 1600 late
    tracker.observe_entry(6400);    // 1200 on time (latest 1200)
    PT_REQUIRE(tracker.late_count() == 2);
    PT_REQUIRE(tracker.max_gap() == 1600);
    PT_REQUIRE(tracker.latest_gap() == 1200);
    PT_REQUIRE(tracker.gap_count() == 5);
}

// =================================================================================
// 05: reset clears all session aggregates and re-arms the first-entry rule
// =================================================================================
void test_05_reset_clears_and_rearms() {
    CallbackArrivalTracker tracker;
    tracker.set_expected_period(1000);
    tracker.reset();
    tracker.observe_entry(0);
    tracker.observe_entry(5000);  // gap 5000: late
    PT_REQUIRE(tracker.late_count() == 1);
    PT_REQUIRE(tracker.max_gap() == 5000);

    tracker.reset();
    PT_REQUIRE(tracker.late_count() == 0);
    PT_REQUIRE(tracker.max_gap() == 0);
    PT_REQUIRE(tracker.latest_gap() == 0);
    PT_REQUIRE(tracker.gap_count() == 0);
    PT_REQUIRE(tracker.observe_entry(100) == 0);  // first again: no gap
    PT_REQUIRE(tracker.late_count() == 0);
    PT_REQUIRE(tracker.expected_period() == 1000);  // period survives reset
}

// =================================================================================
// 06: unknown expected period (never set) never classifies as late
// =================================================================================
void test_06_unknown_expected_period_never_late() {
    CallbackArrivalTracker tracker;  // no set_expected_period
    tracker.reset();
    tracker.observe_entry(0);
    tracker.observe_entry(1'000'000);  // enormous gap, but no anchor
    PT_REQUIRE(tracker.late_count() == 0);
    PT_REQUIRE(tracker.max_gap() == 1'000'000);
    PT_REQUIRE(tracker.latest_gap() == 1'000'000);
}

// =================================================================================
// 07: out-of-order entry ticks yield a zero gap and never classify
// =================================================================================
void test_07_out_of_order_entry_is_zero_gap() {
    CallbackArrivalTracker tracker;
    tracker.set_expected_period(1000);
    tracker.reset();
    tracker.observe_entry(5000);
    tracker.observe_entry(1000);  // not ahead of previous
    PT_REQUIRE(tracker.gap_count() == 1);
    PT_REQUIRE(tracker.late_count() == 0);
    PT_REQUIRE(tracker.latest_gap() == 0);
    PT_REQUIRE(tracker.max_gap() == 0);
}

// =================================================================================
// 08: default on, opt-out and explicit affirmative values
// =================================================================================
void test_08_env_policy() {
    using patchtray::rt_boost_env_enabled;
    PT_REQUIRE(rt_boost_env_enabled(nullptr) == true);
    PT_REQUIRE(rt_boost_env_enabled("") == false);
    PT_REQUIRE(rt_boost_env_enabled("0") == false);
    PT_REQUIRE(rt_boost_env_enabled("false") == false);
    PT_REQUIRE(rt_boost_env_enabled("FALSE") == false);
    PT_REQUIRE(rt_boost_env_enabled("False") == false);
    PT_REQUIRE(rt_boost_env_enabled("fAlSe") == false);
    PT_REQUIRE(rt_boost_env_enabled("off") == false);
    PT_REQUIRE(rt_boost_env_enabled("OFF") == false);
    PT_REQUIRE(rt_boost_env_enabled("oFf") == false);
    PT_REQUIRE(rt_boost_env_enabled("no") == false);
    PT_REQUIRE(rt_boost_env_enabled("nO") == false);
    PT_REQUIRE(rt_boost_env_enabled("yes") == false);
    PT_REQUIRE(rt_boost_env_enabled("2") == false);
    PT_REQUIRE(rt_boost_env_enabled(" true") == false);  // no trimming
    PT_REQUIRE(rt_boost_env_enabled("true ") == false);

    PT_REQUIRE(rt_boost_env_enabled("1") == true);
    PT_REQUIRE(rt_boost_env_enabled("true") == true);
    PT_REQUIRE(rt_boost_env_enabled("TRUE") == true);
    PT_REQUIRE(rt_boost_env_enabled("True") == true);
    PT_REQUIRE(rt_boost_env_enabled("tRuE") == true);  // arbitrary mixed case
    PT_REQUIRE(rt_boost_env_enabled("TrUe") == true);
    PT_REQUIRE(rt_boost_env_enabled("on") == true);
    PT_REQUIRE(rt_boost_env_enabled("ON") == true);
    PT_REQUIRE(rt_boost_env_enabled("On") == true);
    PT_REQUIRE(rt_boost_env_enabled("oN") == true);
}

// =================================================================================
// 09: only driver callbacks without built-in JUCE MMCSS handling are eligible
// =================================================================================
void test_09_eligible_devices() {
    using patchtray::rt_boost_applies_to_type;
    PT_REQUIRE(rt_boost_applies_to_type("ASIO") == true);
    PT_REQUIRE(rt_boost_applies_to_type("asio") == true);
    PT_REQUIRE(rt_boost_applies_to_type("Asio") == true);
    PT_REQUIRE(rt_boost_applies_to_type("aSiO") == true);  // arbitrary mixed case
    PT_REQUIRE(rt_boost_applies_to_type("AsIo") == true);
    PT_REQUIRE(rt_boost_applies_to_type("aSIO") == true);
    PT_REQUIRE(rt_boost_applies_to_type("WASAPI") == false);
    PT_REQUIRE(rt_boost_applies_to_type("wasapi") == false);
    PT_REQUIRE(rt_boost_applies_to_type("Wasapi") == false);
    PT_REQUIRE(rt_boost_applies_to_type("Windows Audio") == false);
    PT_REQUIRE(rt_boost_applies_to_type("Windows Audio (Low Latency Mode)") == false);
    PT_REQUIRE(rt_boost_applies_to_type("Windows Audio (Exclusive Mode)") == false);
    PT_REQUIRE(rt_boost_applies_to_type("DirectSound"));
    PT_REQUIRE(rt_boost_applies_to_type("dIrEcTsOuNd"));
    PT_REQUIRE(!rt_boost_applies_to_type("DirectSound driver"));
    PT_REQUIRE(!rt_boost_applies_to_type("ASIO "));
    PT_REQUIRE(rt_boost_applies_to_type("MME") == false);
    PT_REQUIRE(rt_boost_applies_to_type("") == false);
    PT_REQUIRE(rt_boost_applies_to_type(nullptr) == false);
}

// =================================================================================
// 10: RtBoostGate unit semantics: wanted=false latches disabled and never
//     touches the registrar. (The generic gate keeps this one-shot path for
//     unit testing. Opted-out sessions skip the gate entirely.)
// =================================================================================
namespace fake_state {
int register_calls = 0;
void* last_reverted = nullptr;
int revert_calls = 0;
}  // namespace fake_state

RtBoostAttempt fake_registrar_active() noexcept {
    ++fake_state::register_calls;
    RtBoostAttempt attempt;
    attempt.status = RtBoostStatus::active;
    attempt.handle = reinterpret_cast<void*>(0x1234);
    return attempt;
}

RtBoostAttempt fake_registrar_failed() noexcept {
    ++fake_state::register_calls;
    RtBoostAttempt attempt;
    attempt.status = RtBoostStatus::failed;
    attempt.error = 5;  // ERROR_ACCESS_DENIED
    return attempt;
}

RtBoostAttempt fake_registrar_already_active() noexcept {
    ++fake_state::register_calls;
    RtBoostAttempt attempt;
    attempt.status = RtBoostStatus::already_active;
    return attempt;
}

void fake_revert(void* handle) noexcept {
    ++fake_state::revert_calls;
    fake_state::last_reverted = handle;
}

void reset_fake_state() {
    fake_state::register_calls = 0;
    fake_state::last_reverted = nullptr;
    fake_state::revert_calls = 0;
}

void test_10_not_wanted_never_registers() {
    reset_fake_state();
    {
        RtBoostGate gate(fake_registrar_active, fake_revert);
        PT_REQUIRE(gate.entry(false) == RtBoostStatus::disabled);
        PT_REQUIRE(gate.entry(false) == RtBoostStatus::disabled);
        PT_REQUIRE(gate.last_error() == 0);
    }  // destructor must not revert anything we never registered
    PT_REQUIRE(fake_state::register_calls == 0);
    PT_REQUIRE(fake_state::revert_calls == 0);
}

// =================================================================================
// 11: one-shot registration: registrar runs once, status latches, revert once
// =================================================================================
void test_11_one_shot_registration_and_latch() {
    reset_fake_state();
    {
        RtBoostGate gate(fake_registrar_active, fake_revert);
        PT_REQUIRE(gate.entry(true) == RtBoostStatus::active);
        PT_REQUIRE(fake_state::register_calls == 1);
        // Repeated entries must not re-register and must return the latch.
        PT_REQUIRE(gate.entry(true) == RtBoostStatus::active);
        PT_REQUIRE(gate.entry(true) == RtBoostStatus::active);
        PT_REQUIRE(fake_state::register_calls == 1);
        // The latch is sticky even if `wanted` later flips.
        PT_REQUIRE(gate.entry(false) == RtBoostStatus::active);
        PT_REQUIRE(fake_state::register_calls == 1);
        PT_REQUIRE(fake_state::revert_calls == 0);  // revert is deferred
    }
    PT_REQUIRE(fake_state::revert_calls == 1);
    PT_REQUIRE(fake_state::last_reverted == reinterpret_cast<void*>(0x1234));
}

// =================================================================================
// 12: failure latches status and error; nothing is reverted
// =================================================================================
void test_12_failure_latches_status_and_error() {
    reset_fake_state();
    {
        RtBoostGate gate(fake_registrar_failed, fake_revert);
        PT_REQUIRE(gate.entry(true) == RtBoostStatus::failed);
        PT_REQUIRE(gate.last_error() == 5);
        PT_REQUIRE(gate.entry(true) == RtBoostStatus::failed);
        PT_REQUIRE(fake_state::register_calls == 1);
    }
    PT_REQUIRE(fake_state::revert_calls == 0);  // no handle was owned
}

// =================================================================================
// 13: already-active threads are observed, never reverted
// =================================================================================
void test_13_already_active_is_latched_without_revert() {
    reset_fake_state();
    {
        RtBoostGate gate(fake_registrar_already_active, fake_revert);
        PT_REQUIRE(gate.entry(true) == RtBoostStatus::already_active);
        PT_REQUIRE(fake_state::register_calls == 1);
    }
    PT_REQUIRE(fake_state::revert_calls == 0);
}

// =================================================================================
// 14: a null registrar makes a wanted request unavailable
// =================================================================================
void test_14_null_registrar_is_unavailable() {
    RtBoostGate gate(nullptr, fake_revert);
    PT_REQUIRE(gate.entry(true) == RtBoostStatus::unavailable);
    PT_REQUIRE(gate.entry(true) == RtBoostStatus::unavailable);
}

// =================================================================================
// 15: independent gates on the same thread each attempt once
// =================================================================================
void test_15_independent_gates_are_independent() {
    reset_fake_state();
    {
        RtBoostGate first(fake_registrar_active, fake_revert);
        RtBoostGate second(fake_registrar_failed, fake_revert);
        PT_REQUIRE(first.entry(true) == RtBoostStatus::active);
        PT_REQUIRE(second.entry(true) == RtBoostStatus::failed);
        PT_REQUIRE(fake_state::register_calls == 2);  // one per gate
    }
    PT_REQUIRE(fake_state::revert_calls == 1);  // only the active handle
}

// =================================================================================
// 16: status strings are stable for the telemetry contract
// =================================================================================
void test_16_status_strings_are_stable() {
    using patchtray::rt_boost_status_string;
    PT_REQUIRE(std::string(rt_boost_status_string(RtBoostStatus::disabled)) == "disabled");
    PT_REQUIRE(std::string(rt_boost_status_string(RtBoostStatus::active)) == "active");
    PT_REQUIRE(std::string(rt_boost_status_string(RtBoostStatus::already_active)) == "already_active");
    PT_REQUIRE(std::string(rt_boost_status_string(RtBoostStatus::unavailable)) == "unavailable");
    PT_REQUIRE(std::string(rt_boost_status_string(RtBoostStatus::failed)) == "failed");
}

// =================================================================================
// 17: the tracker and gate expose no health/reconnect/cadence side channel
// =================================================================================
void test_17_no_policy_signal_escaping() {
    // By construction these types have no concept of session health, reconnect,
    // or cadence. The strongest structural assertion available without engine
    // wiring: every public surface is a plain value observer, and a session of
    // worst-case late arrivals leaves the aggregate counters alone afterward.
    CallbackArrivalTracker tracker;
    tracker.set_expected_period(100);
    tracker.reset();
    tracker.observe_entry(0);
    for (std::int64_t k = 1; k < 100; ++k) {
        tracker.observe_entry(199 * k);  // gap 199 > 1.5x100: every one late
    }
    PT_REQUIRE(tracker.late_count() == 99);
    // A later on-time stretch cannot influence the previous classification,
    // and nothing here can mutate external state (no references, no callbacks).
    PT_REQUIRE(tracker.observe_entry(199 * 99 + 101) == 101);  // on time again
    PT_REQUIRE(tracker.late_count() == 99);
}

// =================================================================================
// 18: Win32 already-in-task failures report an existing MMCSS registration
// =================================================================================
void test_18_registration_failure_classification() {
    using patchtray::rt_boost_classify_register_failure;
    PT_REQUIRE(rt_boost_classify_register_failure(183) == RtBoostStatus::already_active);
    PT_REQUIRE(rt_boost_classify_register_failure(1242) == RtBoostStatus::already_active);
    PT_REQUIRE(rt_boost_classify_register_failure(1552) == RtBoostStatus::already_active);
    PT_REQUIRE(rt_boost_classify_register_failure(5) == RtBoostStatus::failed);
}

// Device setup and inline callbacks must never register the control thread.
void test_19_device_start_policy() {
    using patchtray::rt_boost_prepare;
    using patchtray::rt_boost_callback_entry;
    PT_REQUIRE(!rt_boost_prepare(nullptr, nullptr));
    PT_REQUIRE(!rt_boost_prepare("Windows Audio", "1"));
    PT_REQUIRE(!rt_boost_prepare("ASIO", "0"));
    PT_REQUIRE(!rt_boost_prepare("DirectSound", "off"));
    PT_REQUIRE(!rt_boost_prepare("ASIO", "yes"));
    PT_REQUIRE(rt_boost_callback_entry(false) == RtBoostStatus::disabled);
#if defined(_WIN32)
    PT_REQUIRE(rt_boost_prepare("ASIO", nullptr));
    PT_REQUIRE(rt_boost_prepare("DirectSound", nullptr));
    PT_REQUIRE(rt_boost_prepare("ASIO", "ON"));
    PT_REQUIRE(rt_boost_callback_entry(true) == RtBoostStatus::disabled);
    PT_REQUIRE(patchtray::rt_boost_last_error() == 0);
#else
    PT_REQUIRE(!rt_boost_prepare("ASIO", nullptr));
    PT_REQUIRE(!rt_boost_prepare("DirectSound", "on"));
    PT_REQUIRE(rt_boost_callback_entry(true) == RtBoostStatus::disabled);
#endif
}

}  // namespace

int patchtray_run_arrival_diagnostics_tests() {
    struct TestCase {
        const char* name;
        void (*function)();
    };
    const TestCase tests[] = {
        {"01 first entry after reset has no gap", test_01_first_entry_after_reset_has_no_gap},
        {"02 on-time gaps are clean", test_02_on_time_gaps_are_clean},
        {"03 1.5x boundary is exact", test_03_1_5x_boundary_is_exact},
        {"04 accumulation and max/latest semantics", test_04_accumulation_and_max_latest_semantics},
        {"05 reset clears and re-arms", test_05_reset_clears_and_rearms},
        {"06 unknown expected period never late", test_06_unknown_expected_period_never_late},
        {"07 out-of-order entry is zero gap", test_07_out_of_order_entry_is_zero_gap},
        {"08 default and explicit scheduling settings", test_08_env_policy},
        {"09 ASIO and DirectSound are eligible", test_09_eligible_devices},
        {"10 not wanted never registers", test_10_not_wanted_never_registers},
        {"11 one-shot registration and latch", test_11_one_shot_registration_and_latch},
        {"12 failure latches status and error", test_12_failure_latches_status_and_error},
        {"13 already-active is latched without revert", test_13_already_active_is_latched_without_revert},
        {"14 null registrar is unavailable", test_14_null_registrar_is_unavailable},
        {"15 independent gates are independent", test_15_independent_gates_are_independent},
        {"16 status strings are stable", test_16_status_strings_are_stable},
        {"17 no policy signal escaping", test_17_no_policy_signal_escaping},
        {"18 registration failure classification", test_18_registration_failure_classification},
        {"19 device-start policy and control thread exclusion", test_19_device_start_policy},
    };

    int passed = 0;
    int failed = 0;
    for (const auto& test : tests) {
        std::cout << "[ RUN      ] " << test.name << '\n';
        try {
            test.function();
            ++passed;
            std::cout << "[       OK ] " << test.name << '\n';
        } catch (const TestFailure& error) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name << "\n  "
                      << error.what() << '\n';
        } catch (const std::exception& error) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name
                      << "\n  unexpected exception: " << error.what() << '\n';
        } catch (...) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name
                      << "\n  unexpected non-standard exception\n";
        }
    }
    std::cout << "[==========] "
              << (sizeof(tests) / sizeof(tests[0]))
              << " arrival diagnostics cases: " << passed << " passed, "
              << failed << " failed\n";
    return failed == 0 ? 0 : 1;
}
