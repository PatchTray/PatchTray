#include "AudioEngine.h"

#include "CrashHandler.h"
#include "JsonUtils.h"
#include "engine/AudioEngineImpl.h"
#include "engine/Diagnostics.h"
#include "engine/MessageThreadHelpers.h"

#include <algorithm>
#include <atomic>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <utility>

#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

// Windows COM headers for the H3 diagnostic probe (apartment model check).
// JUCE's ScopedJuceInitialiser_GUI calls OleInitialize; if Tauri/WebView2
// already initialized COM as MTA, OleInitialize returns RPC_E_CHANGED_MODE.
#if defined(_WIN32)
#include <objbase.h>
#include <ole2.h>
#endif

namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::dbg_logf;
using engine_detail::dbg_thread_tag;

namespace cmd_kind {
constexpr std::uint32_t kNoop = 0;
constexpr std::uint32_t kPing = 1;
constexpr std::uint32_t kSetGain = 2;
constexpr std::uint32_t kEnumerateDevices = 3;
constexpr std::uint32_t kOpenDevice = 4;
constexpr std::uint32_t kCloseDevice = 5;
constexpr std::uint32_t kLoadPlugin = 8;
constexpr std::uint32_t kGetPluginState = 9;
constexpr std::uint32_t kSetPluginState = 10;
constexpr std::uint32_t kOpenPluginEditor = 11;
constexpr std::uint32_t kClosePluginEditor = 12;
constexpr std::uint32_t kSetGraph = 13;
constexpr std::uint32_t kResizeEditor = 14;
constexpr std::uint32_t kGetGraph = 15;
constexpr std::uint32_t kGetPluginParams = 16;
constexpr std::uint32_t kSetParam = 17;
}  // namespace cmd_kind

namespace {

double db_to_linear(double db) noexcept {
    return std::pow(10.0, db / 20.0);
}

bool is_replaceable_event(std::uint32_t kind) noexcept {
    return kind == EVENT_TELEMETRY || kind == EVENT_METER_UPDATE ||
           kind == EVENT_PARAMETER_CHANGED;
}

bool add_dropped_event_count(Event& event, std::uint64_t count) {
    if (count == 0) {
        return false;
    }
    if (event.kind == EVENT_TELEMETRY) {
        auto parsed = juce::JSON::parse(juce::String::fromUTF8(
            event.message.data(), static_cast<int>(event.message.size())));
        if (auto* object = parsed.getDynamicObject()) {
            object->setProperty("dropped_events", static_cast<juce::int64>(count));
            event.message = json_to_string(parsed);
            return true;
        }
    } else if (event.kind == EVENT_STATUS) {
        event.message += " | dropped_events=" + std::to_string(count);
        return true;
    }
    return false;
}

double gain_db_from_json_property(const juce::var& value, const char* key) {
    if (!(value.isDouble() || value.isInt() || value.isInt64())) {
        throw std::runtime_error(std::string(key) + " must be a number");
    }

    const auto db = static_cast<double>(value);
    if (!std::isfinite(db)) {
        throw std::runtime_error(std::string(key) + " must be finite");
    }

    return db;
}

}  // namespace

AudioEngine::Impl::Impl(std::atomic<double>& input_gain_ref, std::atomic<double>& output_gain_ref)
    : input_gain(input_gain_ref),
      output_gain(output_gain_ref),
      audio_callback(telemetry_fifo, input_gain, output_gain) {
    retired_graphs.reserve(safety_limits::kRetiredGraphs);
    plugin_format_manager.addFormat(std::make_unique<juce::VST3PluginFormat>());

    // Flush denormals to zero (FTZ + DAZ) for the whole process. Denormal floats
    // cause severe CPU stalls (~100x slower) that make the audio callback exceed
    // its time budget → xruns → crackling. This is process-global but WebView2
    // runs in a separate process so it's unaffected. Must be called before the
    // audio callback starts. See issue: plugin-audio-static.md (H7).
    juce::FloatVectorOperations::disableDenormalisedNumberSupport();

    // --- Diagnostic: COM apartment model probe (H3) -------------------
    // ScopedJuceInitialiser_GUI runs OleInitialize() on this thread. If
    // Tauri/WebView2 already initialized COM as COINIT_MULTITHREADED,
    // OleInitialize returns RPC_E_CHANGED_MODE and JUCE's message manager
    // is left in a partially-initialized state — callAsync may post
    // messages that never dispatch, and ASIO COM objects may have wrong
    // threading affinity. Probe the actual OleInitialize result here.
    // OleInitialize is reentrant (just bumps the init count if already
    // initialized in the same apartment), so calling it is safe.
    HRESULT ole_hr = OleInitialize(nullptr);
    if (ole_hr == RPC_E_CHANGED_MODE) {
        dbg_log("Impl ctor: OleInitialize returned RPC_E_CHANGED_MODE — "
                "COM apartment conflict! Tauri initialized COM as MTA but "
                "JUCE needs STA. This likely breaks ASIO callback dispatch. (H3)");
    } else if (SUCCEEDED(ole_hr)) {
        // We successfully initialized OLE (or it was already initialized
        // in STA mode). JUCE's apartment is compatible.
        char buf[128];
        std::snprintf(buf, sizeof(buf),
                      "Impl ctor: OleInitialize OK hr=0x%08lX (STA compatible)",
                      static_cast<unsigned long>(ole_hr));
        dbg_log(buf);
        // OleInitialize bumped the ref count; release it to avoid
        // altering the app's COM lifetime. JUCE's ScopedJuceInitialiser
        // holds its own reference.
        OleUninitialize();
    } else {
        char buf[128];
        std::snprintf(buf, sizeof(buf),
                      "Impl ctor: OleInitialize failed hr=0x%08lX",
                      static_cast<unsigned long>(ole_hr));
        dbg_log(buf);
    }
}

AudioEngine::Impl::~Impl() {
    alive->store(false, std::memory_order_release);
    audio_callback.set_graph_snapshot(nullptr);
    audio_callback.set_active_plugin(nullptr);
    auto local_windows = std::move(editor_windows);
    local_windows.clear();
    std::unique_ptr<GraphSnapshot> local_graph;
    std::vector<RetiredGraph> local_retired;
    std::unordered_map<std::string, PluginCacheEntry> local_cache;
    PluginHandle local_plugin;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        local_graph = std::move(active_graph);
        local_retired = std::move(retired_graphs);
        local_cache = std::move(plugin_cache);
        local_plugin = std::move(active_plugin);
    }
}

bool AudioEngine::Impl::push_event(Event ev) {
    std::lock_guard<std::mutex> lock(evt_mutex);

    const bool replaceable = is_replaceable_event(ev.kind);
    const auto reported_drop_count = dropped_replaceable_events;
    bool reports_dropped_events = false;
    if ((ev.kind == EVENT_TELEMETRY || ev.kind == EVENT_STATUS) &&
        reported_drop_count != 0) {
        try {
            reports_dropped_events = add_dropped_event_count(ev, reported_drop_count);
        } catch (...) {
            // Keep the original event if decorating a diagnostic payload fails.
        }
    }

    if (ev.message.size() > safety_limits::kEventPayloadBytes) {
        if (replaceable) {
            ++dropped_replaceable_events;
        } else {
            ++authoritative_overflow_events;
            overflow_error_pending = true;
        }
        return false;
    }

    auto event_fits = [&] {
        return evt_queue.size() < safety_limits::kQueuedEvents &&
               ev.message.size() <= safety_limits::kEventPayloadBytes &&
               queued_event_bytes <= safety_limits::kQueuedEventBytes - ev.message.size();
    };

    if (replaceable) {
        // Coalesce telemetry to the newest sample before applying limits.
        if (ev.kind == EVENT_TELEMETRY) {
            const auto existing = std::find_if(evt_queue.begin(), evt_queue.end(),
                [](const Event& queued) { return queued.kind == EVENT_TELEMETRY; });
            if (existing != evt_queue.end()) {
                queued_event_bytes -= existing->message.size();
                --queued_replaceable_events;
                evt_queue.erase(existing);
                ++dropped_replaceable_events;
            }
        }

        if (queued_replaceable_events >= safety_limits::kReplaceableEventSlots ||
            !event_fits()) {
            ++dropped_replaceable_events;
            return false;
        }
    } else {
        while (!event_fits()) {
            const auto oldest_replaceable = std::find_if(
                evt_queue.begin(), evt_queue.end(),
                [](const Event& queued) { return is_replaceable_event(queued.kind); });
            if (oldest_replaceable == evt_queue.end()) {
                ++authoritative_overflow_events;
                overflow_error_pending = true;
                return false;
            }
            queued_event_bytes -= oldest_replaceable->message.size();
            --queued_replaceable_events;
            evt_queue.erase(oldest_replaceable);
            ++dropped_replaceable_events;
        }
    }

    evt_queue.push_back(std::move(ev));
    queued_event_bytes += evt_queue.back().message.size();
    if (replaceable) {
        ++queued_replaceable_events;
    }
    if (reports_dropped_events) {
        dropped_replaceable_events -= reported_drop_count;
    }
    return true;
}

void AudioEngine::Impl::drain_retired_graphs(bool force) {
    engine_detail::PluginDisposalBag disposal_bag;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto completed = audio_callback.completed_graph_generation();
        std::size_t write = 0;
        for (std::size_t read = 0; read < retired_graphs.size(); ++read) {
            auto& entry = retired_graphs[read];
            if (force || completed >= entry.safe_after_generation) {
                disposal_bag.graphs.push_back(std::move(entry.graph));
            } else {
                if (write != read) {
                    retired_graphs[write] = std::move(entry);
                }
                ++write;
            }
        }
        retired_graphs.resize(write);
    }
    if (!disposal_bag.graphs.empty()) {
        dbg_logf("drain_retired_graphs: thread=%s queued_for_msg_destroy=%zu",
                 dbg_thread_tag(), disposal_bag.graphs.size());
    }
    // Destruction (and HostedPlugin::releaseResources) occurs outside the lock.
    engine_detail::dispose_plugins_on_message_thread(std::move(disposal_bag));
}

void AudioEngine::Impl::shutdown_owners_on_message_thread() {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    jassert(mm != nullptr && mm->isThisTheMessageThread());

    alive->store(false, std::memory_order_release);
    param_poll_generation.fetch_add(1, std::memory_order_acq_rel);
    audio_callback.set_graph_snapshot(nullptr);
    audio_callback.set_active_plugin(nullptr);

    auto local_windows = std::move(editor_windows);
    local_windows.clear();

    std::unique_ptr<GraphSnapshot> local_graph;
    std::vector<RetiredGraph> local_retired;
    std::unordered_map<std::string, PluginCacheEntry> local_cache;
    PluginHandle local_plugin;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        local_graph = std::move(active_graph);
        local_retired = std::move(retired_graphs);
        local_cache = std::move(plugin_cache);
        local_plugin = std::move(active_plugin);
        active_plugin_path = {};
    }
}

void AudioEngine::Impl::control_loop() {
    push_event(Event{EVENT_STATUS, 0, "engine control thread started"});
    dbg_log("control_loop: ENTER");
    auto next_telemetry = std::chrono::steady_clock::now() + std::chrono::milliseconds(33);

    while (running.load(std::memory_order_acquire)) {
        std::optional<Command> next_command;
        {
            std::unique_lock<std::mutex> lock(cmd_mutex);
            cmd_cv.wait_until(lock, next_telemetry, [this] {
                return !cmd_queue.empty() || !running.load(std::memory_order_acquire);
            });
            if (!cmd_queue.empty()) {
                next_command.emplace(std::move(cmd_queue.front()));
                cmd_queue.pop_front();
            }
        }

        if (next_command) {
            try {
                handle_command(*next_command);
            } catch (const std::exception& e) {
                dbg_logf("control_loop: handle_command threw: %s", e.what());
            } catch (...) {
                dbg_log("control_loop: handle_command threw unknown exception");
            }
            const auto processed_bytes = next_command->payload.size();
            {
                std::lock_guard<std::mutex> lock(cmd_mutex);
                queued_command_bytes -= processed_bytes;
                --outstanding_command_count;
            }
        }

        const auto now = std::chrono::steady_clock::now();
        if (now >= next_telemetry) {
            publish_telemetry();
            drain_retired_graphs(
                !audio_callback_registered.load(std::memory_order_acquire));
            // Phase 7: piggyback parameter meter polling + performEdit
            // polling fallback on the 30 Hz telemetry drain.
            poll_plugin_parameters();
            re_evaluate_latency();
            next_telemetry = now + std::chrono::milliseconds(33);
        }
    }

    // --- Diagnostic: log control loop exit + reason. ---
    // The loop exits when running==false, which happens when stop() is
    // called (either from stop_engine Tauri command or ~AudioEngine).
    dbg_log("control_loop: EXITING (running=false) — calling epilogue close_device");

    // Close the device if it's still open. This is the safety-net close
    // for the case where the engine is stopped without an explicit
    // CLOSE_DEVICE command. If close_device was already handled by a
    // CLOSE_DEVICE command, audio_callback_registered will be false and
    // this is a fast no-op (no callbacks to remove, closeAudioDevice on
    // an already-closed device is safe and cheap).
    // NOTE: We do NOT emit a "Stopped" EVENT_DEVICE_STATE here if the
    // device was already closed by a CLOSE_DEVICE command, to avoid a
    // duplicate event that desyncs the frontend label. emit_state=false
    // keeps the event path quiet; the command-driven close already
    // emitted the authoritative "Stopped" event.
    // The audio_callback_registered flag is the authoritative source for
    // whether we need to close. We deliberately do NOT call
    // device_manager.getCurrentAudioDevice() here: that pointer can UAF
    // if a device switch (close+reopen on the message thread) is in
    // flight, and the callback flag already tells us whether we own a
    // registered callback that must be removed.
    const bool device_still_open = audio_callback_registered.load(std::memory_order_acquire);
    if (device_still_open) {
        dbg_log("control_loop: device still open, calling close_device(emit_state=false)");
        close_device(false);
    } else {
        dbg_log("control_loop: device already closed, skipping epilogue close_device");
    }
    push_event(Event{EVENT_STATUS, 0, "engine control thread stopped"});
    dbg_log("control_loop: EXIT");
}

void AudioEngine::Impl::handle_command(const Command& c) {
    // --- Verbose: trace every command dispatched by the control loop. ---
    dbg_logf("handle_command: kind=%u payload_len=%zu", c.kind, c.payload.size());
    switch (c.kind) {
        case cmd_kind::kPing:
            push_event(Event{EVENT_ACK, 0, "pong: " + c.payload});
            break;
        case cmd_kind::kSetGain:
            handle_set_gain(c.payload);
            break;
        case cmd_kind::kEnumerateDevices:
            enumerate_asio_devices();
            break;
        case cmd_kind::kOpenDevice:
            open_device(juce::String(c.payload));
            break;
        case cmd_kind::kCloseDevice:
            close_device();
            break;
        case cmd_kind::kLoadPlugin:
            load_plugin(juce::String(c.payload));
            break;
        case cmd_kind::kGetPluginState:
            get_plugin_state();
            break;
        case cmd_kind::kSetPluginState:
            set_plugin_state(c.payload);
            break;
        case cmd_kind::kOpenPluginEditor:
            open_plugin_editor(juce::String(c.payload));
            break;
        case cmd_kind::kClosePluginEditor:
            close_plugin_editor(juce::String(c.payload));
            break;
        case cmd_kind::kResizeEditor:
            resize_editor(juce::String(c.payload));
            break;
        case cmd_kind::kSetGraph:
            set_graph(c.payload, c.max_plugin_nodes);
            break;
        case cmd_kind::kGetGraph:
            get_graph();
            break;
        case cmd_kind::kGetPluginParams:
            get_plugin_params(c.payload);
            break;
        case cmd_kind::kSetParam:
            set_param(c.payload);
            break;
        case cmd_kind::kNoop:
        default:
            push_event(Event{EVENT_ACK, static_cast<std::int32_t>(c.kind),
                             "noop/unknown command kind"});
            break;
    }
}

void AudioEngine::Impl::handle_set_gain(const std::string& payload) {
    try {
        const auto parsed = juce::JSON::parse(juce::String(payload));
        auto* obj = parsed.getDynamicObject();
        if (obj == nullptr) {
            push_event(Event{EVENT_ERROR, 1, "set_gain failed: expected JSON object"});
            return;
        }

        bool changed_input = false;
        bool changed_output = false;
        double next_input_gain = input_gain.load(std::memory_order_relaxed);
        double next_output_gain = output_gain.load(std::memory_order_relaxed);

        const auto input_value = obj->getProperty("input_gain_db");
        if (!input_value.isVoid()) {
            next_input_gain = db_to_linear(gain_db_from_json_property(input_value, "input_gain_db"));
            changed_input = true;
        }

        const auto output_value = obj->getProperty("output_gain_db");
        if (!output_value.isVoid()) {
            next_output_gain = db_to_linear(gain_db_from_json_property(output_value, "output_gain_db"));
            changed_output = true;
        }

        if (changed_input) {
            input_gain.store(next_input_gain, std::memory_order_relaxed);
        }
        if (changed_output) {
            output_gain.store(next_output_gain, std::memory_order_relaxed);
        }

        std::string message = "set_gain applied";
        if (!changed_input && !changed_output) {
            message += " (no gain fields provided)";
        } else {
            message += ":";
            if (changed_input) {
                message += " input_gain_db";
            }
            if (changed_output) {
                message += " output_gain_db";
            }
        }
        push_event(Event{EVENT_ACK, 0, std::move(message)});
    } catch (const std::exception& e) {
        push_event(Event{EVENT_ERROR, 1, std::string("set_gain failed: ") + e.what()});
    } catch (...) {
        push_event(Event{EVENT_ERROR, 1, "set_gain failed: unknown error"});
    }
}

AudioEngine::AudioEngine() : impl_(std::make_unique<Impl>(input_gain, output_gain)) {
    install_crash_handler_once();
}

AudioEngine::~AudioEngine() {
    // Engine teardown. In the engine-lifetime control-thread model, stop() is
    // only ever called here (and from RunEvent::Exit) — NOT on interactive
    // device stop. stop() signals the control loop to exit; we then join it.
    stop();
    // If stop() ran on the JUCE message thread it deliberately did NOT join the
    // control thread (joining there would deadlock). The destructor runs on the
    // Tauri main thread (which IS the message thread here), so it is safe to
    // join. This guarantees the control thread has fully exited — and can no
    // longer touch impl_ members — before impl_ (~Impl) is destroyed. We join
    // BEFORE ~Impl sets *alive=false so the control thread's legitimate shutdown
    // epilogue (close_device callAsync) can still run to completion.
    if (impl_ && impl_->control_thread.joinable()) {
        dbg_log("AudioEngine::~AudioEngine: joining control thread");
        impl_->control_thread.join();
        dbg_log("AudioEngine::~AudioEngine: control thread joined");
    }

    if (impl_) {
        // Invalidate any callAsync lambda (e.g. the control loop epilogue's
        // fire-and-forget close_device) still sitting in the message queue: bump
        // the generation so those lambdas observe a mismatch and no-op. We are on
        // the Tauri main (message) thread, so we can then close the device
        // synchronously and correctly ourselves.
        const std::uint64_t gen =
            impl_->session_generation.fetch_add(1, std::memory_order_release) + 1;
        dbg_logf("AudioEngine::~AudioEngine: bumped session_generation to %llu "
                 "(invalidates any queued open/close lambdas)",
                 static_cast<unsigned long long>(gen));

        const bool device_still_open =
            impl_->audio_callback_registered.load(std::memory_order_acquire) ||
            impl_->device_manager.getCurrentAudioDevice() != nullptr;
        if (device_still_open) {
            dbg_log("AudioEngine::~AudioEngine: device still open — closing directly "
                    "on Tauri main (message) thread");
            impl_->close_device_on_message_thread(false);
        } else {
            dbg_log("AudioEngine::~AudioEngine: device already closed, nothing to do");
        }

        impl_->shutdown_owners_on_message_thread();
    }
}

bool AudioEngine::start() {
    bool expected = false;
    if (!impl_->running.compare_exchange_strong(expected, true)) {
        return false;
    }
    // Engine-lifetime model: start() is called ONCE at engine mount to spawn the
    // control thread. Interactive device start/stop go through OPEN_DEVICE /
    // CLOSE_DEVICE commands, never a thread restart, so control_thread is never
    // joinable at this point (no operator= over a live thread -> no terminate).
    //
    // Defensive hardening: if stop_engine were ever called (e.g. by future code
    // or a manual invoke) it signals running=false WITHOUT joining when on the
    // message thread, leaving control_thread joinable. A subsequent start()
    // would then assign over a joinable thread -> std::terminate -> __fastfail
    // (the original H2 crash). Join-if-joinable here guarantees the old thread
    // is fully reaped before we spawn the new one, permanently killing the
    // landmine. The prior stop() already signaled running=false, so the old
    // thread is exiting (or has exited) and this join returns quickly.
    if (impl_->control_thread.joinable()) {
        dbg_log("AudioEngine::start: joining leftover control thread "
                "(stop_engine was called without ~AudioEngine join)");
        impl_->control_thread.join();
    }
    impl_->control_thread = std::thread([this] { impl_->control_loop(); });
    return true;
}

void AudioEngine::stop() {
    // Engine-lifetime model: stop() is now ONLY for engine teardown — it is
    // called from ~AudioEngine and from RunEvent::Exit, NOT for interactive
    // device stop (that goes through the CLOSE_DEVICE command). It signals the
    // control loop to exit; ~AudioEngine performs the join.
    dbg_log("AudioEngine::stop: ENTER");
    bool expected = true;
    if (!impl_->running.compare_exchange_strong(expected, false)) {
        dbg_log("AudioEngine::stop: not running, no-op");
        return;
    }
    dbg_log("AudioEngine::stop: set running=false, notifying cmd_cv");
    impl_->cmd_cv.notify_all();

    // Detect whether stop() is being called from the JUCE message thread. If so
    // we must NOT join here: the control loop's fire-and-forget epilogue
    // close_device posts a callAsync to this very thread, and joining before we
    // return to the message loop would stall that dispatch. ~AudioEngine (which
    // also runs on the Tauri main thread) performs the actual join afterwards.
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    const bool on_message_thread = (mm != nullptr && mm->isThisTheMessageThread());

    if (impl_->control_thread.joinable()) {
        if (on_message_thread) {
            dbg_log("AudioEngine::stop: on MSG thread — signaling running=false, "
                    "NOT joining (control thread will exit async; ~AudioEngine joins)");
        } else {
            dbg_log("AudioEngine::stop: joining control thread (blocks until control_loop exits)...");
            impl_->control_thread.join();
            dbg_log("AudioEngine::stop: control thread joined");
        }
    } else {
        dbg_log("AudioEngine::stop: control thread not joinable");
    }
    dbg_log("AudioEngine::stop: EXIT");
}

bool AudioEngine::send_command(Command cmd) {
    const auto payload_size = cmd.payload.size();
    if (payload_size > safety_limits::kCommandPayloadBytes) {
        return false;
    }
    {
        std::lock_guard<std::mutex> lock(impl_->cmd_mutex);
        if (impl_->outstanding_command_count >= safety_limits::kQueuedCommands ||
            impl_->queued_command_bytes > safety_limits::kQueuedCommandBytes - payload_size) {
            return false;
        }
        impl_->cmd_queue.push_back(std::move(cmd));
        ++impl_->outstanding_command_count;
        impl_->queued_command_bytes += payload_size;
    }
    impl_->cmd_cv.notify_one();
    return true;
}

bool AudioEngine::poll_event(Event& out) {
    std::lock_guard<std::mutex> lock(impl_->evt_mutex);
    if (impl_->evt_queue.empty()) {
        if (impl_->overflow_error_pending) {
            out = Event{EVENT_ERROR, 2,
                "event queue overflow: rejected " +
                    std::to_string(impl_->authoritative_overflow_events) +
                    " authoritative event(s)"};
            impl_->authoritative_overflow_events = 0;
            impl_->overflow_error_pending = false;
            return true;
        }
        return false;
    }
    out = std::move(impl_->evt_queue.front());
    impl_->queued_event_bytes -= out.message.size();
    if (is_replaceable_event(out.kind)) {
        --impl_->queued_replaceable_events;
    }
    impl_->evt_queue.pop_front();

    if (impl_->overflow_error_pending) {
        Event overflow{EVENT_ERROR, 2,
            "event queue overflow: rejected " +
                std::to_string(impl_->authoritative_overflow_events) +
                " authoritative event(s)"};
        if (impl_->evt_queue.size() < safety_limits::kQueuedEvents &&
            impl_->queued_event_bytes <=
                safety_limits::kQueuedEventBytes - overflow.message.size()) {
            impl_->evt_queue.push_front(std::move(overflow));
            impl_->queued_event_bytes += impl_->evt_queue.front().message.size();
            impl_->authoritative_overflow_events = 0;
            impl_->overflow_error_pending = false;
        }
    }
    return true;
}

bool AudioEngine::is_running() const {
    return impl_->running.load(std::memory_order_acquire);
}

void AudioEngine::resize_editor(const std::string& node_id, int width, int height, int strip_height_physical) {
    // Called directly from the Tauri Resized event handler, which runs on the
    // main thread (= JUCE message thread). This bypasses the control-thread
    // queue hop that caused choppy resizing. Find the editor window and resize
    // it synchronously.
    auto& impl = *impl_;
    auto it = impl.editor_windows.find(node_id);
    if (it != impl.editor_windows.end() && it->second.window != nullptr) {
        it->second.window->resize_to(width, height, strip_height_physical);
    }
}

}  // namespace patchtray
