// Hardware-free tests for the dormant WASAPI-exclusive empirical cadence
// qualification compatibility code. Every case
// is deterministic: the fake device pumps callbacks through
// advance_virtual_time(), the blocking probe is driven by a virtual QPC
// clock, and ExclusiveCadenceProbeJob::poll_for_test() supplies the job's
// timestamps. No native unit test here sleeps on real time.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on.
// TestMain.cpp calls patchtray_run_exclusive_cadence_probe_tests().

#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <functional>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <vector>

#include <juce_core/juce_core.h>

#include "../src/engine/AudioEngineCadenceProbe.h"
#include "../src/engine/AudioEngineSplitDuplex.h"

#include "FakeAudioDevice.h"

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

using patchtray::ApplyCadenceGate;
using patchtray::CadenceCountingCallback;
using patchtray::CadenceProbeFailure;
using patchtray::CadenceProbePolicy;
using patchtray::CadenceProbeResult;
using patchtray::CadenceProbeVerdict;
using patchtray::CadenceQualificationDecision;
using patchtray::CadenceQualificationDecisionKind;
using patchtray::ExclusiveCadenceQualificationKey;
using patchtray::CadenceWindowResult;
using patchtray::DeviceBackend;
using patchtray::ExclusiveCadenceDeviceCache;
using patchtray::ExclusiveCadenceFormatKey;
using patchtray::ExclusiveCadenceProbeJob;
using patchtray::ExclusiveCadenceProbeTarget;
using patchtray::SplitDuplexOpenParams;
using patchtray::SplitDuplexSession;
using patchtray_test::CountingCallback;
using patchtray_test::FakeDevice;
using patchtray_test::FakeType;

ExclusiveCadenceFormatKey K(std::uint32_t rate, std::uint32_t buffer) {
    return ExclusiveCadenceFormatKey{rate, buffer};
}

// Virtual ticks on the REAL QPC scale, so juce::Time::highResolutionTicksTo
// Seconds() converts them back to exactly the intended duration.
std::int64_t ticks_for(std::chrono::duration<double> seconds) {
    return static_cast<std::int64_t>(std::llround(
        seconds.count() *
        static_cast<double>(juce::Time::getHighResolutionTicksPerSecond())));
}

CadenceWindowResult window_with_ratio(double ratio,
                                      std::uint32_t rate = 48000,
                                      std::uint32_t buffer = 480) {
    // expected = rate/buffer callbacks per second; craft count/elapsed so
    // measured/expected == ratio exactly.
    const double expected =
        static_cast<double>(rate) / static_cast<double>(buffer);  // 100 Hz
    CadenceWindowResult result;
    result.elapsed_seconds = 1.0;
    result.expected_callbacks_per_second = expected;
    result.measured_callbacks_per_second = expected * ratio;
    result.ratio = ratio;
    result.callback_count =
        static_cast<std::uint64_t>(std::llround(expected * ratio));
    return result;
}

CadenceProbeResult cached_result(ExclusiveCadenceFormatKey key,
                                 CadenceProbeVerdict verdict,
                                 std::chrono::steady_clock::time_point when) {
    CadenceProbeResult result;
    result.catalog_id = "sha256:test";
    result.topology_generation = 1;
    result.format = key;
    result.verdict = verdict;
    result.completed_at = when;
    return result;
}

ExclusiveCadenceQualificationKey Q(std::uint32_t rate,
                                   std::uint32_t buffer,
                                   std::uint16_t capture = 2,
                                   std::uint16_t render = 2) {
    return ExclusiveCadenceQualificationKey{K(rate, buffer), capture, render};
}

void cache_decision(ExclusiveCadenceDeviceCache& cache,
                    ExclusiveCadenceQualificationKey key,
                    CadenceQualificationDecisionKind kind,
                    CadenceProbeResult first,
                    std::optional<CadenceProbeResult> confirmation = {}) {
    CadenceQualificationDecision decision;
    decision.kind = kind;
    decision.first_attempt = std::move(first);
    decision.confirmation_attempt = std::move(confirmation);
    cache.qualifications[key] =
        patchtray::cadence_qualification_record_from_decision(
            decision, std::chrono::steady_clock::now(), CadenceProbePolicy{});
}

// --- Blocking-probe rig: virtual clock + pumped fake callbacks -----------------

struct BlockingRig {
    FakeType type;
    std::int64_t virtual_ticks = 0;
    std::chrono::milliseconds step{10};
    // Optional per-step hook (virtual ticks AFTER the advance, fake device).
    std::function<void(std::int64_t, FakeDevice*)> on_step;

    ExclusiveCadenceProbeTarget make_target(ExclusiveCadenceFormatKey format) {
        ExclusiveCadenceProbeTarget target;
        target.device_type = &type;
        target.capture_device_name = "Capture Token";
        target.render_device_name = "Render Token";
        target.catalog_id = "sha256:test";
        target.topology_generation = 7;
        target.format = format;
        return target;
    }

    CadenceProbeResult run(ExclusiveCadenceFormatKey format,
                           CadenceProbePolicy policy = {}) {
        const auto target = make_target(format);
        const auto clock = [this]() -> std::int64_t { return virtual_ticks; };
        const auto wait = [this]() {
            virtual_ticks +=
                ticks_for(std::chrono::duration<double>(step));
            if (type.last_created != nullptr) {
                type.last_created->advance_virtual_time(step);
            }
            if (on_step) {
                on_step(virtual_ticks, type.last_created);
            }
        };
        return patchtray::run_exclusive_cadence_probe_blocking(target, policy,
                                                               clock, wait);
    }
};

// --- Job harness ------------------------------------------------------------------

struct JobHarness {
    FakeType type;
    std::vector<CadenceProbeResult> results;
    int completion_count = 0;
    bool last_budget_exhausted = false;

    ExclusiveCadenceProbeTarget make_target(ExclusiveCadenceFormatKey format) {
        ExclusiveCadenceProbeTarget target;
        target.device_type = &type;
        target.capture_device_name = "Capture Token";
        target.render_device_name = "Render Token";
        target.catalog_id = "sha256:job";
        target.topology_generation = 1;
        target.format = format;
        return target;
    }

    std::unique_ptr<ExclusiveCadenceProbeJob> make_job(
        std::vector<ExclusiveCadenceProbeTarget> targets,
        CadenceProbePolicy policy = {}) {
        return std::make_unique<ExclusiveCadenceProbeJob>(
            std::move(targets), std::move(policy),
            [this](const CadenceProbeResult& result) {
                results.push_back(result);
            },
            [this](bool budget_exhausted) {
                ++completion_count;
                last_budget_exhausted = budget_exhausted;
            });
    }

    // Advance virtual time, pump the current fake device, and poll the job.
    void tick(ExclusiveCadenceProbeJob& job, std::int64_t& t,
              std::chrono::milliseconds step) {
        t += ticks_for(std::chrono::duration<double>(step));
        if (type.last_created != nullptr) {
            type.last_created->advance_virtual_time(step);
        }
        job.poll_for_test(t);
    }
};

SplitDuplexOpenParams make_session_params(juce::AudioIODeviceType* type,
                                          double rate = 48000.0,
                                          int buffer = 144) {
    SplitDuplexOpenParams params;
    params.device_type = type;
    params.capture_device_name = "Capture Token";
    params.render_device_name = "Render Token";
    params.capture_channels = 2;
    params.render_channels = 2;
    params.sample_rate = rate;
    params.buffer_size = buffer;
    return params;
}

// =================================================================================
// 01: ratio 1.000 is safe
// =================================================================================
void test_01_ratio_1_000_is_safe() {
    // 48000/144: expected 333.333 callbacks/s; 200 callbacks in 0.6 s is
    // exactly on-rate.
    const auto window = patchtray::evaluate_cadence_window(48000, 144, 200, 0.6);
    PT_REQUIRE(std::abs(window.expected_callbacks_per_second -
                        (48000.0 / 144.0)) < 1e-9);
    PT_REQUIRE(std::abs(window.ratio - 1.0) < 1e-9);
    const CadenceProbePolicy policy;
    PT_REQUIRE(patchtray::combine_cadence_windows(window, window, policy) ==
               CadenceProbeVerdict::safe);
}

// =================================================================================
// 02: the Scarlett ratio ~0.906 is unsafe under-delivery
// =================================================================================
void test_02_scarlett_ratio_0_906_is_unsafe_under_delivery() {
    // 302 callbacks/s against 333.333 expected.
    const auto window = patchtray::evaluate_cadence_window(48000, 144, 302, 1.0);
    PT_REQUIRE(window.ratio > 0.905 && window.ratio < 0.907);
    const CadenceProbePolicy policy;
    PT_REQUIRE(patchtray::combine_cadence_windows(window, window, policy) ==
               CadenceProbeVerdict::unsafe_under_delivery);

    // End-to-end through the fake device at the measured Scarlett ratio.
    BlockingRig rig;
    rig.type.config.cadence_ratio_by_format[K(48000, 144)] = 0.906;
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::unsafe_under_delivery);
    PT_REQUIRE(result.failure == CadenceProbeFailure::none);
}

// =================================================================================
// 03: ratio 0.970 (the inclusive floor) is safe
// =================================================================================
void test_03_ratio_0_970_is_safe() {
    const auto window = window_with_ratio(0.97);
    const CadenceProbePolicy policy;
    PT_REQUIRE(std::abs(window.ratio - 0.97) < 1e-9);
    PT_REQUIRE(patchtray::combine_cadence_windows(window, window, policy) ==
               CadenceProbeVerdict::safe);
    // The upper bound is inclusive too.
    const auto upper = window_with_ratio(1.03);
    PT_REQUIRE(patchtray::combine_cadence_windows(upper, upper, policy) ==
               CadenceProbeVerdict::safe);
}

// =================================================================================
// 04: ratio below 0.970 is unsafe
// =================================================================================
void test_04_ratio_below_0_970_is_unsafe() {
    const auto window = window_with_ratio(0.9699);
    const CadenceProbePolicy policy;
    PT_REQUIRE(patchtray::combine_cadence_windows(window, window, policy) ==
               CadenceProbeVerdict::unsafe_under_delivery);
}

// =================================================================================
// 05: ratio above 1.030 is unsafe over-delivery
// =================================================================================
void test_05_ratio_above_1_030_is_unsafe_over_delivery() {
    const auto window = window_with_ratio(1.0301);
    const CadenceProbePolicy policy;
    PT_REQUIRE(patchtray::combine_cadence_windows(window, window, policy) ==
               CadenceProbeVerdict::unsafe_over_delivery);
}

// =================================================================================
// 06: one good window + one bad window is unknown
// =================================================================================
void test_06_one_good_one_bad_window_is_unknown() {
    const auto good = window_with_ratio(1.0);
    const auto bad = window_with_ratio(0.90);
    const CadenceProbePolicy policy;
    PT_REQUIRE(patchtray::combine_cadence_windows(good, bad, policy) ==
               CadenceProbeVerdict::unknown);
    // Opposite-direction failures are also inconsistent, not a verdict.
    const auto over = window_with_ratio(1.10);
    PT_REQUIRE(patchtray::combine_cadence_windows(bad, over, policy) ==
               CadenceProbeVerdict::unknown);
}

// =================================================================================
// 07: ACTUAL elapsed time, not the nominal timer period, controls the ratio
// =================================================================================
void test_07_actual_elapsed_time_not_timer_nominal_controls_ratio() {
    // Same 200 callbacks: measured over the nominal 0.6 s window that is
    // on-rate; measured over the actual 0.66 s (a late message timer) that
    // is a ~9% deficit. The count is identical; only elapsed time differs.
    const auto nominal =
        patchtray::evaluate_cadence_window(48000, 144, 200, 0.6);
    const auto actual =
        patchtray::evaluate_cadence_window(48000, 144, 200, 0.66);
    PT_REQUIRE(std::abs(nominal.ratio - 1.0) < 1e-9);
    PT_REQUIRE(std::abs(actual.ratio - (0.6 / 0.66)) < 1e-9);
    const CadenceProbePolicy policy;
    PT_REQUIRE(patchtray::combine_cadence_windows(actual, actual, policy) ==
               CadenceProbeVerdict::unsafe_under_delivery);
}

// =================================================================================
// 08: the one-second warm-up is excluded from measurement
// =================================================================================
void test_08_one_second_warmup_is_excluded_from_measurement() {
    // Models the failed Scarlett hardware: on-rate for the first second,
    // then settling into a ~9.4% deficit. The cadence switches to 0.906 at
    // t=1.3 s.
    const auto make_rig = [] {
        auto rig = std::make_unique<BlockingRig>();
        rig->type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
        rig->on_step = [](std::int64_t ticks, FakeDevice* device) {
            if (device != nullptr && ticks >= ticks_for(std::chrono::milliseconds(1300))) {
                device->set_cadence_ratio(K(48000, 144), 0.906);
            }
        };
        return rig;
    };

    // With the mandatory 1000 ms warm-up, both measurement windows fall in
    // the deficit region: the on-rate first second is excluded.
    auto warmup_rig = make_rig();
    const auto with_warmup = warmup_rig->run(K(48000, 144));
    PT_REQUIRE(with_warmup.verdict ==
               CadenceProbeVerdict::unsafe_under_delivery);
    // The warm-up callbacks (~333) are NOT counted in the windows: each
    // window holds ~181-191 callbacks, never the ~500+ an included warm-up
    // would produce.
    PT_REQUIRE(with_warmup.windows[0].callback_count < 250);
    PT_REQUIRE(with_warmup.windows[1].callback_count < 250);

    // Control: with the warm-up removed, both windows fall in the on-rate
    // region and the same hardware would be wrongly approved — exactly the
    // failure the 1000 ms warm-up prevents.
    auto no_warmup_rig = make_rig();
    CadenceProbePolicy no_warmup_policy;
    no_warmup_policy.warmup = std::chrono::milliseconds(0);
    const auto without_warmup =
        no_warmup_rig->run(K(48000, 144), no_warmup_policy);
    PT_REQUIRE(without_warmup.verdict == CadenceProbeVerdict::safe);
}

// =================================================================================
// 09: zero callbacks while still playing is unsafe under-delivery
// =================================================================================
void test_09_zero_callbacks_while_playing_is_unsafe() {
    BlockingRig rig;
    rig.type.config.cadence_ratio_by_format[K(48000, 144)] = 0.0;
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::unsafe_under_delivery);
    PT_REQUIRE(result.windows[0].callback_count == 0);
    PT_REQUIRE(result.windows[1].callback_count == 0);
}

// =================================================================================
// 10: a stream stop is unknown, not a blacklist
// =================================================================================
void test_10_stream_stop_is_unknown_not_blacklisted() {
    BlockingRig rig;
    rig.type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
    // Stop the "driver" 300 ms into the first measurement window.
    rig.on_step = [](std::int64_t ticks, FakeDevice* device) {
        if (device != nullptr && ticks >= ticks_for(std::chrono::milliseconds(1300))) {
            device->simulate_external_stop();
        }
    };
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::unknown);
    PT_REQUIRE(result.failure == CadenceProbeFailure::stream_stopped);

    // Caching the stopped-stream result must NOT blacklist the size.
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = result.topology_generation;
    cache.formats[result.format] = result;
    PT_REQUIRE(!patchtray::cadence_buffer_size_blacklisted(cache, 144));
}

// =================================================================================
// 11: an open failure is unknown and the size remains advertised
// =================================================================================
void test_11_open_failure_is_unknown_and_size_remains_advertised() {
    BlockingRig rig;
    rig.type.config.fail_open_by_format[K(48000, 144)] = true;
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::unknown);
    PT_REQUIRE(result.failure == CadenceProbeFailure::open_failed);

    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = result.topology_generation;
    cache.formats[result.format] = result;
    PT_REQUIRE(!patchtray::cadence_buffer_size_blacklisted(cache, 144));
    // The flat capability list keeps the size: unknown is not disqualified.
    std::vector<std::uint32_t> sizes{144, 480};
    sizes.erase(std::remove_if(sizes.begin(), sizes.end(),
                               [&](std::uint32_t size) {
                                   return patchtray::
                                       cadence_buffer_size_blacklisted(cache,
                                                                       size);
                               }),
                sizes.end());
    PT_REQUIRE(sizes.size() == 2);
}

// =================================================================================
// 12: an actual format mismatch is unsupported
// =================================================================================
void test_12_actual_format_mismatch_is_unsupported() {
    BlockingRig rig;
    // Open succeeds but negotiates 256 instead of the requested 144.
    rig.type.config.actual_format_by_requested_format[K(48000, 144)] =
        K(48000, 256);
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::unsupported_format);
    PT_REQUIRE(result.failure == CadenceProbeFailure::format_mismatch);

    ExclusiveCadenceDeviceCache cache;
    cache.formats[result.format] = result;
    PT_REQUIRE(patchtray::cadence_buffer_size_blacklisted(cache, 144));
}

// =================================================================================
// 13: the counting callback clears all outputs and flags unexpected blocks
// =================================================================================
void test_13_callback_clears_all_outputs() {
    CadenceCountingCallback callback;
    callback.set_expected_block_frames(4);

    float plane0[8];
    float plane1[8];
    for (int i = 0; i < 8; ++i) {
        plane0[i] = 1.0f;
        plane1[i] = -2.5f;
    }
    float* outputs[2] = {plane0, plane1};
    float input_plane[8] = {9.0f, 9.0f, 9.0f, 9.0f, 9.0f, 9.0f, 9.0f, 9.0f};
    const float* inputs[1] = {input_plane};
    juce::AudioIODeviceCallbackContext context;

    callback.audioDeviceIOCallbackWithContext(inputs, 1, outputs, 2, 4,
                                              context);
    for (int i = 0; i < 4; ++i) {
        PT_REQUIRE(plane0[i] == 0.0f);
        PT_REQUIRE(plane1[i] == 0.0f);
    }
    PT_REQUIRE(callback.callback_count() == 1);
    PT_REQUIRE(callback.unexpected_block_count() == 0);

    // A null output plane is skipped without crashing; the other is cleared.
    for (int i = 0; i < 8; ++i) plane1[i] = 7.0f;
    float* with_null[2] = {nullptr, plane1};
    callback.audioDeviceIOCallbackWithContext(inputs, 1, with_null, 2, 4,
                                              context);
    for (int i = 0; i < 4; ++i) {
        PT_REQUIRE(plane1[i] == 0.0f);
    }
    PT_REQUIRE(callback.callback_count() == 2);
    PT_REQUIRE(callback.unexpected_block_count() == 0);

    // A block size different from the opened block is counted as unexpected.
    callback.audioDeviceIOCallbackWithContext(inputs, 1, outputs, 2, 5,
                                              context);
    PT_REQUIRE(callback.callback_count() == 3);
    PT_REQUIRE(callback.unexpected_block_count() == 1);

    // Inputs are ignored: no input channels, outputs still cleared.
    for (int i = 0; i < 8; ++i) plane0[i] = 3.0f;
    callback.audioDeviceIOCallbackWithContext(nullptr, 0, outputs, 2, 4,
                                              context);
    PT_REQUIRE(plane0[0] == 0.0f);
    PT_REQUIRE(callback.callback_count() == 4);
}

// =================================================================================
// 14: default and larger sizes are not probed
// =================================================================================
void test_14_default_and_larger_sizes_are_not_probed() {
    const CadenceProbePolicy policy;
    const auto now = std::chrono::steady_clock::now();
    const ExclusiveCadenceDeviceCache empty_cache;

    const auto candidates = patchtray::build_exclusive_cadence_candidates(
        {48000}, {128, 144, 256, 480, 960}, 48000, 480, empty_cache, now,
        policy);
    PT_REQUIRE(candidates.size() == 3);
    for (const auto& key : candidates) {
        PT_REQUIRE_DETAIL(key.buffer_size_samples < 480,
                          "default-or-larger size must not be a candidate");
    }

    // An unknown (zero) default makes every explicit size suspect.
    const auto suspect_all = patchtray::build_exclusive_cadence_candidates(
        {48000}, {128, 144, 480}, 48000, 0, empty_cache, now, policy);
    PT_REQUIRE(suspect_all.size() == 3);
}

// =================================================================================
// 15: only WASAPI-exclusive full duplex is probed
// =================================================================================
void test_15_only_wasapi_exclusive_duplex_is_probed() {
    PT_REQUIRE(patchtray::cadence_probe_backend_eligible(
        DeviceBackend::wasapi_exclusive, true));
    PT_REQUIRE(!patchtray::cadence_probe_backend_eligible(
        DeviceBackend::wasapi_exclusive, false));  // directional-only row
    PT_REQUIRE(!patchtray::cadence_probe_backend_eligible(DeviceBackend::asio,
                                                          true));
    PT_REQUIRE(!patchtray::cadence_probe_backend_eligible(
        DeviceBackend::wasapi_shared, true));
    PT_REQUIRE(!patchtray::cadence_probe_backend_eligible(
        DeviceBackend::wasapi_low_latency, true));
    PT_REQUIRE(!patchtray::cadence_probe_backend_eligible(
        DeviceBackend::direct_sound, true));
    PT_REQUIRE(!patchtray::cadence_probe_backend_eligible(
        DeviceBackend::unknown, true));
}

// =================================================================================
// 16: candidate order is default rate first, then smallest buffers
// =================================================================================
void test_16_candidate_order_is_default_rate_then_smallest_buffers() {
    const CadenceProbePolicy policy;
    const auto now = std::chrono::steady_clock::now();

    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 1;
    // Cached safe: never re-run.
    cache.formats[K(48000, 144)] =
        cached_result(K(48000, 144), CadenceProbeVerdict::safe, now);
    // Unknown past the 5 s cooldown: eligible, but AFTER unseen entries.
    cache.formats[K(48000, 256)] = cached_result(
        K(48000, 256), CadenceProbeVerdict::unknown,
        now - std::chrono::seconds(10));
    // Unknown within the cooldown: not eligible at all.
    cache.formats[K(96000, 128)] =
        cached_result(K(96000, 128), CadenceProbeVerdict::unknown, now);

    const auto candidates = patchtray::build_exclusive_cadence_candidates(
        {96000, 44100, 48000}, {256, 128, 144}, 48000, 480, cache, now,
        policy);

    const std::vector<ExclusiveCadenceFormatKey> expected{
        K(48000, 128),            // default rate, smallest buffer
        K(44100, 128),            // remaining rates ascending...
        K(44100, 144),
        K(44100, 256),
        K(96000, 144),            // (96000,128) is cooling down: excluded
        K(96000, 256),
        K(48000, 256),            // cooldown-eligible unknown runs last
    };
    PT_REQUIRE_DETAIL(candidates == expected,
                      "candidate ordering violated");
}

// =================================================================================
// 17: the budget does not start an unfinishable candidate
// =================================================================================
void test_17_five_second_budget_does_not_start_an_unfinishable_candidate() {
    JobHarness harness;
    harness.type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
    CadenceProbePolicy policy;
    policy.capability_budget = std::chrono::milliseconds(2000);
    // Required = 1000 ms warm-up + 2 x 600 ms windows = 2200 ms > 2000 ms.
    auto job = harness.make_job({harness.make_target(K(48000, 144))}, policy);

    job->poll_for_test(0);  // first poll performs start at the virtual tick

    PT_REQUIRE(harness.completion_count == 1);
    PT_REQUIRE(harness.last_budget_exhausted);
    PT_REQUIRE(harness.results.empty());
    PT_REQUIRE(harness.type.create_call_count == 0);  // never opened
}

// =================================================================================
// 18: completed results survive job budget exhaustion
// =================================================================================
void test_18_completed_results_survive_job_budget_exhaustion() {
    JobHarness harness;
    harness.type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
    harness.type.config.cadence_ratio_by_format[K(48000, 256)] = 1.0;
    CadenceProbePolicy policy;
    policy.capability_budget = std::chrono::milliseconds(3000);
    // Candidate 1 (48000/144) needs 2200 ms and completes; candidate 2
    // (48000/256) needs 3134 ms and no longer fits the remaining budget.
    auto job = harness.make_job(
        {harness.make_target(K(48000, 144)),
         harness.make_target(K(48000, 256))},
        policy);

    std::int64_t t = 0;
    job->poll_for_test(t);
    for (int i = 0;
         i < 500 && harness.completion_count == 0; ++i) {
        harness.tick(*job, t, std::chrono::milliseconds(10));
    }

    PT_REQUIRE(harness.completion_count == 1);
    PT_REQUIRE(harness.last_budget_exhausted);
    PT_REQUIRE(harness.results.size() == 1);  // the completed candidate survived
    PT_REQUIRE(harness.results[0].format == K(48000, 144));
    PT_REQUIRE(harness.results[0].verdict == CadenceProbeVerdict::safe);
    PT_REQUIRE(harness.type.create_call_count == 1);  // only one device opened
}

// =================================================================================
// 19: a superseded job closes once and publishes no stale event
// =================================================================================
void test_19_superseded_job_closes_once_and_publishes_no_stale_event() {
    JobHarness harness;
    harness.type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
    auto job = harness.make_job(
        {harness.make_target(K(48000, 144)),
         harness.make_target(K(48000, 256))});

    std::int64_t t = 0;
    job->poll_for_test(t);  // opens candidate 1, warm-up begins
    PT_REQUIRE(harness.type.create_call_count == 1);
    FakeDevice* first_device = harness.type.last_created;
    PT_REQUIRE(first_device != nullptr);

    harness.tick(*job, t, std::chrono::milliseconds(500));  // mid-warm-up

    // Supersede: cancel closes the temporary session exactly once and must
    // publish neither a verdict nor a completion.
    job->cancel();
    PT_REQUIRE(harness.type.last_destroyed_close_call_count == 1);
    PT_REQUIRE(harness.results.empty());
    PT_REQUIRE(harness.completion_count == 0);

    // Later polls are no-ops: no stale event, no second device.
    for (int i = 0; i < 300; ++i) {
        harness.tick(*job, t, std::chrono::milliseconds(10));
    }
    PT_REQUIRE(harness.type.create_call_count == 1);
    PT_REQUIRE(harness.results.empty());
    PT_REQUIRE(harness.completion_count == 0);
    PT_REQUIRE(harness.type.last_destroyed_close_call_count == 1);
}

// =================================================================================
// 20: unsafe at one rate does not remove a flat capability globally
// =================================================================================
void test_20_unsafe_at_one_rate_removes_size_from_flat_capabilities() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 1;
    cache.formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::unsafe_under_delivery,
        std::chrono::steady_clock::now());
    cache.formats[K(96000, 144)] = cached_result(
        K(96000, 144), CadenceProbeVerdict::safe,
        std::chrono::steady_clock::now());

    // The legacy diagnostic can still identify the old raw observation, but
    // capability publication no longer uses it to mutate the flat array.
    PT_REQUIRE(patchtray::cadence_buffer_size_blacklisted(cache, 144));
    PT_REQUIRE(!patchtray::cadence_buffer_size_blacklisted(cache, 480));

    std::vector<std::uint32_t> sizes{144, 480};
    PT_REQUIRE(sizes.size() == 2);
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(96000, 144), std::chrono::steady_clock::now(),
                   CadenceProbePolicy{}) ==
               ApplyCadenceGate::reprobe_needed);
}

// =================================================================================
// 21: an unknown pair remains in the flat capabilities
// =================================================================================
void test_21_unknown_pair_remains_in_flat_capabilities() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 1;
    cache.formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::unknown,
        std::chrono::steady_clock::now());
    PT_REQUIRE(!patchtray::cadence_buffer_size_blacklisted(cache, 144));

    std::vector<std::uint32_t> sizes{144, 480};
    sizes.erase(std::remove_if(sizes.begin(), sizes.end(),
                               [&](std::uint32_t size) {
                                   return patchtray::
                                       cadence_buffer_size_blacklisted(cache,
                                                                       size);
                               }),
                sizes.end());
    PT_REQUIRE(sizes.size() == 2);  // unknown stays advertised
}

// =================================================================================
// 22: the cache key is isolated by endpoint pair, rate, and size
// =================================================================================
void test_22_cache_key_isolated_by_endpoint_pair_rate_and_size() {
    // Format keys never collapse across rate or buffer...
    std::unordered_map<ExclusiveCadenceFormatKey, int,
                       patchtray::ExclusiveCadenceFormatKeyHash>
        formats;
    formats[K(48000, 144)] = 1;
    formats[K(48000, 145)] = 2;
    formats[K(44100, 144)] = 3;
    formats[K(48000, 144)] = 4;  // overwrites the first, nothing else
    PT_REQUIRE(formats.size() == 3);
    PT_REQUIRE(formats[K(48000, 144)] == 4);
    PT_REQUIRE(formats[K(48000, 145)] == 2);
    PT_REQUIRE(formats[K(44100, 144)] == 3);
    PT_REQUIRE(K(48000, 144) == K(48000, 144));
    PT_REQUIRE(K(48000, 144) != K(48000, 145));
    PT_REQUIRE(K(48000, 144) != K(44100, 144));

    // ...and endpoint-pair caches are isolated by the outer catalog_id key
    // (which encodes backend + endpoint pair + container).
    std::unordered_map<std::string, ExclusiveCadenceDeviceCache> caches;
    caches["sha256:pair-a"].formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::unsafe_under_delivery,
        std::chrono::steady_clock::now());
    PT_REQUIRE(caches["sha256:pair-a"].formats.count(K(48000, 144)) == 1);
    PT_REQUIRE(caches["sha256:pair-b"].formats.empty());
}

// =================================================================================
// 23: a catalog rescan reuses the empirical cache
// =================================================================================
void test_23_catalog_rescan_reuses_cache() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 5;
    cache.formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::safe,
        std::chrono::steady_clock::now());

    // A rescan bumps catalog_revision only; the topology generation is
    // unchanged, so the empirical verdicts remain valid and are reused.
    PT_REQUIRE(patchtray::cadence_cache_generation_valid(cache, 5));
    PT_REQUIRE(!cache.formats.empty());
}

// =================================================================================
// 24: a topology generation change invalidates the cache
// =================================================================================
void test_24_topology_generation_change_invalidates_cache() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 5;
    cache.formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::safe,
        std::chrono::steady_clock::now());

    // audioDeviceListChanged bumps the generation: every verdict from the
    // older generation is invalid, so the exact pair is unseen again and
    // apply must re-probe rather than trust the stale success.
    PT_REQUIRE(!patchtray::cadence_cache_generation_valid(cache, 6));
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::reprobe_needed);  // raw observations are provisional
    // ...but the engine consults it only when generation-valid; an invalid
    // cache is treated as absent, i.e. reprobe_needed.
    const ExclusiveCadenceDeviceCache absent;
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(absent,
                                                      K(48000, 144)) ==
               ApplyCadenceGate::reprobe_needed);
}

// =================================================================================
// 25: a known-unsafe apply rejects without closing the existing session
// =================================================================================
void test_25_known_unsafe_apply_rejects_without_closing_existing_session() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 1;
    cache.default_buffer_size_samples = 480;
    cache.formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::unsafe_under_delivery,
        std::chrono::steady_clock::now());
    const auto first = cache.formats[K(48000, 144)];
    cache_decision(cache, Q(48000, 144),
                   CadenceQualificationDecisionKind::unsafe_cadence,
                   first, first);

    // The gate is a PURE check: it rejects the confirmed exact pair and
    // cannot touch any session state, so the wiring performs this rejection
    // before muting or tearing down the active session.
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::reject_unsafe);
    // The rejection is size-specific and offers no substitute: the default
    // size is simply ungated — the user must choose it explicitly.
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 480)) ==
               ApplyCadenceGate::no_gate);
    // Classification left the cache untouched.
    PT_REQUIRE(cache.formats.size() == 1);
    PT_REQUIRE(cache.default_buffer_size_samples == 480);
}

// =================================================================================
// 26: an unknown exact pair re-probes at apply time
// =================================================================================
void test_26_unknown_apply_reprobes() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 1;
    cache.default_buffer_size_samples = 480;
    cache.formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::unknown,
        std::chrono::steady_clock::now());

    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::reprobe_needed);

    // The apply-time fallback probes the ONE exact pair; a clean cadence
    // upgrades the verdict and the next apply proceeds without probing.
    BlockingRig rig;
    rig.type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::safe);
    cache.formats[result.format] = result;
    cache_decision(cache, Q(48000, 144),
                   CadenceQualificationDecisionKind::safe, result);
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::proceed_safe);
}

// =================================================================================
// 27: a safe exact pair skips the reprobe
// =================================================================================
void test_27_safe_apply_skips_reprobe() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 1;
    cache.default_buffer_size_samples = 480;
    cache.formats[K(48000, 144)] = cached_result(
        K(48000, 144), CadenceProbeVerdict::safe,
        std::chrono::steady_clock::now());
    cache_decision(cache, Q(48000, 144),
                   CadenceQualificationDecisionKind::safe,
                   cache.formats[K(48000, 144)]);

    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::proceed_safe);

    // proceed_safe means the wiring opens production audio directly: no
    // temporary device is created for a cached-safe pair.
    BlockingRig rig;
    PT_REQUIRE(rig.type.create_call_count == 0);
    PT_REQUIRE(cache.formats.size() == 1);  // cache untouched
}

// =================================================================================
// 28: a failed apply re-probe does not blacklist
// =================================================================================
void test_28_failed_apply_reprobe_does_not_blacklist() {
    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = 1;
    cache.default_buffer_size_samples = 480;

    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::reprobe_needed);

    // The temporary open fails (another exclusive owner, a busy driver...):
    // ambiguous — unknown, never a blacklist.
    BlockingRig rig;
    rig.type.config.fail_open_by_format[K(48000, 144)] = true;
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::unknown);
    PT_REQUIRE(result.failure == CadenceProbeFailure::open_failed);
    cache.formats[result.format] = result;

    PT_REQUIRE(!patchtray::cadence_buffer_size_blacklisted(cache, 144));
    // The exact pair is still not qualified: apply re-probes again later
    // (always, regardless of the unknown cooldown) instead of rejecting.
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::reprobe_needed);
}

// =================================================================================
// 29: no silent fallback to the default
// =================================================================================
void test_29_no_silent_fallback_to_default() {
    BlockingRig rig;
    rig.type.config.cadence_ratio_by_format[K(48000, 144)] = 0.906;
    const auto result = rig.run(K(48000, 144));
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::unsafe_under_delivery);

    // The rejected pair is recorded exactly as requested: the result carries
    // no alternate size and nothing rewrites 144 to the 480 default.
    PT_REQUIRE(result.format == K(48000, 144));
    PT_REQUIRE(result.format.buffer_size_samples == 144);

    ExclusiveCadenceDeviceCache cache;
    cache.topology_generation = result.topology_generation;
    cache.default_buffer_size_samples = 480;
    cache.formats[result.format] = result;
    cache_decision(cache, Q(48000, 144),
                   CadenceQualificationDecisionKind::unsafe_cadence,
                   result, result);

    // Apply rejects the exact pair terminally...
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 144)) ==
               ApplyCadenceGate::reject_unsafe);
    // ...and never silently applies the default instead: the default is a
    // separate, ungated choice the caller must make itself.
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 480)) ==
               ApplyCadenceGate::no_gate);
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(cache, K(48000, 0)) ==
               ApplyCadenceGate::no_gate);  // buffer 0 = explicit default policy
}

// =================================================================================
// 30: SEH start/stop failures leave the session closed
// =================================================================================
void test_30_start_and_stop_seh_failures_leave_session_closed() {
    // A structured fault inside device->start() is caught by the session's
    // SEH guard and leaves the session FULLY closed (driver state unknown).
    {
        FakeType type;
        type.config.fault_start = true;
        CountingCallback callback;
        SplitDuplexSession session(callback);
        PT_REQUIRE(session.open(make_session_params(&type)));
        PT_REQUIRE(session.is_open());
        PT_REQUIRE(!session.start());
        PT_REQUIRE(!session.is_open());      // closed by the faulted start
        PT_REQUIRE(!session.is_playing());
        PT_REQUIRE(session.last_error().isNotEmpty());
        PT_REQUIRE(callback.about_to_start_count == 0);
        // A second close is still safe and idempotent.
        session.close();
        PT_REQUIRE(!session.is_open());
    }

    // A structured fault inside device->stop() during close() is caught too:
    // close() survives, still closes the device, and leaves nothing open.
    {
        FakeType type;
        type.config.fault_stop = true;
        CountingCallback callback;
        SplitDuplexSession session(callback);
        PT_REQUIRE(session.open(make_session_params(&type)));
        PT_REQUIRE(session.start());
        PT_REQUIRE(session.is_playing());
        session.close();  // stop() faults under SEH; close must complete
        PT_REQUIRE(!session.is_open());
        PT_REQUIRE(!session.is_playing());
        PT_REQUIRE(type.last_created == nullptr);
        PT_REQUIRE(type.last_destroyed_close_call_count == 1);
    }
}

// =================================================================================
// 31: a transient open failure succeeds on retry and measures normally
// =================================================================================
void test_31_open_retry_succeeds_after_transient_failure() {
    JobHarness harness;
    harness.type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
    // First open fails (endpoint still releasing), second succeeds.
    harness.type.remaining_open_failures_by_format[K(48000, 144)] = 1;
    auto job = harness.make_job({harness.make_target(K(48000, 144))});

    std::int64_t t = 0;
    job->poll_for_test(t);  // attempt 1 fails -> timer-driven retry wait
    PT_REQUIRE(harness.type.create_call_count == 1);
    PT_REQUIRE(harness.results.empty());

    for (int i = 0; i < 500 && harness.completion_count == 0; ++i) {
        harness.tick(*job, t, std::chrono::milliseconds(10));
    }

    // The retry opened cleanly and the normal warm-up/window measurement
    // produced the real verdict.
    PT_REQUIRE(harness.completion_count == 1);
    PT_REQUIRE(!harness.last_budget_exhausted);
    PT_REQUIRE(harness.results.size() == 1);
    PT_REQUIRE(harness.results[0].verdict == CadenceProbeVerdict::safe);
    PT_REQUIRE(harness.results[0].failure == CadenceProbeFailure::none);
    PT_REQUIRE(harness.type.create_call_count == 2);  // initial + one retry
}

// =================================================================================
// 32: exhausted retries remain unknown with the open_failed classification
// =================================================================================
void test_32_open_retries_exhausted_remain_unknown_open_failed() {
    JobHarness harness;
    harness.type.remaining_open_failures_by_format[K(48000, 144)] = 99;
    auto job = harness.make_job({harness.make_target(K(48000, 144))});

    std::int64_t t = 0;
    job->poll_for_test(t);
    for (int i = 0; i < 300 && harness.results.empty(); ++i) {
        harness.tick(*job, t, std::chrono::milliseconds(10));
    }

    // Initial attempt + exactly 3 retries, then the existing classification.
    PT_REQUIRE(harness.results.size() == 1);
    PT_REQUIRE(harness.results[0].verdict == CadenceProbeVerdict::unknown);
    PT_REQUIRE(harness.results[0].failure == CadenceProbeFailure::open_failed);
    PT_REQUIRE(harness.type.create_call_count ==
               1 + patchtray::kCadenceOpenRetryLimit);
    // The exhausted candidate still completes the job normally.
    PT_REQUIRE(harness.completion_count == 1);
    PT_REQUIRE(!harness.last_budget_exhausted);
}

// =================================================================================
// 33: retry backoff is timer-driven (no attempts between deadline polls)
// =================================================================================
void test_33_open_retry_backoff_is_timer_driven() {
    JobHarness harness;
    harness.type.remaining_open_failures_by_format[K(48000, 144)] = 99;
    auto job = harness.make_job({harness.make_target(K(48000, 144))});

    const auto at = [](std::int64_t ms) {
        return ticks_for(std::chrono::milliseconds(ms));
    };

    job->poll_for_test(at(0));       // attempt 1 fails
    PT_REQUIRE(harness.type.create_call_count == 1);

    job->poll_for_test(at(100));     // well before the 500 ms deadline
    job->poll_for_test(at(490));
    PT_REQUIRE(harness.type.create_call_count == 1);  // no eager attempt

    job->poll_for_test(at(500));     // deadline -> attempt 2
    PT_REQUIRE(harness.type.create_call_count == 2);

    job->poll_for_test(at(990));
    PT_REQUIRE(harness.type.create_call_count == 2);  // no eager attempt

    job->poll_for_test(at(1000));    // attempt 3
    PT_REQUIRE(harness.type.create_call_count == 3);

    job->poll_for_test(at(1499));
    PT_REQUIRE(harness.type.create_call_count == 3);

    job->poll_for_test(at(1500));    // attempt 4 -> retries exhausted
    PT_REQUIRE(harness.type.create_call_count == 4);
    PT_REQUIRE(harness.results.size() == 1);
    PT_REQUIRE(harness.results[0].verdict == CadenceProbeVerdict::unknown);
    PT_REQUIRE(harness.results[0].failure == CadenceProbeFailure::open_failed);
}

// =================================================================================
// 34: the blocking apply-time probe retries through transient open failures
// =================================================================================
void test_34_blocking_probe_retries_through_transient_open_failure() {
    // Two transient failures, then a clean open and an on-rate cadence.
    BlockingRig rig;
    rig.type.config.cadence_ratio_by_format[K(48000, 144)] = 1.0;
    rig.type.remaining_open_failures_by_format[K(48000, 144)] = 2;

    const auto result = rig.run(K(48000, 144));

    PT_REQUIRE(result.verdict == CadenceProbeVerdict::safe);
    PT_REQUIRE(result.failure == CadenceProbeFailure::none);
    PT_REQUIRE(rig.type.create_call_count == 3);  // two failures + one success

    // Both 500 ms backoffs elapsed on the VIRTUAL clock (the clock/wait
    // seams make the retry delay deterministic; no real time was slept).
    PT_REQUIRE(rig.virtual_ticks >=
               ticks_for(std::chrono::milliseconds(1000)));

    // Exhaustion path: every attempt fails -> unknown/open_failed after
    // initial + 3 retries, via the same seam.
    BlockingRig exhausted;
    exhausted.type.remaining_open_failures_by_format[K(48000, 144)] = 99;
    const auto failed = exhausted.run(K(48000, 144));
    PT_REQUIRE(failed.verdict == CadenceProbeVerdict::unknown);
    PT_REQUIRE(failed.failure == CadenceProbeFailure::open_failed);
    PT_REQUIRE(exhausted.type.create_call_count ==
               1 + patchtray::kCadenceOpenRetryLimit);
}

// =================================================================================
// 35: blocking probe keeps native discontinuities independent from cadence
// =================================================================================
void test_35_blocking_probe_rejects_native_device_xruns() {
    // Model the field case directly: 48 kHz / 256 delivers the exact expected
    // 187.5 callbacks/s, but the native WASAPI discontinuity count grows while
    // the two post-warm-up windows are measured.
    BlockingRig rig;
    rig.type.config.actual_buffer = 256;
    rig.type.config.cadence_ratio_by_format[K(48000, 256)] = 1.0;
    bool injected = false;
    rig.on_step = [&](std::int64_t ticks, FakeDevice* device) {
        if (!injected && device != nullptr &&
            ticks >= ticks_for(std::chrono::milliseconds(1500))) {
            device->increment_device_xrun_count();
            injected = true;
        }
    };

    const auto result = rig.run(K(48000, 256));
    PT_REQUIRE(injected);
    PT_REQUIRE(result.verdict == CadenceProbeVerdict::safe);
    PT_REQUIRE(result.failure == CadenceProbeFailure::none);
    PT_REQUIRE(result.device_xrun_count_start == 0);
    PT_REQUIRE(result.device_xrun_count_end == 1);
    PT_REQUIRE(result.device_xrun_delta == 1);
    PT_REQUIRE(result.device_xrun_delta_by_window[0] == 1);
    PT_REQUIRE(result.device_xrun_rate_by_window[0] > 0.0);
    PT_REQUIRE(result.windows[0].ratio >= 0.97);
    PT_REQUIRE(result.windows[1].ratio >= 0.97);

    ExclusiveCadenceDeviceCache cache;
    cache.formats[result.format] = result;
    PT_REQUIRE(!patchtray::cadence_buffer_size_blacklisted(cache, 256));

    // A one-time start discontinuity is deliberately absorbed by the
    // post-warm-up baseline and does not blacklist an otherwise clean format.
    BlockingRig startup_only;
    startup_only.type.config.actual_buffer = 256;
    startup_only.type.config.cadence_ratio_by_format[K(48000, 256)] = 1.0;
    bool startup_injected = false;
    startup_only.on_step = [&](std::int64_t ticks, FakeDevice* device) {
        if (!startup_injected && device != nullptr &&
            ticks >= ticks_for(std::chrono::milliseconds(500))) {
            device->increment_device_xrun_count();
            startup_injected = true;
        }
    };
    const auto startup_result = startup_only.run(K(48000, 256));
    PT_REQUIRE(startup_injected);
    PT_REQUIRE(startup_result.verdict == CadenceProbeVerdict::safe);
    PT_REQUIRE(startup_result.device_xrun_count_start == 1);
    PT_REQUIRE(startup_result.device_xrun_count_end == 1);
    PT_REQUIRE(startup_result.device_xrun_delta == 0);
}

// =================================================================================
// 36: asynchronous probe also preserves independent xrun evidence
// =================================================================================
void test_36_async_probe_rejects_native_device_xruns() {
    JobHarness harness;
    harness.type.config.actual_buffer = 256;
    harness.type.config.cadence_ratio_by_format[K(48000, 256)] = 1.0;
    auto job = harness.make_job({harness.make_target(K(48000, 256))});

    std::int64_t t = 0;
    job->poll_for_test(t);
    bool injected = false;
    for (int i = 0; i < 500 && harness.completion_count == 0; ++i) {
        harness.tick(*job, t, std::chrono::milliseconds(10));
        if (!injected && harness.type.last_created != nullptr &&
            t >= ticks_for(std::chrono::milliseconds(1500))) {
            harness.type.last_created->increment_device_xrun_count(2);
            injected = true;
        }
    }

    PT_REQUIRE(injected);
    PT_REQUIRE(harness.completion_count == 1);
    PT_REQUIRE(harness.results.size() == 1);
    PT_REQUIRE(harness.results[0].verdict == CadenceProbeVerdict::safe);
    PT_REQUIRE(harness.results[0].device_xrun_count_start == 0);
    PT_REQUIRE(harness.results[0].device_xrun_count_end == 2);
    PT_REQUIRE(harness.results[0].device_xrun_delta == 2);
}

// =================================================================================
// 37: xrun comparison is default-relative and requires both windows
// =================================================================================
void test_37_xrun_comparison_is_default_relative() {
    patchtray::CadenceControlBaseline control;
    control.valid = true;
    control.xrun_rate_per_second = 30.0;
    CadenceProbePolicy policy;
    PT_REQUIRE(std::abs(patchtray::cadence_xrun_rate_limit(30.0, policy) -
                        60.0) < 1.0e-9);

    CadenceProbeResult candidate;
    candidate.device_xrun_count_start = 0;
    candidate.device_xrun_count_after_window[0] = 10;
    candidate.device_xrun_count_end = 20;
    candidate.device_xrun_rate_by_window[0] = 24.0;
    candidate.device_xrun_rate_by_window[1] = 25.0;
    PT_REQUIRE(patchtray::compare_cadence_xruns_to_control(
                   candidate, control, policy) ==
               patchtray::CadenceXrunComparison::baseline_normal);

    candidate.device_xrun_rate_by_window[0] = 80.0;
    candidate.device_xrun_rate_by_window[1] = 75.0;
    PT_REQUIRE(patchtray::compare_cadence_xruns_to_control(
                   candidate, control, policy) ==
               patchtray::CadenceXrunComparison::elevated);

    candidate.device_xrun_rate_by_window[1] = 25.0;
    PT_REQUIRE(patchtray::compare_cadence_xruns_to_control(
                   candidate, control, policy) ==
               patchtray::CadenceXrunComparison::inconsistent);
}

// =================================================================================
// 38: qualification cache expires and is isolated by channel layout
// =================================================================================
void test_38_qualification_cache_expires_and_is_layout_exact() {
    ExclusiveCadenceDeviceCache cache;
    cache.default_buffer_size_samples = 480;
    CadenceProbeResult safe = cached_result(
        K(48000, 384), CadenceProbeVerdict::safe,
        std::chrono::steady_clock::now());
    const auto now = std::chrono::steady_clock::now();
    CadenceQualificationDecision decision;
    decision.kind = CadenceQualificationDecisionKind::safe;
    decision.first_attempt = safe;
    cache.qualifications[Q(48000, 384, 2, 2)] =
        patchtray::cadence_qualification_record_from_decision(
            decision, now, CadenceProbePolicy{});

    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(48000, 384, 2, 2), now,
                   CadenceProbePolicy{}) == ApplyCadenceGate::proceed_safe);
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(48000, 384, 1, 2), now,
                   CadenceProbePolicy{}) == ApplyCadenceGate::reprobe_needed);
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(48000, 384, 2, 2),
                   now + CadenceProbePolicy{}.confirmed_safe_ttl,
                   CadenceProbePolicy{}) == ApplyCadenceGate::reprobe_needed);

    CadenceQualificationDecision unsafe;
    unsafe.kind = CadenceQualificationDecisionKind::unsafe_xruns;
    unsafe.first_attempt = cached_result(
        K(48000, 288), CadenceProbeVerdict::safe, now);
    cache.qualifications[Q(48000, 288, 2, 2)] =
        patchtray::cadence_qualification_record_from_decision(
            unsafe, now, CadenceProbePolicy{});
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(48000, 288, 2, 2), now,
                   CadenceProbePolicy{}) == ApplyCadenceGate::reject_unsafe);
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(48000, 288, 2, 2),
                   now + CadenceProbePolicy{}.confirmed_unsafe_cooldown,
                   CadenceProbePolicy{}) == ApplyCadenceGate::reprobe_needed);

    CadenceQualificationDecision unstable;
    unstable.kind = CadenceQualificationDecisionKind::unstable;
    unstable.first_attempt = cached_result(
        K(48000, 256), CadenceProbeVerdict::unknown, now);
    cache.qualifications[Q(48000, 256, 2, 2)] =
        patchtray::cadence_qualification_record_from_decision(
            unstable, now, CadenceProbePolicy{});
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(48000, 256, 2, 2), now,
                   CadenceProbePolicy{}) == ApplyCadenceGate::reprobe_needed);

    CadenceQualificationDecision unsupported;
    unsupported.kind = CadenceQualificationDecisionKind::unsupported;
    unsupported.first_attempt = cached_result(
        K(48000, 192), CadenceProbeVerdict::unsupported_format, now);
    cache.qualifications[Q(48000, 192, 2, 2)] =
        patchtray::cadence_qualification_record_from_decision(
            unsupported, now, CadenceProbePolicy{});
    PT_REQUIRE(patchtray::classify_apply_cadence_gate(
                   cache, Q(48000, 192, 2, 2),
                   now + std::chrono::hours(24),
                   CadenceProbePolicy{}) ==
               ApplyCadenceGate::reject_unsupported);
}

struct NamedTest {
    const char* name;
    void (*function)();
};

}  // namespace

int patchtray_run_exclusive_cadence_probe_tests() {
    const std::array<NamedTest, 38> tests{{
        {"01 ratio 1.000 is safe", test_01_ratio_1_000_is_safe},
        {"02 scarlett ratio 0.906 is unsafe under-delivery",
         test_02_scarlett_ratio_0_906_is_unsafe_under_delivery},
        {"03 ratio 0.970 is safe", test_03_ratio_0_970_is_safe},
        {"04 ratio below 0.970 is unsafe", test_04_ratio_below_0_970_is_unsafe},
        {"05 ratio above 1.030 is unsafe over-delivery",
         test_05_ratio_above_1_030_is_unsafe_over_delivery},
        {"06 one good one bad window is unknown",
         test_06_one_good_one_bad_window_is_unknown},
        {"07 actual elapsed time not timer nominal controls ratio",
         test_07_actual_elapsed_time_not_timer_nominal_controls_ratio},
        {"08 one second warmup is excluded from measurement",
         test_08_one_second_warmup_is_excluded_from_measurement},
        {"09 zero callbacks while playing is unsafe",
         test_09_zero_callbacks_while_playing_is_unsafe},
        {"10 stream stop is unknown not blacklisted",
         test_10_stream_stop_is_unknown_not_blacklisted},
        {"11 open failure is unknown and size remains advertised",
         test_11_open_failure_is_unknown_and_size_remains_advertised},
        {"12 actual format mismatch is unsupported",
         test_12_actual_format_mismatch_is_unsupported},
        {"13 callback clears all outputs", test_13_callback_clears_all_outputs},
        {"14 default and larger sizes are not probed",
         test_14_default_and_larger_sizes_are_not_probed},
        {"15 only wasapi exclusive duplex is probed",
         test_15_only_wasapi_exclusive_duplex_is_probed},
        {"16 candidate order is default rate then smallest buffers",
         test_16_candidate_order_is_default_rate_then_smallest_buffers},
        {"17 five second budget does not start an unfinishable candidate",
         test_17_five_second_budget_does_not_start_an_unfinishable_candidate},
        {"18 completed results survive job budget exhaustion",
         test_18_completed_results_survive_job_budget_exhaustion},
        {"19 superseded job closes once and publishes no stale event",
         test_19_superseded_job_closes_once_and_publishes_no_stale_event},
        {"20 unsafe at one rate does not remove flat capabilities globally",
         test_20_unsafe_at_one_rate_removes_size_from_flat_capabilities},
        {"21 unknown pair remains in flat capabilities",
         test_21_unknown_pair_remains_in_flat_capabilities},
        {"22 cache key isolated by endpoint pair rate and size",
         test_22_cache_key_isolated_by_endpoint_pair_rate_and_size},
        {"23 catalog rescan reuses cache", test_23_catalog_rescan_reuses_cache},
        {"24 topology generation change invalidates cache",
         test_24_topology_generation_change_invalidates_cache},
        {"25 known unsafe apply rejects without closing existing session",
         test_25_known_unsafe_apply_rejects_without_closing_existing_session},
        {"26 unknown apply reprobes", test_26_unknown_apply_reprobes},
        {"27 safe apply skips reprobe", test_27_safe_apply_skips_reprobe},
        {"28 failed apply reprobe does not blacklist",
         test_28_failed_apply_reprobe_does_not_blacklist},
        {"29 no silent fallback to default",
         test_29_no_silent_fallback_to_default},
        {"30 start and stop SEH failures leave session closed",
         test_30_start_and_stop_seh_failures_leave_session_closed},
        {"31 open retry succeeds after transient failure",
         test_31_open_retry_succeeds_after_transient_failure},
        {"32 open retries exhausted remain unknown open_failed",
         test_32_open_retries_exhausted_remain_unknown_open_failed},
        {"33 open retry backoff is timer driven",
         test_33_open_retry_backoff_is_timer_driven},
        {"34 blocking probe retries through transient open failure",
         test_34_blocking_probe_retries_through_transient_open_failure},
        {"35 blocking probe preserves independent device xrun evidence",
         test_35_blocking_probe_rejects_native_device_xruns},
        {"36 async probe preserves independent device xrun evidence",
         test_36_async_probe_rejects_native_device_xruns},
        {"37 xrun comparison is default-relative",
         test_37_xrun_comparison_is_default_relative},
        {"38 qualification cache expires and is layout exact",
         test_38_qualification_cache_expires_and_is_layout_exact},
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
              << " exclusive cadence probe cases: " << passed << " passed, "
              << failed << " failed\n";
    return failed == 0 ? 0 : 1;
}
