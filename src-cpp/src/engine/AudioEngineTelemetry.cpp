#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "JsonUtils.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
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

void AudioEngine::Impl::publish_telemetry() {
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

    if (count == 0) {
        // Diagnostic: no telemetry records were popped from the FIFO,
        // meaning the audio callback is not running. Log this so we can
        // see it in the frontend console.
        if (device_switch_in_progress.load(std::memory_order_acquire)) {
            return;
        }
        if (audio_callback_registered.load(std::memory_order_acquire)) {
            // --- Diagnostic: dump full callback lifecycle state (H1/H4/H5) ---
            auto* dev = device_manager.getCurrentAudioDevice();
            const bool is_playing = dev != nullptr && dev->isPlaying();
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

            dbg_logf("telemetry: no activity | cb=%llu about_start=%d stopped=%d isPlaying=%d",
                     static_cast<unsigned long long>(cb_count),
                     about_start ? 1 : 0, stopped ? 1 : 0, is_playing ? 1 : 0);

            push_event(Event{EVENT_STATUS, 0,
                "telemetry: no callback activity (callback_count="
                + juce::String(static_cast<juce::int64>(cb_count)).toStdString()
                + ")"});
        }
        return;
    }

    // Update transition trackers when we DO have telemetry
    last_is_playing.store(true, std::memory_order_relaxed);
    last_cb_count.store(audio_callback.callback_count(), std::memory_order_relaxed);

    const double cpu_avg = cpu_sum / static_cast<double>(count);
    const double headroom_avg = headroom_sum / static_cast<double>(count);
    const auto xruns = audio_callback.xrun_count();
    const auto cb_count = audio_callback.callback_count();
    juce::String json;
    json << "{\"cpu_load\":" << juce::String(cpu_avg, 6)
         << ",\"headroom_us\":" << juce::String(headroom_avg, 1)
         << ",\"peak_load\":" << juce::String(peak_load, 6)
         << ",\"in_peak_l\":" << juce::String(last_record.in_peak_l, 6)
         << ",\"in_peak_r\":" << juce::String(last_record.in_peak_r, 6)
         << ",\"in_rms_l\":" << juce::String(last_record.in_rms_l, 6)
         << ",\"in_rms_r\":" << juce::String(last_record.in_rms_r, 6)
         << ",\"out_peak_l\":" << juce::String(last_record.out_peak_l, 6)
         << ",\"out_peak_r\":" << juce::String(last_record.out_peak_r, 6)
         << ",\"out_rms_l\":" << juce::String(last_record.out_rms_l, 6)
         << ",\"out_rms_r\":" << juce::String(last_record.out_rms_r, 6)
         << ",\"xrun_count\":" << juce::String(static_cast<juce::int64>(xruns))
         << ",\"callback_count\":" << juce::String(static_cast<juce::int64>(cb_count))
         << ",\"xrun\":" << (saw_xrun ? "true" : "false") << "}";
    push_event(Event{EVENT_TELEMETRY, static_cast<std::int32_t>(xruns), json.toStdString()});

    // --- Diagnostic: log telemetry values periodically (every ~1s). ---
    // If in_peak/out_peak are all 0.0 while the callback is firing, either
    // the input buffers are null/silent or the graph isn't routing signal
    // to the outputs. If values are non-zero here but the frontend meters
    // show nothing, the issue is in the event-pump/frontend path.
    {
        static std::atomic<std::uint64_t> telemetry_log_counter{0};
        const auto log_n = telemetry_log_counter.fetch_add(1, std::memory_order_relaxed) + 1;
        if (log_n % 30 == 0) {  // ~1s at 30Hz
            dbg_logf("telemetry OK: count=%d cb=%llu in_peak[L=%.6f R=%.6f] out_peak[L=%.6f R=%.6f]",
                     count, static_cast<unsigned long long>(cb_count),
                     last_record.in_peak_l, last_record.in_peak_r,
                     last_record.out_peak_l, last_record.out_peak_r);
        }
    }
}

}  // namespace patchtray
