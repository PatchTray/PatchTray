#include "AudioEngineCallback.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstdarg>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <thread>

#include <juce_audio_basics/juce_audio_basics.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

#ifndef PATCHTRAY_DEBUG_AUDIO_CALLBACK
#define PATCHTRAY_DEBUG_AUDIO_CALLBACK 0
#endif

#define RT_DBG_LOG(msg) \
    do { if constexpr (PATCHTRAY_DEBUG_AUDIO_CALLBACK) { dbg_log(msg); } } while (0)

#define RT_DBG_LOGF(...) \
    do { if constexpr (PATCHTRAY_DEBUG_AUDIO_CALLBACK) { dbg_logf(__VA_ARGS__); } } while (0)

namespace patchtray {

namespace {

// Lightweight stderr logger for real-time-adjacent diagnostics. Used in
// audioDeviceAboutToStart / audioDeviceStopped and on the first few callback
// invocations only — NOT on every callback (would violate the real-time
// contract). Output goes to stderr so it surfaces in the Tauri dev console
// and is independent of the event-pump telemetry path that this bug breaks.
inline std::int64_t dbg_now_ms() noexcept {
    static const auto engine_start = juce::Time::currentTimeMillis();
    return juce::Time::currentTimeMillis() - engine_start;
}

void dbg_log(const char* msg) {
    // ASIO callback thread — tag accordingly. We can't safely call
    // MessageManager::isThisTheMessageThread() from the real-time thread, so
    // we just tag as ASIO for callback-context logs.
    std::fprintf(stderr, "[PatchTray DBG] t=%lldms [ASIO] %s\n",
                 static_cast<long long>(dbg_now_ms()), msg);
    std::fflush(stderr);
}

void dbg_logf(const char* fmt, ...) {
    char buf[512];
    va_list args;
    va_start(args, fmt);
    std::vsnprintf(buf, sizeof(buf), fmt, args);
    va_end(args);
    dbg_log(buf);
}

// PatchTray is a continuously-running live host rather than a DAW with a
// user-controlled transport. VST3 processors still need a real playhead:
// without one JUCE sends a process context whose project position remains at
// zero and whose kPlaying flag is never set. Analysis-driven plug-ins can then
// keep reporting "start playback" even while processBlock receives audio.
//
// This callback-scoped shape mirrors JUCE's AudioProcessorPlayer. The pointer
// exists only while processBlock is running, requires no allocation or lock,
// and leaves any playhead already installed by a future host path untouched.
class ScopedLivePlayHead final : private juce::AudioPlayHead {
public:
    ScopedLivePlayHead(juce::AudioProcessor& processor,
                       std::uint64_t block_start_ns,
                       std::int64_t block_start_samples,
                       double sample_rate)
        : processor_(processor),
          block_start_ns_(block_start_ns),
          block_start_samples_(block_start_samples),
          sample_rate_(std::isfinite(sample_rate) && sample_rate > 0.0
                           ? sample_rate
                           : 48'000.0),
          attached_(processor_.getPlayHead() == nullptr) {
        if (attached_) {
            processor_.setPlayHead(this);
        }
    }

    ~ScopedLivePlayHead() override {
        if (attached_ && processor_.getPlayHead() == this) {
            processor_.setPlayHead(nullptr);
        }
    }

private:
    juce::Optional<PositionInfo> getPosition() const override {
        PositionInfo position;
        position.setTimeInSamples(block_start_samples_);
        position.setTimeInSeconds(
            static_cast<double>(block_start_samples_) / sample_rate_);
        if (block_start_ns_ != 0) {
            position.setHostTimeNs(block_start_ns_);
        }
        position.setIsPlaying(true);
        return position;
    }

    juce::AudioProcessor& processor_;
    std::uint64_t block_start_ns_{};
    std::int64_t block_start_samples_{};
    double sample_rate_{};
    bool attached_{};
};

void copy_with_gain(float* dest, const float* source, int numSamples, float gain) noexcept {
    if (dest == nullptr || source == nullptr) {
        return;
    }

    for (int i = 0; i < numSamples; ++i) {
        dest[i] = source[i] * gain;
    }
}

void meter_channel(const float* data, int numSamples, double& peak, double& rms) noexcept {
    peak = 0.0;
    rms = 0.0;

    if (data == nullptr || numSamples <= 0) {
        return;
    }

    double sum_squares = 0.0;
    for (int i = 0; i < numSamples; ++i) {
        const double sample = static_cast<double>(data[i]);
        peak = std::max(peak, std::fabs(sample));
        sum_squares += sample * sample;
    }

    rms = std::sqrt(sum_squares / static_cast<double>(numSamples));
}

// Linear ramp over `length` samples, continued from `position`.
void apply_fade_in(float* data, int numSamples, int position,
                   int length) noexcept {
    if (data == nullptr) return;
    for (int i = 0; i < numSamples; ++i) {
        data[i] *= static_cast<float>(position + i) / static_cast<float>(length);
    }
}

void apply_gain(float* data, int numSamples, float gain) noexcept {
    if (data == nullptr) {
        return;
    }

    for (int i = 0; i < numSamples; ++i) {
        data[i] *= gain;
    }
}

void apply_gain_and_meter(float* data,
                          int numSamples,
                          float gain,
                          double& peak,
                          double& rms) noexcept {
    peak = 0.0;
    rms = 0.0;

    if (data == nullptr || numSamples <= 0) {
        return;
    }

    double sum_squares = 0.0;
    for (int i = 0; i < numSamples; ++i) {
        const double sample = static_cast<double>(data[i]) * static_cast<double>(gain);
        data[i] = static_cast<float>(sample);
        peak = std::max(peak, std::fabs(sample));
        sum_squares += sample * sample;
    }

    rms = std::sqrt(sum_squares / static_cast<double>(numSamples));
}

void inject_midi_panic(juce::MidiBuffer& buffer,
                       std::uint16_t channel_mask) {
    for (int channel = 0; channel < 16; ++channel) {
        if ((channel_mask & static_cast<std::uint16_t>(1u << channel)) == 0) {
            continue;
        }
        const std::uint8_t status = static_cast<std::uint8_t>(0xb0u + channel);
        const std::uint8_t sustain_off[3]{status, 64u, 0u};
        const std::uint8_t all_notes_off[3]{status, 123u, 0u};
        const std::uint8_t all_sound_off[3]{status, 120u, 0u};
        buffer.addEvent(sustain_off, 3, 0);
        buffer.addEvent(all_notes_off, 3, 0);
        buffer.addEvent(all_sound_off, 3, 0);
    }
}

bool midi_channel_allowed(const juce::MidiMessageMetadata& metadata,
                          std::uint16_t channel_mask) noexcept {
    if (metadata.numBytes <= 0 || metadata.data == nullptr) return false;
    const auto status = metadata.data[0];
    if (status < 0x80u) return false;
    if (status >= 0xf0u) return true;
    const auto channel = static_cast<unsigned>(status & 0x0fu);
    return (channel_mask & static_cast<std::uint16_t>(1u << channel)) != 0;
}

// MidiBuffer::addEvent searches from the start of the destination even when
// the new event is already sorted after every existing event. Fan-in therefore
// becomes quadratic if it uses the public insertion API repeatedly. JUCE
// exposes MidiBuffer::data but labels its raw format internal, so the build is
// pinned to the exact reviewed JUCE release below. Append the already-merged
// record directly, keep every layout assumption together, and reject a payload
// before insertion if its total uint16 stride would wrap.
bool append_sorted_midi_event(juce::MidiBuffer& buffer,
                              const juce::MidiMessageMetadata& metadata) {
    static_assert(JUCE_MAJOR_VERSION == 8 && JUCE_MINOR_VERSION == 0 &&
                      JUCE_BUILDNUMBER == 14,
                  "Re-audit MidiBuffer's raw record layout before updating JUCE");
    static_assert(sizeof(std::int32_t) + sizeof(std::uint16_t) ==
                  safety_limits::kMidiBufferMetadataBytes);
    static_assert(safety_limits::kMidiMaximumMessageBytes +
                      safety_limits::kMidiBufferMetadataBytes ==
                  std::numeric_limits<std::uint16_t>::max());

    if (metadata.data == nullptr || metadata.numBytes <= 0 ||
        static_cast<std::size_t>(metadata.numBytes) >
            safety_limits::kMidiMaximumMessageBytes) {
        return false;
    }

    const auto record_bytes = static_cast<std::size_t>(metadata.numBytes) +
                              safety_limits::kMidiBufferMetadataBytes;
    const auto old_size = static_cast<std::size_t>(buffer.data.size());
    if (record_bytes > static_cast<std::size_t>(std::numeric_limits<int>::max()) -
                           old_size) {
        return false;
    }

    buffer.data.insertMultiple(buffer.data.size(), 0,
                               static_cast<int>(record_bytes));
    auto* destination = buffer.data.begin() + old_size;
    juce::writeUnaligned<std::int32_t>(destination, metadata.samplePosition);
    destination += sizeof(std::int32_t);
    juce::writeUnaligned<std::uint16_t>(
        destination, static_cast<std::uint16_t>(metadata.numBytes));
    destination += sizeof(std::uint16_t);
    std::memcpy(destination, metadata.data,
                static_cast<std::size_t>(metadata.numBytes));
    return true;
}

bool midi_buffer_fits_short_message_budget(const juce::MidiBuffer& buffer,
                                           std::size_t maximum_bytes,
                                           std::size_t* used_bytes = nullptr) noexcept {
    std::size_t total = 0;
    for (const auto metadata : buffer) {
        // Phase one intentionally carries MIDI 1.0 short messages only. A
        // plug-in that introduces SysEx is stopped before its scratch buffer
        // can keep growing on subsequent callbacks.
        if (metadata.data == nullptr || metadata.numBytes <= 0 ||
            metadata.numBytes > 3) {
            return false;
        }
        const auto event_bytes = static_cast<std::size_t>(metadata.numBytes) +
                                 safety_limits::kMidiBufferMetadataBytes;
        if (total > maximum_bytes || event_bytes > maximum_bytes - total) {
            return false;
        }
        total += event_bytes;
    }
    if (used_bytes != nullptr) *used_bytes = total;
    return true;
}

void reset_midi_timing(GraphSnapshot* graph) noexcept {
    if (graph == nullptr) return;
    for (const auto& source : graph->midi_sources) {
        if (!source) continue;
        source->discard_queued();
        source->request_panic();
    }
}

}  // namespace

AudioEngineCallback::AudioEngineCallback(TelemetryFIFOBase& telemetry_fifo,
                                         IOMeterFIFOBase& io_meter_fifo,
                                         std::atomic<double>& input_gain,
                                         std::atomic<double>& output_gain)
    : telemetry_fifo_(telemetry_fifo),
      io_meter_fifo_(io_meter_fifo),
      input_gain_(input_gain),
      output_gain_(output_gain) {
    standalone_midi_buffer_.ensureSize(
        safety_limits::kMidiStandalonePluginBufferBytes);
}

void AudioEngineCallback::set_active_plugin(juce::AudioPluginInstance* plugin) noexcept {
    active_plugin_.store(plugin, std::memory_order_release);
}

void AudioEngineCallback::set_graph_snapshot(GraphSnapshot* snapshot) noexcept {
    graph_snapshot_.store(snapshot, std::memory_order_release);
}

void AudioEngineCallback::set_session_ready(bool ready) noexcept {
    session_ready_.store(ready, std::memory_order_seq_cst);
}

bool AudioEngineCallback::session_ready() const noexcept {
    return session_ready_.load(std::memory_order_seq_cst);
}

bool AudioEngineCallback::make_session_live(
    std::uint64_t expected_start_generation) noexcept {
    const auto still_running = [&] {
        return device_accepted_.load(std::memory_order_seq_cst) &&
               !stopped_called_.load(std::memory_order_seq_cst) &&
               start_generation_.load(std::memory_order_seq_cst) ==
                   expected_start_generation;
    };
    if (!still_running()) return false;
    session_ready_.store(true, std::memory_order_seq_cst);
    // audioDeviceStopped() mutes again after it has published the stop. Either
    // that store follows the one above, or the stop is visible here.
    if (still_running()) {
        live_start_generation_.store(expected_start_generation,
                                     std::memory_order_release);
        live_count_.fetch_add(1, std::memory_order_acq_rel);
        return true;
    }
    session_ready_.store(false, std::memory_order_seq_cst);
    return false;
}

void AudioEngineCallback::set_required_device(const juce::String& type_name,
                                              const juce::String& name) {
    // A Windows device may be starting on another thread. Its routes never
    // change the requirement, so do not write either.
    if (required_device_type_ == type_name && required_device_name_ == name) return;
    required_device_type_ = type_name;
    required_device_name_ = name;
}

bool AudioEngineCallback::device_accepted() const noexcept {
    return device_accepted_.load(std::memory_order_acquire);
}

std::uint64_t AudioEngineCallback::live_count() const noexcept {
    return live_count_.load(std::memory_order_acquire);
}

std::uint64_t AudioEngineCallback::live_start_generation() const noexcept {
    return live_start_generation_.load(std::memory_order_acquire);
}

bool AudioEngineCallback::wait_until_quiescent(
    std::chrono::milliseconds timeout) const noexcept {
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    while (callbacks_in_flight_.load(std::memory_order_seq_cst) != 0) {
        if (std::chrono::steady_clock::now() >= deadline) return false;
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    return true;
}

void AudioEngineCallback::attach_post_fader_tap(PostFaderTap& tap) noexcept {
    post_fader_tap_.store(&tap, std::memory_order_seq_cst);
}

bool AudioEngineCallback::detach_post_fader_tap(
    std::chrono::milliseconds timeout) noexcept {
    post_fader_tap_.store(nullptr, std::memory_order_seq_cst);
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    while (!post_fader_tap_idle()) {
        if (std::chrono::steady_clock::now() >= deadline) return false;
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    return true;
}

bool AudioEngineCallback::post_fader_tap_idle() const noexcept {
    return post_fader_tap_users_.load(std::memory_order_seq_cst) == 0;
}

void AudioEngineCallback::set_device_layout(const DeviceIoLayout& layout) noexcept {
    // Session publication is quiesced while this fixed storage is replaced.
    layout_generation_ = layout.generation;
    input_absolute_count_ = std::min<int>(layout.active_input_channels.size(), input_absolute_channels_.size());
    output_absolute_count_ = std::min<int>(layout.active_output_channels.size(), output_absolute_channels_.size());
    for (int i = 0; i < input_absolute_count_; ++i) input_absolute_channels_[i] = layout.active_input_channels[i];
    for (int i = 0; i < output_absolute_count_; ++i) output_absolute_channels_[i] = layout.active_output_channels[i];
}

void AudioEngineCallback::audioDeviceAboutToStart(juce::AudioIODevice* device) {
    const bool accepted =
        required_device_name_.isEmpty() ||
        (device != nullptr && device->getTypeName() == required_device_type_ &&
         device->getName() == required_device_name_);
    device_accepted_.store(accepted, std::memory_order_seq_cst);
    if (!accepted) {
        session_ready_.store(false, std::memory_order_seq_cst);
        dbg_logf("audioDeviceAboutToStart: \"%s\" is not the device of this "
                 "session; it stays muted",
                 device != nullptr ? device->getName().toRawUTF8() : "");
    }
    reset_midi_timing(graph_snapshot_.load(std::memory_order_acquire));
    transport_sample_position_ = 0;
    const double sr = device != nullptr ? device->getCurrentSampleRate() : 0.0;
    const int bs = device != nullptr ? device->getCurrentBufferSizeSamples() : 0;
    sample_rate_.store(sr, std::memory_order_release);
    buffer_size_.store(bs, std::memory_order_release);
    input_channels_.store(device != nullptr ? device->getActiveInputChannels().countNumberOfSetBits() : 0,
                            std::memory_order_release);
    output_channels_.store(device != nullptr ? device->getActiveOutputChannels().countNumberOfSetBits() : 0,
                             std::memory_order_release);
    live_ = false;
    fade_in_position_ = 0;
    fade_in_length_ = std::isfinite(sr) && sr > 0.0
                          ? static_cast<int>(std::llround(sr * kFadeInSeconds))
                          : 0;
    device_.store(device, std::memory_order_release);
    device_xruns_.store(device != nullptr ? device->getXRunCount() : -1,
                        std::memory_order_release);
    device_playing_.store(device != nullptr, std::memory_order_release);
    xrun_count_.store(0, std::memory_order_release);
    device_error_.store(false, std::memory_order_release);
    last_callback_time_ms_.store(static_cast<std::uint64_t>(juce::Time::currentTimeMillis()),
                                 std::memory_order_release);
    // Note: do NOT reset telemetry_fifo_ here. Resetting the FIFO on every
    // device start wipes pending telemetry records before the control thread
    // can consume them, causing publish_telemetry to see count==0.

    // --- Diagnostic: confirm JUCE actually entered the callback lifecycle. ---
    // If this never logs while isPlaying()==true, JUCE started the device
    // stream but never wired up our AudioIODeviceCallback (H1/H5).
    const auto prev_cb = callback_count_.load(std::memory_order_relaxed);
    const auto start_generation =
        start_generation_.fetch_add(1, std::memory_order_acq_rel) + 1;
    about_to_start_called_.store(true, std::memory_order_release);
    stopped_called_.store(false, std::memory_order_release);
    dbg_logf("audioDeviceAboutToStart: device=%p sr=%.1f bs=%d inCh=%d outCh=%d prev_callback_count=%llu start_gen=%llu",
             static_cast<void*>(device), sr, bs,
             device != nullptr ? device->getActiveInputChannels().countNumberOfSetBits() : 0,
             device != nullptr ? device->getActiveOutputChannels().countNumberOfSetBits() : 0,
             static_cast<unsigned long long>(prev_cb),
             static_cast<unsigned long long>(start_generation));
    pg_count_.store(0, std::memory_order_relaxed);

    // --- Advisory callback-arrival diagnostics: re-arm per device start. ---
    // The first callback after a start has no predecessor (undefined gap) and
    // is excluded by reset(); the expected period anchors the >1.5x late
    // classification for the whole session. Non-RT lifecycle point.
    const auto ticks_per_second = juce::Time::getHighResolutionTicksPerSecond();
    const std::int64_t expected_period_ticks =
        sr > 0.0 && bs > 0
            ? static_cast<std::int64_t>(std::llround(
                  (static_cast<double>(bs) / sr) *
                  static_cast<double>(ticks_per_second)))
            : 0;
    arrival_.set_expected_period(expected_period_ticks);
    arrival_.reset();

    // --- Opt-in MMCSS experiment (DEFAULT OFF). ----------------------------
    // The environment is parsed HERE — a non-RT lifecycle point, never in the
    // callback — exactly once, and gated to ASIO devices only. The published
    // status/error are reset coherently so the session reports disabled/0
    // until the first requested callback latches a real outcome. The callback
    // consumes only the latched requested flag and touches the thread_local
    // gate only when it is true.
    const char* const rt_boost_env = std::getenv("PATCHTRAY_RT_MMCSS");
    const bool rt_boost_env_on = rt_boost_env_enabled(rt_boost_env);
    const bool rt_boost_asio =
        device != nullptr &&
        rt_boost_applies_to_type(device->getTypeName().toRawUTF8());
    const bool rt_boost_wanted = rt_boost_env_on && rt_boost_asio;
    rt_boost_requested_.store(rt_boost_wanted, std::memory_order_release);
    rt_boost_status_.store(RtBoostStatus::disabled, std::memory_order_release);
    rt_boost_error_.store(0, std::memory_order_release);
    dbg_logf("rt_boost: requested=%d (env affirmative=%d asio_type=%d)",
             rt_boost_wanted ? 1 : 0, rt_boost_env_on ? 1 : 0,
             rt_boost_asio ? 1 : 0);
}

void AudioEngineCallback::audioDeviceStopped() {
    // This callback is JUCE's earliest authoritative stream-transition
    // signal. Mute before publishing any other lifecycle state so a driver
    // that immediately calls audioDeviceAboutToStart at a new format cannot
    // process even one buffer through plug-ins prepared for the old format.
    // The message thread explicitly re-enables the session only after every
    // hosted instance has completed its in-place reprepare.
    session_ready_.store(false, std::memory_order_seq_cst);
    with_post_fader_tap([](PostFaderTap& tap) { tap.on_stream_stopped(); });
    device_playing_.store(false, std::memory_order_release);
    device_xruns_.store(-1, std::memory_order_release);
    device_.store(nullptr, std::memory_order_release);
    reset_midi_timing(graph_snapshot_.load(std::memory_order_acquire));
    sample_rate_.store(0.0, std::memory_order_release);
    buffer_size_.store(0, std::memory_order_release);
    input_channels_.store(0, std::memory_order_release);
    output_channels_.store(0, std::memory_order_release);

    // --- Diagnostic: detect unexpected stop shortly after open (H4). ---
    // If this fires right after audioDeviceAboutToStart, a JUCE ASIO reset
    // timer or driver reset request tore the device down before the callback
    // could run. Log the callback_count so we can see how many times the
    // callback actually fired before the stop.
    const auto cb = callback_count_.load(std::memory_order_relaxed);
    stopped_called_.store(true, std::memory_order_seq_cst);
    // Pairs with make_session_live(): undoes an unmute that passed its last
    // check just before the line above.
    session_ready_.store(false, std::memory_order_seq_cst);
    dbg_logf("audioDeviceStopped: stream torn down (callback fired %llu times total)",
             static_cast<unsigned long long>(cb));
}

void AudioEngineCallback::audioDeviceError(const juce::String&) {
    // A driver error may be followed by callbacks before the control-thread
    // watchdog observes it. Apply the same immediate transition mute as the
    // normal stopped lifecycle.
    session_ready_.store(false, std::memory_order_seq_cst);
    with_post_fader_tap([](PostFaderTap& tap) { tap.on_stream_stopped(); });
    reset_midi_timing(graph_snapshot_.load(std::memory_order_acquire));
    device_error_.store(true, std::memory_order_release);
}

void AudioEngineCallback::audioDeviceIOCallbackWithContext(const float* const* inputChannelData,
                                                           int numInputChannels,
                                                           float* const* outputChannelData,
                                                           int numOutputChannels,
                                                           int numSamples,
                                                           const juce::AudioIODeviceCallbackContext& context) {
    callbacks_in_flight_.fetch_add(1, std::memory_order_seq_cst);
    struct InFlightGuard {
        std::atomic<std::uint32_t>& count;
        ~InFlightGuard() {
            count.fetch_sub(1, std::memory_order_seq_cst);
        }
    } in_flight_guard{callbacks_in_flight_};
    // FTZ/DAZ floating-point mode is thread-local on Windows. Enabling it in
    // the engine constructor affects the message thread only; hosted VST DSP
    // runs here on the ASIO callback thread. Reverb/delay/modulation tails can
    // otherwise enter the denormal range, stall the callback, and crackle even
    // though direct Input -> Output routing stays clean.
    const juce::ScopedNoDenormals no_denormals;
    const auto start = juce::Time::getHighResolutionTicks();

    // --- Advisory callback-arrival diagnostics (behavior-neutral). ---------
    // Start-to-start arrival gap measured immediately after the entry tick,
    // BEFORE the session_ready early return so muted windows are measured
    // too. The first callback of a session has no predecessor (reset() re-
    // armed at audioDeviceAboutToStart) and is excluded. Relaxed atomics
    // only — no locks, allocations, logging, or OS calls. Advisory: feeds NO
    // health/reconnect/cadence decision.
    arrival_.observe_entry(static_cast<CallbackArrivalTracker::Tick>(start));

    // --- Opt-in MMCSS registration (experiment, DEFAULT OFF). --------------
    // Baseline (default-off) sessions never touch the thread_local gate:
    // this is a single relaxed load of the requested flag and nothing else —
    // no TLS initialization, no latching. When requested, the first callback
    // on this OS thread performs at most one registration via the thread_local
    // RtBoostGate; failures latch a status and never retry or log.
    // Bit-identical audio behavior either way.
    if (rt_boost_requested_.load(std::memory_order_relaxed)) {
        const auto rt_boost_status = rt_boost_callback_entry(true);
        if (rt_boost_status_.load(std::memory_order_relaxed) != rt_boost_status) {
            rt_boost_status_.store(rt_boost_status, std::memory_order_relaxed);
            rt_boost_error_.store(rt_boost_last_error(),
                                  std::memory_order_relaxed);
        }
    }
    // RISK 2: acq_rel (not relaxed) so the two-phase quiesce in set_graph has a
    // formal happens-before relationship on non-TSO targets (e.g. ARM64 Windows).
    //   * release: the graph_snapshot_ acquire-load performed later in this
    //     callback is published to any thread that observes this counter via an
    //     acquire load of callback_count().
    //   * acquire: nothing later in the callback can be hoisted above this
    //     fetch_add, so once the control thread sees the count advance it knows
    //     the callback has begun with a coherent view of the published pointer.
    // On x86 this is a compiler-only barrier (zero extra cost); on ARM64 it is a
    // lightweight fence — acceptable on the real-time thread.
    const auto n = callback_count_.fetch_add(1, std::memory_order_acq_rel) + 1;
    last_callback_time_ms_.store(static_cast<std::uint64_t>(juce::Time::currentTimeMillis()),
                                 std::memory_order_relaxed);
    if (const auto* device = device_.load(std::memory_order_acquire)) {
        device_xruns_.store(device->getXRunCount(), std::memory_order_relaxed);
    }

    // Keep one continuous live-host timeline across graph publications and
    // transaction-muted blocks. Reset only at the authoritative device-start
    // lifecycle point above. Saturation is unreachable in practice (millions
    // of years at audio rates), but avoid signed overflow on hostile input.
    const auto callback_samples = static_cast<std::int64_t>(std::max(numSamples, 0));
    if (transport_sample_position_ >
        std::numeric_limits<std::int64_t>::max() - callback_samples) {
        transport_sample_position_ = 0;
    }
    const auto block_start_samples = transport_sample_position_;
    transport_sample_position_ += callback_samples;

    // --- Diagnostic: log first 10 callbacks, then every 1000th. ---
    // If only #1 logs and then audioDeviceStopped fires, the stream was torn
    // down after a single callback (H4). If callbacks keep flowing past #10,
    // the callback is working and the issue is elsewhere (telemetry path).
    // Keeping this off the hot path after the first 10 + every 1000th.
    if (n <= 10 || n % 1000 == 0) {
        RT_DBG_LOGF("audioDeviceIOCallback #%llu: numIn=%d numOut=%d numSamples=%d",
                    static_cast<unsigned long long>(n), numInputChannels, numOutputChannels, numSamples);
    }

    const auto input_gain = static_cast<float>(input_gain_.load(std::memory_order_relaxed));
    const auto output_gain = static_cast<float>(output_gain_.load(std::memory_order_relaxed));

    // A session transaction removes publication authority before changing a
    // device, layout, format, or graph. Silence is mandatory here: falling
    // through to the legacy no-graph passthrough would expose live hardware
    // while the snapshot and dense callback layout disagree.
    if (!session_ready_.load(std::memory_order_seq_cst)) {
        live_ = false;
        for (int ch = 0; ch < numOutputChannels; ++ch) {
            if (auto* out = outputChannelData != nullptr ? outputChannelData[ch] : nullptr) {
                juce::FloatVectorOperations::clear(out, numSamples);
            }
        }
        with_post_fader_tap(
            [&](PostFaderTap& tap) { tap.on_silent_block(numSamples); });
        // While muted the callback uses no graph; advance the completed
        // generation so retired graphs published during a muted window can
        // drain instead of accumulating toward the kRetiredGraphs cap.
        if (const auto* graph = graph_snapshot_.load(std::memory_order_acquire)) {
            completed_graph_generation_.store(graph->generation, std::memory_order_release);
        }
        completed_callback_count_.store(n, std::memory_order_release);
        return;
    }

    double in_peak_l = 0.0;
    double in_peak_r = 0.0;
    double in_rms_l = 0.0;
    double in_rms_r = 0.0;
    const auto* input_l = inputChannelData != nullptr && numInputChannels > 0 ? inputChannelData[0] : nullptr;
    const auto* input_r = inputChannelData != nullptr && numInputChannels > 1 ? inputChannelData[1] : nullptr;
    meter_channel(input_l, numSamples, in_peak_l, in_rms_l);
    meter_channel(input_r, numSamples, in_peak_r, in_rms_r);
    IOMeterRecord io_meters{};
    io_meters.layout_generation = layout_generation_;
    io_meters.input_count = static_cast<std::uint32_t>(std::min(input_absolute_count_, numInputChannels));
    io_meters.output_count = static_cast<std::uint32_t>(std::min(output_absolute_count_, numOutputChannels));
    for (std::uint32_t slot = 0; slot < io_meters.input_count; ++slot) {
        double peak = 0.0, rms = 0.0;
        meter_channel(inputChannelData != nullptr ? inputChannelData[slot] : nullptr, numSamples, peak, rms);
        io_meters.inputs[slot] = IOMeterValue{input_absolute_channels_[slot], static_cast<float>(peak),
                                              static_cast<float>(rms), peak >= 1.0};
    }

    // --- Diagnostic: log input buffer state on first few callbacks. ---
    // If input_l/input_r are null, the ASIO driver isn't providing input
    // buffers and meters will be zero. If they're non-null but peak is 0,
    // the input is genuinely silent.
    if (n <= 3) {
        RT_DBG_LOGF("callback #%llu: input_l=%p input_r=%p in_peak[L=%.6f R=%.6f] has_graph=%d",
                    static_cast<unsigned long long>(n),
                    static_cast<const void*>(input_l), static_cast<const void*>(input_r),
                    in_peak_l, in_peak_r,
                    (graph_snapshot_.load(std::memory_order_acquire) != nullptr) ? 1 : 0);
    }

    // Determine the active processing mode. The unconditional input->output
    // pass-through must only happen in pure bypass mode (no graph, no plugin).
    // When a graph or plugin is active, outputs are cleared first so that only
    // signal routed through the graph reaches the outputs — matching the
    // expected DAW behavior where unconnected input produces no output.
    auto* plugin = active_plugin_.load(std::memory_order_acquire);
    auto* graph = graph_snapshot_.load(std::memory_order_acquire);
    const bool has_graph = graph != nullptr;
    const bool has_plugin = plugin != nullptr && !plugin->isSuspended();
    const auto process_sample_rate =
        sample_rate_.load(std::memory_order_relaxed);
    std::uint64_t block_start_ns = 0;
    if (has_graph || has_plugin) {
        const auto monotonic_now = midi_monotonic_time_ns();
        block_start_ns = monotonic_now;
        if (context.hostTimeNs != nullptr) {
            const auto host_ns = *context.hostTimeNs;
            const auto distance = host_ns > monotonic_now
                                      ? host_ns - monotonic_now
                                      : monotonic_now - host_ns;
            if (distance <= 60'000'000'000ULL) block_start_ns = host_ns;
        }
    }

    if (!has_graph && !has_plugin) {
        // Pure bypass mode: copy input to output with input gain applied.
        const int passthrough_channels = std::min(numInputChannels, numOutputChannels);
        for (int ch = 0; ch < passthrough_channels; ++ch) {
            auto* out = outputChannelData != nullptr ? outputChannelData[ch] : nullptr;
            const auto* in = inputChannelData != nullptr ? inputChannelData[ch] : nullptr;
            if (out == nullptr) {
                continue;
            }
            if (in != nullptr) {
                copy_with_gain(out, in, numSamples, input_gain);
            } else {
                juce::FloatVectorOperations::clear(out, numSamples);
            }
        }
        for (int ch = passthrough_channels; ch < numOutputChannels; ++ch) {
            if (auto* out = outputChannelData != nullptr ? outputChannelData[ch] : nullptr) {
                juce::FloatVectorOperations::clear(out, numSamples);
            }
        }
    } else {
        // Graph or plugin active: clear all outputs first. Only signal routed
        // through the graph (or processed by the plugin) will reach the outputs.
        for (int ch = 0; ch < numOutputChannels; ++ch) {
            if (auto* out = outputChannelData != nullptr ? outputChannelData[ch] : nullptr) {
                juce::FloatVectorOperations::clear(out, numSamples);
            }
        }
    }

    if (has_plugin && !has_graph && numOutputChannels > 0) {
        bool all_outputs_valid = outputChannelData != nullptr;
        for (int ch = 0; ch < numOutputChannels; ++ch) {
            all_outputs_valid = all_outputs_valid && outputChannelData[ch] != nullptr;
        }

        if (all_outputs_valid) {
            juce::AudioBuffer<float> buffer(outputChannelData, numOutputChannels, numSamples);
            // Feed the ASIO input signal into the plugin buffer (previously this was
            // zeroed, so the plugin processed silence). See issue: plugin-audio-static.md (H2).
            const int copyCh = std::min(numInputChannels, numOutputChannels);
            for (int ch = 0; ch < copyCh; ++ch) {
                if (inputChannelData != nullptr && inputChannelData[ch] != nullptr) {
                    juce::FloatVectorOperations::copyWithMultiply(
                        buffer.getWritePointer(ch), inputChannelData[ch], input_gain, numSamples);
                }
            }
            auto& midi_messages = standalone_midi_buffer_;
            midi_messages.clear();
            try {
                const ScopedLivePlayHead playhead{
                    *plugin, block_start_ns, block_start_samples,
                    process_sample_rate};
                plugin->processBlock(buffer, midi_messages);
                if (!midi_buffer_fits_short_message_budget(
                        midi_messages,
                        safety_limits::kMidiPluginOutputEventsPerBlock *
                            safety_limits::kMidiBufferBytesPerShortEvent)) {
                    active_plugin_.store(nullptr, std::memory_order_release);
                    buffer.clear();
                }
            } catch (...) {
                active_plugin_.store(nullptr, std::memory_order_release);
                buffer.clear();
                RT_DBG_LOGF("audioDeviceIOCallback: active plugin threw exception - disabling plugin");
            }
            midi_messages.clear();
        }
    }

    if (has_graph) {
        const auto graph_generation = graph->generation;
        process_graph(*graph, inputChannelData, numInputChannels,
                      outputChannelData, numOutputChannels, numSamples, input_gain,
                      block_start_ns, block_start_samples,
                      process_sample_rate);
        // This is deliberately the final access associated with this graph.
        // A release store proves that this non-reentrant callback has finished
        // every use of this and all older published generations.
        completed_graph_generation_.store(graph_generation, std::memory_order_release);
    }

    // The outputs were silent until now, so a graph that starts mid-signal would
    // click. Ramp up once per mute; every later block is left untouched.
    if (!live_) {
        live_ = true;
        fade_in_position_ = 0;
    }
    const int fade_from = fade_in_position_;
    const int fade_frames =
        std::clamp(numSamples, 0, fade_in_length_ - fade_from);
    fade_in_position_ += fade_frames;

    double out_peak_l = 0.0;
    double out_peak_r = 0.0;
    double out_rms_l = 0.0;
    double out_rms_r = 0.0;
    for (int ch = 0; ch < numOutputChannels; ++ch) {
        auto* out = outputChannelData != nullptr ? outputChannelData[ch] : nullptr;
        apply_fade_in(out, fade_frames, fade_from, fade_in_length_);
        if (ch == 0) {
            apply_gain_and_meter(out, numSamples, output_gain, out_peak_l, out_rms_l);
        } else if (ch == 1) {
            apply_gain_and_meter(out, numSamples, output_gain, out_peak_r, out_rms_r);
        } else {
            apply_gain(out, numSamples, output_gain);
        }
        if (ch < output_absolute_count_) {
            double peak = 0.0, rms = 0.0;
            meter_channel(out, numSamples, peak, rms);
            io_meters.outputs[static_cast<std::size_t>(ch)] =
                IOMeterValue{output_absolute_channels_[static_cast<std::size_t>(ch)],
                             static_cast<float>(peak), static_cast<float>(rms), peak >= 1.0};
        }
    }

    // The main output is final here; the tap only copies it. Its time counts
    // towards the load measured below.
    with_post_fader_tap([&](PostFaderTap& tap) {
        const int channels =
            outputChannelData != nullptr
                ? std::min(numOutputChannels, output_absolute_count_)
                : 0;
        tap.on_block(outputChannelData, output_absolute_channels_.data(),
                     channels, numSamples);
    });

    const auto end = juce::Time::getHighResolutionTicks();
    const double elapsed_seconds =
        juce::Time::highResolutionTicksToSeconds(end - start);
    const double sr = sample_rate_.load(std::memory_order_acquire);
    const double budget_seconds = sr > 0.0 && numSamples > 0
                                      ? static_cast<double>(numSamples) / sr
                                      : 0.0;
    const bool xrun = budget_seconds > 0.0 && elapsed_seconds > budget_seconds;
    if (xrun) {
        xrun_count_.fetch_add(1, std::memory_order_relaxed);
    }

    const double cpu_load = budget_seconds > 0.0 ? elapsed_seconds / budget_seconds : 0.0;
    const double headroom_us =
        budget_seconds > 0.0 ? (budget_seconds - elapsed_seconds) * 1'000'000.0 : 0.0;
    const bool pushed = telemetry_fifo_.push(TelemetryRecord{cpu_load, headroom_us, xrun,
                                          in_peak_l, in_peak_r, in_rms_l, in_rms_r,
                                          out_peak_l, out_peak_r, out_rms_l, out_rms_r});
    io_meter_fifo_.push(io_meters); // bounded drop-new policy; never blocks audio
    // --- Diagnostic: log the first push and any FIFO-full drops. ---
    // If the first push logs but publish_telemetry still sees count==0, the
    // FIFO pop side is broken. If pushes start failing (FIFO full), the
    // control thread isn't draining telemetry fast enough.
    if (!pushed) {
        // FIFO full — drop. Log occasionally (every 1000th drop) to avoid
        // flooding the real-time thread.
        static std::atomic<std::uint64_t> drop_count{0};
        const auto d = drop_count.fetch_add(1, std::memory_order_relaxed) + 1;
        if (d <= 10 || d % 1000 == 0) {
            RT_DBG_LOGF("telemetry_fifo push FAILED (full) — drop #%llu",
                        static_cast<unsigned long long>(d));
        }
    } else if (n == 1) {
        RT_DBG_LOG("telemetry_fifo: first push OK");
    }
    completed_callback_count_.store(n, std::memory_order_release);
}

std::uint64_t AudioEngineCallback::xrun_count() const noexcept {
    return xrun_count_.load(std::memory_order_acquire);
}

std::uint64_t AudioEngineCallback::callback_count() const noexcept {
    return callback_count_.load(std::memory_order_acquire);
}

// --- Diagnostic accessors (debug logging only) ---------------------------
bool AudioEngineCallback::about_to_start_called() const noexcept {
    return about_to_start_called_.load(std::memory_order_acquire);
}

bool AudioEngineCallback::stopped_called() const noexcept {
    return stopped_called_.load(std::memory_order_acquire);
}

std::uint64_t AudioEngineCallback::start_generation() const noexcept {
    return start_generation_.load(std::memory_order_acquire);
}

bool AudioEngineCallback::consume_device_error() noexcept {
    return device_error_.exchange(false, std::memory_order_acq_rel);
}

bool AudioEngineCallback::device_error_pending() const noexcept {
    return device_error_.load(std::memory_order_acquire);
}

bool AudioEngineCallback::device_playing() const noexcept {
    return device_playing_.load(std::memory_order_acquire);
}

int AudioEngineCallback::device_xruns() const noexcept {
    return device_xruns_.load(std::memory_order_acquire);
}

std::uint64_t AudioEngineCallback::last_callback_time_ms() const noexcept {
    return last_callback_time_ms_.load(std::memory_order_acquire);
}

// --- Advisory callback-arrival diagnostics (telemetry only) ---------------
// High-resolution ticks are converted to microseconds on this non-RT
// consumer side. These values feed no health/reconnect/cadence decision.
std::int64_t AudioEngineCallback::arrival_latest_gap_us() const noexcept {
    const auto ticks = arrival_.latest_gap();
    return static_cast<std::int64_t>(std::llround(
        juce::Time::highResolutionTicksToSeconds(ticks) * 1'000'000.0));
}

std::int64_t AudioEngineCallback::arrival_max_gap_us() const noexcept {
    const auto ticks = arrival_.max_gap();
    return static_cast<std::int64_t>(std::llround(
        juce::Time::highResolutionTicksToSeconds(ticks) * 1'000'000.0));
}

std::uint64_t AudioEngineCallback::arrival_late_count() const noexcept {
    return arrival_.late_count();
}

// --- Opt-in MMCSS experiment (default off; telemetry only) ----------------
bool AudioEngineCallback::rt_boost_requested() const noexcept {
    return rt_boost_requested_.load(std::memory_order_acquire);
}

RtBoostStatus AudioEngineCallback::rt_boost_status() const noexcept {
    return rt_boost_status_.load(std::memory_order_acquire);
}

unsigned long AudioEngineCallback::rt_boost_error() const noexcept {
    return rt_boost_error_.load(std::memory_order_acquire);
}

double AudioEngineCallback::sample_rate() const noexcept {
    return sample_rate_.load(std::memory_order_acquire);
}

int AudioEngineCallback::buffer_size() const noexcept {
    return buffer_size_.load(std::memory_order_acquire);
}

int AudioEngineCallback::input_channels() const noexcept {
    return input_channels_.load(std::memory_order_acquire);
}

int AudioEngineCallback::output_channels() const noexcept {
    return output_channels_.load(std::memory_order_acquire);
}

std::uint64_t AudioEngineCallback::completed_graph_generation() const noexcept {
    return completed_graph_generation_.load(std::memory_order_acquire);
}

std::uint64_t AudioEngineCallback::completed_callback_count() const noexcept {
    return completed_callback_count_.load(std::memory_order_acquire);
}

#if PATCHTRAY_NATIVE_TESTS
void AudioEngineCallback::process_graph_for_test(GraphSnapshot& graph,
                                                 int numSamples,
                                                 std::uint64_t blockStartNs,
                                                 std::int64_t blockStartSamples,
                                                 double sampleRate) noexcept {
    process_graph(graph, nullptr, 0, nullptr, 0, numSamples, 1.0f,
                  blockStartNs, blockStartSamples, sampleRate);
}
#endif

void AudioEngineCallback::process_graph(GraphSnapshot& graph,
                                        const float* const* inputChannelData,
                                        int numInputChannels,
                                        float* const* outputChannelData,
                                        int numOutputChannels,
                                        int numSamples,
                                        float input_gain,
                                        std::uint64_t block_start_ns,
                                        std::int64_t block_start_samples,
                                        double sample_rate) noexcept {
    // Graph buffers are allocated off the audio thread. A later device switch
    // may report a larger block than the snapshot was built for; do not let
    // AudioBuffer::setSize allocate (or throw into this noexcept callback).
    // Outputs were already cleared by the caller, so the safe fallback is one
    // silent block until the control thread republishes a compatible graph.
    if (numSamples <= 0 || numSamples > graph.max_block_size) {
        return;
    }
    const auto node_count = graph.nodes.size();
    if (graph.input_buffers.size() < node_count ||
        graph.output_buffers.size() < node_count ||
        graph.incoming_routes.size() < node_count ||
        graph.midi_source_buffers.size() < graph.midi_sources.size()) {
        return;
    }

    // --- Diagnostic: log the first process_graph call to verify the graph is
    // active and see the channel counts. Subsequent calls are silent.
    const auto pg_n = pg_count_.fetch_add(1, std::memory_order_relaxed) + 1;
    if (pg_n == 1) {
        RT_DBG_LOGF("process_graph FIRST CALL: nodes=%zu routes=%zu numIn=%d numOut=%d numSamples=%d",
                    graph.nodes.size(), graph.compiled_device_outputs.size(),
                    numInputChannels, numOutputChannels, numSamples);
    }

    // Device callbacks should report an ordinary audio rate. Sanitize hostile
    // or corrupt values before the floating-point result is converted to an
    // integer timestamp (converting NaN/Inf is undefined in C++).
    const auto safe_sample_rate =
        std::isfinite(sample_rate) && sample_rate >= 1'000.0 &&
                sample_rate <= 1'000'000.0
            ? sample_rate
            : 48'000.0;
    const auto block_duration_ns = static_cast<std::uint64_t>(
        std::ceil(static_cast<double>(numSamples) * 1'000'000'000.0 /
                  safe_sample_rate));
    const auto block_end_ns = block_duration_ns >
            std::numeric_limits<std::uint64_t>::max() - block_start_ns
        ? std::numeric_limits<std::uint64_t>::max()
        : block_start_ns + block_duration_ns;

    // Drain each physical source at most once. A global budget bounds callback
    // work under simultaneous USB bursts; the rotating start avoids starving
    // later sources while their fixed FIFOs absorb the remainder.
    const auto source_count = graph.midi_sources.size();
    const auto source_start = source_count == 0
                                  ? 0
                                  : midi_source_drain_cursor_ % source_count;
    std::size_t total_drained = 0;
    for (std::size_t offset = 0; offset < source_count; ++offset) {
        const auto source_index = (source_start + offset) % source_count;
        if (graph.midi_source_buffers[source_index] == nullptr) continue;
        auto& source_buffer = *graph.midi_source_buffers[source_index];
        source_buffer.clear();
        const auto& source = graph.midi_sources[source_index];
        if (!source) continue;

        try {
            if (source->consume_panic_request()) {
                source->discard_queued();
                inject_midi_panic(source_buffer, 0xffffu);
                continue;
            }
            if (total_drained >= safety_limits::kMidiEventsPerBlock) continue;

            const auto source_budget = std::min(
                safety_limits::kMidiEventsPerSourcePerBlock,
                safety_limits::kMidiEventsPerBlock - total_drained);
            std::size_t drained = 0;
            MidiPacket packet;
            while (drained < source_budget && source->peek(packet)) {
                if (packet.timestamp_ns >= block_end_ns) break;
                source->pop();
                const auto delta_ns = packet.timestamp_ns > block_start_ns
                                          ? packet.timestamp_ns - block_start_ns
                                          : 0;
                const auto sample_offset = std::clamp(
                    static_cast<int>(static_cast<double>(delta_ns) *
                                     safe_sample_rate / 1'000'000'000.0),
                    0, numSamples - 1);
                source_buffer.addEvent(packet.data.data(), packet.size,
                                       sample_offset);
                ++drained;
            }
            total_drained += drained;
        } catch (...) {
            source_buffer.clear();
            source->request_panic();
        }
    }
    if (source_count != 0) {
        midi_source_drain_cursor_ = (source_start + 1) % source_count;
    }

    for (std::size_t i = 0; i < graph.nodes.size(); ++i) {
        auto& node = graph.nodes[i];
        if (graph.input_buffers[i] == nullptr ||
            graph.output_buffers[i] == nullptr) {
            return;
        }
        auto& in_buf = *graph.input_buffers[i];
        auto& out_buf = *graph.output_buffers[i];
        in_buf.setSize(in_buf.getNumChannels(), numSamples, false, false, true);
        out_buf.setSize(out_buf.getNumChannels(), numSamples, false, false, true);
        const int workSamples = std::min({numSamples, in_buf.getNumSamples(), out_buf.getNumSamples()});
        jassert(workSamples == numSamples);  // buffers should be pre-allocated to max
        in_buf.clear();
        out_buf.clear();

        if (node.kind == NodeKind::Input) {
            if (i >= graph.compiled_input_slots.size()) continue;
            // --- Diagnostic: log first-call input node channel mapping. ---
            if (pg_n == 1) {
                RT_DBG_LOGF("  input node[%zu]: copying min(numIn=%d, num_out=%d) channels",
                            i, numInputChannels, node.num_outputs);
            }
            const auto& slots = graph.compiled_input_slots[i];
            for (int ch = 0;
                 ch < node.num_outputs &&
                 ch < static_cast<int>(slots.size()) &&
                 ch < out_buf.getNumChannels(); ++ch) {
                const int slot = slots[static_cast<std::size_t>(ch)];
                if (slot >= 0 && slot < numInputChannels && inputChannelData != nullptr && inputChannelData[slot] != nullptr) {
                    copy_with_gain(out_buf.getWritePointer(ch), inputChannelData[slot], workSamples, input_gain);
                } else if (pg_n == 1) {
                    RT_DBG_LOGF("  input node[%zu]: local ch%d dense slot %d unavailable",
                                i, ch, slot);
                }
            }
            continue;
        }

        if (node.kind == NodeKind::MidiInput) {
            continue;
        }

        for (const auto& route : graph.incoming_routes[i]) {
            if (route.source_node >= graph.output_buffers.size() ||
                graph.output_buffers[route.source_node] == nullptr ||
                route.source_channel < 0 || route.target_channel < 0) {
                continue;
            }
            auto& src = *graph.output_buffers[route.source_node];
            if (route.source_channel >= src.getNumChannels() ||
                route.target_channel >= in_buf.getNumChannels()) {
                continue;
            }
            in_buf.addFrom(route.target_channel, 0, src, route.source_channel, 0, workSamples);
        }

        if (node.kind == NodeKind::Plugin) {
            const auto finalize_unprocessed_runtime_transition = [&node] {
                bool reset_required = false;
                if (node.bypass_pending.exchange(
                        false, std::memory_order_acq_rel)) {
                    node.bypass_active.store(true, std::memory_order_release);
                    reset_required = true;
                }
                if (node.mute_pending.exchange(false,
                                               std::memory_order_acq_rel)) {
                    node.mute_active.store(true, std::memory_order_release);
                    reset_required = true;
                }
                if (reset_required) {
                    node.runtime_reset_required.store(
                        true, std::memory_order_release);
                }
            };
            if (i >= graph.midi_work_buffers.size() ||
                graph.midi_work_buffers[i] == nullptr ||
                i >= graph.incoming_midi_routes.size()) {
                node.failed.store(true, std::memory_order_release);
                out_buf.clear();
                finalize_unprocessed_runtime_transition();
                continue;
            }
            auto& midi = *graph.midi_work_buffers[i];
            midi.clear();
            try {
                std::array<juce::MidiBufferIterator,
                           safety_limits::kMidiInputNodes> cursors{};
                std::array<juce::MidiBufferIterator,
                           safety_limits::kMidiInputNodes> ends{};
                std::array<std::uint16_t,
                           safety_limits::kMidiInputNodes> channel_masks{};
                std::size_t stream_count = 0;
#if PATCHTRAY_NATIVE_TESTS
                std::size_t fan_in_events = 0;
                std::size_t fan_in_cursor_inspections = 0;
#endif
                for (const auto& route : graph.incoming_midi_routes[i]) {
                    if (stream_count >= cursors.size() ||
                        route.source_index >= graph.midi_source_buffers.size() ||
                        graph.midi_source_buffers[route.source_index] == nullptr) {
                        continue;
                    }
                    const auto& source_buffer =
                        *graph.midi_source_buffers[route.source_index];
                    cursors[stream_count] = source_buffer.cbegin();
                    ends[stream_count] = source_buffer.cend();
                    channel_masks[stream_count] = route.channel_mask;
                    ++stream_count;
                }

                // Each source is already ordered. The fixed-size k-way merge
                // preserves timestamp and route order, and the raw destination
                // append avoids MidiBuffer::addEvent's from-the-start scan.
                bool fan_in_valid = true;
                for (;;) {
                    std::size_t selected = stream_count;
                    int selected_sample = 0;
                    for (std::size_t stream = 0; stream < stream_count; ++stream) {
#if PATCHTRAY_NATIVE_TESTS
                        ++fan_in_cursor_inspections;
#endif
                        while (cursors[stream] != ends[stream] &&
                               !midi_channel_allowed(*cursors[stream],
                                                     channel_masks[stream])) {
                            ++cursors[stream];
                        }
                        if (cursors[stream] == ends[stream]) continue;
                        const auto metadata = *cursors[stream];
                        if (selected == stream_count ||
                            metadata.samplePosition < selected_sample) {
                            selected = stream;
                            selected_sample = metadata.samplePosition;
                        }
                    }
                    if (selected == stream_count) break;
                    const auto metadata = *cursors[selected];
                    if (!append_sorted_midi_event(midi, metadata)) {
                        fan_in_valid = false;
                        break;
                    }
#if PATCHTRAY_NATIVE_TESTS
                    ++fan_in_events;
#endif
                    ++cursors[selected];
                }
#if PATCHTRAY_NATIVE_TESTS
                midi_fan_in_events_for_test_ = fan_in_events;
                midi_fan_in_cursor_inspections_for_test_ =
                    fan_in_cursor_inspections;
#endif
                if (!fan_in_valid) {
                    node.failed.store(true, std::memory_order_release);
                    out_buf.clear();
                    midi.clear();
                    finalize_unprocessed_runtime_transition();
                    continue;
                }
            } catch (...) {
                node.failed.store(true, std::memory_order_release);
                out_buf.clear();
                midi.clear();
                finalize_unprocessed_runtime_transition();
                continue;
            }
            const bool mute_pending =
                node.mute_pending.load(std::memory_order_acquire);
            const bool bypass_pending =
                node.bypass_pending.load(std::memory_order_acquire);
            if (!node.mute_active.load(std::memory_order_acquire) ||
                mute_pending) {
                const int copy_channels = std::min(in_buf.getNumChannels(), out_buf.getNumChannels());
                for (int ch = 0; ch < copy_channels; ++ch) {
                    out_buf.copyFrom(ch, 0, in_buf, ch, 0, workSamples);
                }
                if ((!node.bypass_active.load(std::memory_order_acquire) ||
                     bypass_pending) &&
                    !node.failed.load(std::memory_order_acquire) &&
                    node.plugin != nullptr && !node.plugin->isSuspended()) {
                    try {
                        if (node.midi_panic_required.exchange(
                                false, std::memory_order_acq_rel)) {
                            inject_midi_panic(midi, 0xffffu);
                        }

                        std::size_t input_midi_bytes = 0;
                        if (!midi_buffer_fits_short_message_budget(
                                midi, std::numeric_limits<std::size_t>::max(),
                                &input_midi_bytes)) {
                            node.failed.store(true, std::memory_order_release);
                            out_buf.clear();
                        } else {
                            // Graph compilation reserved the accepted output
                            // budget plus one maximum-sized rejection guard.
                            // JUCE cannot make MidiBuffer itself fixed-capacity;
                            // this ensures the first over-budget short event or
                            // any legal-sized SysEx can be rejected here without
                            // a callback-time host-buffer growth. An in-process
                            // plug-in still receives JUCE's concrete MidiBuffer
                            // and can append an unbounded burst before returning;
                            // the host cannot intercept that native-code misuse
                            // without a JUCE/API fork, so the check below fails
                            // the node at the first observable boundary.
                            const ScopedLivePlayHead playhead{
                                *node.plugin, block_start_ns,
                                block_start_samples, sample_rate};
                            node.plugin->processBlock(out_buf, midi);
                            // A runtime hard bypass/mute becomes active only
                            // after this final block has delivered the pending
                            // all-notes-off/reset MIDI. No lock or allocation is
                            // introduced on the callback.
                            if (bypass_pending &&
                                node.bypass_pending.exchange(
                                    false, std::memory_order_acq_rel)) {
                                node.bypass_active.store(
                                    true, std::memory_order_release);
                            }
                            if (mute_pending &&
                                node.mute_pending.exchange(
                                    false, std::memory_order_acq_rel)) {
                                node.mute_active.store(
                                    true, std::memory_order_release);
                            }
                            const auto maximum_returned_bytes =
                                input_midi_bytes +
                                safety_limits::kMidiPluginOutputEventsPerBlock *
                                    safety_limits::kMidiBufferBytesPerShortEvent;
                            if (!midi_buffer_fits_short_message_budget(
                                    midi, maximum_returned_bytes)) {
                                node.failed.store(true,
                                                  std::memory_order_release);
                                out_buf.clear();
                            }
                        }
                    } catch (...) {
                        node.failed.store(true, std::memory_order_release);
                        out_buf.clear();
                        midi.clear();
                        RT_DBG_LOGF("process_graph: plugin node %zu threw exception - marking failed, bypassing",
                                    i);
                    }
                    midi.clear();
                }
            }
            // Suspended, failed, throwing, or otherwise unprocessable plug-ins
            // cannot consume a final panic block. Complete the requested hard
            // state and let the control thread perform the reset fallback.
            finalize_unprocessed_runtime_transition();
        } else if (node.kind == NodeKind::Output) {
            const int copy_channels = std::min(in_buf.getNumChannels(), out_buf.getNumChannels());
            for (int ch = 0; ch < copy_channels; ++ch) {
                out_buf.copyFrom(ch, 0, in_buf, ch, 0, workSamples);
            }
        }
    }

    for (const auto& output : graph.compiled_device_outputs) {
        if (outputChannelData == nullptr || output.callback_slot < 0 ||
            output.callback_slot >= numOutputChannels ||
            outputChannelData[output.callback_slot] == nullptr ||
            output.node >= graph.output_buffers.size() ||
            graph.output_buffers[output.node] == nullptr) {
            continue;
        }
        auto& src = *graph.output_buffers[output.node];
        if (output.local_channel < 0 || output.local_channel >= src.getNumChannels()) {
            continue;
        }
        const int workSamples = std::min(numSamples, src.getNumSamples());
        juce::FloatVectorOperations::add(
            outputChannelData[output.callback_slot],
            src.getReadPointer(output.local_channel), workSamples);
    }
}

}  // namespace patchtray
