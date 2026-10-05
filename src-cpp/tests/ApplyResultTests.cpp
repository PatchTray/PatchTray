// Hardware-free tests for the transactional apply-result channel. These pin
// the WIN-11 exactly-once completion and rollback contract.
//
// Device open runs on the test/JUCE message thread and graph construction then
// advances through posted continuation quanta. Device opens are replaced by a
// deterministic test-only hook
// (Impl::test_open_hook, compiled in only under PATCHTRAY_NATIVE_TESTS) that
// records call order and applies the same authoritative state transitions the
// real open applies — no audio hardware is required. The one exception is the
// supersession test, which posts from a helper thread and pumps the Win32
// message queue to dispatch the stale lambda, exercising the real
// callAsync/stale-generation path.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on.
// TestMain.cpp calls patchtray_run_apply_result_tests().

#include <array>
#include <chrono>
#include <cstdint>
#include <iostream>
#include <map>
#include <mutex>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

// Access control is relaxed locally (same pattern as NativeTests.cpp) so the
// tests can drive the transaction directly and observe internal state without
// production test seams.
#define private public
#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#undef private

#include "SafetyLimits.h"
#include "../src/engine/AudioEngineImpl.h"

namespace {

using namespace std::chrono_literals;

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

using Impl = patchtray::AudioEngine::Impl;

constexpr std::uint32_t kUnlimitedPlugins =
    static_cast<std::uint32_t>(patchtray::safety_limits::kGraphNodes);

// --- Payload builders ---------------------------------------------------------

// A minimal but fully valid ASIO apply payload: one input and one output node
// (legacy [0,1] bindings) and one connection. `with_connections == false`
// produces a payload that passes apply-time parsing (which does not require
// connections) but fails set_graph on the message thread — the graph-failure
// rollback seam.
std::string apply_payload(const std::string& display_name,
                          bool with_connections = true) {
    std::string json =
        R"({"device":{"backend":"asio","juce_type_name":"ASIO","display_name":")" +
        display_name +
        R"(","auto_reconnect":true,"sample_rate_hz":48000,"buffer_size_samples":144},)"
        R"("graph":{"nodes":[)"
        R"({"id":"in","type":"input","num_inputs":0,"num_outputs":2},)"
        R"({"id":"out","type":"output","num_inputs":2,"num_outputs":0})"
        "]";
    if (with_connections) {
        json += R"(,"connections":[)"
                R"({"source":"in","target":"out","source_channel":0,"target_channel":0})"
                "]}";
    } else {
        json += "}";
    }
    json += "}";
    return json;
}

// --- Test harness -------------------------------------------------------------

struct Harness {
    patchtray::AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    patchtray::AudioEngine::Impl& impl = *engine.impl_;
    // Recorded open attempts, in call order (display names).
    std::vector<std::string> open_order;
    // apply_result_queue size observed at the start of each open attempt:
    // proves completion ordering (no result may be queued before the rollback
    // open has run, or before graph publication on success).
    std::vector<std::size_t> queue_size_on_open;
    // Per-device forced failure; absent entries open successfully.
    std::map<std::string, Impl::DeviceOpenOutcome> failures;

    Harness() {
        impl.test_open_hook =
            [this](const Impl::DeviceOpenParams& params,
                   std::uint64_t) -> Impl::DeviceOpenOutcome {
            open_order.push_back(params.display_name);
            {
                std::lock_guard<std::mutex> lock(impl.apply_result_mutex);
                queue_size_on_open.push_back(impl.apply_result_queue.size());
            }
            const auto it = failures.find(params.display_name);
            if (it != failures.end()) {
                return it->second;
            }
            return Impl::DeviceOpenOutcome::ok();
        };
    }

    ~Harness() {
        impl.test_open_hook = nullptr;
    }

    Harness(const Harness&) = delete;
    Harness& operator=(const Harness&) = delete;
};

// Pumps the JUCE/Win32 queue until the continuation produces the correlated
// result, or fails with a bounded timeout.
patchtray::ApplyResult require_result(patchtray::AudioEngine& engine,
                                       std::uint64_t request_id) {
    const auto deadline = std::chrono::steady_clock::now() + 2000ms;
    std::vector<patchtray::ApplyResult> deferred;
    while (std::chrono::steady_clock::now() < deadline) {
#if defined(_WIN32)
        MSG message{};
        bool dispatched = false;
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
            dispatched = true;
        }
#else
        constexpr bool dispatched = false;
#endif
        patchtray::ApplyResult result;
        while (engine.poll_apply_result(result)) {
            if (result.request_id == request_id) {
                for (auto& pending : deferred) {
                    engine.impl_->push_apply_result(std::move(pending));
                }
                return result;
            }
            deferred.push_back(std::move(result));
        }
        if (!dispatched) std::this_thread::sleep_for(1ms);
    }
    for (auto& pending : deferred) {
        engine.impl_->push_apply_result(std::move(pending));
    }
    fail("poll_apply_result returned a result for request_id", __FILE__,
         __LINE__, "no result for id " + std::to_string(request_id));
}

// Asserts no further result exists for the given ID (exactly-once).
void require_no_more_results(patchtray::AudioEngine& engine,
                             std::uint64_t request_id) {
    patchtray::ApplyResult result;
    while (engine.poll_apply_result(result)) {
        PT_REQUIRE_DETAIL(result.request_id != request_id,
                          "duplicate result for id " +
                              std::to_string(request_id));
    }
}

// --- 01: failed B rolls back A before the result (spec A10.1) ------------------
void test_01_failed_b_rolls_back_a_before_result() {
    Harness h;
    auto& impl = h.impl;

    // Start fake session A through a real successful apply transaction.
    impl.apply_audio_session(100, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto a_result = require_result(h.engine, 100);
    PT_REQUIRE(a_result.status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(impl.active_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.audio_callback.session_ready());

    // Force B's open to fail, then apply B with request ID 101.
    h.failures["DeviceB"] = Impl::DeviceOpenOutcome::failure(
        patchtray::device_error_code::kDeviceOpenFailed,
        "fake B open failure", true);
    h.open_order.clear();
    h.queue_size_on_open.clear();
    impl.apply_audio_session(101, apply_payload("DeviceB"), kUnlimitedPlugins);

    // Rollback ordering: B was attempted, then A was reopened, and the result
    // was queued only AFTER the rollback open ran (queue empty at that point).
    PT_REQUIRE(h.open_order.size() == 2);
    PT_REQUIRE(h.open_order[0] == "DeviceB");
    PT_REQUIRE(h.open_order[1] == "DeviceA");
    PT_REQUIRE(h.queue_size_on_open.size() == 2);
    PT_REQUIRE(h.queue_size_on_open[0] == 0);
    PT_REQUIRE(h.queue_size_on_open[1] == 0);

    // Final native state: both identities back at A, session unmuted.
    PT_REQUIRE(impl.active_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.audio_callback.session_ready());

    // The correlated result describes the final post-rollback state and
    // retains B's original error.
    const auto result = require_result(h.engine, 101);
    PT_REQUIRE(result.request_id == 101);
    PT_REQUIRE(result.session_generation != 0);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.rollback_attempted);
    PT_REQUIRE(result.rollback_succeeded);
    PT_REQUIRE(result.active_session_available);
    PT_REQUIRE(result.error_code ==
               patchtray::device_error_code::kDeviceOpenFailed);
    PT_REQUIRE(result.error_message.find("fake B open failure") !=
               std::string::npos);

    // Exactly once.
    require_no_more_results(h.engine, 101);
}

// --- 02: first-ever failure leaves no session or reconnect target (A10.2) ------
void test_02_first_apply_failure_leaves_no_session_or_reconnect_target() {
    Harness h;
    auto& impl = h.impl;
    h.failures["DeviceB"] = Impl::DeviceOpenOutcome::failure(
        patchtray::device_error_code::kDeviceOpenFailed,
        "fake first-ever failure", true);

    impl.apply_audio_session(101, apply_payload("DeviceB"), kUnlimitedPlugins);

    const auto result = require_result(h.engine, 101);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(!result.rollback_attempted);
    PT_REQUIRE(!result.rollback_succeeded);
    PT_REQUIRE(!result.active_session_available);
    PT_REQUIRE(result.error_code ==
               patchtray::device_error_code::kDeviceOpenFailed);
    PT_REQUIRE(impl.active_device_identity.backend ==
               patchtray::DeviceBackend::unknown);
    PT_REQUIRE(impl.reconnect_device_identity.backend ==
               patchtray::DeviceBackend::unknown);
    PT_REQUIRE(!impl.audio_callback.session_ready());
    require_no_more_results(h.engine, 101);
}

// --- 03: success only after graph publication and unmute (A10.3) ---------------
void test_03_success_result_after_graph_publication_and_unmute() {
    Harness h;
    auto& impl = h.impl;

    impl.apply_audio_session(102, apply_payload("DeviceC"), kUnlimitedPlugins);

    // No result may be queued while the candidate open runs: applied completes
    // only after set_graph succeeded and session_ready was set.
    PT_REQUIRE(h.queue_size_on_open.size() == 1);
    PT_REQUIRE(h.queue_size_on_open[0] == 0);

    const auto result = require_result(h.engine, 102);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(result.request_id == 102);
    PT_REQUIRE(result.session_generation != 0);
    PT_REQUIRE(result.active_session_available);
    PT_REQUIRE(!result.rollback_attempted);
    PT_REQUIRE(!result.rollback_succeeded);
    PT_REQUIRE(result.error_code.empty());
    PT_REQUIRE(result.error_message.empty());

    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(impl.last_graph_apply_succeeded);
    PT_REQUIRE(impl.active_graph != nullptr);
    PT_REQUIRE(impl.active_device_identity.display_name == "DeviceC");
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceC");
    require_no_more_results(h.engine, 102);
}

// --- 04: graph failure rolls back before the failed result (A10.4) -------------
void test_04_graph_failure_rolls_back_before_failed_result() {
    Harness h;
    auto& impl = h.impl;

    impl.apply_audio_session(103, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto a_result = require_result(h.engine, 103);
    PT_REQUIRE(a_result.status == patchtray::ApplyResultStatus::applied);

    h.open_order.clear();
    h.queue_size_on_open.clear();
    // B opens successfully but its graph has no connections array: apply-time
    // parsing accepts it, set_graph rejects it on the message thread.
    impl.apply_audio_session(104, apply_payload("DeviceB", false),
                             kUnlimitedPlugins);
    const auto result = require_result(h.engine, 104);

    // B was opened, then the transaction closed B and reopened A BEFORE the
    // failed result became pollable.
    PT_REQUIRE(h.open_order.size() == 2);
    PT_REQUIRE(h.open_order[0] == "DeviceB");
    PT_REQUIRE(h.open_order[1] == "DeviceA");
    PT_REQUIRE(h.queue_size_on_open[1] == 0);

    PT_REQUIRE(impl.active_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.audio_callback.session_ready());

    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kGraphApplyFailed);
    PT_REQUIRE(result.rollback_attempted);
    PT_REQUIRE(result.rollback_succeeded);
    PT_REQUIRE(result.active_session_available);
    require_no_more_results(h.engine, 104);
}

// --- 05: superseded apply completes exactly once, no state restore (A10.5) -----
void test_05_superseded_apply_completes_exactly_once_without_state_restore() {
    Harness h;
    auto& impl = h.impl;

    // Commit A first.
    impl.apply_audio_session(200, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto a_result = require_result(h.engine, 200);
    PT_REQUIRE(a_result.status == patchtray::ApplyResultStatus::applied);

    // Submit 201 from a helper thread so it is QUEUED as a callAsync lambda
    // (the control-thread path), without executing it.
    std::thread poster([&] {
        impl.apply_audio_session(201, apply_payload("DeviceB"),
                                 kUnlimitedPlugins);
    });
    poster.join();

    // 202 runs inline on the message thread and bumps the generation past
    // 201's captured value, making 201 stale at the exact silent-return
    // landmark (now the superseded completion).
    impl.apply_audio_session(202, apply_payload("DeviceC"), kUnlimitedPlugins);
    const auto c_result = require_result(h.engine, 202);
    PT_REQUIRE(c_result.status == patchtray::ApplyResultStatus::applied);

    // Dispatch the queued stale lambda for 201.
    auto* manager = juce::MessageManager::getInstanceWithoutCreating();
    PT_REQUIRE(manager != nullptr);
    PT_REQUIRE(manager->isThisTheMessageThread());
    const auto deadline = std::chrono::steady_clock::now() + 2000ms;
    patchtray::ApplyResult superseded;
    bool got_superseded = false;
    while (std::chrono::steady_clock::now() < deadline && !got_superseded) {
       #if defined(_WIN32)
        MSG message{};
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
       #else
        std::this_thread::sleep_for(2ms);
       #endif
        patchtray::ApplyResult polled;
        while (h.engine.poll_apply_result(polled)) {
            if (polled.request_id == 201) {
                superseded = std::move(polled);
                got_superseded = true;
            }
        }
    }
    PT_REQUIRE_DETAIL(got_superseded, "no superseded result for 201");
    PT_REQUIRE(superseded.status == patchtray::ApplyResultStatus::superseded);
    PT_REQUIRE(superseded.error_code ==
               patchtray::apply_result_code::kApplySuperseded);

    // 201 did not restore or clear anything: 202 alone owns the final state.
    PT_REQUIRE(impl.active_device_identity.display_name == "DeviceC");
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceC");
    PT_REQUIRE(impl.audio_callback.session_ready());

    // Exactly once: pumping more dispatches nothing new for 201.
   #if defined(_WIN32)
    MSG message{};
    while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
   #endif
    require_no_more_results(h.engine, 201);
    require_no_more_results(h.engine, 202);
}

// --- 06: mid-open supersession completes without rollback (spec A7.3) ----------
void test_06_mid_open_supersession_completes_without_state_restore() {
    Harness h;
    auto& impl = h.impl;

    impl.apply_audio_session(200, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto a_result = require_result(h.engine, 200);
    PT_REQUIRE(a_result.status == patchtray::ApplyResultStatus::applied);

    // While B's open runs, a concurrent newer apply bumps the generation
    // (simulated directly: the control thread can bump at any time).
    h.open_order.clear();
    impl.test_open_hook = [&](const Impl::DeviceOpenParams& params,
                              std::uint64_t) -> Impl::DeviceOpenOutcome {
        h.open_order.push_back(params.display_name);
        impl.session_generation.fetch_add(1, std::memory_order_acq_rel);
        return Impl::DeviceOpenOutcome::ok();
    };
    impl.apply_audio_session(201, apply_payload("DeviceB"), kUnlimitedPlugins);

    // Superseded after the open, with NO rollback open attempt.
    const auto result = require_result(h.engine, 201);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::superseded);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kApplySuperseded);
    PT_REQUIRE(h.open_order.size() == 1);  // only B; never rolled back to A

    // Reconnect identity untouched by the superseded request; the next
    // transaction alone owns the final state. Re-install a plain recording
    // hook (no generation bump) for the follow-up apply.
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceA");
    impl.test_open_hook =
        [&](const Impl::DeviceOpenParams& params,
            std::uint64_t) -> Impl::DeviceOpenOutcome {
        h.open_order.push_back(params.display_name);
        return Impl::DeviceOpenOutcome::ok();
    };
    impl.apply_audio_session(202, apply_payload("DeviceC"), kUnlimitedPlugins);
    const auto c_result = require_result(h.engine, 202);
    PT_REQUIRE(c_result.status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(impl.active_device_identity.display_name == "DeviceC");
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceC");
    require_no_more_results(h.engine, 201);
}

// --- 07: legacy cadence verdict cannot gate a user-owned format ----------------
void test_07_cached_cadence_verdict_is_advisory_only() {
    Harness h;
    auto& impl = h.impl;

    // Commit A first.
    impl.apply_audio_session(200, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto a_result = require_result(h.engine, 200);
    PT_REQUIRE(a_result.status == patchtray::ApplyResultStatus::applied);

    // Seed the legacy cache with an empirically unsafe exact format. Production
    // must ignore it: the driver's successful exact open is now authoritative.
    const char* in_id = "{00000000-0000-0000-0000-000000000IN1}";
    const char* out_id = "{00000000-0000-0000-0000-000000000OUT1}";
    const char* container = "{00000000-0000-0000-0000-000000000C01}";
    const std::string catalog = patchtray::split_catalog_id(
        patchtray::device_backend_wire_name(
            patchtray::DeviceBackend::wasapi_exclusive),
        patchtray::device_backend_juce_type_name(
            patchtray::DeviceBackend::wasapi_exclusive),
        in_id, out_id, container);
    patchtray::ExclusiveCadenceDeviceCache cache;
    cache.topology_generation =
        impl.endpoint_topology_generation.load(std::memory_order_acquire);
    cache.default_sample_rate_hz = 48000;
    cache.default_buffer_size_samples = 480;
    patchtray::CadenceProbeResult verdict;
    verdict.catalog_id = catalog;
    verdict.topology_generation = cache.topology_generation;
    verdict.format = patchtray::ExclusiveCadenceFormatKey{48000, 144};
    verdict.verdict = patchtray::CadenceProbeVerdict::unsafe_under_delivery;
    const auto now = std::chrono::steady_clock::now();
    verdict.completed_at = now;
    cache.formats[verdict.format] = verdict;
    patchtray::CadenceQualificationDecision decision;
    decision.kind =
        patchtray::CadenceQualificationDecisionKind::unsafe_cadence;
    decision.first_attempt = verdict;
    decision.confirmation_attempt = verdict;
    cache.qualifications[patchtray::ExclusiveCadenceQualificationKey{
        verdict.format, 2, 2}] =
        patchtray::cadence_qualification_record_from_decision(
            decision, now, patchtray::CadenceProbePolicy{});
    {
        std::lock_guard<std::mutex> lock(impl.exclusive_cadence_cache_mutex);
        impl.exclusive_cadence_cache[catalog] = std::move(cache);
    }

    // Custom raw-string delimiter: the JUCE type name contains ")" which
    // would terminate a plain R"(...)" literal early.
    const std::string payload =
        R"json({"device":{"backend":"wasapi_exclusive",)json"
        R"json("juce_type_name":"Windows Audio (Exclusive Mode)",)json"
        R"json("display_name":"Scarlett Solo 4th Gen",)json"
        R"json("input_endpoint_id":")json" + std::string(in_id) +
        R"json(","output_endpoint_id":")json" + std::string(out_id) +
        R"json(","container_id":")json" + std::string(container) +
        R"json(","auto_reconnect":true,)json"
        R"json("sample_rate_hz":48000,"buffer_size_samples":144},)json"
        R"json("graph":{"nodes":[)json"
        R"json({"id":"in","type":"input","num_inputs":0,"num_outputs":2},)json"
        R"json({"id":"out","type":"output","num_inputs":2,"num_outputs":0}],)json"
        R"json("connections":[)json"
        R"json({"source":"in","target":"out","source_channel":0,"target_channel":0})json"
        "]}}";

    h.open_order.clear();
    impl.apply_audio_session(201, payload, kUnlimitedPlugins);

    // The user selection opens exactly once and commits without coercion.
    const auto result = require_result(h.engine, 201);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(result.error_code.empty());
    PT_REQUIRE(!result.rollback_attempted);
    PT_REQUIRE(!result.rollback_succeeded);
    PT_REQUIRE(result.active_session_available);
    PT_REQUIRE(h.open_order.size() == 1);
    PT_REQUIRE(h.open_order[0] == "Scarlett Solo 4th Gen");
    PT_REQUIRE(impl.active_device_identity.display_name ==
               "Scarlett Solo 4th Gen");
    PT_REQUIRE(impl.reconnect_device_identity.display_name ==
               "Scarlett Solo 4th Gen");
    PT_REQUIRE(impl.active_device_identity.buffer_size == 144);
    PT_REQUIRE(impl.audio_callback.session_ready());
    require_no_more_results(h.engine, 201);
}

// --- 08: apply result survives general event queue saturation (A10.7) ----------
void test_08_apply_result_survives_general_event_queue_saturation() {
    Harness h;
    auto& impl = h.impl;

    // Saturate the general event queue with NON-replaceable events so
    // push_event's authoritative branch cannot evict anything and rejects.
    int pushed = 0;
    while (impl.push_event(patchtray::Event{
        patchtray::EVENT_STATUS, 0, "saturation filler"})) {
        ++pushed;
        PT_REQUIRE_DETAIL(pushed <= 1000, "queue never saturated");
    }
    PT_REQUIRE(pushed > 0);
    PT_REQUIRE(!impl.push_event(patchtray::Event{
        patchtray::EVENT_STATUS, 0, "authoritative reject"}));

    // Complete an apply; its result travels the dedicated queue and must be
    // pollable exactly once through the PUBLIC engine wrapper.
    impl.apply_audio_session(201, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto result = require_result(h.engine, 201);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(result.request_id == 201);
    require_no_more_results(h.engine, 201);
}

// --- 09: every validation branch yields exactly one failed result (A7.1) -------
void test_09_validation_failures_each_complete_exactly_once() {
    Harness h;
    auto& impl = h.impl;

    struct Case {
        const char* name;
        std::string payload;
        const char* expected_code;
    };
    const std::string valid_device =
        R"("device":{"backend":"asio","juce_type_name":"ASIO","display_name":"X",)"
        R"("auto_reconnect":false},)";
    const std::string valid_graph =
        R"("graph":{"nodes":[)"
        R"({"id":"in","type":"input","num_inputs":0,"num_outputs":2},)"
        R"({"id":"out","type":"output","num_inputs":2,"num_outputs":0}])"
        R"(,"connections":[)"
        R"({"source":"in","target":"out","source_channel":0,"target_channel":0})"
        "]}}";
    std::vector<Case> cases;
    cases.push_back({"not a JSON object", "not json",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"missing device", "{}",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"unknown backend",
                     R"({"device":{"backend":"core_audio","juce_type_name":"ASIO"}})",
                     patchtray::device_error_code::kUnsupportedBackend});
    cases.push_back({"backend/type mismatch",
                     R"({"device":{"backend":"asio","juce_type_name":"Windows Audio"}})",
                     patchtray::device_error_code::kUnsupportedBackend});
    cases.push_back({"ASIO missing driver name",
                     R"({"device":{"backend":"asio","juce_type_name":"ASIO","display_name":""}})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"ASIO carrying endpoint identity",
                     R"({"device":{"backend":"asio","juce_type_name":"ASIO",)"
                     R"("display_name":"X","input_endpoint_id":"{IN}"}})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"split missing endpoint identity",
                     R"({"device":{"backend":"wasapi_shared",)"
                     R"("juce_type_name":"Windows Audio","display_name":"X"}})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"sample rate out of range",
                     R"({"device":{"backend":"asio","juce_type_name":"ASIO",)"
                     R"("display_name":"X","sample_rate_hz":999999.0}})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"buffer size out of range",
                     R"({"device":{"backend":"asio","juce_type_name":"ASIO",)"
                     R"("display_name":"X","buffer_size_samples":999999}})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"missing graph", "{" + valid_device + R"("x":1})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"graph missing nodes",
                     "{" + valid_device + R"("graph":{"connections":[]}})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"invalid input binding",
                     R"({"device":{"backend":"asio","juce_type_name":"ASIO","display_name":"X"},)"
                     R"("graph":{"nodes":[)"
                     R"({"id":"in","type":"input","selectedChannels":[-1]},)"
                     R"({"id":"out","type":"output"}],"connections":[]}})",
                     patchtray::device_error_code::kInvalidRequest});
    cases.push_back({"no runnable bindings",
                     R"({"device":{"backend":"asio","juce_type_name":"ASIO","display_name":"X"},)"
                     R"("graph":{"nodes":[)"
                     R"({"id":"p","type":"plugin","path":"fake://x"}],"connections":[]}})",
                     patchtray::device_error_code::kInvalidRequest});

    h.open_order.clear();
    std::uint64_t id = 300;
    for (const auto& item : cases) {
        ++id;
        impl.apply_audio_session(id, item.payload, kUnlimitedPlugins);
        const auto result = require_result(h.engine, id);
        PT_REQUIRE_DETAIL(result.status == patchtray::ApplyResultStatus::failed,
                          item.name);
        PT_REQUIRE_DETAIL(result.request_id == id, item.name);
        // Validation fails before generation allocation: generation is zero.
        PT_REQUIRE_DETAIL(result.session_generation == 0, item.name);
        PT_REQUIRE_DETAIL(result.error_code == item.expected_code, item.name);
        PT_REQUIRE_DETAIL(!result.rollback_attempted, item.name);
        PT_REQUIRE_DETAIL(!result.active_session_available, item.name);
        require_no_more_results(h.engine, id);
    }

    // Stale capability revision (needs a nonzero current catalog revision).
    const auto saved_revision = impl.catalog_revision.load();
    impl.catalog_revision.store(7, std::memory_order_release);
    ++id;
    const std::string stale_revision_payload =
        "{" + valid_device + R"("capability_revision":5,)" + valid_graph;
    impl.apply_audio_session(id, stale_revision_payload, kUnlimitedPlugins);
    {
        const auto result = require_result(h.engine, id);
        PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
        PT_REQUIRE_DETAIL(
            result.error_code ==
                patchtray::device_error_code::kStaleCapabilityRevision,
            "observed code=" + result.error_code +
                " message=" + result.error_message);
        PT_REQUIRE(result.session_generation == 0);
    }
    impl.catalog_revision.store(saved_revision, std::memory_order_release);

    // No validation failure ever attempted a device open.
    PT_REQUIRE(h.open_order.empty());
}

// --- 10: exception boundary + duplicate suppression (A6/A7.8) ------------------
void test_10_exception_boundary_and_duplicate_suppression() {
    Harness h;
    auto& impl = h.impl;

    auto transaction = std::make_shared<Impl::ApplyTransaction>();
    transaction->request_id = 401;
    transaction->session_generation = 42;
    impl.register_in_flight_apply(transaction);

    // The control-loop catch completes by request-ID scan.
    patchtray::ApplyResult failure;
    failure.status = patchtray::ApplyResultStatus::failed;
    failure.error_code = patchtray::apply_result_code::kNativeApplyException;
    failure.error_message = "synthetic exception";
    impl.complete_in_flight_apply(401, failure);

    const auto result = require_result(h.engine, 401);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.request_id == 401);
    // Identity is stamped from the transaction, not the caller's draft.
    PT_REQUIRE(result.session_generation == 42);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kNativeApplyException);

    // Duplicate completions are ignored: the registry entry is gone and the
    // completed flag is set.
    impl.complete_in_flight_apply(401, failure);
    impl.complete_apply_once(transaction, failure);
    require_no_more_results(h.engine, 401);

    // Completing an unknown request ID is a safe no-op.
    impl.complete_in_flight_apply(999, failure);
    require_no_more_results(h.engine, 999);
}

// --- 11: shutdown cancellation completes every in-flight apply (A7.9) ----------
void test_11_shutdown_cancellation_completes_in_flight_applies() {
    Harness h;
    auto& impl = h.impl;

    auto first = std::make_shared<Impl::ApplyTransaction>();
    first->request_id = 501;
    first->session_generation = 7;
    auto second = std::make_shared<Impl::ApplyTransaction>();
    second->request_id = 502;
    second->session_generation = 8;
    impl.register_in_flight_apply(first);
    impl.register_in_flight_apply(second);

    impl.cancel_in_flight_applies_on_shutdown();

    const auto r1 = require_result(h.engine, 501);
    const auto r2 = require_result(h.engine, 502);
    PT_REQUIRE(r1.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(r1.error_code == patchtray::apply_result_code::kApplyCancelled);
    PT_REQUIRE(r1.session_generation == 7);
    PT_REQUIRE(r2.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(r2.error_code == patchtray::apply_result_code::kApplyCancelled);
    PT_REQUIRE(r2.session_generation == 8);
    // No session is open in this harness: final shutdown state says so.
    PT_REQUIRE(!r1.active_session_available);
    PT_REQUIRE(!r2.active_session_available);
    require_no_more_results(h.engine, 501);

    // A late completion from a stale lambda that dispatches after shutdown
    // produces nothing new.
    patchtray::ApplyResult late;
    late.status = patchtray::ApplyResultStatus::superseded;
    impl.complete_apply_once(first, late);
    require_no_more_results(h.engine, 501);
}

// --- 12: supersession at graph commit never publishes or rolls back -----------
void test_12_prepublication_supersession_preserves_graph_without_rollback() {
    Harness h;
    auto& impl = h.impl;

    impl.apply_audio_session(601, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto initial = require_result(h.engine, 601);
    PT_REQUIRE(initial.status == patchtray::ApplyResultStatus::applied);
    auto* const graph_a = impl.active_graph.get();
    const auto graph_a_generation = impl.active_graph->generation;

    h.open_order.clear();
    h.queue_size_on_open.clear();
    bool superseded_at_commit = false;
    impl.before_graph_publication_for_test = [&] {
        PT_REQUIRE(!superseded_at_commit);
        superseded_at_commit = true;
        std::lock_guard<std::mutex> generation_lock(
            impl.session_generation_mutex);
        impl.session_generation.fetch_add(1, std::memory_order_acq_rel);
    };

    impl.apply_audio_session(602, apply_payload("DeviceB"), kUnlimitedPlugins);
    const auto result = require_result(h.engine, 602);
    impl.before_graph_publication_for_test = {};
    PT_REQUIRE(superseded_at_commit);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::superseded);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kApplySuperseded);
    PT_REQUIRE(!result.rollback_attempted);
    PT_REQUIRE(!result.rollback_succeeded);
    PT_REQUIRE(result.active_session_available);
    // DeviceB opened before the deterministic supersession, but the stale
    // request did not reopen DeviceA. A real newer transaction now owns the
    // device and will finish the transition.
    PT_REQUIRE(h.open_order.size() == 1);
    PT_REQUIRE(h.open_order[0] == "DeviceB");
    PT_REQUIRE(impl.active_graph.get() == graph_a);
    PT_REQUIRE(impl.active_graph->generation == graph_a_generation);
    PT_REQUIRE(impl.last_graph_apply_superseded);
    PT_REQUIRE(!impl.audio_callback.session_ready());
    require_no_more_results(h.engine, 602);
}

// --- 13: explicit cancellation rolls back and completes exactly once ---------
void test_13_prepublication_cancellation_rolls_back_once() {
    Harness h;
    auto& impl = h.impl;

    impl.apply_audio_session(701, apply_payload("DeviceA"), kUnlimitedPlugins);
    const auto initial = require_result(h.engine, 701);
    PT_REQUIRE(initial.status == patchtray::ApplyResultStatus::applied);
    auto* const graph_a = impl.active_graph.get();
    const auto graph_a_generation = impl.active_graph->generation;

    h.open_order.clear();
    h.queue_size_on_open.clear();
    impl.apply_audio_session(702, apply_payload("DeviceB"), kUnlimitedPlugins);

    // Device open is indivisible and has returned, while graph validation is a
    // queued continuation quantum. Cancellation must win before publication.
    PT_REQUIRE(h.engine.cancel_apply(702) ==
               patchtray::ApplyCancellationOutcome::cancellation_requested);
    const auto result = require_result(h.engine, 702);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kApplyCancelled);
    PT_REQUIRE(result.rollback_attempted);
    PT_REQUIRE(result.rollback_succeeded);
    PT_REQUIRE(result.active_session_available);
    PT_REQUIRE(h.open_order.size() == 2);
    PT_REQUIRE(h.open_order[0] == "DeviceB");
    PT_REQUIRE(h.open_order[1] == "DeviceA");
    PT_REQUIRE(impl.active_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.reconnect_device_identity.display_name == "DeviceA");
    PT_REQUIRE(impl.audio_callback.session_ready());
    PT_REQUIRE(impl.active_graph.get() == graph_a);
    PT_REQUIRE(impl.active_graph->generation == graph_a_generation);
    PT_REQUIRE(h.engine.cancel_apply(702) ==
               patchtray::ApplyCancellationOutcome::terminal_won);
    require_no_more_results(h.engine, 702);
}

// --- 14: a polled terminal result remains visible to timeout arbitration -----
void test_14_publication_wins_cancellation_with_terminal_outcome() {
    Harness h;
    auto& impl = h.impl;

    auto transaction = std::make_shared<Impl::ApplyTransaction>();
    transaction->request_id = 703;
    transaction->session_generation = 77;
    impl.register_in_flight_apply(transaction);
    transaction->publication_committed.store(true, std::memory_order_release);

    PT_REQUIRE(h.engine.cancel_apply(703) ==
               patchtray::ApplyCancellationOutcome::terminal_won);
    PT_REQUIRE(!transaction->cancel_requested.load(std::memory_order_acquire));

    patchtray::ApplyResult applied;
    applied.status = patchtray::ApplyResultStatus::applied;
    applied.active_session_available = true;
    impl.complete_apply_once(transaction, std::move(applied));
    const auto result = require_result(h.engine, 703);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::applied);
    PT_REQUIRE(result.session_generation == 77);
    PT_REQUIRE(h.engine.cancel_apply(703) ==
               patchtray::ApplyCancellationOutcome::terminal_won);
    require_no_more_results(h.engine, 703);
}

// --- 15: timeout can cancel an accepted command before registration ----------
void test_15_preregistration_cancellation_completes_before_work() {
    Harness h;
    auto& impl = h.impl;

    PT_REQUIRE(h.engine.cancel_apply(704) ==
               patchtray::ApplyCancellationOutcome::cancellation_requested);
    impl.apply_audio_session(704, apply_payload("DeviceB"), kUnlimitedPlugins);

    const auto result = require_result(h.engine, 704);
    PT_REQUIRE(result.status == patchtray::ApplyResultStatus::failed);
    PT_REQUIRE(result.error_code ==
               patchtray::apply_result_code::kApplyCancelled);
    PT_REQUIRE(!result.rollback_attempted);
    PT_REQUIRE(h.open_order.empty());
    PT_REQUIRE(impl.active_graph == nullptr);
    PT_REQUIRE(h.engine.cancel_apply(704) ==
               patchtray::ApplyCancellationOutcome::terminal_won);
    require_no_more_results(h.engine, 704);
}

struct NamedTest {
    const char* name;
    void (*function)();
};

}  // namespace

int patchtray_run_apply_result_tests() {
    const std::array<NamedTest, 15> tests{{
        {"01 failed B rolls back A before the result",
         test_01_failed_b_rolls_back_a_before_result},
        {"02 first apply failure leaves no session or reconnect target",
         test_02_first_apply_failure_leaves_no_session_or_reconnect_target},
        {"03 success result only after graph publication and unmute",
         test_03_success_result_after_graph_publication_and_unmute},
        {"04 graph failure rolls back before the failed result",
         test_04_graph_failure_rolls_back_before_failed_result},
        {"05 superseded apply completes exactly once without state restore",
         test_05_superseded_apply_completes_exactly_once_without_state_restore},
        {"06 mid-open supersession completes without rollback",
         test_06_mid_open_supersession_completes_without_state_restore},
        {"07 cached cadence verdict is advisory and exact format still commits",
         test_07_cached_cadence_verdict_is_advisory_only},
        {"08 apply result survives general event queue saturation",
         test_08_apply_result_survives_general_event_queue_saturation},
        {"09 every validation branch yields exactly one failed result",
         test_09_validation_failures_each_complete_exactly_once},
        {"10 exception boundary and duplicate suppression complete once",
         test_10_exception_boundary_and_duplicate_suppression},
        {"11 shutdown cancellation completes every in-flight apply",
         test_11_shutdown_cancellation_completes_in_flight_applies},
        {"12 prepublication supersession preserves graph without rollback",
         test_12_prepublication_supersession_preserves_graph_without_rollback},
        {"13 prepublication cancellation rolls back and completes exactly once",
         test_13_prepublication_cancellation_rolls_back_once},
        {"14 publication wins cancellation with terminal-owned outcome",
         test_14_publication_wins_cancellation_with_terminal_outcome},
        {"15 pre-registration cancellation completes before native work",
         test_15_preregistration_cancellation_completes_before_work},
    }};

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
    std::cout << "[==========] " << tests.size()
              << " apply result cases: " << passed << " passed, "
              << failed << " failed\n";
    return failed == 0 ? 0 : 1;
}
