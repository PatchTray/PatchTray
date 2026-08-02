// Dormant WASAPI-exclusive empirical cadence qualification compatibility.
// Implementation of the pure measurement helpers, the blocking
// apply-time probe, and the asynchronous capability-probe job declared in
// AudioEngineCadenceProbe.h.
//
// The temporary stream always goes through the existing combined endpoint
// path — type->createDevice(render, capture) + SplitDuplexSession open/start/
// close — so probing exercises exactly the one-full-duplex-device code the
// production session uses and never touches AudioDeviceManager.

#include "AudioEngineCadenceProbe.h"

#include "Diagnostics.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <utility>

namespace patchtray {

using engine_detail::dbg_logf;

namespace {

constexpr const char* cadence_verdict_name(CadenceProbeVerdict verdict) noexcept {
    switch (verdict) {
        case CadenceProbeVerdict::safe: return "safe";
        case CadenceProbeVerdict::unsafe_under_delivery:
            return "unsafe_under_delivery";
        case CadenceProbeVerdict::unsafe_over_delivery:
            return "unsafe_over_delivery";
        case CadenceProbeVerdict::unsafe_device_xruns:
            return "unsafe_device_xruns";
        case CadenceProbeVerdict::unsupported_format:
            return "unsupported_format";
        case CadenceProbeVerdict::unknown: return "unknown";
    }
    return "unknown";
}

double ticks_to_seconds(std::int64_t ticks) noexcept {
    return juce::Time::highResolutionTicksToSeconds(ticks);
}

// One summary line per completed pair — never per callback.
void log_probe_summary(const CadenceProbeResult& result) {
    dbg_logf("exclusive cadence probe: id=%s sr=%u bs=%u expected=%.3f "
             "measured=[%.1f,%.1f] ratio=[%.3f,%.3f] "
             "device_xruns=[%d,%d,%d] delta=[%d,%d] rate=[%.1f,%.1f] "
             "cadence_verdict=%s%s%s%s",
             result.catalog_id.c_str(), result.format.sample_rate_hz,
             result.format.buffer_size_samples,
             result.windows[0].expected_callbacks_per_second,
             result.windows[0].measured_callbacks_per_second,
             result.windows[1].measured_callbacks_per_second,
             result.windows[0].ratio, result.windows[1].ratio,
             result.device_xrun_count_start,
             result.device_xrun_count_after_window[0],
             result.device_xrun_count_end,
             result.device_xrun_delta_by_window[0],
             result.device_xrun_delta_by_window[1],
             result.device_xrun_rate_by_window[0],
             result.device_xrun_rate_by_window[1],
             cadence_verdict_name(result.verdict),
             result.diagnostic.empty() ? "" : " (",
             result.diagnostic.empty() ? "" : result.diagnostic.c_str(),
             result.diagnostic.empty() ? "" : ")");
}

bool is_blacklist_verdict(CadenceProbeVerdict verdict) noexcept {
    return verdict == CadenceProbeVerdict::unsafe_under_delivery ||
           verdict == CadenceProbeVerdict::unsafe_over_delivery ||
           verdict == CadenceProbeVerdict::unsafe_device_xruns ||
           verdict == CadenceProbeVerdict::unsupported_format;
}

void record_device_xrun_snapshots(CadenceProbeResult& result, int start,
                                  int after_first, int end) noexcept {
    result.device_xrun_count_start = start;
    result.device_xrun_count_after_window[0] = after_first;
    result.device_xrun_count_after_window[1] = end;
    result.device_xrun_count_end = end;
    result.device_xrun_delta =
        start >= 0 && end >= start ? end - start : 0;
    const int boundaries[3]{start, after_first, end};
    for (int index = 0; index < 2; ++index) {
        const int before = boundaries[index];
        const int after = boundaries[index + 1];
        result.device_xrun_delta_by_window[index] =
            before >= 0 && after >= before ? after - before : 0;
        const double elapsed = result.windows[index].elapsed_seconds;
        result.device_xrun_rate_by_window[index] =
            elapsed > 0.0
                ? static_cast<double>(
                      result.device_xrun_delta_by_window[index]) /
                      elapsed
                : 0.0;
    }
}

void classify_completed_probe(CadenceProbeResult& result,
                              const CadenceProbePolicy& policy,
                              std::uint64_t unexpected_block_count) {
    if (unexpected_block_count > 0) {
        result.verdict = CadenceProbeVerdict::unsupported_format;
        result.failure = CadenceProbeFailure::format_mismatch;
        result.diagnostic =
            "driver delivered unexpected callback block sizes";
        return;
    }
    result.verdict = combine_cadence_windows(result.windows[0],
                                             result.windows[1], policy);
    if (result.verdict == CadenceProbeVerdict::unknown) {
        result.failure = CadenceProbeFailure::inconsistent_windows;
        result.diagnostic = "measurement windows disagreed";
    } else if (result.device_xrun_delta > 0) {
        result.diagnostic =
            "cadence measured independently; native device reported " +
            std::to_string(result.device_xrun_delta) +
            (result.device_xrun_delta == 1 ? " discontinuity"
                                           : " discontinuities") +
            " for baseline comparison";
    }
}

}  // namespace

// --- Counting callback ----------------------------------------------------------

void CadenceCountingCallback::audioDeviceIOCallbackWithContext(
    const float* const* /*inputChannelData*/, int /*numInputChannels*/,
    float* const* outputChannelData, int numOutputChannels, int numSamples,
    const juce::AudioIODeviceCallbackContext& /*context*/) {
    // Silence every non-null output plane: the exclusive endpoint must not
    // receive intentional audio during qualification. Plain stores only — no
    // logging, allocation, locks, sleeps, wall-clock queries, or FIFO pushes.
    for (int channel = 0; channel < numOutputChannels; ++channel) {
        float* plane = outputChannelData != nullptr
                           ? outputChannelData[channel]
                           : nullptr;
        if (plane == nullptr) continue;
        for (int sample = 0; sample < numSamples; ++sample) {
            plane[sample] = 0.0f;
        }
    }
    callback_count_.fetch_add(1, std::memory_order_release);
    const int expected = expected_block_frames_.load(std::memory_order_relaxed);
    if (expected > 0 && numSamples != expected) {
        unexpected_block_count_.fetch_add(1, std::memory_order_relaxed);
    }
}

// --- Pure measurement helpers ----------------------------------------------------

CadenceWindowResult evaluate_cadence_window(std::uint32_t sample_rate_hz,
                                            std::uint32_t buffer_size_samples,
                                            std::uint64_t callback_count,
                                            double elapsed_seconds) {
    CadenceWindowResult result;
    result.callback_count = callback_count;
    result.elapsed_seconds = elapsed_seconds;
    result.expected_callbacks_per_second =
        (sample_rate_hz > 0 && buffer_size_samples > 0)
            ? static_cast<double>(sample_rate_hz) /
                  static_cast<double>(buffer_size_samples)
            : 0.0;
    result.measured_callbacks_per_second =
        (elapsed_seconds > 0.0 && std::isfinite(elapsed_seconds))
            ? static_cast<double>(callback_count) / elapsed_seconds
            : 0.0;
    result.ratio = result.expected_callbacks_per_second > 0.0
                       ? result.measured_callbacks_per_second /
                             result.expected_callbacks_per_second
                       : 0.0;
    if (!std::isfinite(result.ratio)) {
        result.ratio = 0.0;
    }
    return result;
}

CadenceProbeVerdict combine_cadence_windows(const CadenceWindowResult& first,
                                            const CadenceWindowResult& second,
                                            const CadenceProbePolicy& policy) {
    const auto in_band = [&](double ratio) {
        return ratio >= policy.minimum_ratio && ratio <= policy.maximum_ratio;
    };
    if (in_band(first.ratio) && in_band(second.ratio)) {
        return CadenceProbeVerdict::safe;
    }
    if (first.ratio < policy.minimum_ratio &&
        second.ratio < policy.minimum_ratio) {
        // Also covers "still playing but zero callbacks in both windows":
        // both ratios are 0.0, far below the floor.
        return CadenceProbeVerdict::unsafe_under_delivery;
    }
    if (first.ratio > policy.maximum_ratio &&
        second.ratio > policy.maximum_ratio) {
        return CadenceProbeVerdict::unsafe_over_delivery;
    }
    // One pass + one failure, or failures in opposite directions.
    return CadenceProbeVerdict::unknown;
}

std::chrono::milliseconds cadence_window_duration(
    std::uint32_t sample_rate_hz, std::uint32_t buffer_size_samples,
    const CadenceProbePolicy& policy) noexcept {
    double milliseconds = static_cast<double>(policy.maximum_window.count());
    if (sample_rate_hz > 0 && buffer_size_samples > 0) {
        const double expected_hz =
            static_cast<double>(sample_rate_hz) /
            static_cast<double>(buffer_size_samples);
        if (expected_hz > 0.0) {
            milliseconds = std::ceil(1000.0 *
                                     static_cast<double>(
                                         policy.target_callbacks_per_window) /
                                     expected_hz);
        }
    }
    const auto minimum = static_cast<double>(policy.minimum_window.count());
    const auto maximum = static_cast<double>(policy.maximum_window.count());
    milliseconds = std::clamp(milliseconds, minimum, maximum);
    return std::chrono::milliseconds(static_cast<std::int64_t>(milliseconds));
}

double cadence_probe_max_xrun_rate(
    const CadenceProbeResult& result) noexcept {
    return std::max(result.device_xrun_rate_by_window[0],
                    result.device_xrun_rate_by_window[1]);
}

bool cadence_probe_has_xrun_counter(
    const CadenceProbeResult& result) noexcept {
    return result.device_xrun_count_start >= 0 &&
           result.device_xrun_count_after_window[0] >= 0 &&
           result.device_xrun_count_end >= 0;
}

double cadence_xrun_rate_limit(double control_rate_per_second,
                               const CadenceProbePolicy& policy) noexcept {
    const double baseline =
        std::isfinite(control_rate_per_second)
            ? std::max(0.0, control_rate_per_second)
            : 0.0;
    return std::max(baseline * policy.xrun_rate_multiplier,
                    baseline + policy.xrun_rate_margin_per_second);
}

CadenceXrunComparison compare_cadence_xruns_to_control(
    const CadenceProbeResult& candidate,
    const CadenceControlBaseline& control,
    const CadenceProbePolicy& policy) noexcept {
    if (!control.valid || !cadence_probe_has_xrun_counter(candidate)) {
        return CadenceXrunComparison::unavailable;
    }
    const double limit =
        cadence_xrun_rate_limit(control.xrun_rate_per_second, policy);
    const bool first_high =
        candidate.device_xrun_rate_by_window[0] > limit;
    const bool second_high =
        candidate.device_xrun_rate_by_window[1] > limit;
    if (first_high && second_high) {
        return CadenceXrunComparison::elevated;
    }
    if (!first_high && !second_high) {
        return CadenceXrunComparison::baseline_normal;
    }
    return CadenceXrunComparison::inconsistent;
}

// --- Candidate selection and filtering --------------------------------------------

bool cadence_probe_backend_eligible(DeviceBackend backend,
                                    bool duplex) noexcept {
    return backend == DeviceBackend::wasapi_exclusive && duplex;
}

std::vector<ExclusiveCadenceFormatKey> build_exclusive_cadence_candidates(
    const std::vector<std::uint32_t>& sample_rates_hz,
    const std::vector<std::uint32_t>& buffer_sizes_samples,
    std::uint32_t default_sample_rate_hz,
    std::uint32_t default_buffer_size_samples,
    const ExclusiveCadenceDeviceCache& cache,
    std::chrono::steady_clock::time_point now,
    const CadenceProbePolicy& policy) {
    // Rates: unique, positive, default first then numerically ascending.
    std::vector<std::uint32_t> rates = sample_rates_hz;
    std::sort(rates.begin(), rates.end());
    rates.erase(std::unique(rates.begin(), rates.end()), rates.end());
    rates.erase(std::remove(rates.begin(), rates.end(), 0u), rates.end());
    if (default_sample_rate_hz != 0) {
        const auto default_it =
            std::find(rates.begin(), rates.end(), default_sample_rate_hz);
        if (default_it != rates.end() && default_it != rates.begin()) {
            std::rotate(rates.begin(), default_it, default_it + 1);
        }
    }

    // Buffer sizes: unique, positive, strictly below the default. An unknown
    // (zero) default makes every explicit size suspect.
    std::vector<std::uint32_t> sizes = buffer_sizes_samples;
    std::sort(sizes.begin(), sizes.end());
    sizes.erase(std::unique(sizes.begin(), sizes.end()), sizes.end());
    sizes.erase(std::remove(sizes.begin(), sizes.end(), 0u), sizes.end());
    if (default_buffer_size_samples != 0) {
        sizes.erase(std::remove_if(sizes.begin(), sizes.end(),
                                   [&](std::uint32_t size) {
                                       return size >=
                                              default_buffer_size_samples;
                                   }),
                    sizes.end());
    }

    std::vector<ExclusiveCadenceFormatKey> unseen;
    std::vector<ExclusiveCadenceFormatKey> cooldown_eligible_unknown;
    for (const std::uint32_t rate : rates) {
        for (const std::uint32_t size : sizes) {
            const ExclusiveCadenceFormatKey key{rate, size};
            const auto it = cache.formats.find(key);
            if (it == cache.formats.end()) {
                unseen.push_back(key);
                continue;
            }
            const CadenceProbeResult& cached = it->second;
            const auto age = now - cached.completed_at;
            if (cached.verdict == CadenceProbeVerdict::unknown) {
                if (age >= policy.unknown_retry_cooldown) {
                    cooldown_eligible_unknown.push_back(key);
                }
                continue;
            }
            // Capability observations are provisional. Let later scans sample
            // them again after a short freshness window; only the apply-time
            // qualification reducer may create a confirmed record.
            if (age >= policy.provisional_freshness) {
                cooldown_eligible_unknown.push_back(key);
            }
        }
    }
    unseen.insert(unseen.end(), cooldown_eligible_unknown.begin(),
                  cooldown_eligible_unknown.end());
    return unseen;
}

bool cadence_buffer_size_blacklisted(
    const ExclusiveCadenceDeviceCache& cache,
    std::uint32_t buffer_size_samples) noexcept {
    for (const auto& [key, result] : cache.formats) {
        if (key.buffer_size_samples == buffer_size_samples &&
            is_blacklist_verdict(result.verdict)) {
            return true;
        }
    }
    return false;
}

bool cadence_cache_generation_valid(
    const ExclusiveCadenceDeviceCache& cache,
    std::uint64_t current_topology_generation) noexcept {
    return cache.topology_generation == current_topology_generation;
}

ApplyCadenceGate classify_apply_cadence_gate(
    const ExclusiveCadenceDeviceCache& cache,
    ExclusiveCadenceQualificationKey key,
    std::chrono::steady_clock::time_point now,
    const CadenceProbePolicy& /*policy*/) noexcept {
    const auto& format = key.format;
    if (format.buffer_size_samples == 0) {
        return ApplyCadenceGate::no_gate;  // device-default buffer selection
    }
    if (cache.default_buffer_size_samples != 0 &&
        format.buffer_size_samples >= cache.default_buffer_size_samples) {
        return ApplyCadenceGate::no_gate;  // default-or-larger is not suspect
    }
    const auto it = cache.qualifications.find(key);
    if (it == cache.qualifications.end()) {
        return ApplyCadenceGate::reprobe_needed;
    }
    const auto& record = it->second;
    if (record.status == CadenceQualificationStatus::unsupported) {
        return ApplyCadenceGate::reject_unsupported;
    }
    if (now >= record.valid_until) {
        return ApplyCadenceGate::reprobe_needed;
    }
    if (record.status == CadenceQualificationStatus::confirmed_safe) {
        return ApplyCadenceGate::proceed_safe;
    }
    if (record.status ==
            CadenceQualificationStatus::confirmed_cadence_unsafe ||
        record.status == CadenceQualificationStatus::confirmed_xrun_unsafe) {
        return ApplyCadenceGate::reject_unsafe;
    }
    return ApplyCadenceGate::reprobe_needed;
}

ApplyCadenceGate classify_apply_cadence_gate(
    const ExclusiveCadenceDeviceCache& cache,
    ExclusiveCadenceFormatKey format) noexcept {
    return classify_apply_cadence_gate(
        cache, ExclusiveCadenceQualificationKey{format, 2, 2},
        std::chrono::steady_clock::now(), CadenceProbePolicy{});
}

CadenceQualificationRecord cadence_qualification_record_from_decision(
    const CadenceQualificationDecision& decision,
    std::chrono::steady_clock::time_point now,
    const CadenceProbePolicy& policy) {
    CadenceQualificationRecord record;
    record.first_attempt = decision.first_attempt;
    record.confirmation_attempt = decision.confirmation_attempt;
    record.control_baseline = decision.control_baseline;
    record.completed_at = now;
    record.diagnostic = decision.diagnostic;
    switch (decision.kind) {
        case CadenceQualificationDecisionKind::safe:
            record.status = CadenceQualificationStatus::confirmed_safe;
            record.valid_until = now + policy.confirmed_safe_ttl;
            break;
        case CadenceQualificationDecisionKind::unsafe_cadence:
            record.status =
                CadenceQualificationStatus::confirmed_cadence_unsafe;
            record.valid_until = now + policy.confirmed_unsafe_cooldown;
            break;
        case CadenceQualificationDecisionKind::unsafe_xruns:
            record.status = CadenceQualificationStatus::confirmed_xrun_unsafe;
            record.valid_until = now + policy.confirmed_unsafe_cooldown;
            break;
        case CadenceQualificationDecisionKind::unsupported:
            record.status = CadenceQualificationStatus::unsupported;
            record.valid_until =
                std::chrono::steady_clock::time_point::max();
            break;
        case CadenceQualificationDecisionKind::unstable:
        case CadenceQualificationDecisionKind::failed:
        case CadenceQualificationDecisionKind::cancelled:
            record.status = CadenceQualificationStatus::unstable;
            record.valid_until = now;
            break;
    }
    return record;
}

// --- Blocking apply-time probe ------------------------------------------------------

CadenceProbeResult run_exclusive_cadence_probe_blocking(
    const ExclusiveCadenceProbeTarget& target, const CadenceProbePolicy& policy,
    const CadenceProbeClockFn& clock, const CadenceProbeWaitFn& wait) {
    CadenceProbeResult result;
    result.catalog_id = target.catalog_id;
    result.topology_generation = target.topology_generation;
    result.format = target.format;
    result.completed_at = std::chrono::steady_clock::now();

    const auto now_ticks = [&]() -> std::int64_t {
        return clock ? clock() : juce::Time::getHighResolutionTicks();
    };
    const auto wait_step = [&]() {
        if (wait) {
            wait();
        } else {
            juce::Thread::sleep(1);
        }
    };
    const auto fail_with = [&](CadenceProbeFailure failure,
                               std::string diagnostic) {
        result.verdict = CadenceProbeVerdict::unknown;
        result.failure = failure;
        result.diagnostic = std::move(diagnostic);
        return result;
    };

    if (target.device_type == nullptr ||
        target.capture_device_name.isEmpty() ||
        target.render_device_name.isEmpty()) {
        return fail_with(CadenceProbeFailure::create_failed,
                         "incomplete probe target");
    }

    // ONE temporary full-duplex device through the production combined
    // path, with the SAME channel masks production would request for this
    // endpoint pair: WASAPI exclusive rejects formats the driver does not
    // advertise, and a mono mask fails on stereo endpoints.
    CadenceCountingCallback callback;
    SplitDuplexSession session(callback);
    SplitDuplexOpenParams open_params;
    open_params.device_type = target.device_type;
    open_params.capture_device_name = target.capture_device_name;
    open_params.render_device_name = target.render_device_name;
    open_params.capture_channels = target.capture_channels;
    open_params.render_channels = target.render_channels;
    open_params.sample_rate =
        static_cast<double>(target.format.sample_rate_hz);
    open_params.buffer_size =
        static_cast<int>(target.format.buffer_size_samples);

    // Open-failure retry with backoff: exclusive endpoints take several
    // hundred ms to release after the previous close (the metadata probe,
    // the just-closed live session, or a prior failed attempt). Blocking is
    // acceptable here (apply time), so the delay rides the same wait seam
    // the measurement loops use — deterministic under a virtual clock.
    const auto sleep_retry_delay = [&]() {
        const std::int64_t delay_start = now_ticks();
        const double delay_seconds =
            std::chrono::duration<double>(kCadenceOpenRetryDelay).count();
        while (ticks_to_seconds(now_ticks() - delay_start) < delay_seconds) {
            wait_step();
        }
    };

    CadenceProbeFailure staged_failure = CadenceProbeFailure::open_failed;
    std::string staged_diagnostic = "device did not open";
    double actual_rate = 0.0;
    int actual_block = 0;
    bool opened_and_started = false;
    for (int attempt = 0; attempt <= kCadenceOpenRetryLimit; ++attempt) {
        if (attempt > 0) {
            dbg_logf("exclusive cadence probe: open-stage failure (%s), "
                     "retry %d/%d after %d ms",
                     staged_diagnostic.c_str(), attempt,
                     kCadenceOpenRetryLimit,
                     static_cast<int>(kCadenceOpenRetryDelay.count()));
            sleep_retry_delay();
        }
        if (!session.open(open_params)) {
            staged_diagnostic = session.last_error().toStdString();
            // SplitDuplexSession::open covers create + open; classify by
            // its stable step prefix so an ambiguous driver refusal stays
            // unknown.
            staged_failure =
                staged_diagnostic.rfind("duplex device creation", 0) == 0
                    ? CadenceProbeFailure::create_failed
                    : CadenceProbeFailure::open_failed;
            continue;  // transient until retries are exhausted
        }

        // Exact negotiated-format validation. A successful open that
        // returned another rate/block is unsupported_format, NOT an
        // empirical result — and NOT retryable (deterministic rejection).
        actual_rate = session.sample_rate();
        actual_block = session.block_frames();
        const bool rate_ok =
            target.format.sample_rate_hz == 0
                ? actual_rate > 0.0
                : std::abs(actual_rate -
                           static_cast<double>(
                               target.format.sample_rate_hz)) <= 0.5;
        const bool block_ok =
            actual_block ==
            static_cast<int>(target.format.buffer_size_samples);
        const bool duplex_ok =
            session.active_input_channels().countNumberOfSetBits() > 0 &&
            session.active_output_channels().countNumberOfSetBits() > 0;
        if (!rate_ok || !block_ok || !duplex_ok) {
            char diagnostic[160];
            std::snprintf(diagnostic, sizeof(diagnostic),
                          "actual sr=%.1f bs=%d duplex=%d", actual_rate,
                          actual_block, duplex_ok ? 1 : 0);
            result.verdict = CadenceProbeVerdict::unsupported_format;
            result.failure = CadenceProbeFailure::format_mismatch;
            result.diagnostic = diagnostic;
            session.close();
            log_probe_summary(result);
            return result;
        }

        callback.set_expected_block_frames(actual_block);
        if (!session.start() || !session.is_playing()) {
            staged_diagnostic = session.last_error().toStdString();
            if (staged_diagnostic.empty()) {
                staged_diagnostic = "device did not start";
            }
            staged_failure = CadenceProbeFailure::start_failed;
            session.close();
            continue;  // transient until retries are exhausted
        }
        opened_and_started = true;
        break;
    }
    if (!opened_and_started) {
        session.close();
        return fail_with(staged_failure, staged_diagnostic);
    }

    const auto rate_u32 = static_cast<std::uint32_t>(
        std::llround(actual_rate));
    const auto block_u32 = static_cast<std::uint32_t>(actual_block);
    const auto window =
        cadence_window_duration(rate_u32, block_u32, policy);
    const double warmup_seconds =
        std::chrono::duration<double>(policy.warmup).count();
    const double window_seconds =
        std::chrono::duration<double>(window).count();

    // Warm-up: exactly policy.warmup after start(). These callbacks are
    // excluded from measurement — the failed Scarlett hardware delivered
    // on-rate cadence for its first second and only then settled near
    // 302 callbacks/s.
    const std::int64_t start_ticks = now_ticks();
    while (ticks_to_seconds(now_ticks() - start_ticks) < warmup_seconds) {
        if (!session.is_playing()) {
            session.close();
            return fail_with(CadenceProbeFailure::stream_stopped,
                             "stream stopped during warm-up");
        }
        wait_step();
    }
    // Ignore any one-time discontinuity at device start. Only growth during
    // the two real measurement windows disqualifies the format.
    const int measurement_start_device_xruns = session.device_xrun_count();

    int xrun_after_windows[2]{-1, -1};
    const auto measure_window = [&](CadenceWindowResult& out,
                                    int window_index) -> bool {
        const std::uint64_t count_at_start = callback.callback_count();
        const std::int64_t window_start = now_ticks();
        double elapsed = 0.0;
        while ((elapsed = ticks_to_seconds(now_ticks() - window_start)) <
               window_seconds) {
            if (!session.is_playing()) {
                return false;
            }
            wait_step();
        }
        out = evaluate_cadence_window(
            rate_u32, block_u32,
            callback.callback_count() - count_at_start, elapsed);
        xrun_after_windows[window_index] = session.device_xrun_count();
        return true;
    };

    if (!measure_window(result.windows[0], 0) ||
        !measure_window(result.windows[1], 1)) {
        session.close();
        return fail_with(CadenceProbeFailure::stream_stopped,
                         "stream stopped during measurement");
    }
    record_device_xrun_snapshots(result, measurement_start_device_xruns,
                                 xrun_after_windows[0],
                                 xrun_after_windows[1]);
    session.close();

    classify_completed_probe(result, policy,
                             callback.unexpected_block_count());
    result.completed_at = std::chrono::steady_clock::now();
    log_probe_summary(result);
    return result;
}

// --- Asynchronous capability-probe job -----------------------------------------------

ExclusiveCadenceProbeJob::ExclusiveCadenceProbeJob(
    std::vector<ExclusiveCadenceProbeTarget> targets, CadenceProbePolicy policy,
    ResultSink result_sink, Completion completion)
    : targets_(std::move(targets)),
      policy_(std::move(policy)),
      result_sink_(std::move(result_sink)),
      completion_(std::move(completion)) {}

void ExclusiveCadenceProbeJob::start() {
    if (started_ || finished_ || cancelled_) return;
    started_ = true;
    job_start_ticks_ = juce::Time::getHighResolutionTicks();
    begin_next_candidate(job_start_ticks_);
    // The timer drives warm-up/window transitions without ever sleeping the
    // message thread. Tests run without a message loop and drive the same
    // state machine through poll_for_test() instead.
    if (!finished_ &&
        juce::MessageManager::getInstanceWithoutCreating() != nullptr) {
        startTimer(static_cast<int>(policy_.timer_poll_interval.count()));
    }
}

void ExclusiveCadenceProbeJob::cancel() noexcept {
    if (finished_ || cancelled_) return;
    cancelled_ = true;
    finished_ = true;
    stopTimer();
    if (session_ != nullptr) {
        session_->close();  // exactly one close of the temporary session
        session_.reset();
    }
    phase_ = Phase::idle;
}

void ExclusiveCadenceProbeJob::poll_for_test(std::int64_t high_resolution_ticks) {
    if (finished_ || cancelled_) return;
    if (!started_) {
        started_ = true;
        job_start_ticks_ = high_resolution_ticks;
        begin_next_candidate(high_resolution_ticks);
        return;
    }
    poll(high_resolution_ticks);
}

void ExclusiveCadenceProbeJob::timerCallback() {
    poll(juce::Time::getHighResolutionTicks());
}

void ExclusiveCadenceProbeJob::poll(std::int64_t now_ticks) {
    if (finished_ || cancelled_) return;

    // Timer-driven open-failure backoff: the message thread is never slept;
    // the next create/open/start attempt happens on the first poll past the
    // retry deadline.
    if (phase_ == Phase::retry_wait) {
        const double delay_seconds =
            std::chrono::duration<double>(kCadenceOpenRetryDelay).count();
        if (ticks_to_seconds(now_ticks - phase_start_ticks_) >=
            delay_seconds) {
            open_current_candidate(now_ticks);
        }
        return;
    }

    if (session_ == nullptr) return;

    // A driver stop during any measured phase is unknown/stream_stopped —
    // never a blacklist.
    if (phase_ != Phase::idle && !session_->is_playing()) {
        CadenceProbeResult result;
        const auto& target = targets_[target_index_];
        result.catalog_id = target.catalog_id;
        result.topology_generation = target.topology_generation;
        result.format = target.format;
        result.verdict = CadenceProbeVerdict::unknown;
        result.failure = CadenceProbeFailure::stream_stopped;
        result.diagnostic = "stream stopped during measurement";
        result.completed_at = std::chrono::steady_clock::now();
        finish_candidate(std::move(result), now_ticks);
        return;
    }

    const auto elapsed_phase_seconds = [&]() {
        return ticks_to_seconds(now_ticks - phase_start_ticks_);
    };

    switch (phase_) {
        case Phase::idle:
            break;
        case Phase::warmup: {
            const double warmup_seconds =
                std::chrono::duration<double>(policy_.warmup).count();
            if (elapsed_phase_seconds() >= warmup_seconds) {
                phase_start_ticks_ = now_ticks;
                phase_start_count_ = counting_callback_.callback_count();
                measurement_start_device_xrun_count_ =
                    session_->device_xrun_count();
                window_device_xrun_counts_[0] = -1;
                window_device_xrun_counts_[1] = -1;
                phase_ = Phase::window1;
            }
            break;
        }
        case Phase::window1:
        case Phase::window2: {
            const auto& target = targets_[target_index_];
            const auto window = cadence_window_duration(
                target.format.sample_rate_hz, target.format.buffer_size_samples,
                policy_);
            const double window_seconds =
                std::chrono::duration<double>(window).count();
            if (elapsed_phase_seconds() < window_seconds) break;

            const auto elapsed = elapsed_phase_seconds();
            const auto count = counting_callback_.callback_count();
            CadenceWindowResult window_result = evaluate_cadence_window(
                target.format.sample_rate_hz, target.format.buffer_size_samples,
                count - phase_start_count_, elapsed);
            const bool first = phase_ == Phase::window1;
            window_results_[first ? 0 : 1] = window_result;
            window_device_xrun_counts_[first ? 0 : 1] =
                session_->device_xrun_count();
            if (first) {
                phase_start_ticks_ = now_ticks;
                phase_start_count_ = count;
                phase_ = Phase::window2;
                break;
            }

            CadenceProbeResult result;
            result.catalog_id = target.catalog_id;
            result.topology_generation = target.topology_generation;
            result.format = target.format;
            result.windows[0] = window_results_[0];
            result.windows[1] = window_results_[1];
            record_device_xrun_snapshots(
                result, measurement_start_device_xrun_count_,
                window_device_xrun_counts_[0],
                window_device_xrun_counts_[1]);
            result.completed_at = std::chrono::steady_clock::now();
            classify_completed_probe(
                result, policy_,
                counting_callback_.unexpected_block_count());
            finish_candidate(std::move(result), now_ticks);
            break;
        }
    }
}

void ExclusiveCadenceProbeJob::begin_next_candidate(std::int64_t now_ticks) {
    if (finished_ || cancelled_) return;
    if (session_ != nullptr) {
        session_->close();
        session_.reset();
    }
    phase_ = Phase::idle;
    retry_count_ = 0;  // every candidate gets a fresh retry allowance

    if (target_index_ >= targets_.size()) {
        complete(false);
        return;
    }

    // Hard budget: only start a candidate when the remaining nominal budget
    // can contain warm-up + two calculated windows. (One driver create/open
    // call may still exceed the budget; a hung COM call cannot be preempted.)
    const auto& target = targets_[target_index_];
    const auto window = cadence_window_duration(
        target.format.sample_rate_hz, target.format.buffer_size_samples,
        policy_);
    const auto required = policy_.warmup + window + window;
    const auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::duration<double>(
            ticks_to_seconds(now_ticks - job_start_ticks_)));
    if (elapsed + required > policy_.capability_budget) {
        complete(true);
        return;
    }

    open_current_candidate(now_ticks);
}

void ExclusiveCadenceProbeJob::open_current_candidate(std::int64_t now_ticks) {
    const auto& target = targets_[target_index_];
    counting_callback_.reset_counters();
    measurement_start_device_xrun_count_ = -1;
    window_device_xrun_counts_[0] = -1;
    window_device_xrun_counts_[1] = -1;

    // Publish (and let the owner cache) a terminal open-stage result, then
    // continue with the queue. Create/open/start failures stay advertised
    // (unknown); an actual rate/block mismatch removes the size
    // (unsupported_format).
    const auto abort_candidate = [&](CadenceProbeVerdict verdict,
                                     CadenceProbeFailure failure,
                                     std::string diagnostic) {
        CadenceProbeResult result;
        result.catalog_id = target.catalog_id;
        result.topology_generation = target.topology_generation;
        result.format = target.format;
        result.verdict = verdict;
        result.failure = failure;
        result.diagnostic = std::move(diagnostic);
        result.completed_at = std::chrono::steady_clock::now();
        finish_candidate(std::move(result), now_ticks);
    };

    // Transient create/open/start failures (the exclusive endpoint still
    // releasing after the previous close) enter a timer-driven backoff:
    // phase_ = retry_wait, and poll() re-enters this function on the first
    // tick past kCadenceOpenRetryDelay. The message thread is never slept.
    // Only after kCadenceOpenRetryLimit retries does the candidate record
    // unknown with the existing failure classification.
    const auto retry_or_abort = [&](CadenceProbeFailure failure,
                                    std::string diagnostic) {
        if (session_ != nullptr) {
            session_->close();
            session_.reset();
        }
        if (retry_count_ < kCadenceOpenRetryLimit) {
            ++retry_count_;
            dbg_logf("exclusive cadence probe job: open-stage failure "
                     "(%s), retry %d/%d in %d ms",
                     diagnostic.c_str(), retry_count_,
                     kCadenceOpenRetryLimit,
                     static_cast<int>(kCadenceOpenRetryDelay.count()));
            phase_start_ticks_ = now_ticks;
            phase_ = Phase::retry_wait;
            return;
        }
        abort_candidate(CadenceProbeVerdict::unknown, failure,
                        std::move(diagnostic));
    };

    if (target.device_type == nullptr ||
        target.capture_device_name.isEmpty() ||
        target.render_device_name.isEmpty()) {
        abort_candidate(CadenceProbeVerdict::unknown,
                        CadenceProbeFailure::create_failed,
                        "incomplete probe target");
        return;
    }

    session_ = std::make_unique<SplitDuplexSession>(counting_callback_);
    SplitDuplexOpenParams open_params;
    open_params.device_type = target.device_type;
    open_params.capture_device_name = target.capture_device_name;
    open_params.render_device_name = target.render_device_name;
    // The SAME channel masks production requests for this endpoint pair:
    // WASAPI exclusive rejects formats the driver does not advertise, and a
    // mono mask fails on stereo endpoints.
    open_params.capture_channels = target.capture_channels;
    open_params.render_channels = target.render_channels;
    open_params.sample_rate =
        static_cast<double>(target.format.sample_rate_hz);
    open_params.buffer_size =
        static_cast<int>(target.format.buffer_size_samples);

    if (!session_->open(open_params)) {
        const std::string error = session_->last_error().toStdString();
        const bool create_failed =
            error.rfind("duplex device creation", 0) == 0;
        retry_or_abort(create_failed ? CadenceProbeFailure::create_failed
                                     : CadenceProbeFailure::open_failed,
                       error);
        return;
    }

    const double actual_rate = session_->sample_rate();
    const int actual_block = session_->block_frames();
    const bool rate_ok =
        target.format.sample_rate_hz == 0
            ? actual_rate > 0.0
            : std::abs(actual_rate -
                       static_cast<double>(target.format.sample_rate_hz)) <=
                  0.5;
    const bool block_ok =
        actual_block ==
        static_cast<int>(target.format.buffer_size_samples);
    const bool duplex_ok =
        session_->active_input_channels().countNumberOfSetBits() > 0 &&
        session_->active_output_channels().countNumberOfSetBits() > 0;
    if (!rate_ok || !block_ok || !duplex_ok) {
        char diagnostic[160];
        std::snprintf(diagnostic, sizeof(diagnostic),
                      "actual sr=%.1f bs=%d duplex=%d", actual_rate,
                      actual_block, duplex_ok ? 1 : 0);
        abort_candidate(CadenceProbeVerdict::unsupported_format,
                        CadenceProbeFailure::format_mismatch, diagnostic);
        return;
    }

    counting_callback_.set_expected_block_frames(actual_block);
    if (!session_->start() || !session_->is_playing()) {
        std::string error = session_->last_error().toStdString();
        if (error.empty()) error = "device did not start";
        retry_or_abort(CadenceProbeFailure::start_failed, std::move(error));
        return;
    }

    // Measurement phases run from poll(); warm-up starts at the same tick
    // source the poller uses (real QPC in production, virtual in tests).
    phase_start_ticks_ = now_ticks;
    phase_start_count_ = counting_callback_.callback_count();
    phase_ = Phase::warmup;
}

void ExclusiveCadenceProbeJob::finish_candidate(CadenceProbeResult result,
                                                std::int64_t now_ticks) {
    if (cancelled_ || finished_) return;
    log_probe_summary(result);
    if (session_ != nullptr) {
        session_->close();
        session_.reset();
    }
    phase_ = Phase::idle;
    if (result_sink_) {
        result_sink_(result);  // cached immediately by the owner
    }
    ++target_index_;
    begin_next_candidate(now_ticks);
}

void ExclusiveCadenceProbeJob::complete(bool budget_exhausted) {
    if (finished_ || cancelled_) return;
    finished_ = true;
    stopTimer();
    if (session_ != nullptr) {
        session_->close();
        session_.reset();
    }
    phase_ = Phase::idle;
    dbg_logf("exclusive cadence probe job: complete budget_exhausted=%d "
             "targets=%zu",
             budget_exhausted ? 1 : 0, targets_.size());
    if (completion_) {
        // The owner must not delete this job from inside this call when it
        // runs within timerCallback(); production defers the owner reset to
        // a later message-thread task.
        completion_(budget_exhausted);
    }
}

// --- Asynchronous apply-time qualification ---------------------------------------

ExclusiveCadenceQualificationJob::ExclusiveCadenceQualificationJob(
    ExclusiveCadenceProbeTarget candidate,
    std::uint32_t default_buffer_size_samples,
    CadenceProbePolicy policy,
    std::optional<CadenceControlBaseline> cached_control,
    Completion completion)
    : candidate_(std::move(candidate)),
      default_buffer_size_samples_(default_buffer_size_samples),
      policy_(std::move(policy)),
      cached_control_(std::move(cached_control)),
      completion_(std::move(completion)) {}

void ExclusiveCadenceQualificationJob::start() {
    if (cancelled_ || stage_ != Stage::idle) return;
    start_stage(Stage::candidate_first, candidate_);
}

void ExclusiveCadenceQualificationJob::cancel() noexcept {
    if (cancelled_ || stage_ == Stage::finished) return;
    cancelled_ = true;
    if (probe_job_) {
        probe_job_->cancel();
        probe_job_.reset();
    }
    stage_ = Stage::finished;
    completion_ = {};
}

void ExclusiveCadenceQualificationJob::start_stage(
    Stage stage, ExclusiveCadenceProbeTarget target) {
    if (cancelled_ || stage_ == Stage::finished) return;
    probe_job_.reset();
    stage_ = stage;
    stage_result_.reset();

    CadenceProbePolicy stage_policy = policy_;
    stage_policy.capability_budget = policy_.apply_probe_budget;
    const std::weak_ptr<ExclusiveCadenceQualificationJob> weak =
        weak_from_this();
    auto sink = [weak, stage](const CadenceProbeResult& result) {
        if (const auto self = weak.lock()) {
            if (!self->cancelled_ && self->stage_ == stage) {
                self->stage_result_ = result;
            }
        }
    };
    auto completion = [weak, stage](bool budget_exhausted) {
        // ExclusiveCadenceProbeJob invokes completion from inside its timer
        // callback. Defer the outer transition so resetting probe_job_ never
        // deletes that object from its own stack.
        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm == nullptr) return;
        juce::MessageManager::callAsync([weak, stage, budget_exhausted] {
            if (const auto self = weak.lock()) {
                self->stage_completed(stage, self->stage_result_,
                                      budget_exhausted);
            }
        });
    };
    probe_job_ = std::make_unique<ExclusiveCadenceProbeJob>(
        std::vector<ExclusiveCadenceProbeTarget>{std::move(target)},
        std::move(stage_policy), std::move(sink), std::move(completion));
    probe_job_->start();
}

void ExclusiveCadenceQualificationJob::stage_completed(
    Stage stage, std::optional<CadenceProbeResult> result,
    bool budget_exhausted) {
    if (cancelled_ || stage_ != stage || stage_ == Stage::finished) return;
    probe_job_.reset();
    if (!result.has_value()) {
        CadenceQualificationDecision decision;
        decision.kind = CadenceQualificationDecisionKind::failed;
        decision.diagnostic = budget_exhausted
            ? "exclusive cadence qualification budget was exhausted"
            : "exclusive cadence qualification produced no observation";
        finish(std::move(decision));
        return;
    }
    switch (stage) {
        case Stage::candidate_first:
            first_result_ = std::move(result);
            advance_after_first();
            break;
        case Stage::default_control:
            control_result_ = std::move(result);
            advance_after_control();
            break;
        case Stage::candidate_confirmation:
            confirmation_result_ = std::move(result);
            advance_after_confirmation();
            break;
        case Stage::idle:
        case Stage::finished:
            break;
    }
}

void ExclusiveCadenceQualificationJob::advance_after_first() {
    if (!first_result_) return;
    const auto& first = *first_result_;
    CadenceQualificationDecision decision;
    decision.first_attempt = first;

    if (first.verdict == CadenceProbeVerdict::unsupported_format) {
        decision.kind = CadenceQualificationDecisionKind::unsupported;
        decision.diagnostic = first.diagnostic;
        finish(std::move(decision));
        return;
    }
    if (first.verdict == CadenceProbeVerdict::unknown) {
        decision.kind =
            first.failure == CadenceProbeFailure::inconsistent_windows
                ? CadenceQualificationDecisionKind::unstable
                : CadenceQualificationDecisionKind::failed;
        decision.diagnostic = first.diagnostic;
        finish(std::move(decision));
        return;
    }
    if (first.verdict == CadenceProbeVerdict::unsafe_under_delivery ||
        first.verdict == CadenceProbeVerdict::unsafe_over_delivery) {
        first_was_cadence_unsafe_ = true;
        schedule_confirmation();
        return;
    }
    if (first.verdict != CadenceProbeVerdict::safe) {
        decision.kind = CadenceQualificationDecisionKind::unstable;
        decision.diagnostic = "legacy or unrecognized cadence observation";
        finish(std::move(decision));
        return;
    }

    // A clean cadence observation with no post-warm-up native growth is safe.
    // If the backend exposes no counter, cadence remains the only authority.
    if (!cadence_probe_has_xrun_counter(first) ||
        first.device_xrun_delta == 0) {
        decision.kind = CadenceQualificationDecisionKind::safe;
        decision.diagnostic = cadence_probe_has_xrun_counter(first)
            ? "cadence in band with no measured native discontinuities"
            : "cadence in band; native discontinuity counter unavailable";
        finish(std::move(decision));
        return;
    }

    if (cached_control_ && cached_control_->valid) {
        control_baseline_ = cached_control_;
        advance_after_control();
        return;
    }
    if (default_buffer_size_samples_ == 0) {
        decision.kind = CadenceQualificationDecisionKind::unstable;
        decision.diagnostic =
            "native discontinuities require a known Device Default control";
        finish(std::move(decision));
        return;
    }
    ExclusiveCadenceProbeTarget control = candidate_;
    control.format.buffer_size_samples = default_buffer_size_samples_;
    start_stage(Stage::default_control, std::move(control));
}

void ExclusiveCadenceQualificationJob::advance_after_control() {
    if (!first_result_) return;
    if (!control_baseline_) {
        if (!control_result_ ||
            control_result_->verdict != CadenceProbeVerdict::safe ||
            !cadence_probe_has_xrun_counter(*control_result_)) {
            CadenceQualificationDecision decision;
            decision.kind = CadenceQualificationDecisionKind::unstable;
            decision.first_attempt = *first_result_;
            decision.diagnostic =
                "Device Default control was unavailable or cadence-invalid";
            finish(std::move(decision));
            return;
        }
        CadenceControlBaseline baseline;
        baseline.sample_rate_hz = control_result_->format.sample_rate_hz;
        baseline.buffer_size_samples =
            control_result_->format.buffer_size_samples;
        baseline.capture_channels = static_cast<std::uint16_t>(
            std::max(0, candidate_.capture_channels));
        baseline.render_channels = static_cast<std::uint16_t>(
            std::max(0, candidate_.render_channels));
        baseline.xrun_rate_per_second =
            cadence_probe_max_xrun_rate(*control_result_);
        baseline.completed_at = std::chrono::steady_clock::now();
        baseline.valid = true;
        control_baseline_ = baseline;
    }

    xrun_limit_ = cadence_xrun_rate_limit(
        control_baseline_->xrun_rate_per_second, policy_);
    const auto comparison = compare_cadence_xruns_to_control(
        *first_result_, *control_baseline_, policy_);
    if (comparison == CadenceXrunComparison::baseline_normal) {
        CadenceQualificationDecision decision;
        decision.kind = CadenceQualificationDecisionKind::safe;
        decision.first_attempt = *first_result_;
        decision.control_baseline = control_baseline_;
        decision.xrun_rate_limit_per_second = xrun_limit_;
        decision.diagnostic =
            "cadence in band and native discontinuity rate is within the "
            "Device Default baseline";
        finish(std::move(decision));
        return;
    }
    if (comparison != CadenceXrunComparison::elevated) {
        CadenceQualificationDecision decision;
        decision.kind = CadenceQualificationDecisionKind::unstable;
        decision.first_attempt = *first_result_;
        decision.control_baseline = control_baseline_;
        decision.xrun_rate_limit_per_second = xrun_limit_;
        decision.diagnostic =
            "native discontinuity windows disagreed relative to Device Default";
        finish(std::move(decision));
        return;
    }
    first_was_xrun_unsafe_ = true;
    schedule_confirmation();
}

void ExclusiveCadenceQualificationJob::schedule_confirmation() {
    const std::weak_ptr<ExclusiveCadenceQualificationJob> weak =
        weak_from_this();
    juce::Timer::callAfterDelay(
        static_cast<int>(policy_.inter_attempt_release_delay.count()),
        [weak] {
            if (const auto self = weak.lock()) {
                if (!self->cancelled_ &&
                    self->stage_ != Stage::finished) {
                    self->start_stage(Stage::candidate_confirmation,
                                      self->candidate_);
                }
            }
        });
}

void ExclusiveCadenceQualificationJob::advance_after_confirmation() {
    if (!first_result_ || !confirmation_result_) return;
    const auto& confirmation = *confirmation_result_;
    CadenceQualificationDecision decision;
    decision.first_attempt = *first_result_;
    decision.confirmation_attempt = confirmation;
    decision.control_baseline = control_baseline_;
    decision.xrun_rate_limit_per_second = xrun_limit_;

    if (first_was_cadence_unsafe_ &&
        confirmation.verdict == first_result_->verdict) {
        decision.kind = CadenceQualificationDecisionKind::unsafe_cadence;
        decision.diagnostic =
            "callback cadence failure repeated on a fresh device open";
        finish(std::move(decision));
        return;
    }
    if (first_was_xrun_unsafe_ && control_baseline_ &&
        confirmation.verdict == CadenceProbeVerdict::safe &&
        compare_cadence_xruns_to_control(
            confirmation, *control_baseline_, policy_) ==
            CadenceXrunComparison::elevated) {
        decision.kind = CadenceQualificationDecisionKind::unsafe_xruns;
        decision.diagnostic =
            "baseline-elevated native discontinuity rate repeated on a "
            "fresh device open";
        finish(std::move(decision));
        return;
    }

    decision.kind = CadenceQualificationDecisionKind::unstable;
    decision.diagnostic =
        "fresh qualification attempts disagreed; the format was not cached "
        "as unsafe";
    finish(std::move(decision));
}

void ExclusiveCadenceQualificationJob::finish(
    CadenceQualificationDecision decision) {
    if (cancelled_ || stage_ == Stage::finished) return;
    probe_job_.reset();
    stage_ = Stage::finished;
    if (first_result_ && decision.first_attempt.catalog_id.empty()) {
        decision.first_attempt = *first_result_;
    }
    if (confirmation_result_ && !decision.confirmation_attempt) {
        decision.confirmation_attempt = confirmation_result_;
    }
    if (control_baseline_ && !decision.control_baseline) {
        decision.control_baseline = control_baseline_;
    }
    decision.xrun_rate_limit_per_second = xrun_limit_;
    dbg_logf("exclusive cadence decision: id=%s sr=%u bs=%u kind=%u "
             "baseline=%.1f limit=%.1f detail=\"%s\"",
             candidate_.catalog_id.c_str(), candidate_.format.sample_rate_hz,
             candidate_.format.buffer_size_samples,
             static_cast<unsigned>(decision.kind),
             decision.control_baseline
                 ? decision.control_baseline->xrun_rate_per_second
                 : 0.0,
             decision.xrun_rate_limit_per_second,
             decision.diagnostic.c_str());
    auto completion = std::move(completion_);
    if (completion) completion(std::move(decision));
}

}  // namespace patchtray
