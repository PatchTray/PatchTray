#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "JsonUtils.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>
namespace patchtray {

using engine_detail::dbg_logf;

namespace {

// Appends a finite double as a JSON number with float32-exact precision:
// "%.9g" never rounds a value like 0.99999994 up to "1", which the frontend
// clip threshold relies on. Non-finite input is clamped to 0 (the frontend's
// meter store applies the same clamp); the telemetry path rejects non-finite
// values BEFORE formatting and throws instead (see publish_telemetry).
void append_json_number(std::string& out, double value) {
    if (!std::isfinite(value)) {
        value = 0.0;
    }
    char buf[64];
    const int n = std::snprintf(buf, sizeof(buf), "%.9g", value);
    if (n > 0 && static_cast<std::size_t>(n) < sizeof(buf)) {
        out.append(buf, static_cast<std::size_t>(n));
    } else {
        out += "0";  // unreachable for the bounded values we format
    }
}

// True when the populated meter sections of two frames are bit-identical.
// The producer bounds count by kDeviceChannelsPerDirection, so reading the
// first count entries of each array is safe.
bool io_meter_sections_equal(const IOMeterRecord& a, const IOMeterRecord& b) {
    if (a.input_count != b.input_count || a.output_count != b.output_count) {
        return false;
    }
    for (std::uint32_t i = 0; i < a.input_count; ++i) {
        const auto& x = a.inputs[i];
        const auto& y = b.inputs[i];
        if (x.channel != y.channel || x.peak != y.peak || x.rms != y.rms ||
            x.clipped != y.clipped) {
            return false;
        }
    }
    for (std::uint32_t i = 0; i < a.output_count; ++i) {
        const auto& x = a.outputs[i];
        const auto& y = b.outputs[i];
        if (x.channel != y.channel || x.peak != y.peak || x.rms != y.rms ||
            x.clipped != y.clipped) {
            return false;
        }
    }
    return true;
}

// Appends one {"channel":I,"peak":F,"rms":F,"clipped":B} object.
void append_io_meter_value(std::string& out, const IOMeterValue& value) {
    out += "{\"channel\":";
    out += std::to_string(value.channel);
    out += ",\"peak\":";
    append_json_number(out, static_cast<double>(value.peak));
    out += ",\"rms\":";
    append_json_number(out, static_cast<double>(value.rms));
    out += ",\"clipped\":";
    out += value.clipped ? "true" : "false";
    out += '}';
}

// Appends "[{...},{...},...]" for the first `count` entries of `values`.
void append_io_meter_section(
    std::string& out,
    const std::array<IOMeterValue,
                     safety_limits::kDeviceChannelsPerDirection>& values,
    std::uint32_t count) {
    out += '[';
    for (std::uint32_t i = 0; i < count; ++i) {
        if (i > 0) out += ',';
        append_io_meter_value(out, values[i]);
    }
    out += ']';
}

}  // namespace

bool AudioEngine::Impl::update_reconnect_schedule(
    bool session_healthy,
    std::chrono::steady_clock::time_point now,
    bool retry_now) {
    if (!reconnect_armed) return false;

    if (session_healthy) {
        if (reconnect_stable_since == std::chrono::steady_clock::time_point{}) {
            reconnect_stable_since = now;
            // A callback has resumed. If it drops again during stabilization,
            // that is a fresh interruption and must restart at the 1 s delay.
            reconnect_backoff_index = 0;
        } else if (now - reconnect_stable_since >= std::chrono::seconds(10)) {
            reconnect_armed = false;
            reconnect_backoff_index = 0;
            reconnect_at = {};
            reconnect_stable_since = {};
            reconnect_cause_voicemeeter = false;
        }
        return false;
    }

    if (retry_now) {
        // Endpoint arrival is a useful wake-up hint once the old session has
        // already been torn down. It is not proof that the exact pair is ready:
        // make one attempt now, then retain the ordinary 2/5/10/30 s backoff if
        // Windows announced the device before its driver finished settling.
        reconnect_stable_since = {};
        reconnect_backoff_index = 0;
        reconnect_at = now;
        dbg_logf("update_reconnect_schedule: device-list change woke exact-identity retry");
    }

    if (reconnect_stable_since != std::chrono::steady_clock::time_point{}) {
        // The session relapsed before it was continuously healthy for ten
        // seconds. Do not retain the old (possibly 30 s) backoff.
        reconnect_stable_since = {};
        reconnect_backoff_index = 0;
        reconnect_at = now + std::chrono::milliseconds(kReconnectBackoffMs[0]);
    }

    if (now < reconnect_at) return false;
    reconnect_backoff_index = std::min(reconnect_backoff_index + 1,
                                       kReconnectBackoffMs.size() - 1);
    reconnect_at = now +
        std::chrono::milliseconds(kReconnectBackoffMs[reconnect_backoff_index]);
    return true;
}

void AudioEngine::Impl::set_voicemeeter_engine_state(const std::string& payload) {
    const auto parsed = juce::JSON::parse(juce::String(payload));
    auto* object = parsed.getDynamicObject();
    if (object == nullptr) return;
    // "unavailable" means the Remote module could not be discovered or loaded at
    // all. That is not evidence of a stopped engine, so it must never gate the
    // session: the generic callback watchdog stays the only authority (V17
    // fallback clause). Only an explicit "disconnected" observation blocks.
    const auto observability = object->getProperty("observability").toString();
    const bool blocked = observability == "disconnected";
    if (voicemeeter_engine_blocked.exchange(blocked, std::memory_order_acq_rel) !=
        blocked) {
        dbg_logf("set_voicemeeter_engine_state: observability=%s engine_sr=%d "
                 "blocked=%d",
                 observability.toRawUTF8(),
                 static_cast<int>(object->getProperty("option_sample_rate_hz")),
                 blocked ? 1 : 0);
    }
}

void AudioEngine::Impl::publish_telemetry() {
    const auto steady_now = std::chrono::steady_clock::now();
    const bool callback_error = audio_callback.consume_device_error();
    const bool device_list_change_observed =
        device_list_changed.exchange(false, std::memory_order_acq_rel);
    const bool asio_registered = audio_callback_registered.load(std::memory_order_acquire);
    const bool split_open = split_session != nullptr && split_session->is_open();
    const bool logical_open = asio_registered || split_open;
    auto* current_device = device_manager.getCurrentAudioDevice();
    // Keep native device discontinuities separate from PatchTray's callback
    // deadline counter. Split endpoint sessions bypass AudioDeviceManager, so
    // their JUCE AudioIODevice must be queried through SplitDuplexSession.
    const int device_xruns = split_session != nullptr
        ? split_session->device_xrun_count()
        : (current_device != nullptr ? current_device->getXRunCount() : -1);
    // Split transport health comes from the session's full-duplex device
    // (is_playing), not merely "open"; the split session is never registered with
    // device_manager, so a null device there must not be treated as playing.
    const bool transport_playing = split_session != nullptr
        ? split_session->is_playing()
        : (current_device != nullptr && current_device->isPlaying());
    const auto last_callback_ms = audio_callback.last_callback_time_ms();
    // Keep this sample after the callback timestamp load so a concurrent
    // callback cannot appear future-dated and falsely trip the skew guard.
    const auto wall_now_ms =
        static_cast<std::uint64_t>(juce::Time::currentTimeMillis());
    // Two deliberately distinct authorities (WIN-12 hardware-regression fix).
    // callback_live (kCallbackHealthTimeoutMs, short) is the HEALTH authority:
    // it gates session_healthy / recoverable_interruption so a frozen callback
    // is classified unhealthy within ~250 ms. callback_recent
    // (kCallbackRecentWindowMs, long) is ONLY the diagnostic grace that
    // suppresses the empty-FIFO EVENT_STATUS further down; it never gates health.
    const auto callback_liveness =
        classify_callback_liveness(last_callback_ms, wall_now_ms);
    const bool callback_live = callback_liveness.healthy;
    const bool callback_recent = callback_liveness.recent;
    // audioDeviceStopped() is an authoritative lifecycle signal. Its last
    // callback timestamp can still be within the health timeout, but treating
    // that stale timestamp as recovery postpones the first reopen attempt and
    // can repeatedly restart the short backoff during a sample-rate change.
    const bool callback_stopped = audio_callback.stopped_called();
    // A catalog/list notification is not an audio interruption. VoiceMeeter
    // emits it roughly one second before its ASIO callback actually restarts;
    // treating it as unhealthy races the driver's restart with PatchTray's
    // one-second full-reopen fallback and produces a second stop/start (and an
    // audible crackle). The subsequent stopped/error/watchdog signal remains
    // authoritative for recovery. `list_changed` is still consumed above so
    // catalog observation remains edge-triggered.
    // V17: a VoiceMeeter engine stop is invisible to every native signal above.
    // The Insert driver keeps calling back and keeps reporting isPlaying, so
    // only the Remote observation can classify this as an interruption.
    const bool voicemeeter_blocked =
        voicemeeter_engine_blocked.load(std::memory_order_acquire);
    // Runtime observation for WASAPI-exclusive production sessions. Some
    // drivers accept a small advertised period but later deliver callbacks
    // slower than sample_rate / buffer_size. Measure that condition for
    // diagnostics, but keep policy user-owned: never mute, reconnect, cache an
    // unsafe verdict, substitute a buffer, or rewrite settings. Native device
    // discontinuity counts remain advisory because this Focusrite driver also
    // reports bursts at audibly clean formats. A sustained cadence edge may
    // emit one warning for the current actual rate/buffer; a real format change
    // re-arms one warning, while a same-format reconnect does not.
    const bool exclusive_session =
        logical_open && reconnect_device_identity.backend ==
                            DeviceBackend::wasapi_exclusive;
    const std::uint64_t telemetry_generation =
        session_generation.load(std::memory_order_acquire);
    ExclusiveCadenceObservation cadence;
    if (exclusive_session) {
        cadence = observe_exclusive_cadence(
            exclusive_cadence_health, kExclusiveCadenceHealthConfig,
            telemetry_generation, audio_callback.callback_count(), wall_now_ms,
            audio_callback.sample_rate(), audio_callback.buffer_size(),
            device_xruns, -1.0);
    } else {
        reset_exclusive_cadence(exclusive_cadence_health,
                                telemetry_generation);
    }
    if (!cadence.fault_edge && cadence.device_xrun_delta > 0) {
        dbg_logf("exclusive device xrun tolerated: device_xruns=%d delta=%d "
                 "window_ms=%llu rate=%.1f limit=%.1f authority=%s "
                 "sr=%.0f bs=%d",
                 cadence.device_xrun_count, cadence.device_xrun_delta,
                 static_cast<unsigned long long>(cadence.window_ms),
                 cadence.device_xrun_rate_per_second,
                 cadence.device_xrun_rate_limit_per_second,
                 cadence.device_xrun_rate_limit_per_second >= 0.0
                     ? "baseline_relative"
                     : "advisory",
                 audio_callback.sample_rate(), audio_callback.buffer_size());
    }
    const bool emit_instability_warning = exclusive_session &&
        should_emit_exclusive_instability_warning(
            exclusive_instability_warning, audio_callback.sample_rate(),
            audio_callback.buffer_size(), cadence.fault_edge);
    if (cadence.fault_edge) {
        const auto sr = audio_callback.sample_rate();
        const auto bs = audio_callback.buffer_size();
        dbg_logf("exclusive cadence instability observed: ratio=%.3f "
                 "callbacks_delta=%llu window_ms=%llu accumulated_ms=%llu "
                 "sr=%.0f bs=%d policy=advisory",
                 cadence.measured_ratio,
                 static_cast<unsigned long long>(cadence.window_callback_delta),
                 static_cast<unsigned long long>(cadence.window_ms),
                 static_cast<unsigned long long>(cadence.accumulated_ms), sr, bs);

        if (emit_instability_warning) {
            DeviceSessionState state;
            state.status = "Running";
            state.driver_name = reconnect_device_identity.display_name;
            state.sample_rate = sr;
            state.buffer_size = bs;
            if (split_session) {
                state.input_latency = split_session->input_latency_samples();
                state.output_latency = split_session->output_latency_samples();
            }
            state.backend = reconnect_device_identity.backend;
            state.juce_type_name = reconnect_device_identity.juce_type_name;
            state.display_name = reconnect_device_identity.display_name;
            state.input_endpoint_id =
                reconnect_device_identity.input_endpoint_id;
            state.output_endpoint_id =
                reconnect_device_identity.output_endpoint_id;
            state.container_id = reconnect_device_identity.container_id;
            state.active_input_channels =
                current_device_layout.active_input_channels;
            state.active_output_channels =
                current_device_layout.active_output_channels;
            state.error_code = device_error_code::kRuntimeCadenceFault;
            state.error_message =
                "Audio instability detected at " +
                std::to_string(static_cast<long long>(std::llround(sr))) +
                " Hz / " + std::to_string(bs) +
                " samples. Increase the buffer size if you hear crackling or "
                "dropouts.";
            state.session_generation = telemetry_generation;
            push_event(Event{EVENT_DEVICE_STATE, 0,
                             device_state_json_ex(state)});
        }
    }
    const bool session_healthy = logical_open && transport_playing && callback_live &&
        !callback_stopped && !callback_error && !voicemeeter_blocked;
    const bool switch_in_progress =
        device_switch_in_progress.load(std::memory_order_acquire);
    const bool recoverable_interruption =
        !switch_in_progress && reconnect_device_identity.auto_reconnect &&
        logical_open && !session_healthy;

    // A new interruption is either a ready session becoming unhealthy or an
    // unhealthy session that has not armed recovery yet. The first condition is
    // essential for a second unplug during the prior reconnect's ten-second
    // stabilization window: reconnect_armed is still true there, but this is a
    // distinct outage and the UI still needs a fresh Disconnected state.
    const bool interruption_started =
        recoverable_interruption &&
        (audio_callback.session_ready() || !reconnect_armed);
    if (interruption_started) {
        audio_callback.set_session_ready(false);
        reconnect_callback_start_generation =
            audio_callback.start_generation();
        reconnect_cause_voicemeeter = voicemeeter_blocked;
        reconnect_armed = true;
        reconnect_stable_since = {};
        reconnect_backoff_index = 0;
        reconnect_at =
            steady_now + std::chrono::milliseconds(kReconnectBackoffMs[0]);
        reconnect_resume_finalize_at = steady_now;
        DeviceSessionState state;
        state.status = "Disconnected";
        state.driver_name = reconnect_device_identity.display_name;
        state.backend = reconnect_device_identity.backend;
        state.juce_type_name = reconnect_device_identity.juce_type_name;
        state.display_name = reconnect_device_identity.display_name;
        state.input_endpoint_id = reconnect_device_identity.input_endpoint_id;
        state.output_endpoint_id = reconnect_device_identity.output_endpoint_id;
        state.container_id = reconnect_device_identity.container_id;
        if (voicemeeter_blocked) {
            // No retry delay: this recovery waits for the engine to report a
            // live rate again rather than reopening the Insert driver on a
            // clock. Promising a countdown here would be a false statement.
            state.error_code = device_error_code::kVoiceMeeterEngineStopped;
            state.error_message =
                "VoiceMeeter engine stopped. PatchTray muted output and kept "
                "\"" + reconnect_device_identity.display_name +
                "\". Start VoiceMeeter and confirm A1 is running.";
        } else {
            state.error_code = device_error_code::kDriverFault;
            state.error_message = "audio callback stopped; reconnecting exact device identity";
            state.retry_delay_ms = kReconnectBackoffMs[0];
        }
        state.session_generation = session_generation.load(std::memory_order_acquire);
        push_event(Event{EVENT_DEVICE_STATE, 1, device_state_json_ex(state)});
    }

    // A list notification alone is never evidence of an interruption (notably,
    // VoiceMeeter emits one around benign engine changes). Once recovery is
    // already armed and the failed retry has left no session open, however, an
    // arrival notification is the best signal that the exact endpoint pair may
    // be available again. If an open is currently in flight, retain the edge for
    // the next control tick instead of losing it behind switch_in_progress.
    const bool device_arrival_retry =
        device_list_change_observed && reconnect_armed && !logical_open;
    if (device_arrival_retry && switch_in_progress) {
        device_list_changed.store(true, std::memory_order_release);
    }

    // The VoiceMeeter engine just came back. `reconnect_at` was frozen when the
    // block began — deliberately, so waiting for the engine costs no backoff
    // steps — which leaves it arbitrarily far in the past by now. Left alone it
    // would authorize a reopen on this very tick, racing VoiceMeeter's own
    // startup and failing with the driver's "did not start" error. Restart the
    // shortest delay from now: by then either the callback has resumed by itself
    // (no reopen needed) or a genuine reopen has a settled engine to open.
    if (voicemeeter_block_active && !voicemeeter_blocked) {
        reconnect_backoff_index = 0;
        reconnect_at =
            steady_now + std::chrono::milliseconds(kVoiceMeeterEngineSettleMs);
        voicemeeter_resume_callback_baseline = audio_callback.callback_count();
        dbg_logf("publish_telemetry: VoiceMeeter engine returned; reopen deferred "
                 "%d ms (callback baseline %llu)",
                 kVoiceMeeterEngineSettleMs,
                 static_cast<unsigned long long>(
                     voicemeeter_resume_callback_baseline));
    }
    voicemeeter_block_active = voicemeeter_blocked;

    if (reconnect_armed) {
        const bool session_operational =
            session_healthy && audio_callback.session_ready();
        // A VoiceMeeter engine stop/start commonly leaves the Insert callback
        // object running throughout, so its start generation never advances.
        // Requiring a new generation there would hold the session muted forever
        // after the engine returns; the finalizer's own guards (generation,
        // session_ready, stopped_called, isPlaying) still gate the unmute.
        //
        // Liveness must be proven rather than assumed, though: the timestamp of
        // the last callback before the stream died can still be inside the
        // short health window, and the device keeps answering isPlaying()
        // without ever calling audioDeviceStopped(). Resuming on that evidence
        // publishes a Running session that passes no audio. Require the callback
        // count to have advanced since the engine returned; if it has not, the
        // stream really is dead and the reconnect path below owns recovery.
        const bool voicemeeter_callback_proven =
            reconnect_cause_voicemeeter &&
            audio_callback.callback_count() >
                voicemeeter_resume_callback_baseline;
        if (session_healthy && !session_operational && !switch_in_progress &&
            (voicemeeter_callback_proven ||
             audio_callback.start_generation() !=
                 reconnect_callback_start_generation) &&
            steady_now >= reconnect_resume_finalize_at) {
            // Some ASIO drivers restart the same callback object themselves
            // after a rate change. No device reopen is necessary, but the
            // transition mute must stay engaged until hosted plugins are
            // prepared for the callback's new rate/block size. Retry this
            // fire-and-forget post periodically; unlike an indefinite
            // in-flight flag, a dropped message cannot lock recovery out.
            post_callback_resume_finalize();
            reconnect_resume_finalize_at =
                steady_now + std::chrono::milliseconds(250);
        }
        if (session_operational) {
            update_reconnect_schedule(true, steady_now);
        } else if (!switch_in_progress && !voicemeeter_blocked &&
                   // Reopening the Insert driver while the VoiceMeeter engine is
                   // down cannot succeed and needlessly re-enters a third-party
                   // driver. Short-circuit before the scheduler so the backoff
                   // clock is not advanced while waiting for the engine.
                   update_reconnect_schedule(false, steady_now,
                                             device_arrival_retry)) {
            const auto retry_identity = reconnect_device_identity;
            post_device_open(retry_identity);
            const int next_delay = kReconnectBackoffMs[reconnect_backoff_index];
            // This is an attempt starting, not a failed attempt. Keep it in
            // diagnostics without presenting a second false error toast.
            push_event(Event{EVENT_STATUS, 0,
                "reconnect attempt started for exact device identity; next retry in " +
                    std::to_string(next_delay) + " ms if needed"});
        }
    }

    IOMeterRecord io_record{};
    bool have_io_record = false;
    while (io_meter_fifo.pop(io_record)) have_io_record = true;
    if (have_io_record) {
        // Skip-if-unchanged: the frontend holds the last frame between events
        // (meter decay is animation-side), so a bit-identical frame needs no
        // event. A layout_generation change ALWAYS emits — the TS store uses
        // the generation to detect session restarts and reset its levels (the
        // generation is monotonically bumped per layout rebuild/open).
        const bool changed =
            !have_last_io_record ||
            io_record.layout_generation != last_io_record.layout_generation ||
            !io_meter_sections_equal(io_record, last_io_record);
        if (changed) {
            io_meter_json_scratch.clear();
            io_meter_json_scratch.reserve(2048);
            auto& out = io_meter_json_scratch;
            out += "{\"generation\":";
            out += std::to_string(io_record.layout_generation);
            out += ",\"inputs\":";
            append_io_meter_section(out, io_record.inputs, io_record.input_count);
            out += ",\"outputs\":";
            append_io_meter_section(out, io_record.outputs,
                                   io_record.output_count);
            out += '}';
            push_event(Event{EVENT_IO_METERS, 0, io_meter_json_scratch});
            last_io_record = io_record;
            have_last_io_record = true;
        }
    }

    TelemetryRecord r;
    int count = 0;
    double cpu_sum = 0.0;
    double headroom_sum = 0.0;
    double peak_load = 0.0;
    TelemetryRecord last_record{};
    bool saw_xrun = false;

    while (telemetry_fifo.pop(r)) {
        ++count;
        cpu_sum += r.cpu_load;
        headroom_sum += r.headroom_us;
        peak_load = std::max(peak_load, r.cpu_load);
        last_record = r;
        saw_xrun = saw_xrun || r.xrun;
    }

    // --- Diagnostic: track isPlaying transitions (H4) and callback_count
    // advancement. If isPlaying flips to false shortly after open, a JUCE
    // ASIO reset timer or driver reset request tore the stream down. If
    // callback_count stops advancing, the callback stopped firing.
    static std::atomic<bool> last_is_playing{false};
    static std::atomic<std::uint64_t> last_cb_count{0};
    // Throttle for the "no activity" diagnostic below: without it the line
    // repeats every telemetry tick (~33 ms) for the whole outage.
    static std::atomic<double> last_no_activity_log_ms{0.0};
    // Avoid flooding the authoritative event path if a bad driver/plugin keeps
    // producing NaN/Inf telemetry. A later valid record re-arms the report.
    static bool reported_non_finite = false;

    if (count == 0) {
        // Diagnostic: no telemetry records were popped from the FIFO,
        // meaning the audio callback is not running. Log this so we can
        // see it in the frontend console.
        if (device_switch_in_progress.load(std::memory_order_acquire)) {
            return;
        }
        if (audio_callback_registered.load(std::memory_order_acquire)) {
            // --- Diagnostic: dump full callback lifecycle state (H1/H4/H5) ---
            // Split sessions are owned by SplitDuplexSession, not the device
            // manager. Use the same transport health source as the watchdog;
            // querying the manager makes a healthy split stream look stopped.
            const bool is_playing = transport_playing;
            const bool about_start = audio_callback.about_to_start_called();
            const bool stopped = audio_callback.stopped_called();
            const auto cb_count = audio_callback.callback_count();

            // Log isPlaying transitions
            const bool prev_playing = last_is_playing.load(std::memory_order_relaxed);
            if (is_playing != prev_playing) {
                dbg_logf("isPlaying TRANSITION: %d -> %d (H4: stream torn down?)",
                         prev_playing ? 1 : 0, is_playing ? 1 : 0);
                last_is_playing.store(is_playing, std::memory_order_relaxed);
            }

            // Log callback_count advancement (or lack thereof)
            const auto prev_cb = last_cb_count.load(std::memory_order_relaxed);
            if (cb_count != prev_cb) {
                dbg_logf("callback_count advanced: cb %llu -> %llu",
                         static_cast<unsigned long long>(prev_cb),
                         static_cast<unsigned long long>(cb_count));
                last_cb_count.store(cb_count, std::memory_order_relaxed);
            }

            const double now_ms = juce::Time::getMillisecondCounterHiRes();
            if (now_ms - last_no_activity_log_ms.load(std::memory_order_relaxed) >= 1000.0) {
                dbg_logf("telemetry: no activity | cb=%llu about_start=%d stopped=%d isPlaying=%d",
                         static_cast<unsigned long long>(cb_count),
                         about_start ? 1 : 0, stopped ? 1 : 0, is_playing ? 1 : 0);
                last_no_activity_log_ms.store(now_ms, std::memory_order_relaxed);
            }

            // A single empty FIFO drain is not an interruption while the
            // callback is still recent. This uses the LONG diagnostic grace
            // window (callback_recent), NOT the short health authority: the
            // session may already be classified unhealthy and recovery armed via
            // callback_live, but the "no callback activity" status is only
            // meaningful once the callback has been silent past the diagnostic
            // window (WIN-12 empty-FIFO suppression).
            if (!callback_recent) {
                push_event(Event{EVENT_STATUS, 0,
                    "telemetry: no callback activity (callback_count="
                    + juce::String(static_cast<juce::int64>(cb_count)).toStdString()
                    + ")"});
            }
        }
        return;
    }

    // Update transition trackers when we DO have telemetry
    last_is_playing.store(transport_playing, std::memory_order_relaxed);
    last_cb_count.store(audio_callback.callback_count(), std::memory_order_relaxed);
    // Re-arm the throttled "no activity" diagnostic for the next outage.
    last_no_activity_log_ms.store(0.0, std::memory_order_relaxed);

    const double cpu_avg = cpu_sum / static_cast<double>(count);
    const double headroom_avg = headroom_sum / static_cast<double>(count);
    const auto dsp_xruns = audio_callback.xrun_count();
    const auto supported_device_xruns = static_cast<std::uint64_t>(
        std::max(0, device_xruns));
    const auto aggregate_xruns = dsp_xruns + supported_device_xruns;
    const bool device_xrun_edge = cadence.device_xrun_delta > 0;
    const auto cb_count = audio_callback.callback_count();
    // --- Advisory callback-arrival + MMCSS experiment snapshots. -----------
    // Purely additive telemetry: these values feed no health/reconnect/
    // cadence decision and have no effect on the session state machine.
    const auto arrival_latest_gap_us = audio_callback.arrival_latest_gap_us();
    const auto arrival_max_gap_us = audio_callback.arrival_max_gap_us();
    const auto arrival_late_count = audio_callback.arrival_late_count();
    const bool rt_boost_requested = audio_callback.rt_boost_requested();
    const auto rt_boost_status = audio_callback.rt_boost_status();
    const auto rt_boost_error = audio_callback.rt_boost_error();

    try {
        // Reject every non-finite numeric field up front — the same rejection
        // json_to_string() applied to the DOM — so the scratch never receives
        // NaN/Inf and the EVENT_ERROR suppression below behaves exactly as
        // before. The Event copy into the queue is inherent (Event owns its
        // message); this removes the DynamicObject DOM + JSON tree walk only.
        if (!std::isfinite(cpu_avg) || !std::isfinite(headroom_avg) ||
            !std::isfinite(peak_load) ||
            !std::isfinite(last_record.in_peak_l) ||
            !std::isfinite(last_record.in_peak_r) ||
            !std::isfinite(last_record.in_rms_l) ||
            !std::isfinite(last_record.in_rms_r) ||
            !std::isfinite(last_record.out_peak_l) ||
            !std::isfinite(last_record.out_peak_r) ||
            !std::isfinite(last_record.out_rms_l) ||
            !std::isfinite(last_record.out_rms_r)) {
            throw std::invalid_argument("telemetry contains non-finite values");
        }
        telemetry_json_scratch.clear();
        telemetry_json_scratch.reserve(512);
        auto& out = telemetry_json_scratch;
        out += "{\"cpu_load\":";
        append_json_number(out, cpu_avg);
        out += ",\"headroom_us\":";
        append_json_number(out, headroom_avg);
        out += ",\"peak_load\":";
        append_json_number(out, peak_load);
        out += ",\"in_peak_l\":";
        append_json_number(out, last_record.in_peak_l);
        out += ",\"in_peak_r\":";
        append_json_number(out, last_record.in_peak_r);
        out += ",\"in_rms_l\":";
        append_json_number(out, last_record.in_rms_l);
        out += ",\"in_rms_r\":";
        append_json_number(out, last_record.in_rms_r);
        out += ",\"out_peak_l\":";
        append_json_number(out, last_record.out_peak_l);
        out += ",\"out_peak_r\":";
        append_json_number(out, last_record.out_peak_r);
        out += ",\"out_rms_l\":";
        append_json_number(out, last_record.out_rms_l);
        out += ",\"out_rms_r\":";
        append_json_number(out, last_record.out_rms_r);
        // xrun_count stays as the backwards-compatible aggregate. New consumers
        // can distinguish PatchTray callback deadline misses from native device
        // discontinuities with the explicit fields below (-1 = unsupported).
        out += ",\"xrun_count\":";
        out += std::to_string(aggregate_xruns);
        out += ",\"dsp_xrun_count\":";
        out += std::to_string(dsp_xruns);
        out += ",\"device_xrun_count\":";
        out += std::to_string(device_xruns);
        out += ",\"callback_count\":";
        out += std::to_string(cb_count);
        out += ",\"xrun\":";
        out += (saw_xrun || device_xrun_edge) ? "true" : "false";
        out += ",\"dsp_xrun\":";
        out += saw_xrun ? "true" : "false";
        out += ",\"device_xrun\":";
        out += device_xrun_edge ? "true" : "false";
        // --- Advisory callback-arrival diagnostics (additive keys). --------
        // Microsecond start-to-start arrival gaps and the session late count
        // (>1.5x expected period). Advisory only; no policy consumes them.
        out += ",\"arrival_latest_gap_us\":";
        out += std::to_string(arrival_latest_gap_us);
        out += ",\"arrival_max_gap_us\":";
        out += std::to_string(arrival_max_gap_us);
        out += ",\"arrival_late_count\":";
        out += std::to_string(arrival_late_count);
        // --- Opt-in MMCSS experiment status (additive keys, default off). --
        // rt_boost_status is the latched one-shot per-thread registration
        // outcome; rt_boost_error is the latched GetLastError (0 = none).
        out += ",\"rt_boost_requested\":";
        out += rt_boost_requested ? "true" : "false";
        out += ",\"rt_boost_status\":\"";
        out += rt_boost_status_string(rt_boost_status);
        out += "\",\"rt_boost_error\":";
        out += std::to_string(rt_boost_error);
        out += '}';

        push_event(Event{EVENT_TELEMETRY,
                         static_cast<std::int32_t>(aggregate_xruns),
                         telemetry_json_scratch});
        reported_non_finite = false;
    } catch (const std::invalid_argument& error) {
        dbg_logf("publish_telemetry: suppressed invalid payload: %s", error.what());
        if (!reported_non_finite) {
            reported_non_finite = true;
            push_event(Event{EVENT_ERROR, 1,
                             "telemetry suppressed: non-finite numeric value"});
        }
        return;
    }

    // --- Diagnostic: log telemetry values periodically (every ~1s). ---
    // If in_peak/out_peak are all 0.0 while the callback is firing, either
    // the input buffers are null/silent or the graph isn't routing signal
    // to the outputs. If values are non-zero here but the frontend meters
    // show nothing, the issue is in the event-pump/frontend path.
    {
        static std::atomic<std::uint64_t> telemetry_log_counter{0};
        const auto log_n = telemetry_log_counter.fetch_add(1, std::memory_order_relaxed) + 1;
        if (log_n % 30 == 0) {  // ~1s at 30Hz
            dbg_logf("telemetry OK: count=%d cb=%llu cpu_avg=%.3f peak=%.3f headroom_us=%.1f dsp_xruns=%llu device_xruns=%d batch_dsp_xrun=%d device_xrun_edge=%d in_peak[L=%.6f R=%.6f] out_peak[L=%.6f R=%.6f] arrival_us[max=%lld latest=%lld] late=%llu rt_boost{req=%d status=%s err=%lu}",
                     count, static_cast<unsigned long long>(cb_count),
                     cpu_avg, peak_load, headroom_avg,
                     static_cast<unsigned long long>(dsp_xruns), device_xruns,
                     saw_xrun ? 1 : 0, device_xrun_edge ? 1 : 0,
                     last_record.in_peak_l, last_record.in_peak_r,
                     last_record.out_peak_l, last_record.out_peak_r,
                     static_cast<long long>(arrival_max_gap_us),
                     static_cast<long long>(arrival_latest_gap_us),
                     static_cast<unsigned long long>(arrival_late_count),
                     rt_boost_requested ? 1 : 0,
                     rt_boost_status_string(rt_boost_status),
                     static_cast<unsigned long>(rt_boost_error));
        }
    }
}

}  // namespace patchtray
