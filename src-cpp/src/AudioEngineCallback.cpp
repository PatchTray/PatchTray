#include "AudioEngineCallback.h"

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <cstdarg>
#include <cstdio>
#include <cstdint>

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

}  // namespace

AudioEngineCallback::AudioEngineCallback(TelemetryFIFO<4096>& telemetry_fifo,
                                         std::atomic<double>& input_gain,
                                         std::atomic<double>& output_gain)
    : telemetry_fifo_(telemetry_fifo),
      input_gain_(input_gain),
      output_gain_(output_gain) {}

void AudioEngineCallback::set_active_plugin(juce::AudioPluginInstance* plugin) noexcept {
    active_plugin_.store(plugin, std::memory_order_release);
}

void AudioEngineCallback::set_active_plugin_param_changes(ParamChangeFIFO<256>* fifo) noexcept {
    active_plugin_param_changes_.store(fifo, std::memory_order_release);
}

void AudioEngineCallback::set_graph_snapshot(GraphSnapshot* snapshot) noexcept {
    graph_snapshot_.store(snapshot, std::memory_order_release);
}

void AudioEngineCallback::audioDeviceAboutToStart(juce::AudioIODevice* device) {
    const double sr = device != nullptr ? device->getCurrentSampleRate() : 0.0;
    const int bs = device != nullptr ? device->getCurrentBufferSizeSamples() : 0;
    sample_rate_.store(sr, std::memory_order_release);
    buffer_size_.store(bs, std::memory_order_release);
    input_channels_.store(device != nullptr ? device->getActiveInputChannels().countNumberOfSetBits() : 0,
                            std::memory_order_release);
    output_channels_.store(device != nullptr ? device->getActiveOutputChannels().countNumberOfSetBits() : 0,
                             std::memory_order_release);
    xrun_count_.store(0, std::memory_order_release);
    // Note: do NOT reset telemetry_fifo_ here. Resetting the FIFO on every
    // device start wipes pending telemetry records before the control thread
    // can consume them, causing publish_telemetry to see count==0.

    // --- Diagnostic: confirm JUCE actually entered the callback lifecycle. ---
    // If this never logs while isPlaying()==true, JUCE started the device
    // stream but never wired up our AudioIODeviceCallback (H1/H5).
    const auto prev_cb = callback_count_.load(std::memory_order_relaxed);
    about_to_start_called_.store(true, std::memory_order_release);
    stopped_called_.store(false, std::memory_order_release);
    dbg_logf("audioDeviceAboutToStart: device=%p sr=%.1f bs=%d inCh=%d outCh=%d prev_callback_count=%llu",
             static_cast<void*>(device), sr, bs,
             device != nullptr ? device->getActiveInputChannels().countNumberOfSetBits() : 0,
             device != nullptr ? device->getActiveOutputChannels().countNumberOfSetBits() : 0,
             static_cast<unsigned long long>(prev_cb));
    pg_count_.store(0, std::memory_order_relaxed);
}

void AudioEngineCallback::audioDeviceStopped() {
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
    stopped_called_.store(true, std::memory_order_release);
    dbg_logf("audioDeviceStopped: stream torn down (callback fired %llu times total)",
             static_cast<unsigned long long>(cb));
}

void AudioEngineCallback::audioDeviceIOCallbackWithContext(const float* const* inputChannelData,
                                                           int numInputChannels,
                                                           float* const* outputChannelData,
                                                           int numOutputChannels,
                                                           int numSamples,
                                                           const juce::AudioIODeviceCallbackContext&) {
    const auto start = juce::Time::getHighResolutionTicks();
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

    double in_peak_l = 0.0;
    double in_peak_r = 0.0;
    double in_rms_l = 0.0;
    double in_rms_r = 0.0;
    const auto* input_l = inputChannelData != nullptr && numInputChannels > 0 ? inputChannelData[0] : nullptr;
    const auto* input_r = inputChannelData != nullptr && numInputChannels > 1 ? inputChannelData[1] : nullptr;
    meter_channel(input_l, numSamples, in_peak_l, in_rms_l);
    meter_channel(input_r, numSamples, in_peak_r, in_rms_r);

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
            // Phase 7: drain host-initiated parameter changes before processBlock.
            // MVP path: apply via AudioProcessorParameter::setValue (NOT sample-
            // accurate, but correct and simple). The proper IParameterChanges +
            // addPoint(0, value, index) path is deferred (TODO Phase 7+).
            if (auto* fifo = active_plugin_param_changes_.load(std::memory_order_acquire)) {
                std::uint32_t pid = 0;
                double pval = 0.0;
                auto& params = plugin->getParameters();
                while (fifo->pop(pid, pval)) {
                    if (pid < static_cast<std::uint32_t>(params.size())) {
                        params[static_cast<int>(pid)]->setValue(static_cast<float>(pval));
                    }
                }
            }
            juce::MidiBuffer midi_messages;
            try {
                plugin->processBlock(buffer, midi_messages);
            } catch (...) {
                active_plugin_.store(nullptr, std::memory_order_release);
                buffer.clear();
                midi_messages.clear();
                RT_DBG_LOGF("audioDeviceIOCallback: active plugin threw exception - disabling plugin");
            }
        }
    }

    if (has_graph) {
        process_graph(*graph, inputChannelData, numInputChannels,
                      outputChannelData, numOutputChannels, numSamples, input_gain);
    }

    double out_peak_l = 0.0;
    double out_peak_r = 0.0;
    double out_rms_l = 0.0;
    double out_rms_r = 0.0;
    for (int ch = 0; ch < numOutputChannels; ++ch) {
        auto* out = outputChannelData != nullptr ? outputChannelData[ch] : nullptr;
        if (ch == 0) {
            apply_gain_and_meter(out, numSamples, output_gain, out_peak_l, out_rms_l);
        } else if (ch == 1) {
            apply_gain_and_meter(out, numSamples, output_gain, out_peak_r, out_rms_r);
        } else {
            apply_gain(out, numSamples, output_gain);
        }
    }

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

std::uint64_t AudioEngineCallback::last_callback_time_ms() const noexcept {
    return last_callback_time_ms_.load(std::memory_order_acquire);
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

void AudioEngineCallback::process_graph(GraphSnapshot& graph,
                                        const float* const* inputChannelData,
                                        int numInputChannels,
                                        float* const* outputChannelData,
                                        int numOutputChannels,
                                        int numSamples,
                                        float input_gain) noexcept {
    // --- Diagnostic: log the first process_graph call to verify the graph is
    // active and see the channel counts. Subsequent calls are silent.
    const auto pg_n = pg_count_.fetch_add(1, std::memory_order_relaxed) + 1;
    if (pg_n == 1) {
        RT_DBG_LOGF("process_graph FIRST CALL: nodes=%zu conns=%zu numIn=%d numOut=%d numSamples=%d",
                    graph.nodes.size(), graph.connections.size(),
                    numInputChannels, numOutputChannels, numSamples);
        for (const auto& c : graph.connections) {
            RT_DBG_LOGF("  conn %s[ch%d] -> %s[ch%d]",
                        c.source_node_id.toStdString().c_str(), c.source_channel,
                        c.target_node_id.toStdString().c_str(), c.target_channel);
        }
    }

    // LAYER 3: log buffer sizing on the first call so we can confirm the
    // pre-allocation (set_graph) matches the RT sizing formula and that
    // setSize(avoidReallocating=true) never reallocates. Scoped block keeps
    // the diagnostic loop index from shadowing the main loop's `i`.
    if (pg_n == 1) {
        for (std::size_t di = 0; di < graph.nodes.size(); ++di) {
            auto& dnode = graph.nodes[di];
            auto& d_in_buf = *graph.input_buffers[di];
            auto& d_out_buf = *graph.output_buffers[di];
            int plugin_in = -1, plugin_out = -1;
            if (dnode.type == "plugin" && dnode.plugin != nullptr) {
                plugin_in = dnode.plugin->getTotalNumInputChannels();
                plugin_out = dnode.plugin->getTotalNumOutputChannels();
            }
            RT_DBG_LOGF("  node[%s] type=%s num_in=%d num_out=%d plugin_in=%d plugin_out=%d "
                        "in_buf_ch=%d out_buf_ch=%d out_buf_alloc_samples=%d",
                        dnode.id.toStdString().c_str(), dnode.type.toStdString().c_str(),
                        dnode.num_inputs, dnode.num_outputs, plugin_in, plugin_out,
                        d_in_buf.getNumChannels(), d_out_buf.getNumChannels(),
                        d_out_buf.getNumSamples());
        }
    }

    juce::MidiBuffer midi;

    for (std::size_t i = 0; i < graph.nodes.size(); ++i) {
        auto& node = graph.nodes[i];
        auto& in_buf = *graph.input_buffers[i];
        auto& out_buf = *graph.output_buffers[i];
        in_buf.setSize(std::max(1, node.num_inputs), numSamples, false, false, true);
        int out_ch;
        if (node.type == "plugin") {
            out_ch = std::max({1, node.num_inputs, node.num_outputs});
            if (node.plugin != nullptr) {
                const int plugin_in = node.plugin->getTotalNumInputChannels();
                const int plugin_out = node.plugin->getTotalNumOutputChannels();
                if (plugin_in > 0) out_ch = std::max(out_ch, plugin_in);
                if (plugin_out > 0) out_ch = std::max(out_ch, plugin_out);
            }
        } else {
            out_ch = std::max(1, node.num_outputs);
        }
        out_buf.setSize(out_ch, numSamples, false, false, true);
        const int workSamples = std::min({numSamples, in_buf.getNumSamples(), out_buf.getNumSamples()});
        jassert(workSamples == numSamples);  // buffers should be pre-allocated to max
        in_buf.clear();
        out_buf.clear();

        if (node.type == "input") {
            // --- Diagnostic: log first-call input node channel mapping. ---
            if (pg_n == 1) {
                RT_DBG_LOGF("  input node[%s]: copying min(numIn=%d, num_out=%d) channels",
                            node.id.toStdString().c_str(), numInputChannels, node.num_outputs);
            }
            for (int ch = 0; ch < std::min(numInputChannels, node.num_outputs); ++ch) {
                if (inputChannelData != nullptr && inputChannelData[ch] != nullptr) {
                    copy_with_gain(out_buf.getWritePointer(ch), inputChannelData[ch], workSamples, input_gain);
                } else if (pg_n == 1) {
                    RT_DBG_LOGF("  input node[%s]: ch%d inputChannelData is NULL — no signal copied",
                                node.id.toStdString().c_str(), ch);
                }
            }
            continue;
        }

        for (const auto& c : graph.connections) {
            if (c.target_node_id != node.id || c.target_channel < 0 || c.target_channel >= in_buf.getNumChannels()) {
                continue;
            }
            auto it = graph.node_index.find(c.source_node_id_str);
            if (it == graph.node_index.end()) {
                continue;
            }
            auto& src = *graph.output_buffers[it->second];
            if (c.source_channel >= 0 && c.source_channel < src.getNumChannels()) {
                in_buf.addFrom(c.target_channel, 0, src, c.source_channel, 0, workSamples);
            }
        }

        if (node.type == "plugin") {
            const int copy_channels = std::min(in_buf.getNumChannels(), out_buf.getNumChannels());
            for (int ch = 0; ch < copy_channels; ++ch) {
                out_buf.copyFrom(ch, 0, in_buf, ch, 0, workSamples);
            }
            if (!node.bypassed && !node.failed && node.plugin != nullptr && !node.plugin->isSuspended()) {
                // Phase 7: drain host-initiated parameter changes before processBlock.
                // MVP path: apply via AudioProcessorParameter::setValue (NOT sample-
                // accurate, but correct and simple). The proper IParameterChanges +
                // addPoint(0, value, index) path is deferred (TODO Phase 7+).
                if (node.paramChanges != nullptr) {
                    std::uint32_t pid = 0;
                    double pval = 0.0;
                    auto& params = node.plugin->getParameters();
                    while (node.paramChanges->pop(pid, pval)) {
                        if (pid < static_cast<std::uint32_t>(params.size())) {
                            params[static_cast<int>(pid)]->setValue(static_cast<float>(pval));
                        }
                    }
                }
                try {
                    node.plugin->processBlock(out_buf, midi);
                } catch (...) {
                    node.failed = true;
                    out_buf.clear();
                    midi.clear();
                    RT_DBG_LOGF("process_graph: plugin '%s' threw exception - marking failed, bypassing",
                                node.id.toStdString().c_str());
                }
                midi.clear();
            }
        } else if (node.type == "output") {
            const int copy_channels = std::min(in_buf.getNumChannels(), out_buf.getNumChannels());
            for (int ch = 0; ch < copy_channels; ++ch) {
                out_buf.copyFrom(ch, 0, in_buf, ch, 0, workSamples);
            }
        }
    }

    for (const auto& c : graph.connections) {
        auto target_it = graph.node_index.find(c.target_node_id_str);
        if (target_it == graph.node_index.end() || graph.nodes[target_it->second].type != "output") {
            continue;
        }
        if (outputChannelData == nullptr || c.target_channel < 0 || c.target_channel >= numOutputChannels ||
            outputChannelData[c.target_channel] == nullptr) {
            // --- Diagnostic: log skipped output connections on first call. ---
            if (pg_n == 1) {
                RT_DBG_LOGF("  SKIP output conn %s[ch%d]->%s[ch%d]: target_channel=%d >= numOutputChannels=%d "
                            "(or null output buffer) — SIGNAL DROPPED",
                            c.source_node_id.toStdString().c_str(), c.source_channel,
                            c.target_node_id.toStdString().c_str(), c.target_channel,
                            c.target_channel, numOutputChannels);
            }
            continue;
        }
        auto src_it = graph.node_index.find(c.source_node_id_str);
        if (src_it == graph.node_index.end()) {
            continue;
        }
        auto& src = *graph.output_buffers[src_it->second];
        if (c.source_channel >= 0 && c.source_channel < src.getNumChannels()) {
            const int workSamples = std::min(numSamples, src.getNumSamples());
            std::copy(src.getReadPointer(c.source_channel),
                      src.getReadPointer(c.source_channel) + workSamples,
                      outputChannelData[c.target_channel]);
            if (pg_n == 1) {
                RT_DBG_LOGF("  output conn OK: %s[ch%d]->%s[ch%d] copied to ASIO out",
                            c.source_node_id.toStdString().c_str(), c.source_channel,
                            c.target_node_id.toStdString().c_str(), c.target_channel);
            }
        } else if (pg_n == 1) {
            RT_DBG_LOGF("  SKIP output conn %s[ch%d]->%s[ch%d]: source_channel=%d >= src channels=%d — SIGNAL DROPPED",
                        c.source_node_id.toStdString().c_str(), c.source_channel,
                        c.target_node_id.toStdString().c_str(), c.target_channel,
                        c.source_channel, src.getNumChannels());
        }
    }
}

}  // namespace patchtray
