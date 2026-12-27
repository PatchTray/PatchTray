#pragma once

#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#include "AudioEngineCadenceProbe.h"
#include "AudioEngineSplitDuplex.h"
#include "GraphTypes.h"
#include "HeadphoneMonitor.h"
#include "IOMeterFIFO.h"
#include "MidiDeviceRegistry.h"
#include "MidiControlEngine.h"
#include "MidiParameterTracker.h"
#include "PluginEditorWindow.h"
#include "SafetyLimits.h"
#include "TelemetryFIFO.h"
#include "WindowsEndpointIdentity.h"
#include "../ParameterDiscovery.h"
#include "../../../src-voice/src/VoiceRouting.h"
#include "MessageThreadWorkQueue.h"

#include <algorithm>
#include <atomic>
#include <array>
#include <condition_variable>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray {

class GraphBuildJob;

// Repeats `tick` on the JUCE message thread until stop(). Message thread only.
class MessageTimer final : private juce::Timer {
public:
    explicit MessageTimer(std::function<void()> tick)
        : tick_(std::move(tick)) {}
    ~MessageTimer() override { stopTimer(); }
    void start(int interval_ms) { startTimer(interval_ms); }
    void stop() { stopTimer(); }
    bool running() const noexcept { return isTimerRunning(); }

private:
    void timerCallback() override { tick_(); }

    std::function<void()> tick_;
};

inline constexpr std::array<int, 5> kReconnectBackoffMs{
    1000, 2000, 5000, 10000, 30000};

// VoiceMeeter reports a live engine (`Option.sr > 0`) before its Insert ASIO
// driver will accept an open. Measured on Potato: an attempt ~1.2 s after the
// engine returned was refused with "Device didn't start correctly" and blocked
// the message thread for 3.3 s before failing, while an attempt ~4.5 s in
// succeeded in 1 s. Waiting longer before the first attempt is therefore both
// quieter and faster than letting it bounce. A bounce is still handled: it is
// reported as a diagnostic and the normal backoff retries.
inline constexpr int kVoiceMeeterEngineSettleMs = 2500;

// Callback-liveness authority is deliberately split into TWO windows (WIN-12
// hardware-regression fix). They must never be merged again:
//  - kCallbackHealthTimeoutMs is the HEALTH authority. A callback silent this
//    long proves the stream stalled — e.g. a DirectSound callback frozen after
//    an unplug while the transport keeps reporting isPlaying — so the session is
//    classified unhealthy immediately (muted, recovery armed) instead of waiting
//    out the old two-second grace, which delayed mute/disconnect by ~3 s during
//    the WIN-12 hardware regression. 250 ms is ~11 missed callbacks at the
//    44.1 kHz / 960-frame cadence (~21.8 ms each).
//  - kCallbackRecentWindowMs is ONLY a diagnostic grace: it suppresses WIN-12's
//    empty-FIFO "no callback activity" EVENT_STATUS for a single idle telemetry
//    drain while the callback is still recent. It never gates session health.
inline constexpr int kCallbackHealthTimeoutMs = 250;
inline constexpr int kCallbackRecentWindowMs = 2000;

struct CallbackLiveness {
    bool healthy{};  // last callback within kCallbackHealthTimeoutMs (health authority)
    bool recent{};   // last callback within kCallbackRecentWindowMs (diagnostic grace)
};

// Pure classification shared by publish_telemetry and the native tests. A
// timestamp of 0 (no callback ever) or a clock skew (wall now < last callback)
// is neither healthy nor recent. `healthy` gates session_healthy / recoverable
// interruption; `recent` only suppresses the empty-FIFO diagnostic status.
inline CallbackLiveness classify_callback_liveness(
    std::uint64_t last_callback_ms, std::uint64_t wall_now_ms) noexcept {
    CallbackLiveness result;
    if (last_callback_ms == 0 || wall_now_ms < last_callback_ms) return result;
    const std::uint64_t age = wall_now_ms - last_callback_ms;
    result.healthy = age <= static_cast<std::uint64_t>(kCallbackHealthTimeoutMs);
    result.recent = age <= static_cast<std::uint64_t>(kCallbackRecentWindowMs);
    return result;
}

// --- WASAPI-exclusive runtime stream health (WIN-25 field follow-up) ---------
// The empirical qualification above (AudioEngineCadenceProbe) is point-in-time
// and process/topology-cached: it can measure an exact pair on-rate while the
// production stream later degrades. The Focusrite 192-sample field case:
// healthy at ~250 callbacks/s for several seconds, then a limping ~0.7x stream
// whose callbacks stay alive, whose xrun counter stays 0, and whose transport
// keeps reporting isPlaying — invisible to the liveness/transport/stop/error
// authorities. This monitor runs ONLY on the control thread inside
// publish_telemetry (never the audio thread), computes the DELIVERED callback
// ratio from callback_count deltas, wall time, and the callback's ACTUAL
// negotiated sample_rate()/buffer_size(), and confirms a fault only after a
// sustained amount of under-delivery — a single short telemetry batch or
// ordinary scheduling jitter can never trip it. It applies ONLY to
// WASAPI-exclusive production sessions and re-arms cleanly on session
// generation/open/close/reconnect, when the stream is not exclusive, and
// whenever the negotiated format changes or becomes unavailable. It also
// observes JUCE's native WASAPI discontinuity counter over the same rolling
// windows. One isolated discontinuity is tolerated because otherwise-clean
// WASAPI streams can report a one-time capture discontinuity; a burst still
// faults even when aggregate cadence remains on-rate.
struct ExclusiveCadenceHealthConfig {
    // Ratio floor: delivered/expected below this is under-delivery. Kept
    // identical to CadenceProbePolicy::minimum_ratio (0.97).
    double minimum_ratio{0.97};
    // Accumulated under-delivery (wall ms over complete windows) required
    // before a fault is confirmed.
    std::uint64_t sustained_fault_ms{1500};
    // Legacy absolute tolerance retained for diagnostic/test compatibility.
    // Runtime authority now uses a same-device default-relative rate limit,
    // never this raw count by itself.
    int maximum_tolerated_device_xruns_per_window{1};
    // A baseline-elevated native discontinuity rate must persist just as a
    // cadence deficit must persist. This prevents one noisy Focusrite counter
    // window from creating a muted/active reconnect loop.
    std::uint64_t sustained_xrun_fault_ms{1500};
    // The rolling observation window is at least window_min_ms and at most
    // window_max_ms...
    std::uint64_t window_min_ms{500};
    std::uint64_t window_max_ms{4000};
    // ...and at least long enough that the worst-case callback-phase sampling
    // error (one callback period over the window) stays below this margin, so
    // a healthy stream can never measure below minimum_ratio from scheduling
    // jitter alone. Covers every realistic exclusive buffer (192/480/960
    // frames at 44.1-96 kHz); only pathological multi-hundred-ms buffers hit
    // the window_max_ms cap and its wider phase bound.
    double window_phase_margin{0.03};
};

// Production native-xrun enforcement is intentionally narrower than the
// controlled apply-time probe. The probe owns a silent stream, discards its
// warm-up, and can treat any measurement-period discontinuity as evidence. A
// live WASAPI stream's cumulative counter is noisier: the Focusrite device
// default (480 frames) reports bursts while callback cadence and audible output
// remain healthy. Runtime xruns are therefore recovery authority only for an
// explicit buffer that is confidently below the device default. Device Default,
// default-or-larger, and unknown-default sessions retain the raw counter in
// telemetry but cannot be muted or blacklisted by it. Sustained callback-cadence
// under-delivery remains authoritative for every exclusive production session.
inline bool exclusive_runtime_device_xruns_authoritative(
    int requested_buffer_size,
    std::uint32_t known_default_buffer_size) noexcept {
    return requested_buffer_size > 0 && known_default_buffer_size > 0 &&
           static_cast<std::uint32_t>(requested_buffer_size) <
               known_default_buffer_size;
}

struct ExclusiveCadenceHealthState {
    // Session generation the baseline belongs to; a different generation
    // means a new open/close/reconnect was initiated and the state re-arms.
    std::uint64_t generation{};
    // Callback count and wall time at the start of the current window; the
    // baseline count is 0 until a valid callback baseline exists (startup is
    // deliberately ignored).
    std::uint64_t baseline_callback_count{};
    std::uint64_t baseline_wall_ms{};
    // Negotiated format the baseline was armed against; a driver-initiated
    // rate/block change (V26) re-baselines so no window spans two formats.
    double baseline_sample_rate{};
    int baseline_buffer_size{};
    // Native JUCE AudioIODevice xrun count at the start of the current rolling
    // window. -1 means unsupported/not yet observed. It is re-baselined after
    // each complete window so isolated discontinuities do not accumulate into
    // a false fault minutes later.
    int baseline_device_xrun_count{-1};
    // Accumulated wall time of under-delivering windows.
    std::uint64_t fault_accumulated_ms{};
    std::uint64_t xrun_fault_accumulated_ms{};
    // Latched once sustained cadence under-delivery or a sustained,
    // baseline-relative native discontinuity rate is confirmed; cleared only
    // by reset.
    bool fault_active{};
    // Distinguishes a native device discontinuity from callback under-delivery
    // after the common fault latch has armed recovery.
    bool device_xrun_fault{};
};

struct ExclusiveCadenceObservation {
    // Latched level: true until reset, so the session stays classified
    // unhealthy for the whole outage, not only on the confirming tick.
    bool fault_active{};
    // True only on the tick that confirmed the fault (one-shot diagnostics).
    bool fault_edge{};
    // The completed window was below the ratio floor.
    bool under_delivering{};
    // Measured delivered/expected ratio of the completed window.
    double measured_ratio{};
    std::uint64_t window_callback_delta{};
    std::uint64_t window_ms{};
    std::uint64_t accumulated_ms{};
    bool device_xrun_fault{};
    int device_xrun_count{-1};
    int device_xrun_delta{};
    double device_xrun_rate_per_second{};
    double device_xrun_rate_limit_per_second{-1.0};
};

// Rolling observation window for the negotiated format: at least
// window_min_ms, at most window_max_ms, and at least
// 1000 * buffer / (window_phase_margin * rate) ms so the worst-case
// callback-phase sampling error (one period over the window) stays below the
// margin.
inline std::uint64_t exclusive_cadence_window_ms(
    const ExclusiveCadenceHealthConfig& config, double sample_rate_hz,
    int buffer_size_frames) noexcept {
    std::uint64_t window = config.window_min_ms;
    if (sample_rate_hz > 0.0 && buffer_size_frames > 0 &&
        config.window_phase_margin > 0.0) {
        const double needed_ms = 1000.0 *
            static_cast<double>(buffer_size_frames) /
            (config.window_phase_margin * sample_rate_hz);
        window = std::max(
            window, static_cast<std::uint64_t>(std::ceil(needed_ms)));
    }
    return std::min(window, config.window_max_ms);
}

inline void reset_exclusive_cadence(ExclusiveCadenceHealthState& state,
                                    std::uint64_t generation) noexcept {
    state = ExclusiveCadenceHealthState{};
    state.generation = generation;
}

// Pure per-tick update, shared by publish_telemetry and the native tests.
// Feed it (on the control thread only) the session generation, the current
// callback count, wall time in ms, and the callback's ACTUAL negotiated
// format and native device-xrun count. Returns the observation for the
// completed rolling window. Cadence faults require sustained under-delivery.
// Native discontinuities are advisory unless a same-device Device Default
// control supplied a rate limit, and an elevated rate must also persist for
// the configured duration. Either confirmed cause is latched.
inline ExclusiveCadenceObservation observe_exclusive_cadence(
    ExclusiveCadenceHealthState& state,
    const ExclusiveCadenceHealthConfig& config, std::uint64_t generation,
    std::uint64_t callback_count, std::uint64_t wall_now_ms,
    double sample_rate_hz, int buffer_size_frames,
    int device_xrun_count = -1,
    double device_xrun_rate_limit_per_second = -1.0) noexcept {
    ExclusiveCadenceObservation result;
    result.device_xrun_count = device_xrun_count;
    result.device_xrun_rate_limit_per_second =
        device_xrun_rate_limit_per_second;
    if (generation != state.generation) {
        reset_exclusive_cadence(state, generation);
    }
    // No usable negotiated format (audioDeviceStopped cleared the atomics):
    // nothing to measure; re-arm when a format returns.
    if (sample_rate_hz <= 0.0 || buffer_size_frames <= 0) {
        reset_exclusive_cadence(state, generation);
        return result;
    }
    if (state.fault_active) {
        result.fault_active = true;
        result.device_xrun_fault = state.device_xrun_fault;
        return result;
    }
    // Startup: ignore until a valid callback baseline exists. This also
    // protects the initial post-open warm-up from being measured.
    if (state.baseline_callback_count == 0) {
        if (callback_count == 0) return result;
        state.baseline_callback_count = callback_count;
        state.baseline_wall_ms = wall_now_ms;
        state.baseline_sample_rate = sample_rate_hz;
        state.baseline_buffer_size = buffer_size_frames;
        state.baseline_device_xrun_count = device_xrun_count;
        return result;
    }
    // The callback counter reset (new device session) or the negotiated
    // format changed (driver-initiated reconfigure): the old baseline no
    // longer spans one continuous format.
    if (callback_count < state.baseline_callback_count ||
        sample_rate_hz != state.baseline_sample_rate ||
        buffer_size_frames != state.baseline_buffer_size) {
        reset_exclusive_cadence(state, generation);
        state.baseline_callback_count = callback_count;
        state.baseline_wall_ms = wall_now_ms;
        state.baseline_sample_rate = sample_rate_hz;
        state.baseline_buffer_size = buffer_size_frames;
        state.baseline_device_xrun_count = device_xrun_count;
        return result;
    }
    // JUCE's WASAPI backend increments this counter when the native capture
    // client reports AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY. Counter support
    // can appear late, and some drivers reset the cumulative counter without a
    // format change; either case establishes a fresh window baseline.
    if (device_xrun_count >= 0) {
        if (state.baseline_device_xrun_count < 0 ||
            device_xrun_count < state.baseline_device_xrun_count) {
            state.baseline_device_xrun_count = device_xrun_count;
        }
    } else {
        state.baseline_device_xrun_count = -1;
    }
    // Wall-clock skew: re-baseline rather than producing a bogus ratio.
    if (wall_now_ms < state.baseline_wall_ms) {
        state.baseline_callback_count = callback_count;
        state.baseline_wall_ms = wall_now_ms;
        state.baseline_device_xrun_count = device_xrun_count;
        return result;
    }
    const std::uint64_t delta_ms = wall_now_ms - state.baseline_wall_ms;
    const std::uint64_t window_ms = exclusive_cadence_window_ms(
        config, sample_rate_hz, buffer_size_frames);
    if (delta_ms < window_ms) return result;  // window not complete yet

    result.window_ms = delta_ms;
    if (device_xrun_count >= 0 &&
        state.baseline_device_xrun_count >= 0) {
        result.device_xrun_delta =
            device_xrun_count - state.baseline_device_xrun_count;
    }
    if (delta_ms > 0 && result.device_xrun_delta >= 0) {
        result.device_xrun_rate_per_second =
            1000.0 * static_cast<double>(result.device_xrun_delta) /
            static_cast<double>(delta_ms);
    }
    // Raw native growth is advisory unless apply-time qualification supplied a
    // same-device Device Default limit for this exact production format.
    if (device_xrun_rate_limit_per_second >= 0.0) {
        if (result.device_xrun_rate_per_second >
            device_xrun_rate_limit_per_second) {
            state.xrun_fault_accumulated_ms += delta_ms;
        } else {
            state.xrun_fault_accumulated_ms = 0;
        }
        if (state.xrun_fault_accumulated_ms >=
            config.sustained_xrun_fault_ms) {
            result.device_xrun_fault = true;
            result.fault_active = true;
            result.fault_edge = true;
            result.accumulated_ms = state.xrun_fault_accumulated_ms;
            state.device_xrun_fault = true;
            state.fault_active = true;
            return result;
        }
    } else {
        state.xrun_fault_accumulated_ms = 0;
    }

    const std::uint64_t delta_cb =
        callback_count - state.baseline_callback_count;
    const double expected =
        (static_cast<double>(delta_ms) / 1000.0) * sample_rate_hz;
    const double delivered =
        static_cast<double>(delta_cb) * static_cast<double>(buffer_size_frames);
    const double ratio = expected > 0.0 ? delivered / expected : 0.0;
    result.window_callback_delta = delta_cb;
    result.measured_ratio = ratio;
    result.under_delivering = ratio < config.minimum_ratio;
    if (result.under_delivering) {
        state.fault_accumulated_ms += delta_ms;
        result.accumulated_ms = state.fault_accumulated_ms;
        if (state.fault_accumulated_ms >= config.sustained_fault_ms) {
            state.fault_active = true;
            result.fault_active = true;
            result.fault_edge = true;
        }
    } else {
        // A complete window at/above the floor clears the accumulation:
        // a stream that recovers must not carry old fault time forward.
        state.fault_accumulated_ms = 0;
    }
    // Re-baseline for the next rolling window.
    state.baseline_callback_count = callback_count;
    state.baseline_wall_ms = wall_now_ms;
    state.baseline_device_xrun_count = device_xrun_count;
    return result;
}

// Engine-wide default policy for the runtime monitor.
inline constexpr ExclusiveCadenceHealthConfig kExclusiveCadenceHealthConfig{};

// Toast ownership is intentionally independent from the cadence monitor's
// per-session generation. Reopening the same exact format must not warn again;
// changing the actual sample rate or buffer re-arms one advisory warning.
struct ExclusiveInstabilityWarningState {
    std::uint32_t sample_rate_hz{};
    int buffer_size_frames{};
    bool emitted{};
};

inline bool should_emit_exclusive_instability_warning(
    ExclusiveInstabilityWarningState& state, double sample_rate_hz,
    int buffer_size_frames, bool instability_edge) noexcept {
    if (sample_rate_hz <= 0.0 || buffer_size_frames <= 0) return false;
    const auto rounded_rate = static_cast<std::uint32_t>(
        std::max(0.0, std::round(sample_rate_hz)));
    if (state.sample_rate_hz != rounded_rate ||
        state.buffer_size_frames != buffer_size_frames) {
        state.sample_rate_hz = rounded_rate;
        state.buffer_size_frames = buffer_size_frames;
        state.emitted = false;
    }
    if (!instability_edge || state.emitted) return false;
    state.emitted = true;
    return true;
}

struct HostedPlugin {
    HostedPlugin() noexcept;
    juce::String path;
    int num_inputs{};
    int num_outputs{};
    std::unique_ptr<juce::AudioPluginInstance> instance;
    // Release the optional interface before the module that implements it.
    Steinberg::OPtr<voice::IVoiceRouting> voice_routing;
    bool voice_fault_reported{};
    // Immutable description of this live module/class; never retained after
    // its processor owners disappear (not a path/mtime cache).
    std::optional<juce::PluginDescription> description;
    std::atomic<int> latency_samples{0};
    std::atomic<bool> editor_open{false};
    std::atomic<double> prepared_sample_rate{0.0};
    std::atomic<int> prepared_block_size{0};
    // The format this instance last failed to prepare for. It stays suspended
    // until another format succeeds. Serialized by AudioEngine::Impl::plugin_mutex.
    double refused_sample_rate{0.0};
    int refused_block_size{0};
    bool accepts_midi{};
    bool produces_midi{};
    bool is_midi_effect{};
    bool supports_mpe{};

    // Stable wire identity for parameter metadata. The generation is allocated
    // once with this hosted instance and therefore survives graph reuse; a
    // replacement handle receives a new value. Revision 1 is the first base
    // catalog for that instance.
    std::uint64_t plugin_generation{};
    std::uint64_t catalog_revision{1};

    // Access to the following discovery/polling metadata is serialized by
    // AudioEngine::Impl::plugin_mutex. Keeping it on the shared handle means a
    // transactional graph candidate cannot lose a delayed discovery result.
    // `parameter_catalog_ready` distinguishes a never-discovered handle from
    // one with a complete cached catalog (basic pass + curation + the
    // originally hydrated detail); a graph/plugin replacement creates a fresh
    // HostedPlugin, so the cache naturally invalidates.
    juce::Array<ParamDescriptor> param_descriptors;
    std::vector<double> last_param_values;
    // By parameter ID, for each parameter a MIDI control has been mapped to.
    std::unordered_map<std::uint32_t, MidiParameterTracker> midi_parameters;
    std::vector<int> meter_parameter_indices;
    std::vector<int> non_meter_parameter_indices;
    // Closed editors only need feedback for controls rendered on a node.
    // Rebuilt off the real-time thread when the graph/catalog changes and
    // fixed-size so publication and polling never add heap churn.
    std::array<int, kMaxCuratedParameters +
                        safety_limits::kMidiControlAssignedParametersPerNode>
        closed_editor_parameter_indices{};
    std::uint8_t closed_editor_parameter_count{};
    std::size_t meter_poll_cursor{};
    std::size_t non_meter_poll_cursor{};
    std::size_t closed_editor_poll_cursor{};
    bool parameter_catalog_ready{};
    // Immutable worker-produced base payload retained for explicit frontend
    // resynchronization. Hydration never rebuilds or re-emits this snapshot.
    std::string serialized_parameter_catalog;
    std::string serialized_parameter_capabilities;
    // Serialized by plugin_mutex. Once an old handle's invalidation has been
    // published, every later stale terminal path for that handle is a no-op.
    bool parameter_invalidation_emitted{};

    ~HostedPlugin() noexcept;
};

struct PluginCacheEntry {
    PluginHandle plugin;
};

struct GraphApplyOutcome {
    bool succeeded{};
    bool superseded{};
    bool cancelled{};
    std::string error_code;
    std::string error_message;
};

enum class AuthoritativeBatchResult {
    Queued,
    QueuePressure,
    PayloadTooLarge,
};

struct EditorEntry {
    // Member order is intentional: destruction is reverse declaration order,
    // so the native window/editor is destroyed before the processor handle.
    PluginHandle plugin;
    std::unique_ptr<PluginEditorWindow> window;

    EditorEntry() = default;
    EditorEntry(PluginHandle plugin_in,
                std::unique_ptr<PluginEditorWindow> window_in) noexcept
        : plugin(std::move(plugin_in)), window(std::move(window_in)) {}
    EditorEntry(EditorEntry&&) noexcept = default;
    EditorEntry& operator=(EditorEntry&& other) noexcept {
        if (this != &other) {
            window.reset();
            plugin.reset();
            plugin = std::move(other.plugin);
            window = std::move(other.window);
        }
        return *this;
    }
    EditorEntry(const EditorEntry&) = delete;
    EditorEntry& operator=(const EditorEntry&) = delete;
};

struct RetiredGraph {
    std::uint64_t safe_after_generation{};
    std::unique_ptr<GraphSnapshot> graph;
};

struct EditorCloseRequest {
    std::string key;
    PluginHandle plugin;
};

struct AudioEngine::Impl : private juce::AudioIODeviceType::Listener,
                           private MidiControlSink {
    // JUCE/COM initialisation is owned by the engine lifetime. The engine object
    // is constructed before the control thread starts and destroyed after stop().
    juce::ScopedJuceInitialiser_GUI juce_init;

    // Parameters for opening one logical device (general-device-io plan
    // section 4.1 item 4). Typed identity, requested format, and capability
    // revision — never a bare name.
    //
    // ASIO: identity is the exact driver name in display_name; all endpoint/
    // container fields stay empty.
    // Split backends (WASAPI flavors/DirectSound): identity is the endpoint ID
    // pair + shared container ID, or a derived route ID for an independently
    // selected pair (classify_endpoint_route). capture/render_device_token are
    // the CURRENT JUCE directional creation tokens resolved from a fresh scan
    // immediately before open (spec section 3.2: open revalidates identity).
    //
    // input_channels/output_channels are absolute device channel indices
    // (0-based). If empty, the backend default activation applies.
    struct DeviceOpenParams {
        DeviceBackend backend = DeviceBackend::unknown;
        std::string juce_type_name;      // exact JUCE type name (cross-check)
        std::string display_name;        // ASIO: exact driver name (identity)
        // Split endpoint identity (immutable hardware correlation).
        std::string input_endpoint_id;
        std::string output_endpoint_id;
        std::string container_id;
        // Split creation tokens, re-resolved from a fresh scan at open time.
        juce::String capture_device_token;
        juce::String render_device_token;
        // Requested format; 0 selects the backend default policy (spec 3.5).
        // A non-zero value is strict: opening at anything else is a failure.
        double sample_rate = 0.0;
        int buffer_size = 0;
        // Automatic recovery only: the rate and buffer size the user selected.
        // Recovery opens a split device at them when it can and otherwise
        // accepts the default. An ASIO driver is never asked for them. In
        // active_device_identity, non-zero means the session is running without
        // that selection; see settle_preferred_format().
        double preferred_sample_rate = 0.0;
        int preferred_buffer_size = 0;
        // Capability revision the request was authorized against (V27); 0
        // means "not asserted" (legacy path).
        std::uint64_t capability_revision = 0;
        std::vector<int> input_channels;
        std::vector<int> output_channels;
        // Independent routes only; paired and ASIO sessions keep the default.
        BridgeLatencyProfile latency_profile = BridgeLatencyProfile::balanced;
        bool auto_reconnect = false;
        // True only for automatic exact-identity reconnect attempts. A driver
        // that is not ready yet is expected during recovery — VoiceMeeter's
        // Insert driver refuses to open for seconds after its engine restarts —
        // and the scheduler simply retries. The interruption was already
        // reported once, so these attempts must not raise a second user-facing
        // error each time one bounces.
        bool reconnect_attempt = false;
    };

    // Structured outcome of one message-thread device open (WIN-11, spec A2).
    // Replaces audio_callback_registered as the evidence that a requested open
    // succeeded: a bool flag cannot distinguish a newly opened candidate from
    // an old callback that remained or was restored. The open functions still
    // publish EVENT_DEVICE_STATE for UI/diagnostics; they do NOT publish the
    // terminal ApplyResult — the outer session transaction owns exactly-once
    // completion and rollback ordering.
    struct DeviceOpenOutcome {
        bool success{};
        bool recoverable{};
        std::string error_code;
        std::string error_message;

        static DeviceOpenOutcome ok() {
            DeviceOpenOutcome outcome;
            outcome.success = true;
            return outcome;
        }
        static DeviceOpenOutcome failure(std::string code, std::string message,
                                         bool recoverable) {
            DeviceOpenOutcome outcome;
            outcome.success = false;
            outcome.recoverable = recoverable;
            outcome.error_code = std::move(code);
            outcome.error_message = std::move(message);
            return outcome;
        }
    };

    struct ResolvedSplitOpenTarget {
        DeviceOpenOutcome outcome;
        juce::AudioIODeviceType* device_type{};
        juce::String capture_token;
        juce::String render_token;
        int capture_channels{2};
        int render_channels{2};
        bool independent{false};
    };

    // Counts one piece of work that owns the device, until the last copy of the
    // token is gone. Tying it to a lifetime means that an exception, a dropped
    // message, or a stale lambda cannot leave recovery paused forever.
    using DeviceWorkToken = std::shared_ptr<void>;

    // Exactly-once completion guard for one accepted apply transaction
    // (WIN-11, spec A6). Shared between the control-thread registration, the
    // message-thread transaction lambda, and the exception/shutdown boundaries
    // so asynchronous and exceptional paths cannot double-complete or silently
    // disappear. `completed` is compare/exchanged by complete_apply_once; the
    // first completion wins and every later attempt is ignored.
    struct ApplyTransaction {
        std::uint64_t request_id{};
        std::uint64_t session_generation{};
        std::atomic<bool> completed{false};
        // One vendor call is indivisible, so timeout/shutdown cancellation is
        // cooperative. GraphBuildJob checks this on both sides of every call.
        std::atomic<bool> cancel_requested{false};
        // Set under session_generation_mutex in the atomic graph publication
        // section. A concurrent timeout may cancel only while this is false.
        std::atomic<bool> publication_committed{false};
        // Process-local progress handshake. A changed sequence proves forward
        // movement; stage is an internal diagnostic ordinal.
        std::atomic<std::uint64_t> progress_sequence{0};
        std::atomic<std::uint32_t> progress_stage{0};
        // Held from acceptance until complete_apply_once.
        DeviceWorkToken device_work;
    };

    struct ApplySessionSnapshot {
        DeviceOpenParams old_identity;
        bool old_was_open{};
        double old_rate{};
        int old_block{};
        // Sampled before the apply touches the device; see open_stream_lost()
        // and unconfirmed_resume_allowed().
        bool old_stream_lost{};
        bool old_may_resume{};
    };

    // What the host says a request is for. The open device may have left the
    // selected format by itself: an ASIO driver has one for all of its clients,
    // and a Windows route can come back from a reconnect at another one.
    enum class ApplyScope {
        // Not said. A session that was reopened at another format is opened
        // again at the selected one; one whose driver reset itself is kept.
        unspecified,
        // An edit of the patch, on any backend. Never moves a playing stream to
        // another format, and is refused when it was made for another device or,
        // on ASIO, when the driver's channels are not the applied ones.
        graph,
        // ASIO only: the user applied the device. The selected format is asked
        // for whenever the driver is running at another one.
        device,
    };

    // Everything one apply carries from its device open to its graph build.
    struct ApplyWork {
        std::shared_ptr<ApplyTransaction> transaction;
        std::shared_ptr<ApplySessionSnapshot> snapshot;
        DeviceOpenParams params;
        std::string graph_json;
        std::uint32_t max_plugin_nodes{};
        bool preserve_plugin_instances{};
        std::uint64_t generation{};
        ApplyScope scope{ApplyScope::unspecified};
    };

    // An independent route whose two devices have started, but whose input has
    // not delivered audio yet. Two devices can both start while one never
    // delivers, so the open is not a success until it has.
    struct PendingInputCheck {
        std::uint64_t generation{};
        std::chrono::steady_clock::time_point deadline;
        std::shared_ptr<ApplyTransaction> transaction;  // null for recovery
        DeviceOpenParams params;
        std::function<void(DeviceOpenOutcome)> resume;
    };

    struct PendingExclusiveCadenceApply {
        std::shared_ptr<ApplyTransaction> transaction;
        std::shared_ptr<ApplySessionSnapshot> snapshot;
        DeviceOpenParams params;
        std::string graph_json;
        std::uint32_t max_plugin_nodes{};
        bool preserve_plugin_instances{};
        std::uint64_t generation{};
        ExclusiveCadenceQualificationKey qualification_key;
        std::shared_ptr<ExclusiveCadenceQualificationJob> job;
    };

    std::atomic<bool> running{false};
    // Engine-lifetime control thread model: the control thread is spawned once at
    // engine mount (start()) and joined once at ~AudioEngine. Interactive STOP/START
    // are device commands (CLOSE_DEVICE / OPEN_DEVICE), never thread restarts. This
    // structurally eliminates the old tearing_down / D5-deadlock machinery: the
    // control thread never blocks on the message thread, so stop() never needs a
    // special teardown path for close_device().
    //
    // session_generation is incremented whenever a device open/close is initiated.
    // A callAsync lambda captures the generation value at post time; if it fires
    // after a newer open/close was initiated, its captured generation no longer
    // matches session_generation and it no-ops (stale lambda). This makes the
    // non-blocking (fire-and-forget) open/close safe against reuse of the engine.
    std::atomic<std::uint64_t> session_generation{0};
    // Serializes generation allocation with the graph publication commit
    // point. Without this lock, a newer control-thread apply can supersede an
    // older message-thread apply between its final generation load and the
    // active_graph swap.
    std::mutex session_generation_mutex;
    // While GET_GRAPH is capturing plugin state, skip 30Hz param polling so the
    // message thread is not flooded with callAsync work that can stall capture.
    std::atomic<bool> graph_capture_pending{false};
    // Bumps each poll_plugin_parameters invocation; stale fire-and-forget lambdas no-op.
    std::atomic<std::uint64_t> param_poll_generation{0};
    std::shared_ptr<std::atomic_bool> alive = std::make_shared<std::atomic_bool>(true);
    std::thread control_thread;

    std::mutex cmd_mutex;
    std::condition_variable cmd_cv;
    std::deque<Command> cmd_queue;
    std::size_t outstanding_command_count{};
    std::size_t queued_command_bytes{};

    std::mutex evt_mutex;
    std::deque<Event> evt_queue;
    std::size_t queued_event_bytes{};
    std::size_t queued_replaceable_events{};
    std::uint64_t dropped_replaceable_events{};
    std::uint64_t authoritative_overflow_events{};
    bool overflow_error_pending{};
#if defined(PATCHTRAY_NATIVE_TESTS)
    // Deterministic permanent-rejection seam. Production always uses the
    // fixed safety limit; native tests may lower only the atomic batch limit
    // without allocating a 16 MiB plug-in metadata string.
    std::size_t authoritative_batch_payload_limit_for_test{
        safety_limits::kEventPayloadBytes};
    // Runs after a job has entered terminal state but before its engine
    // on_error callback acquires plugin_mutex. Used to deterministically prove
    // that a fresh same-handle request cannot be poisoned by the old callback.
    std::function<void(ParameterDiscoveryJob*)>
        parameter_discovery_on_error_before_lock_for_test;
#endif

    // Small, typed lifecycle terminals whose normal authoritative delivery
    // could not be completed. Errors coalesce per node; distinct-handle
    // invalidations retain their ordered replacement chain. The channel is
    // independent of evt_queue pressure and bounded by the normal event-count
    // ceiling without retaining processor ownership or catalog payloads.
    struct DeferredPluginParamFailure {
        std::string node_id;
        // Identity token only: retaining a failure must not retain/destroy the
        // hosted processor on the control thread or poll thread.
        std::weak_ptr<HostedPlugin> plugin;
        // False only for the pre-identity cache-miss terminal. Those failures
        // cannot be reclaimed merely because the cache has no node—the absence
        // is exactly what they report.
        bool identity_scoped{true};
        // Invalidation dominates other terminals for the node lifecycle and
        // must survive until the frontend discards the old catalog identity.
        bool invalidation{};
        Event event;
        std::size_t preceding_events{};
    };
    std::deque<DeferredPluginParamFailure> deferred_plugin_param_failures;

    // --- WIN-11: dedicated non-droppable apply-result channel (spec A3) -----
    // Deliberately independent of evt_queue, queued_event_bytes, and the
    // replaceable-event limits: push_event can reject even authoritative
    // events when no replaceable entry can be evicted, and a lost apply
    // completion would leave the Rust waiter blocked forever with no way to
    // decide whether persistence is authorized. Exactly one small result is
    // pushed per accepted apply command; Rust's event pump drains every
    // result each cycle.
    std::mutex apply_result_mutex;
    std::deque<ApplyResult> apply_result_queue;

    // In-flight apply transactions, tracked from acceptance until completion
    // so the exception boundary in the control loop and engine shutdown can
    // produce exactly-one terminal result per still-pending request (spec
    // A7.8/A7.9). complete_apply_once removes the entry; shutdown swaps the
    // registry empty and fails every survivor.
    std::mutex in_flight_applies_mutex;
    std::vector<std::shared_ptr<ApplyTransaction>> in_flight_applies;
    // Fixed-capacity, allocation-free cancellation ledgers protected by
    // in_flight_applies_mutex. A timeout can arrive after Rust enqueues an
    // apply but before the control thread registers its transaction; the
    // pre-registration ledger lets that timeout claim cancellation without
    // making the 30-second watchdog unbounded. Terminal IDs remain remembered
    // after their result is polled so a timeout blocked on Rust coordination
    // still learns that publication/completion won.
    static constexpr std::size_t kApplyCancellationLedgerCapacity =
        safety_limits::kQueuedCommands * 2;
    std::array<std::uint64_t, kApplyCancellationLedgerCapacity>
        pre_registration_cancelled_apply_ids{};
    std::size_t pre_registration_cancelled_apply_count{};
    std::array<std::uint64_t, kApplyCancellationLedgerCapacity>
        terminal_apply_ids{};
    std::size_t terminal_apply_count{};

    // Retained for the engine lifetime and drained at 30 Hz on the control
    // tick (publish_telemetry pops until empty, keeping the last record; full
    // is drop-new on the audio callback). Sized so even a ~1.4 s control-tick
    // stall at 375 Hz pushes (~12 records/interval) is bridged by the
    // telemetry FIFO and an ~185 ms stall by the IOMeter FIFO — far above
    // steady-state need (see AudioEngineTelemetry.cpp publish_telemetry).
    TelemetryFIFO<512> telemetry_fifo;
    IOMeterFIFO<64> io_meter_fifo;
    // Reused JSON scratch buffers for the 30 Hz control-tick serializers
    // (control thread only — publish_telemetry runs only on the 33 ms control
    // tick, no locking needed). Avoiding a fresh DynamicObject DOM + JSON tree
    // walk per tick removes ~20+ allocations per telemetry tick and the
    // per-frame 2x64-object meter DOM.
    std::string telemetry_json_scratch;
    std::string io_meter_json_scratch;
    // Last emitted IO-meter frame (control thread only), used to skip
    // unchanged frames on the control tick — the frontend holds the last
    // frame between events and meter decay is animation-side. A
    // layout_generation change always emits (the TS store uses it to detect
    // session restarts and reset its levels).
    IOMeterRecord last_io_record{};
    bool have_last_io_record{false};
    std::atomic<double>& input_gain;
    std::atomic<double>& output_gain;
    AudioEngineCallback audio_callback;
    juce::AudioDeviceManager device_manager;
    // Serializes callback registration with standalone raw-pointer
    // publication.  The guard is held from synchronous removal through the
    // owner/raw swap so an asynchronous device open cannot add the callback in
    // the middle of that lifetime transition.
    std::mutex audio_callback_mutex;
    std::atomic<bool> audio_callback_registered{false};
    std::atomic<bool> device_switch_in_progress{false};
    // Raised only on the control thread, before the work is posted, and dropped
    // by the message thread when it is finished. publish_telemetry runs on the
    // control thread too, so work it does not see cannot start during its tick.
    // An apply counts until complete_apply_once, across every graph-build step;
    // a recovery open counts until its session is finalized or given up.
    std::atomic<int> applies_in_flight{0};
    std::atomic<int> recovery_opens_in_flight{0};
    std::atomic<bool> device_list_changed{false};
    // Latest-wins coalescing for asynchronous capability probes. Rapid picker
    // remounts or catalog refreshes must never queue multiple driver instances.
    std::atomic<std::uint64_t> probe_request_generation{0};
    std::vector<juce::AudioIODeviceType*> observed_device_types;
    // Guards what the message thread shares with publish_telemetry beyond
    // atomics: every reconnect_* field, voicemeeter_resume_callback_baseline,
    // and writes to current_device_layout. Always the innermost lock: it is
    // taken after session_generation_mutex and never held across a driver call,
    // an event, or a post. No audio callback takes it.
    std::mutex reconnect_mutex;
    // Immutable callback-slot compilation authority for the currently open
    // session. Updated only while session_ready is false, and only by the
    // message thread through set_current_device_layout(), so that thread may
    // read it without the lock.
    DeviceIoLayout current_device_layout;
    bool device_manager_initialised{false};
    // Last format for which the graph was fully prepared and unmuted. The
    // callback's format atomics are cleared by audioDeviceStopped(), so they
    // cannot be used to detect a driver-initiated sample-rate/block change.
    std::atomic<double> operational_sample_rate{0.0};
    std::atomic<int> operational_buffer_size{0};
    // Structured identity of the ONE open logical session (spec section 4.1
    // item 4). backend == DeviceBackend::unknown means no session. There is
    // exactly one logical session regardless of backend: ASIO registers the
    // single audio_callback with the device manager; endpoint-pair backends
    // (WASAPI flavors/DirectSound) own one full-duplex JUCE device inside
    // split_session that drives audio_callback directly, ASIO-style, so the
    // device_manager stays ASIO-only.
    // Message thread only.
    DeviceOpenParams active_device_identity;
    // The channels that the last applied ASIO request was made for, see
    // open_asio_layout(). Graph edits and reconnects leave it alone. Message
    // thread only.
    std::string accepted_asio_layout;
    DeviceOpenParams reconnect_device_identity;
    // Control thread only: this tick's copy of reconnect_device_identity. A
    // member so that its strings keep their storage between ticks.
    DeviceOpenParams telemetry_identity;
    bool reconnect_armed{};
    std::size_t reconnect_backoff_index{};
    std::chrono::steady_clock::time_point reconnect_at{};
    std::chrono::steady_clock::time_point reconnect_stable_since{};
    std::chrono::steady_clock::time_point reconnect_resume_finalize_at{};
    std::uint64_t reconnect_callback_start_generation{};
    // AudioEngineCallback::live_count() when a loss was last reported.
    std::uint64_t reconnect_reported_live_count{};
    // V17: optional VoiceMeeter Remote observability pushed from the Rust
    // worker. `Option.sr == 0`, a failed login, or a failed parameter read all
    // mean the VoiceMeeter engine is stopped/restarting. The Insert ASIO driver
    // keeps invoking its callback in that state, so callback liveness cannot
    // detect it and this external observation is the only authority. True mutes
    // the session and holds the exact identity; a reopen deliberately waits for
    // a live engine instead of retrying on the backoff clock. False when Remote
    // is unavailable, which keeps the generic watchdog as the only authority.
    std::atomic<bool> voicemeeter_engine_blocked{false};
    // Control-thread mirror of the flag above, used to detect the moment the
    // engine comes back. Any reconnect deadline set before the block is stale by
    // however long the engine was down, so it must not authorize an instant
    // reopen that races VoiceMeeter's own startup.
    bool voicemeeter_block_active{};
    // Callback count sampled when the engine came back. VoiceMeeter can report a
    // live engine while its Insert stream is already dead, and the device still
    // answers isPlaying() == true with no audioDeviceStopped(). Resuming on that
    // evidence publishes a Running session that passes no audio, so the resume
    // path additionally requires the callback count to advance past this sample.
    std::uint64_t voicemeeter_resume_callback_baseline{};
    // Whether the VoiceMeeter engine armed the current reconnect. Stopping that
    // engine does not necessarily stop and restart the Insert ASIO callback, so
    // recovery cannot require a new callback start generation the way a
    // driver-initiated stop can.
    bool reconnect_cause_voicemeeter{};
    // Endpoint-pair session ownership (message thread only). Null unless the
    // active session is a WASAPI/DirectSound endpoint pair. This is not a
    // second logical session — it is the endpoint-pair backend's device handle
    // for the one active session: one full-duplex JUCE device that drives
    // audio_callback directly (ASIO-style). Only an explicitly selected
    // independent route puts a bridge between the two endpoints. The control
    // thread reads it only through split_session.sample().
    SplitSessionSlot split_session;
    // Message thread only. The open succeeded but "Running" has not been
    // published, because the input has not delivered audio yet.
    bool split_open_state_pending{};
    std::unique_ptr<PendingInputCheck> pending_input_check;
    MessageTimer input_check_timer{
        [this] { service_input_check(std::chrono::steady_clock::now()); }};

    // --- Optional headphone copy of the main output (HeadphoneMonitor.h) ------
    // Raised on the control thread by every command 28; the newest one wins.
    std::atomic<std::uint64_t> headphone_request_generation{0};
    // Raising it silences the running monitor at once and for good, without
    // waiting for the message thread to close it.
    std::atomic<std::uint64_t> headphone_stop_epoch{0};
    // Always an innermost lock. No audio thread takes it.
    std::mutex headphone_state_mutex;
    HeadphoneMonitorState headphone_state;
    // Control thread only: the last event sent.
    HeadphoneMonitorState headphone_state_sent;
    std::chrono::steady_clock::time_point headphone_state_sent_at{};
    // Message thread only, from here on. Declared after audio_callback, so that
    // no monitor outlives it.
    std::unique_ptr<HeadphoneMonitor> headphone_monitor;
    HeadphoneMonitorRequest headphone_request;
    // What headphone_monitor was opened for. Valid only together with it.
    HeadphoneMainStream headphone_main;
    // Closed, but possibly still in use by a suspended main callback.
    std::vector<std::unique_ptr<HeadphoneMonitor>> retired_headphone_monitors;
    MessageTimer headphone_timer{
        [this] { service_headphone_monitor(HeadphoneMonitor::now_us()); }};

    // --- Legacy WASAPI-exclusive cadence qualification compatibility ----------
    // Production capability/apply/startup paths bypass this state under the
    // advisory, user-authoritative policy. It remains process-local and is
    // retained temporarily for compatibility and deterministic tests. The outer key
    // is catalog_id (which already encodes backend + endpoint pair +
    // container), so the effective verdict key is endpoint pair + rate +
    // buffer size. The mutex guards the map against the control thread's
    // apply-time gate check while probe results are produced on the message
    // thread. endpoint_topology_generation is bumped by
    // audioDeviceListChanged(); entries from older generations are invalid
    // (catalog rescans deliberately do NOT invalidate the empirical cache).
    std::mutex exclusive_cadence_cache_mutex;
    std::unordered_map<std::string, ExclusiveCadenceDeviceCache>
        exclusive_cadence_cache;
    // Reclaims outer-map nodes whose topology_generation predates the current
    // endpoint topology. Called from audioDeviceListChanged() immediately
    // after the generation bump, on the thread that bumped it (never the audio
    // callback thread); the cache mutex protects against the message-thread
    // probe writers, whose result_sink drops stale-topology results before
    // touching the map. Mirrors the per-access clear-on-access semantics and
    // additionally frees the map node itself.
    void prune_stale_cadence_cache_entries();
    // Message-thread owner. The asynchronous capability probe; null unless a
    // qualification job is in flight. Its completion defers this reset to a
    // later message-thread task so the job is never deleted from inside its
    // own timerCallback().
    std::unique_ptr<ExclusiveCadenceProbeJob> exclusive_cadence_probe_job;
    // Message-thread owner for one result-bearing apply qualification. The
    // pending context retains the original session snapshot across the
    // asynchronous probe so rollback remains transactional.
    std::shared_ptr<PendingExclusiveCadenceApply>
        pending_exclusive_cadence_apply;
    std::atomic<std::uint64_t> endpoint_topology_generation{1};
    // Runtime cadence observation of the ACTIVE WASAPI-exclusive production
    // session (control thread only, owned by publish_telemetry). It is advisory:
    // it never gates session health, initiates recovery, or changes settings.
    ExclusiveCadenceHealthState exclusive_cadence_health;
    ExclusiveInstabilityWarningState exclusive_instability_warning;
    // Repeated input interruptions on an independent route (control thread
    // only). Advisory, under the same policy as the exclusive warning above.
    RouteInstabilityMonitor route_instability;

    // --- General device catalog state ---------------------------------------
    // Process-local monotonic catalog revision (spec section 3.2): bumped by
    // the control thread on every enumerate command; a capability probe
    // stamps the catalog revision it was taken against, so a rescan
    // invalidates it (V27). Atomic: written on the control thread, read on
    // the control and message threads.
    std::atomic<std::uint64_t> catalog_revision{0};

    juce::AudioPluginFormatManager plugin_format_manager;
    std::mutex plugin_factory_mutex;
    std::mutex plugin_mutex;
    PluginHandle active_plugin;
    juce::String active_plugin_path;
    std::unordered_map<std::string, PluginCacheEntry> plugin_cache;
    // In-flight cooperative parameter discovery jobs (Phase 7 async pipeline),
    // keyed by node id. Guarded by plugin_mutex: the control thread creates
    // and cancels entries, the message thread removes them at job end. A stale
    // job (its exact node_id + PluginHandle no longer current) suppresses its
    // own result on the next pumped slice, so plugin replacement/reload and
    // engine shutdown need no cross-thread job teardown.
    std::unordered_map<std::string, std::shared_ptr<ParameterDiscoveryJob>>
        param_discovery_jobs;
    std::shared_ptr<MessageThreadWorkQueue> plugin_work_queue;
    std::shared_ptr<ParameterDiscoveryScheduler> param_discovery_scheduler;
    std::shared_ptr<ParameterMetadataWorker> param_metadata_worker;
    std::unordered_map<std::string, EditorEntry> editor_windows;
    MidiDeviceRegistry midi_registry;
    MidiControlEngine midi_control;
    // Bounded retry queue for editor closes that could not be posted to the
    // message thread (MessageManager unavailable, or callAsync failed). A
    // JUCE editor must never be destroyed off the message thread, so the
    // EditorEntry is retained — but NOT forever: the 33 ms control tick
    // retries the post once the pump recovers, and gives up after ~30 failed
    // ticks (≈1 s).
    //
    // Threading: written ONLY from the control thread (close_plugin_editor's
    // enqueue branches — mm == nullptr and a failed post — are unreachable
    // from the message thread, where every other caller takes the inline
    // close_now branch) and read ONLY by retry_pending_editor_closes() on the
    // control tick, so no mutex is required.
    struct PendingEditorClose {
        std::string key;
        PluginHandle plugin;
        int failed_attempts{};
    };
    std::vector<PendingEditorClose> pending_editor_closes;
    std::unique_ptr<GraphSnapshot> active_graph;
    // The plug-ins last sent as EVENT_PLUGIN_FAULTS, each with the instance
    // that failed, so a reloaded plug-in that fails again is a new fault. The
    // pointer is only ever compared. Guarded by plugin_mutex.
    struct ReportedPluginFault {
        juce::String node_id;
        const juce::AudioPluginInstance* instance{};
        std::uint64_t serial{};
    };
    std::vector<ReportedPluginFault> reported_plugin_faults;
    std::uint64_t last_plugin_fault_serial{};
    // reload_plugin() raises NodeState::failed to keep the callback out of a
    // healthy slot while it replaces the plug-in there. That slot has not
    // failed. Guarded by plugin_mutex.
    juce::String parked_plugin_node;
    // The latest live bypass and mute switch of each node. An apply works from
    // a graph copied before it was accepted, so a switch made while that graph
    // is being built is written into it when it is published. Guarded by
    // plugin_mutex. Accepting an apply allocates a new session generation on
    // the control thread, which is also where every switch is made, so an
    // equal generation means the switch is newer than that apply.
    struct RuntimeSwitch {
        std::string node_id;
        juce::String path;
        MidiRuntimeAction action{MidiRuntimeAction::Bypass};
        bool value{};
        std::uint64_t session_generation{};
    };
    std::vector<RuntimeSwitch> runtime_switches;
    // The highest request_id of any SET_NODE_RUNTIME_CONTROL handled so far,
    // including rejected ones. Control thread only.
    std::uint64_t runtime_control_request{0};
    std::vector<RetiredGraph> retired_graphs;
    // Message-thread owner for the current graph-build continuation. Queued
    // callbacks retain the same job until their turn is delivered.
    std::shared_ptr<GraphBuildJob> active_graph_build_job;
    std::uint64_t next_graph_generation{1};
    bool last_graph_apply_succeeded{false};
    bool last_graph_apply_superseded{false};
    std::string last_graph_error_code;
    std::string last_graph_error_message;
    bool preserve_existing_plugin_instances_for_apply{false};
    int last_latency_samples{0};
    int last_total_latency_samples{-1};
    std::unordered_map<std::string, int> last_plugin_latency_samples;
    std::atomic<bool> latency_dirty{true};
    std::atomic<bool> param_poll_pending{false};
    std::size_t param_poll_plugin_cursor{};

    Impl(std::atomic<double>& input_gain_ref, std::atomic<double>& output_gain_ref);

    ~Impl();

    bool push_event(Event ev);
    // evt_mutex must already be held.
    bool push_event_locked(Event ev);

    // Atomically queues capabilities followed by the matching parameter
    // catalog. Neither event is inserted unless both fit, so queue pressure
    // cannot self-starve a retry with duplicate capabilities. PayloadTooLarge
    // is permanent; QueuePressure may be retried after the consumer drains.
    AuthoritativeBatchResult push_authoritative_event_pair(
        Event first, Event second, const std::string& node_id,
        const PluginHandle& plugin);
    // General all-or-nothing authoritative insertion used by metadata delta
    // + settlement batches. Events retain input order; queue pressure can
    // evict replaceable telemetry only and never inserts a partial batch.
    AuthoritativeBatchResult push_authoritative_event_batch(
        std::vector<Event> events, const std::string& node_id,
        const PluginHandle& plugin);
    // Queues an invalidation or retains it in the bounded terminal lane when
    // the main queue is full. Same-handle retries update in place; distinct
    // identities retain FIFO order so rapid replacements cannot leave an
    // intermediate catalog installed. Invalidation dominates deferred errors
    // for the node.
    bool push_plugin_param_invalidation(Event invalidation,
                                        const std::string& node_id,
                                        const PluginHandle& stale_plugin);

    // Guaranteed-small fallback for typed kind-23 terminal errors. Same-node
    // failures coalesce; a newer hosted identity supersedes the obsolete
    // failure and receives a fresh FIFO barrier. Invalidation entries share
    // the lane but are admitted only by push_plugin_param_invalidation. The
    // caller must hold plugin_mutex, preserving plugin_mutex -> evt_mutex.
    bool defer_plugin_param_failure(std::string node_id,
                                    PluginHandle plugin,
                                    Event failure);

    // Removes only the deferred terminal failure belonging to this exact
    // hosted identity. Callers hold plugin_mutex, preserving plugin -> event
    // lock order. Used after a successful params pair, invalidation, or
    // completed replacement makes an older failure obsolete.
    void erase_deferred_plugin_param_failure(const std::string& node_id,
                                             const PluginHandle& plugin);

    // --- WIN-11 apply-result channel (spec A3/A6) ---------------------------
    // Enqueues one terminal apply result. Never silently drops: the queue has
    // no size bound and no replaceable-entry eviction (spec A3 contract).
    void push_apply_result(ApplyResult result) noexcept;

    // Pops the oldest pending result. Non-blocking; false when empty.
    bool poll_apply_result(ApplyResult& out) noexcept;

    // Registers an accepted apply transaction so shutdown/exception boundaries
    // can complete it. Returns true when a timeout claimed this request before
    // registration; the caller must complete it as cancelled before doing work.
    bool register_in_flight_apply(
        const std::shared_ptr<ApplyTransaction>& transaction);

    // The single exactly-once completion point (spec A6): compare/exchanges
    // transaction->completed, stamps request_id/session_generation from the
    // transaction, removes it from the in-flight registry, and pushes the
    // result. Duplicate attempts are logged and ignored, never enqueued.
    void complete_apply_once(
        const std::shared_ptr<ApplyTransaction>& transaction,
        ApplyResult result) noexcept;

    // Message thread. Completes a transaction whose native work threw, and
    // closes the session it left half replaced. Does nothing without one.
    void complete_apply_after_exception(
        const std::shared_ptr<ApplyTransaction>& transaction,
        const char* what) noexcept;

    // Completes a transaction that a newer generation replaced. It must not
    // touch the session: the newer one owns the final state.
    void complete_apply_superseded(
        const std::shared_ptr<ApplyTransaction>& transaction);

    // Completes a still-pending transaction by request ID. Used by exception
    // boundaries that do not hold the shared_ptr directly (control-loop catch).
    // No-op when the request already completed or was never registered.
    void complete_in_flight_apply(std::uint64_t request_id,
                                  ApplyResult result) noexcept;

    // Thread-safe timeout cancellation handshake. The tri-state result keeps
    // publication/terminal wins distinct from a claimed cancellation.
    ApplyCancellationOutcome request_apply_cancellation(
        std::uint64_t request_id) noexcept;

    // Message thread, engine teardown: fails every still-in-flight apply
    // exactly once with failed/apply_cancelled before owners are destroyed,
    // so no accepted request can silently disappear at shutdown (spec A7.9).
    void cancel_in_flight_applies_on_shutdown() noexcept;

    // --- WIN-11 reconnect-target transaction rules (spec A9) ----------------
    // Commits the active identity as the reconnect watchdog target and resets
    // the scheduler to a healthy, unarmed baseline. Called only at transaction
    // success (candidate committed) and after a successful rollback (restored
    // old session is a freshly reopened healthy session).
    void commit_reconnect_target(const DeviceOpenParams& active_identity) noexcept;

    // Clears the reconnect identity and scheduler state: failure with no
    // active session or a failed rollback leaves nothing the watchdog may
    // retry.
    void clear_reconnect_target() noexcept;

    // --- Ownership of the device between threads ----------------------------
    DeviceWorkToken begin_device_work(std::atomic<int>& counter);
    bool apply_in_flight() const noexcept {
        return applies_in_flight.load(std::memory_order_acquire) > 0;
    }
    // A recovery open is running, or its session is not finalized yet.
    bool device_switch_busy() const noexcept {
        return device_switch_in_progress.load(std::memory_order_acquire) ||
               recovery_opens_in_flight.load(std::memory_order_acquire) > 0;
    }

    // For the device of device_manager. After a driver reset that failed to open
    // the driver again, JUCE's ASIO device is closed but still says that it
    // plays. Without a device, stopped_called() tells whether one was closed.
    static bool manager_device_playing(juce::AudioIODevice* device) {
        return device == nullptr || (device->isOpen() && device->isPlaying());
    }
    // Message thread. Unmutes only when no newer apply, open, or close has been
    // accepted and the stream the graph was prepared for is still running.
    bool make_session_live_if_current(std::uint64_t expected_generation,
                                      std::uint64_t start_generation);

    void drain_retired_graphs(bool force = false);

    void shutdown_owners_on_message_thread();

    void control_loop();

    void handle_command(const Command& c);

    void handle_set_gain(const std::string& payload);

    // Exact-type lookup over device_manager.getAvailableDeviceTypes():
    // matches ONLY the five supported JUCE type names (spec section 3.1);
    // unknown types (e.g. Kernel Streaming) are never returned.
    juce::AudioIODeviceType* device_type_for_backend(DeviceBackend backend);
    void audioDeviceListChanged() override;

    // Builds the structured catalog over all five backends and emits
    // EVENT_DEVICE_CATALOG with a fresh process-local catalog revision.
    // Never instantiates an ASIO driver (lazy probing, spec section 3.2).
    // Control-thread entry marshals the build to the message thread so every
    // JUCE type scan stays on one thread (COM affinity + no cross-thread
    // mutation of JUCE's scanned device lists).
    void enumerate_devices();
    void enumerate_devices_on_message_thread(std::uint64_t revision);

    // CMD_PROBE_DEVICE: payload is a full DeviceDescriptor JSON. Instantiates
    // only the requested descriptor (message thread, SEH-guarded) and emits
    // EVENT_DEVICE_CAPABILITIES. Response is always asynchronous. WASAPI-
    // Legacy helper for the retired empirical cadence qualification job.
    // Production descriptors publish driver-advertised capabilities directly;
    // no buffer is delayed, qualified, or filtered by cadence.
    void probe_device(const std::string& payload);
    void probe_device_on_message_thread(const DeviceDescriptor& descriptor,
                                        std::uint64_t request_generation);

    // Removes buffer sizes the exclusive cadence cache has empirically
    // disqualified (unsafe_under_delivery / unsafe_over_delivery /
    // unsupported_format at ANY tested rate) from the flat capability arrays.
    // No-op for uncached descriptors and stale topology generations; unknown
    // or untested sizes remain advertised (apply-time qualification is still
    // mandatory for their exact pair).
    // Message thread. Starts the asynchronous empirical cadence qualification
    // job for a WASAPI-exclusive duplex descriptor, or publishes the complete
    // driver-advertised capabilities immediately when nothing needs probing
    // (no unseen/stale suspect candidates, or a PatchTray session is running).
    // The capabilities event is delayed until the job completes or reaches
    // its hard budget.
    void start_exclusive_cadence_probe_or_publish(
        const DeviceDescriptor& descriptor,
        const AudioDeviceCapabilities& capabilities, std::uint64_t revision,
        std::uint64_t request_generation, juce::AudioIODeviceType* type,
        const juce::String& capture_token, const juce::String& render_token);

    // Full Phase 2 session payload: { device, capability_revision, graph }.
    // Device/layout/format/graph publication is one generation-aware
    // quiesce/open/compile/register transaction with rollback.
    //
    // WIN-11: `request_id` is the exact Command::id supplied by Rust and
    // correlates the terminal ApplyResult. Every accepted request completes
    // exactly once through the shared ApplyTransaction; validation failures
    // complete before the message-thread post, transactional failures complete
    // only after rollback finishes.
    void apply_audio_session(std::uint64_t request_id,
                             const std::string& payload,
                             std::uint32_t max_plugin_nodes);

    // The transaction shared_ptr (not a bare request ID) is passed so the
    // message-thread lambda owns the exactly-once completion guard directly
    // and keeps the transaction alive even if the registry entry is removed
    // by a concurrent shutdown cancellation.
    void apply_audio_session_on_message_thread(
        std::shared_ptr<ApplyTransaction> transaction,
        DeviceOpenParams params,
        std::string graph_json,
        std::uint32_t max_plugin_nodes,
        bool preserve_plugin_instances,
        std::uint64_t generation,
        std::shared_ptr<ApplySessionSnapshot> snapshot = {},
        ApplyScope scope = ApplyScope::unspecified);

    // Prepares a graph edit. Afterwards neither `params` nor the session to go
    // back to asks a playing device for a format it does not run at. Returns why
    // the edit cannot be applied, or nothing.
    std::string keep_format_for_graph_edit(ApplySessionSnapshot& snapshot,
                                           DeviceOpenParams& params);

    // A fingerprint of the open ASIO driver's channels. Empty without a driver
    // that can be read.
    std::string open_asio_layout();
    // Why a graph edit cannot use the open driver's channels, or nothing.
    std::string asio_layout_problem(const std::string& driver_name);

    // Second half of an apply that had to open a device.
    void continue_apply_after_open(ApplyWork work, DeviceOpenOutcome opened);
    void start_apply_graph(ApplyWork work, bool layout_unchanged);

    // Reopens the session that a failed apply replaced and describes the result
    // in `result`. With nothing to restore, leaves no device open.
    void restore_previous_session(const ApplyTransaction& transaction,
                                  const ApplySessionSnapshot& snapshot,
                                  ApplyResult& result);

    // Unmutes a session that was only muted, never closed. Returns false when
    // its stream has stopped, or was interrupted without automatic reconnect;
    // the reconnect watchdog then reports or recovers it.
    bool resume_open_session(std::uint64_t expected_generation);

    // Both on the message thread, for an apply that holds the watchdog off.
    // Whether the open device has to be opened again before it can play. A route
    // still waiting for its first input is new, not lost.
    bool open_stream_lost();
    // Whether the open session may play again although its apply was cancelled or
    // has failed. Without automatic reconnect only the very stream that was live
    // may: anything else would start audio that the user did not confirm.
    bool unconfirmed_resume_allowed();

    void finish_audio_session_graph_apply(
        std::shared_ptr<ApplyTransaction> transaction,
        std::shared_ptr<ApplySessionSnapshot> snapshot,
        DeviceOpenParams params, std::uint64_t generation,
        bool layout_unchanged, bool runtime_format_changed,
        double new_rate, int new_block, std::string asio_layout,
        GraphApplyOutcome outcome);

    void begin_exclusive_cadence_apply_qualification(
        std::shared_ptr<ApplyTransaction> transaction,
        std::shared_ptr<ApplySessionSnapshot> snapshot,
        DeviceOpenParams params, std::string graph_json,
        std::uint32_t max_plugin_nodes, bool preserve_plugin_instances,
        std::uint64_t generation,
        ExclusiveCadenceQualificationKey qualification_key,
        ExclusiveCadenceProbeTarget target,
        std::uint32_t default_buffer_size_samples,
        std::optional<CadenceControlBaseline> cached_control);

    void finish_exclusive_cadence_apply_qualification(
        const std::shared_ptr<PendingExclusiveCadenceApply>& pending,
        CadenceQualificationDecision decision);

    void fail_apply_with_rollback_on_message_thread(
        const std::shared_ptr<ApplyTransaction>& transaction,
        const std::shared_ptr<ApplySessionSnapshot>& snapshot,
        const DeviceOpenParams& candidate, std::string error_code,
        std::string error_message, bool publish_device_state = true);

    void rebuild_current_device_layout();
    void set_current_device_layout(DeviceIoLayout next);

    struct StreamFormat {
        double sample_rate{};
        int block_size{};
    };
    // False when the plug-in is ready for this format, and also when it has
    // already failed at exactly this one. Requires plugin_mutex.
    static bool needs_preparing(const HostedPlugin& plugin,
                                StreamFormat format) noexcept;
    // Prepares one instance in place if needs_preparing(). A failure suspends it,
    // marks its nodes in the active graph and reports V34. Message thread, muted
    // session, plugin_mutex held.
    void prepare_plugin_locked(const PluginHandle& handle, StreamFormat format);
    void reprepare_graph_in_place(double sample_rate, int block_size);

    bool operational_format_changed(double sample_rate,
                                    int block_size) const noexcept;

    void remember_operational_format(double sample_rate,
                                     int block_size) noexcept;

    void emit_format_change_notice(double sample_rate,
                                   int block_size,
                                   std::uint64_t generation);

    // Recovery preserves the exact backend/device identity and absolute channel
    // bindings, but deliberately does not force the stale configured format:
    // an external driver rate/block change is the event being recovered from.
    // An explicitly selected rate and buffer size are carried along as
    // preferences, which only split backends ask the device for. An ASIO driver
    // owns both for every client (VoiceMeeter's Insert follows the VoiceMeeter
    // engine), so ASIO keeps adopting the live format and only notices when that
    // is the selected one.
    static DeviceOpenParams recovery_open_params(
        DeviceOpenParams params) noexcept;

    // Records what a recovery open did with the preferred rate and buffer size,
    // each on its own. A value the device runs at becomes the strict configured
    // value again, so re-applying the same settings does not reopen the device.
    // Otherwise the preference stays for the next attempt, and re-applying the
    // settings does reopen. Returns false when a preference was not used.
    static bool settle_preferred_format(DeviceOpenParams& params,
                                        double actual_rate,
                                        int actual_block) noexcept;

    // The opposite: a selected value that the device does not run at becomes a
    // preference, so that opening with `params` does not ask for it. Zeros stand
    // for a device that is not running.
    static void hold_selected_format(DeviceOpenParams& params,
                                     double actual_rate,
                                     int actual_block) noexcept;

    // Fire-and-forget reconnect path: bumps the session generation and marshals
    // the exact saved identity to the message thread with stale-lambda suppression.
    // Does nothing while an apply owns the device.
    void post_device_open(DeviceOpenParams params);

    void finalize_reconnect_open_on_message_thread(
        std::uint64_t expected_generation);

    // Fast path for drivers (notably VoiceMeeter ASIO) that stop and restart
    // their existing callback object during an external format change. The
    // graph remains muted until its plugins are prepared for the new format.
    void post_callback_resume_finalize();

    void finalize_callback_resume_on_message_thread(
        std::uint64_t expected_generation,
        std::uint64_t expected_callback_start_generation);

    // Pure scheduling half of reconnect recovery. A relapse during the
    // ten-second stability window starts again at the shortest backoff rather
    // than inheriting the previous attempt's longer delay. A device-list change
    // may request one immediate exact-identity retry when no session is open;
    // failure resumes the normal backoff rather than polling continuously.
    // The caller holds reconnect_mutex.
    bool update_reconnect_schedule(
        bool session_healthy,
        std::chrono::steady_clock::time_point now,
        bool retry_now = false);

    // WIN-11: returns a structured DeviceOpenOutcome — the authoritative
    // evidence that the requested open succeeded (audio_callback_registered
    // alone cannot distinguish a newly opened candidate from an old or
    // restored callback). `request_id` (0 for recovery and other non-apply
    // callers) is included in diagnostic logs; the open functions never publish
    // the terminal ApplyResult — the outer session transaction owns completion
    // ordering. preferred_sample_rate and preferred_buffer_size are used only
    // when it is 0: a rollback must restore the format the graph is still
    // prepared for.
    DeviceOpenOutcome open_device_on_message_thread(
        const DeviceOpenParams& params, std::uint64_t request_id = 0);

    // Split-backend half of open_device_on_message_thread: revalidates the
    // endpoint identity against a fresh scan, resolves current JUCE creation
    // tokens, and opens the SplitDuplexSession — ONE full-duplex JUCE device
    // (both endpoints) driving the ONE engine callback. WASAPI-exclusive
    // sub-default buffer requests are empirically cadence-gated before the
    // production open and never silently coerced.
    DeviceOpenOutcome open_split_on_message_thread(
        DeviceOpenParams params, std::uint64_t request_id = 0);

    DeviceOpenOutcome report_split_open_failure(
        const DeviceOpenParams& params, std::uint64_t request_id,
        const char* code, const juce::String& message, bool recoverable = false);

    // Publishes "Running" for the open split session, once per open.
    void publish_split_open_state();

    // --- Proof that an independent input delivers audio ---------------------
    // Calls `resume` with the final outcome of an open: at once when there is
    // nothing to wait for, otherwise from a message-thread timer, so that a
    // silent device never blocks that thread. The session stays muted meanwhile.
    // `transaction` is null for recovery opens.
    void resume_after_input_check(
        DeviceOpenOutcome opened, const DeviceOpenParams& params,
        std::uint64_t generation,
        const std::shared_ptr<ApplyTransaction>& transaction,
        std::function<void(DeviceOpenOutcome)> resume);
    // One timer tick. Ends the check when audio has arrived, the deadline has
    // passed, or its apply was cancelled or its generation replaced.
    void service_input_check(std::chrono::steady_clock::time_point now);
    void finish_input_check(DeviceOpenOutcome outcome);

    ResolvedSplitOpenTarget resolve_split_open_target(
        const DeviceOpenParams& params);

    // The Windows endpoints that a request is checked against, read afresh.
    EndpointScanResult scan_endpoints();
    // True when the route would play into the virtual cable that it records from.
    // Reads the endpoints and opens nothing.
    bool route_is_virtual_cable_loop(const DeviceOpenParams& params);
    // Goes with device_error_code::kVirtualCableLoop.
    static constexpr const char* kVirtualCableLoopMessage =
        "a virtual cable cannot be the input while PatchTray sends sound to it, "
        "because the sound would go round in a circle and howl";

    // --- Headphone monitor (AudioEngineHeadphones.cpp) ------------------------
    // Control thread. Parses and posts one command 28.
    void set_headphone_monitor(const std::string& payload);
    // Any thread.
    void silence_headphone_monitor() noexcept;
    // Control thread, once per tick. Sends event 30 when it is due.
    void publish_headphone_monitor(std::chrono::steady_clock::time_point now);
    // The rest runs on the message thread.
    void apply_headphone_request(const HeadphoneMonitorRequest& request,
                                 const std::string& problem,
                                 std::uint64_t generation, std::uint64_t epoch);
    void open_headphone_monitor(const HeadphoneMonitorRequest& request,
                                std::uint64_t epoch,
                                HeadphoneMonitorState& state);
    // Both read the open main stream that a request names, and return why it is
    // not usable or an empty string.
    std::string read_windows_headphone_main(
        const HeadphoneMonitorRequest& request, HeadphoneMainStream& stream);
    std::string read_asio_headphone_main(const std::string& driver_name,
                                         HeadphoneMainStream& stream);
    // Why a new monitor cannot start on this ASIO stream, or an empty string.
    std::string asio_headphone_start_problem(const std::string& driver_name,
                                             const HeadphoneMainStream& stream);
    // False once the ASIO driver no longer runs the stream that was opened. True
    // for a Windows route, whose tap reports every stop.
    bool headphone_main_unchanged(const HeadphoneMonitorRequest& request,
                                  const HeadphoneMainStream& stream);
    void describe_running_headphones(HeadphoneMonitorState& state);
    // Silences, detaches, and closes. Does nothing without a monitor.
    void close_headphone_monitor();
    // The same, and records why. Must run before the main device is replaced.
    void end_headphone_monitor(const char* status, std::string message);
    void service_headphone_monitor(std::uint64_t now);

    // Finds one active Windows Audio (shared) output by its exact endpoint ID in
    // a fresh scan. Fills in outcome, device_type, and render_token. Refuses the
    // playback end of the virtual cable that `main_input_id` records from; that ID
    // is empty when the main input is not a Windows endpoint.
    ResolvedSplitOpenTarget resolve_shared_render_endpoint(
        const std::string& endpoint_id, const std::string& main_input_id = {});

    // WIN-12 hardware-regression fix: the single source of truth for routing a
    // bounced automatic reconnect attempt. A recoverable failure during
    // params.reconnect_attempt is diagnostic EVENT_STATUS only — the original
    // interruption was already reported once, the exact identity is still held,
    // and the scheduler retries on its own backoff — so it must never publish a
    // fresh authoritative EVENT_DEVICE_STATE (a long endpoint scan can overshoot
    // its deadline and make a second retry immediately due, which otherwise
    // raises a duplicate device-state error). The ASIO open path already honored
    // this contract; the split open path now mirrors it through this helper.
    // Returns the failure outcome after pushing one diagnostic EVENT_STATUS, or
    // std::nullopt when the caller must publish the authoritative EVENT_DEVICE
    // STATE (manual apply/open errors and nonrecoverable errors stay visible).
    std::optional<DeviceOpenOutcome> emit_reconnect_diagnostic(
        const DeviceOpenParams& params, const char* code,
        const juce::String& message, bool recoverable);

    void close_device(bool emit_state = true);

    void close_device_on_message_thread(bool emit_state);

    void load_plugin(const juce::String& path);

    void unload_plugin();

    void get_plugin_state();

    void set_plugin_state(const std::string& base64_state);

    void open_plugin_editor(const juce::String& payload);

    void close_plugin_editor(const juce::String& node_id = {}, bool emit = true,
                             PluginHandle expected = {});

    // Control thread only (33 ms control tick). Retries posting pending editor
    // closes once the message pump recovers; drops a request when its editor is
    // already closed/replaced or after ~30 failed ticks (≈1 s). Never destroys
    // a JUCE editor off the message thread.
    void retry_pending_editor_closes();

    // Control thread only. Enqueues one editor close for retry, capped at 32
    // entries (full => log and give up); a duplicate {key, plugin} is a no-op.
    void enqueue_pending_editor_close(const std::string& key,
                                      const PluginHandle& plugin) noexcept;

    void close_editors_for_nodes(std::vector<EditorCloseRequest> requests);


    void reload_plugin(const juce::String& node_id,
                       bool run_inline_for_test = false);
    // Cancel stale parameter work, notify the frontend to discard metadata
    // for the old handle, then start discovery against the current handle.
    void refresh_plugin_params_after_replacement(
        const juce::String& node_id, const PluginHandle& replaced_plugin);
    bool publish_plugin_param_invalidation_locked(
        const juce::String& node_id, const PluginHandle& stale_plugin,
        const std::string& request_token = {});
    bool publish_plugin_param_invalidation(
        const juce::String& node_id, const PluginHandle& stale_plugin,
        const std::string& request_token = {});

    std::optional<juce::PluginDescription> live_plugin_description(const juce::String& path);
    PluginHandle create_plugin_instance(const juce::String& path,
                                        int num_inputs,
                                        int num_outputs,
                                        double sr,
                                        int bs,
                                        juce::String& error,
                                        const std::function<void()>& checkpoint = {});

    // Restores state only on a replacement that has not been published to the
    // audio callback. VST3 component state is applied while deactivated, then
    // the processor is prepared and reset for its current device contract.
    void restore_unpublished_plugin_state(const PluginHandle& plugin,
                                          const juce::MemoryBlock& state);

    // `max_plugin_nodes` is the entitlement decision made by the licensing
    // layer and revalidated here. It is deliberately required rather than
    // defaulted: a caller that cannot state a limit has not authorized a graph.
    void set_graph(
        const std::string& graph_json, std::uint32_t max_plugin_nodes,
        std::optional<std::uint64_t> expected_session_generation = std::nullopt);

    void set_graph_async(
        std::string graph_json, std::uint32_t max_plugin_nodes,
        std::uint64_t expected_session_generation,
        bool preserve_plugin_instances,
        std::shared_ptr<ApplyTransaction> transaction,
        std::function<void(GraphApplyOutcome)> completion,
        // The stream this graph will play on. Reused plug-ins are prepared for
        // it, so the caller must have muted the session.
        std::optional<StreamFormat> stream = std::nullopt);

    void set_graph_internal(
        const std::string& graph_json, std::uint32_t max_plugin_nodes,
        std::optional<std::uint64_t> expected_session_generation,
        const std::unordered_map<std::string, PluginCacheEntry>* prepared_plugins,
        GraphBuildJob* validation_target,
        GraphBuildJob* continuation_job);

    void get_graph();

    void publish_midi_catalog_and_states();

    void publish_midi_activity();

    void midi_panic(const std::string& payload);

    void get_plugin_params(const std::string& payload);

    void set_param(const std::string& payload);

    // `midi` is set for a write by a MIDI control. Without it the write comes
    // from the application, which gets an acknowledgement.
    void dispatch_param_value(const std::string& node_id,
                              std::uint32_t param_id, double value,
                              std::optional<MidiParameterWrite> midi = {});
    // Requires plugin_mutex. Stores a value that was just read from the
    // plug-in, on the message thread.
    void note_param_value_locked(HostedPlugin& plugin,
                                 ParamDescriptor& descriptor, double value);
    // Require plugin_mutex. Build the exact VST3 ParamID -> flattened JUCE
    // parameter mapping once when a catalog is committed.
    void refresh_parameter_processor_indices_locked(HostedPlugin& plugin);
    // Require plugin_mutex. Recompute one node after catalog publication, or
    // every cached node after the active graph changes.
    void refresh_closed_editor_parameter_indices_locked(
        const std::string& node_id, HostedPlugin& plugin) noexcept;
    void refresh_all_closed_editor_parameter_indices_locked() noexcept;

    void set_node_runtime_control(const std::string& payload);

    // Whether the application asked for a switch or a MIDI control made it.
    enum class RuntimeControlOrigin { Application, Midi };
    void apply_node_runtime_control(const std::string& node_id,
                                    MidiRuntimeAction action, bool value,
                                    RuntimeControlOrigin origin);
    // Sends event 28. Besides the switch it says who made it (`origin`), the
    // last application request handled by then (`after_request`), and whether
    // an apply accepted before the switch is still in progress
    // (`during_apply`). Control thread only, with plugin_mutex held.
    void emit_node_runtime_control(const std::string& node_id,
                                   MidiRuntimeAction action, bool value,
                                   RuntimeControlOrigin origin);
    // Require plugin_mutex.
    void remember_runtime_switch_locked(const std::string& node_id,
                                        const juce::String& path,
                                        MidiRuntimeAction action, bool value);
    void keep_runtime_switches_locked(
        GraphSnapshot& graph, std::uint64_t expected_session_generation) const;
    void service_runtime_control_resets();

    MidiControlTargetState resolve_midi_control_target(
        const CompiledMidiControlBinding& binding) override;
    void dispatch_midi_control_parameter(
        const CompiledMidiControlBinding& binding, double value) override;
    void dispatch_midi_control_step(const CompiledMidiControlBinding& binding,
                                    double value, double step) override;
    void dispatch_midi_runtime_control(
        const CompiledMidiControlBinding& binding, bool value) override;
    void emit_midi_control_event(std::uint32_t kind,
                                 std::string payload) override;

    void poll_plugin_parameters();

    // Control-thread sink for the Rust VoiceMeeter Remote worker's latest
    // observability (V17). Only the observability transition is sent.
    void set_voicemeeter_engine_state(const std::string& payload);

    void publish_telemetry();

    // Sends EVENT_PLUGIN_FAULTS when the set of failed plug-ins has changed.
    // The audio callback only raises NodeState::failed; this reads it from the
    // control tick. Takes plugin_mutex.
    void publish_plugin_faults() noexcept;

    void re_evaluate_latency();

#if PATCHTRAY_NATIVE_TESTS
    // Test-only seam (null in production builds; the member itself exists
    // only when PATCHTRAY_NATIVE_TESTS is defined). When set,
    // open_device_on_message_thread delegates to this hook instead of
    // touching real JUCE device types, COM endpoint scans, and drivers, so
    // the apply-transaction tests (WIN-11 spec A10) run without hardware.
    // The real path's authoritative state transitions — active_device_identity
    // and audio_callback_registered — are applied by the wrapper around the
    // hook's outcome, exactly as the production open applies them.
    std::function<DeviceOpenOutcome(const DeviceOpenParams&, std::uint64_t)>
        test_open_hook;
    // Replaces the Windows scan and the JUCE device type that
    // resolve_shared_render_endpoint() uses. Matching stays the real code.
    std::function<EndpointScanResult(juce::AudioIODeviceType*&)>
        test_render_scan_hook;
    // Replaces the Windows scan behind scan_endpoints(). Without it, a test that
    // sets test_open_hook scans nothing.
    std::function<EndpointScanResult()> test_endpoint_scan_hook;
    // Runs after candidate construction but immediately before the
    // generation/publication guard. This deterministically models a newer
    // control-thread apply arriving at the final commit boundary.
    std::function<void()> before_graph_publication_for_test;
    // Runs at the start of each heap-owned graph continuation quantum. Tests
    // use this to force cancellation/supersession at precise yield points.
    std::function<void(std::uint64_t, const char*)>
        graph_build_stage_for_test;
#endif
};

}  // namespace patchtray
