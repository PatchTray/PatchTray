#pragma once

// Dormant WASAPI-exclusive empirical cadence qualification compatibility.
// A suspect exclusive format (full duplex, explicit buffer below the
// device default) is briefly opened through ONE temporary full-duplex
// SplitDuplexSession — never through AudioDeviceManager — and its real
// callback cadence is measured against sample_rate / buffer_size over a
// 1000 ms warm-up plus two consecutive measurement windows, while JUCE's
// native device-xrun counter is sampled independently in each post-warm-up
// window. Callback cadence is the primary signal. A raw WASAPI discontinuity
// count is never a verdict by itself: apply-time qualification compares its
// rate with a fresh Device Default control and confirms an elevated result on
// another device open before rejecting the exact format.
//
// THREADING: the blocking helper remains only as a deterministic test seam.
// Production capability and apply qualification use asynchronous jobs which
// keep create/open/start/stop/close on the JUCE message thread and advance
// from timers; the message thread is never slept. The counting callback runs
// on JUCE's device thread and performs no logging, allocation, locking,
// sleeping, or wall-clock queries.

#include <atomic>
#include <chrono>
#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <unordered_map>
#include <vector>

#include "AudioEngine.h"
#include "AudioEngineSplitDuplex.h"

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray {

enum class CadenceProbeVerdict : std::uint8_t {
    safe,
    unsafe_under_delivery,
    unsafe_over_delivery,
    // Retained for wire/log compatibility with older process-local cache
    // entries. New probes never assign this verdict: xrun evidence is kept
    // independent and interpreted by the qualification policy below.
    unsafe_device_xruns,
    unsupported_format,
    unknown
};

enum class CadenceProbeFailure : std::uint8_t {
    none,
    create_failed,
    open_failed,
    format_mismatch,
    start_failed,
    stream_stopped,
    inconsistent_windows,
    cancelled,
    budget_exhausted
};

struct ExclusiveCadenceFormatKey {
    std::uint32_t sample_rate_hz{};
    std::uint32_t buffer_size_samples{};

    bool operator==(const ExclusiveCadenceFormatKey&) const = default;

    // Ordering for std::map use in the test fake configuration; lexicographic
    // over (rate, buffer).
    bool operator<(const ExclusiveCadenceFormatKey& other) const noexcept {
        if (sample_rate_hz != other.sample_rate_hz) {
            return sample_rate_hz < other.sample_rate_hz;
        }
        return buffer_size_samples < other.buffer_size_samples;
    }
};

// Hashes both integer fields so (rate, size) pairs never collapse onto each
// other in the per-endpoint verdict map.
struct ExclusiveCadenceFormatKeyHash {
    std::size_t operator()(const ExclusiveCadenceFormatKey& key) const noexcept {
        const std::size_t h1 =
            std::hash<std::uint32_t>{}(key.sample_rate_hz);
        const std::size_t h2 =
            std::hash<std::uint32_t>{}(key.buffer_size_samples);
        return h1 ^ (h2 + 0x9e3779b97f4a7c15ULL + (h1 << 6) + (h1 >> 2));
    }
};

struct ExclusiveCadenceProbeTarget {
    juce::AudioIODeviceType* device_type{};
    juce::String capture_device_name;
    juce::String render_device_name;
    std::string catalog_id;
    std::uint64_t topology_generation{};
    ExclusiveCadenceFormatKey format;
    // Channel mask widths the temporary open requests. MUST match what
    // production would request for the same endpoint pair: WASAPI exclusive
    // rejects any format the driver does not advertise, and a mono mask
    // fails on stereo endpoints (observed on Scarlett Solo 4th Gen:
    // "Couldn't open the input device!"). Defaults to production's stereo
    // default; the apply-time path fills in the exact production counts.
    int capture_channels{2};
    int render_channels{2};
};

struct CadenceProbePolicy {
    std::chrono::milliseconds warmup{1000};
    std::uint32_t target_callbacks_per_window{200};
    std::chrono::milliseconds minimum_window{600};
    std::chrono::milliseconds maximum_window{2000};
    double minimum_ratio{0.97};
    double maximum_ratio{1.03};
    std::chrono::milliseconds capability_budget{5000};
    std::chrono::milliseconds unknown_retry_cooldown{5000};
    std::chrono::milliseconds timer_poll_interval{25};
    // Qualification/cache policy. These are deliberately process-local and
    // short lived; an old empirical result must never become a permanent
    // device blacklist.
    std::chrono::milliseconds inter_attempt_release_delay{500};
    std::chrono::milliseconds provisional_freshness{30000};
    std::chrono::milliseconds confirmed_safe_ttl{60000};
    std::chrono::milliseconds confirmed_unsafe_cooldown{30000};
    std::chrono::milliseconds control_baseline_ttl{60000};
    std::chrono::milliseconds apply_probe_budget{20000};
    // A candidate xrun rate is elevated only when it clears BOTH a relative
    // and an absolute margin over the same-device Device Default control.
    double xrun_rate_multiplier{2.0};
    double xrun_rate_margin_per_second{20.0};
};

struct CadenceWindowResult {
    std::uint64_t callback_count{};
    double elapsed_seconds{};
    double expected_callbacks_per_second{};
    double measured_callbacks_per_second{};
    double ratio{};
};

struct CadenceProbeResult {
    std::string catalog_id;
    std::uint64_t topology_generation{};
    ExclusiveCadenceFormatKey format;
    CadenceProbeVerdict verdict{CadenceProbeVerdict::unknown};
    CadenceProbeFailure failure{CadenceProbeFailure::none};
    CadenceWindowResult windows[2];
    // Native JUCE AudioIODevice counter snapshots. -1 means the backend does
    // not support getXRunCount(). Startup growth is ignored. Each measurement
    // window retains its own delta/rate so bursty default-driver behavior can
    // be distinguished from sustained candidate degradation.
    int device_xrun_count_start{-1};
    int device_xrun_count_after_window[2]{-1, -1};
    int device_xrun_count_end{-1};
    int device_xrun_delta{};
    int device_xrun_delta_by_window[2]{};
    double device_xrun_rate_by_window[2]{};
    std::chrono::steady_clock::time_point completed_at{};
    std::string diagnostic;
};

// Apply-time qualification is keyed more narrowly than capability probing.
// A stereo capability observation must not qualify a production request with
// a different channel-mask width.
struct ExclusiveCadenceQualificationKey {
    ExclusiveCadenceFormatKey format;
    std::uint16_t capture_channels{2};
    std::uint16_t render_channels{2};

    bool operator==(const ExclusiveCadenceQualificationKey&) const = default;
};

struct ExclusiveCadenceQualificationKeyHash {
    std::size_t operator()(
        const ExclusiveCadenceQualificationKey& key) const noexcept {
        std::size_t seed = ExclusiveCadenceFormatKeyHash{}(key.format);
        const auto mix = [&](std::size_t value) {
            seed ^= value + 0x9e3779b97f4a7c15ULL + (seed << 6) +
                    (seed >> 2);
        };
        mix(std::hash<std::uint16_t>{}(key.capture_channels));
        mix(std::hash<std::uint16_t>{}(key.render_channels));
        return seed;
    }
};

enum class CadenceQualificationStatus : std::uint8_t {
    untested,
    provisional_safe,
    provisional_cadence_unsafe,
    provisional_xrun_unsafe,
    confirmed_safe,
    confirmed_cadence_unsafe,
    confirmed_xrun_unsafe,
    unstable,
    unsupported
};

struct CadenceControlBaseline {
    std::uint32_t sample_rate_hz{};
    std::uint32_t buffer_size_samples{};
    std::uint16_t capture_channels{2};
    std::uint16_t render_channels{2};
    double xrun_rate_per_second{};
    std::chrono::steady_clock::time_point completed_at{};
    bool valid{};
};

struct CadenceQualificationRecord {
    CadenceQualificationStatus status{CadenceQualificationStatus::untested};
    CadenceProbeResult first_attempt;
    std::optional<CadenceProbeResult> confirmation_attempt;
    std::optional<CadenceControlBaseline> control_baseline;
    std::chrono::steady_clock::time_point completed_at{};
    std::chrono::steady_clock::time_point valid_until{};
    std::string diagnostic;
};

enum class CadenceQualificationDecisionKind : std::uint8_t {
    safe,
    unsafe_cadence,
    unsafe_xruns,
    unstable,
    unsupported,
    failed,
    cancelled
};

struct CadenceQualificationDecision {
    CadenceQualificationDecisionKind kind{
        CadenceQualificationDecisionKind::failed};
    CadenceProbeResult first_attempt;
    std::optional<CadenceProbeResult> confirmation_attempt;
    std::optional<CadenceControlBaseline> control_baseline;
    double xrun_rate_limit_per_second{};
    std::string diagnostic;
};

struct ExclusiveCadenceDeviceCache {
    std::uint64_t topology_generation{};
    std::uint32_t default_sample_rate_hz{};
    std::uint32_t default_buffer_size_samples{};
    std::unordered_map<ExclusiveCadenceFormatKey, CadenceProbeResult,
                       ExclusiveCadenceFormatKeyHash>
        formats;
    std::unordered_map<ExclusiveCadenceQualificationKey,
                       CadenceQualificationRecord,
                       ExclusiveCadenceQualificationKeyHash>
        qualifications;
    // One same-device default control per exact rate/channel layout. The key
    // uses the default buffer in `format` so topology/rate/layout never mix.
    std::unordered_map<ExclusiveCadenceQualificationKey,
                       CadenceControlBaseline,
                       ExclusiveCadenceQualificationKeyHash>
        control_baselines;
};

// --- Real-time counting callback ----------------------------------------------
// Attached to the temporary full-duplex device for one probe. Ignores inputs,
// clears every non-null output plane (silence into the exclusive endpoint),
// and counts callbacks and unexpected block sizes with relaxed atomics. Never
// logs, allocates, locks, sleeps, queries the wall clock, or pushes a FIFO.
class CadenceCountingCallback final : public juce::AudioIODeviceCallback {
public:
    void audioDeviceIOCallbackWithContext(
        const float* const* inputChannelData, int numInputChannels,
        float* const* outputChannelData, int numOutputChannels, int numSamples,
        const juce::AudioIODeviceCallbackContext& context) override;

    // Pure virtual in juce::AudioIODeviceCallback; the counting callback has
    // no setup/teardown work (and must do none on the device thread).
    void audioDeviceAboutToStart(juce::AudioIODevice*) override {}
    void audioDeviceStopped() override {}

    // Message thread only, before start(): the opened block size the device
    // must deliver. Zero disables the unexpected-block check.
    void set_expected_block_frames(int frames) noexcept {
        expected_block_frames_.store(frames, std::memory_order_relaxed);
    }

    // Message-thread pollers only (never the device thread).
    std::uint64_t callback_count() const noexcept {
        return callback_count_.load(std::memory_order_acquire);
    }
    std::uint64_t unexpected_block_count() const noexcept {
        return unexpected_block_count_.load(std::memory_order_acquire);
    }
    void reset_counters() noexcept {
        callback_count_.store(0, std::memory_order_release);
        unexpected_block_count_.store(0, std::memory_order_release);
    }

private:
    std::atomic<std::uint64_t> callback_count_{0};
    std::atomic<std::uint64_t> unexpected_block_count_{0};
    std::atomic<int> expected_block_frames_{0};
};

// --- Pure measurement helpers --------------------------------------------------

// measured_hz = callback_count / elapsed_seconds (0 when elapsed <= 0);
// expected_hz = sample_rate_hz / buffer_size_samples; ratio = measured /
// expected. The ACTUAL elapsed time controls the ratio, never a nominal timer
// period: message-timer callbacks may run late.
CadenceWindowResult evaluate_cadence_window(std::uint32_t sample_rate_hz,
                                            std::uint32_t buffer_size_samples,
                                            std::uint64_t callback_count,
                                            double elapsed_seconds);

// Both ratios in [minimum_ratio, maximum_ratio] -> safe; both below ->
// unsafe_under_delivery; both above -> unsafe_over_delivery; anything mixed
// (including zero-callback anomalies in only one window) -> unknown.
CadenceProbeVerdict combine_cadence_windows(const CadenceWindowResult& first,
                                            const CadenceWindowResult& second,
                                            const CadenceProbePolicy& policy);

// clamp(ceil(1000 * target_callbacks_per_window / expected_hz),
//       minimum_window, maximum_window).
std::chrono::milliseconds cadence_window_duration(
    std::uint32_t sample_rate_hz, std::uint32_t buffer_size_samples,
    const CadenceProbePolicy& policy) noexcept;

// Maximum observed post-warm-up xrun density across the two measurement
// windows. A negative native counter yields 0 and is separately identified by
// cadence_probe_has_xrun_counter().
double cadence_probe_max_xrun_rate(
    const CadenceProbeResult& result) noexcept;
bool cadence_probe_has_xrun_counter(
    const CadenceProbeResult& result) noexcept;

// The candidate must exceed both policy margins. This is equivalent to
// max(control * multiplier, control + absolute margin).
double cadence_xrun_rate_limit(double control_rate_per_second,
                               const CadenceProbePolicy& policy) noexcept;

enum class CadenceXrunComparison : std::uint8_t {
    unavailable,
    baseline_normal,
    elevated,
    inconsistent
};

// Both candidate windows above the limit -> elevated; neither -> normal; one
// above and one below -> inconsistent. Unsupported counters are unavailable.
CadenceXrunComparison compare_cadence_xruns_to_control(
    const CadenceProbeResult& candidate,
    const CadenceControlBaseline& control,
    const CadenceProbePolicy& policy) noexcept;

// --- Candidate selection and capability filtering ------------------------------

// Eligibility gate for the whole qualification path (plan section 1): only
// WASAPI-exclusive full-duplex descriptors are ever probed. ASIO, shared
// WASAPI, low-latency shared WASAPI, DirectSound, and directional-only rows
// are never candidates.
bool cadence_probe_backend_eligible(DeviceBackend backend,
                                    bool duplex) noexcept;

// Ordered candidate pairs for one capability probe: every advertised rate
// (default rate first, then numerically ascending) x every advertised buffer
// size below the default (numerically ascending; every size is suspect when
// the default is unknown/zero). Unseen entries run first; provisional
// observations become eligible again after the short freshness window, while
// unknown failures use their retry cooldown. `cache` must already be
// generation-valid for the caller's current topology generation.
std::vector<ExclusiveCadenceFormatKey> build_exclusive_cadence_candidates(
    const std::vector<std::uint32_t>& sample_rates_hz,
    const std::vector<std::uint32_t>& buffer_sizes_samples,
    std::uint32_t default_sample_rate_hz,
    std::uint32_t default_buffer_size_samples,
    const ExclusiveCadenceDeviceCache& cache,
    std::chrono::steady_clock::time_point now,
    const CadenceProbePolicy& policy);

// Legacy diagnostic helper retained for tests/log inspection. Capability
// publication and apply-time authority no longer use a global-by-buffer
// blacklist because the flat DTO cannot represent exact rate/buffer pairs.
bool cadence_buffer_size_blacklisted(
    const ExclusiveCadenceDeviceCache& cache,
    std::uint32_t buffer_size_samples) noexcept;

// A cache entry is valid only for the topology generation that produced it.
// Catalog rescans (catalog_revision bumps) deliberately do NOT invalidate;
// endpoint-list changes (topology generation bumps) do.
bool cadence_cache_generation_valid(
    const ExclusiveCadenceDeviceCache& cache,
    std::uint64_t current_topology_generation) noexcept;

// --- Apply-time gate -------------------------------------------------------------

enum class ApplyCadenceGate : std::uint8_t {
    no_gate,          // buffer 0 (device default) or known default-or-larger
    proceed_safe,     // exact layout-qualified pair cached safe and fresh
    reject_unsafe,    // exact pair confirmed unsafe and inside retry cooldown
    reject_unsupported,
    reprobe_needed    // exact pair unknown/stale/unseen -> probe before open
};

// Exact-format/layout gate. Safe and unsafe records expire according to policy;
// after the negative cooldown an explicit request is allowed to requalify.
ApplyCadenceGate classify_apply_cadence_gate(
    const ExclusiveCadenceDeviceCache& cache,
    ExclusiveCadenceQualificationKey key,
    std::chrono::steady_clock::time_point now,
    const CadenceProbePolicy& policy) noexcept;

// Compatibility overload for hardware-free tests and older call sites. Uses
// the production-default stereo layout and the current steady clock.
ApplyCadenceGate classify_apply_cadence_gate(
    const ExclusiveCadenceDeviceCache& cache,
    ExclusiveCadenceFormatKey format) noexcept;

CadenceQualificationRecord cadence_qualification_record_from_decision(
    const CadenceQualificationDecision& decision,
    std::chrono::steady_clock::time_point now,
    const CadenceProbePolicy& policy);

// --- Probe execution ---------------------------------------------------------------

// Deterministic-test seams. The defaults use juce::Time QPC-backed ticks and
// a 1 ms sleep; tests supply a virtual clock and a pump that advances the
// fake device's virtual time.
using CadenceProbeClockFn = std::function<std::int64_t()>;
using CadenceProbeWaitFn = std::function<void()>;

// Message thread. Opens ONE temporary full-duplex SplitDuplexSession for the
// single target format, validates the exact negotiated format, then measures
// warm-up + two windows and rejects growth in the native device-xrun counter.
// Used by the authoritative apply-time fallback probe (one exact pair only).
// Create/open/start failures yield unknown (never a blacklist); an actual
// rate/block mismatch yields unsupported_format.
CadenceProbeResult run_exclusive_cadence_probe_blocking(
    const ExclusiveCadenceProbeTarget& target, const CadenceProbePolicy& policy,
    const CadenceProbeClockFn& clock = {}, const CadenceProbeWaitFn& wait = {});

// Asynchronous multi-target capability probe. Owns at most one temporary
// SplitDuplexSession at a time; create/open/start/stop/close run on the
// caller's (JUCE message) thread while a juce::Timer advances the warm-up /
// window state machine, so the message thread is never slept. Completed
// candidate results are published to result_sink immediately; completion
// fires once (budget_exhausted reflects whether the remaining budget stopped
// the queue). cancel() closes the temporary session and suppresses every
// later sink/completion call — a cancelled in-progress candidate never
// produces a verdict.
class ExclusiveCadenceProbeJob final : private juce::Timer {
public:
    using ResultSink = std::function<void(const CadenceProbeResult&)>;
    using Completion = std::function<void(bool budget_exhausted)>;

    ExclusiveCadenceProbeJob(std::vector<ExclusiveCadenceProbeTarget> targets,
                             CadenceProbePolicy policy, ResultSink result_sink,
                             Completion completion);

    // Message thread. Opens the first candidate (budget permitting) and arms
    // the poll timer when a JUCE MessageManager exists.
    void start();

    // Message thread (or any thread before start()). Stops the timer, closes
    // the temporary session once, and makes every later callback a no-op.
    void cancel() noexcept;

    // Timer calls this with the real high-resolution time. Native tests call it
    // with deterministic timestamps. The first call on a never-started job
    // also performs start()'s initial work at the supplied ticks, so tests
    // never need a running message loop.
    void poll_for_test(std::int64_t high_resolution_ticks);

private:
    // retry_wait: timer-driven open-failure backoff. Exclusive endpoints
    // take several hundred ms to release after a close (observed on Focusrite
    // USB drivers), so a create/open/start failure re-attempts up to
    // kCadenceOpenRetryLimit times, kCadenceOpenRetryDelay apart, without
    // ever sleeping the message thread — the next attempt happens on the
    // first poll past the deadline.
    enum class Phase : std::uint8_t {
        idle,
        retry_wait,
        warmup,
        window1,
        window2
    };

    void timerCallback() override;
    void poll(std::int64_t now_ticks);
    void begin_next_candidate(std::int64_t now_ticks);
    void open_current_candidate(std::int64_t now_ticks);
    void finish_candidate(CadenceProbeResult result, std::int64_t now_ticks);
    void complete(bool budget_exhausted);

    std::vector<ExclusiveCadenceProbeTarget> targets_;
    CadenceProbePolicy policy_;
    ResultSink result_sink_;
    Completion completion_;
    CadenceCountingCallback counting_callback_;
    std::unique_ptr<SplitDuplexSession> session_;
    std::size_t target_index_{};
    Phase phase_{Phase::idle};
    int retry_count_{};
    std::int64_t job_start_ticks_{};
    std::int64_t phase_start_ticks_{};
    std::uint64_t phase_start_count_{};
    int measurement_start_device_xrun_count_{-1};
    CadenceWindowResult window_results_[2];
    int window_device_xrun_counts_[2]{-1, -1};
    bool started_{};
    bool finished_{};
    bool cancelled_{};
};

// Non-blocking apply-time policy orchestrator. It performs one candidate
// attempt, obtains a same-device Device Default control only when cadence is
// healthy but xruns were observed, and performs one fresh confirmation open
// for an unsafe cadence or elevated-xrun observation. Disagreement is
// unstable, never a permanent blacklist. All device operations are delegated
// to ExclusiveCadenceProbeJob on the JUCE message thread.
class ExclusiveCadenceQualificationJob final
    : public std::enable_shared_from_this<ExclusiveCadenceQualificationJob> {
public:
    using Completion = std::function<void(CadenceQualificationDecision)>;

    ExclusiveCadenceQualificationJob(
        ExclusiveCadenceProbeTarget candidate,
        std::uint32_t default_buffer_size_samples,
        CadenceProbePolicy policy,
        std::optional<CadenceControlBaseline> cached_control,
        Completion completion);

    void start();
    void cancel() noexcept;

private:
    enum class Stage : std::uint8_t {
        idle,
        candidate_first,
        default_control,
        candidate_confirmation,
        finished
    };

    void start_stage(Stage stage, ExclusiveCadenceProbeTarget target);
    void stage_completed(Stage stage, std::optional<CadenceProbeResult> result,
                         bool budget_exhausted);
    void advance_after_first();
    void advance_after_control();
    void advance_after_confirmation();
    void schedule_confirmation();
    void finish(CadenceQualificationDecision decision);

    ExclusiveCadenceProbeTarget candidate_;
    std::uint32_t default_buffer_size_samples_{};
    CadenceProbePolicy policy_;
    std::optional<CadenceControlBaseline> cached_control_;
    Completion completion_;
    std::unique_ptr<ExclusiveCadenceProbeJob> probe_job_;
    Stage stage_{Stage::idle};
    std::optional<CadenceProbeResult> stage_result_;
    std::optional<CadenceProbeResult> first_result_;
    std::optional<CadenceProbeResult> confirmation_result_;
    std::optional<CadenceProbeResult> control_result_;
    std::optional<CadenceControlBaseline> control_baseline_;
    double xrun_limit_{};
    bool first_was_cadence_unsafe_{};
    bool first_was_xrun_unsafe_{};
    bool cancelled_{};
};

// Open-failure retry policy shared by the job and the blocking helper
// (Scarlett Solo 4th Gen field evidence: the exclusive endpoint needs
// several hundred ms to release after a close before it reopens).
inline constexpr int kCadenceOpenRetryLimit = 3;  // retries after the initial
inline constexpr std::chrono::milliseconds kCadenceOpenRetryDelay{500};

}  // namespace patchtray
