#include "AudioEngine.h"

#include "AudioEngineCallback.h"
#include "CrashHandler.h"
#include "GraphTypes.h"
#include "JsonUtils.h"
#include "ParameterDiscovery.h"
#include "PluginEditorWindow.h"
#include "PluginEditorChildWindow.h"
#include "TelemetryFIFO.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdarg>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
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

constexpr auto kAsioTypeName = "ASIO";

// --- Verbose diagnostic logging -----------------------------------------
// All logs go to stderr (prefixed [PatchTray DBG]) so they surface in the
// Tauri dev console independently of the event-pump telemetry path (which
// this bug breaks). Every log line carries a relative timestamp (ms since
// engine start) and a thread tag so we can reconstruct the exact ordering of
// events across the control thread (CTL), JUCE message thread (MSG), and
// ASIO real-time callback thread (ASIO).

inline std::int64_t dbg_now_ms() noexcept {
    static const auto engine_start = std::chrono::steady_clock::now();
    return std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::steady_clock::now() - engine_start)
        .count();
}

inline const char* dbg_thread_tag() {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && mm->isThisTheMessageThread()) {
        return "MSG";
    }
    return "CTL";
}

void dbg_log(const char* msg) {
    std::fprintf(stderr, "[PatchTray DBG] t=%lldms [%s] %s\n",
                 static_cast<long long>(dbg_now_ms()), dbg_thread_tag(), msg);
    std::fflush(stderr);
}

void dbg_log(const std::string& msg) {
    dbg_log(msg.c_str());
}

// snprintf-based logger for formatted diagnostic lines.
void dbg_logf(const char* fmt, ...) {
    char buf[512];
    va_list args;
    va_start(args, fmt);
    std::vsnprintf(buf, sizeof(buf), fmt, args);
    va_end(args);
    dbg_log(buf);
}

double db_to_linear(double db) noexcept {
    return std::pow(10.0, db / 20.0);
}

// Parses a VST3 parameter ID string (from HostedAudioProcessorParameter::getParameterID)
// to a uint32. JUCE VST3 IDs are typically the numeric ParamID rendered as a
// string. Returns false on parse failure.
bool parse_param_id_str(const juce::String& idStr, std::uint32_t& out) {
    if (idStr.isEmpty()) {
        return false;
    }
    try {
        const auto v = std::stoul(idStr.trim().toStdString());
        out = static_cast<std::uint32_t>(v);
        return true;
    } catch (...) {
        return false;
    }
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

// --- SEH guard for device_manager.initialise() -----------------------------
// 0xc0000005 (STATUS_ACCESS_VIOLATION) is a structured exception, NOT a C++
// exception. Under /EHsc, catch(...) cannot catch it; only __try/__except can.
// JUCE does not SEH-protect the ASIO COM calls inside initialise()
// (asioObject->init/getChannels/createBuffers/setSampleRate), so a driver
// fault there is an unconditional process kill. This wrapper converts that
// fault into a logged, survivable error.
//
// MSVC C2712: a function containing __try/__except cannot own C++ objects
// with destructors. So call_initialise_impl owns the juce::String result and
// converts it to a std::string out-param; seh_initialise is a pure SEH frame
// holding only POD/pointers/references.
//
// Returns true on success (init_error_out populated), false on SEH fault
// (init_error_out set to a diagnostic string; the caller MUST treat the
// device as unusable and run post-fault recovery).

static bool call_initialise_impl(juce::AudioDeviceManager* dm,
                                 int max_inputs,
                                 int max_outputs,
                                 const juce::AudioDeviceManager::AudioDeviceSetup* setup,
                                 std::string& init_error_out) {
    const juce::String err = dm->initialise(max_inputs, max_outputs, nullptr, false,
                                            juce::String(), setup);
    init_error_out = err.toStdString();
    return true;  // reached the return statement => no SEH fault
}

static bool seh_initialise(juce::AudioDeviceManager* dm,
                           int max_inputs,
                           int max_outputs,
                           const juce::AudioDeviceManager::AudioDeviceSetup* setup,
                           std::string& init_error_out) noexcept {
    __try {
        return call_initialise_impl(dm, max_inputs, max_outputs, setup, init_error_out);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        char buf[256];
        std::snprintf(buf, sizeof(buf),
                      "ASIO driver faulted inside initialise (SEH 0x%08lX). "
                      "Driver may need a manual reset.", static_cast<unsigned long>(code));
        init_error_out = buf;
        dbg_logf("seh_initialise: CAUGHT SEH 0x%08lX inside device_manager.initialise",
                 static_cast<unsigned long>(code));
        return false;
    }
}

// --- RAII guard to manage device_switch_in_progress --------------------------
struct SwitchInProgressGuard {
    std::atomic<bool>& flag;
    bool active;
    SwitchInProgressGuard(std::atomic<bool>& f, bool act) : flag(f), active(act) {
        if (active) {
            flag.store(true, std::memory_order_release);
        }
    }
    ~SwitchInProgressGuard() {
        if (active) {
            flag.store(false, std::memory_order_release);
        }
    }
    SwitchInProgressGuard(const SwitchInProgressGuard&) = delete;
    SwitchInProgressGuard& operator=(const SwitchInProgressGuard&) = delete;
};

// --- SEH guards for closeAudioDevice and createDevice probe -----------------

static void call_close_audio_device_impl(juce::AudioDeviceManager* dm) {
    dm->closeAudioDevice();
}

static bool seh_close_audio_device(juce::AudioDeviceManager* dm) noexcept {
    __try {
        call_close_audio_device_impl(dm);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        dbg_logf("seh_close_audio_device: CAUGHT SEH 0x%08lX inside closeAudioDevice()",
                 static_cast<unsigned long>(code));
        return false;
    }
}

struct ProbeResult {
    int raw_inputs = 0;
    int raw_outputs = 0;
    int max_inputs = 2;
    int max_outputs = 2;
    bool success = false;
};

static void call_probe_device_impl(juce::AudioIODeviceType* type,
                                   const juce::String* requested_name,
                                   ProbeResult* result) {
    if (auto* dev = type->createDevice(*requested_name, *requested_name)) {
        result->raw_inputs = dev->getInputChannelNames().size();
        result->raw_outputs = dev->getOutputChannelNames().size();
        result->max_inputs = juce::jmin(2, result->raw_inputs);
        result->max_outputs = juce::jmin(2, result->raw_outputs);
        result->success = true;
        delete dev;
    }
}

static bool seh_probe_device(juce::AudioIODeviceType* type,
                             const juce::String* requested_name,
                             ProbeResult* result) noexcept {
    __try {
        call_probe_device_impl(type, requested_name, result);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        dbg_logf("seh_probe_device: CAUGHT SEH 0x%08lX inside type->createDevice()",
                 static_cast<unsigned long>(code));
        return false;
    }
}

// --- Exception-safe callAsync wrapper --------------------------------------
// Every callAsync lambda executes on the JUCE message thread, which IS the
// Tauri main thread (Thread 0). A C++ exception unwinding from a lambda
// propagates: callAsync -> JUCE MessageManager::deliverMessage -> Windows
// DispatchMessage -> Tauri Rust event loop -> "Rust cannot catch foreign
// exceptions" -> abort (0xc0000409). The bridge.cpp FFI try/catch guards do
// NOT cover this path. This helper ensures no callAsync throw reaches Rust.
//
// For fire-and-forget posts: safe_call_async(mm, callable).
// For blocking posts (with done-event + completed flag): the caller still
// builds the done/completed shared_ptrs, but passes a callable that does the
// work; the helper wraps it in try/catch AND guarantees the done-event is
// signaled even on throw (so the control thread's wait(2000) never stalls).
//
// Under /EHsc, catch(...) catches C++ exceptions but NOT SEH access
// violations. The ASIO initialise path is separately guarded by seh_initialise
// (__try/__except). This helper covers the remaining C++ throw surface
// (JUCE String/JSON, createDevice probe, bad_alloc, VST3 view teardown, etc).

template <typename F>
void safe_call_async(juce::MessageManager* mm, F&& f) {
    mm->callAsync([f = std::forward<F>(f)]() mutable {
        try {
            f();
        } catch (const std::exception& e) {
            dbg_logf("callAsync lambda threw: %s", e.what());
        } catch (...) {
            dbg_log("callAsync lambda threw unknown exception");
        }
    });
}

// Blocking variant: guarantees `done` is signaled and `completed` is set even
// if the body throws, so the control thread's wait(2000) never stalls.
template <typename F>
void safe_call_async_blocking(juce::MessageManager* mm, F&& f,
                              std::shared_ptr<juce::WaitableEvent> done,
                              std::shared_ptr<std::atomic<bool>> completed) {
    mm->callAsync([f = std::forward<F>(f), done, completed]() mutable {
        try {
            f();
        } catch (const std::exception& e) {
            dbg_logf("callAsync (blocking) lambda threw: %s", e.what());
        } catch (...) {
            dbg_log("callAsync (blocking) lambda threw unknown exception");
        }
        completed->store(true, std::memory_order_release);
        done->signal();
    });
}

}  // namespace


struct AudioEngine::Impl {
    // JUCE/COM initialisation is owned by the engine lifetime. The engine object
    // is constructed before the control thread starts and destroyed after stop().
    juce::ScopedJuceInitialiser_GUI juce_init;

    // Parameters for opening an ASIO device with specific channel activation.
    // input_channels/output_channels are absolute ASIO channel indices (0-based).
    // If empty, default channels (0..max-1) are activated.
    struct DeviceOpenParams {
        juce::String device_name;
        std::vector<int> input_channels;
        std::vector<int> output_channels;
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
    // While GET_GRAPH is capturing plugin state, skip 30Hz param polling so the
    // message thread is not flooded with callAsync work that can stall capture.
    std::atomic<bool> graph_capture_pending{false};
    // Bumps each poll_plugin_parameters invocation; stale fire-and-forget lambdas no-op.
    std::atomic<std::uint64_t> param_poll_generation{0};
    std::shared_ptr<bool> alive = std::make_shared<bool>(true);
    std::thread control_thread;

    std::mutex cmd_mutex;
    std::condition_variable cmd_cv;
    std::deque<Command> cmd_queue;

    std::mutex evt_mutex;
    std::deque<Event> evt_queue;

    TelemetryFIFO<4096> telemetry_fifo;
    std::atomic<double>& input_gain;
    std::atomic<double>& output_gain;
    AudioEngineCallback audio_callback;
    juce::AudioDeviceManager device_manager;
    std::atomic<bool> audio_callback_registered{false};
    std::atomic<bool> device_switch_in_progress{false};
    bool device_manager_initialised{false};
    juce::String active_driver_name;

    juce::AudioPluginFormatManager plugin_format_manager;
    std::mutex plugin_mutex;
    std::unique_ptr<juce::AudioPluginInstance> active_plugin;
    juce::String active_plugin_path;
    std::unordered_map<std::string, PluginCacheEntry> plugin_cache;
    // Plugins retired from a graph swap whose quiesce wait TIMED OUT. These cannot
    // be safely released yet because a callback may still be inside processBlock
    // with the old graph. They are drained on the next successful quiesce or on
    // engine shutdown. See issue: plugin-audio-static.md (H6).
    std::unordered_map<std::string, PluginCacheEntry> pending_retirement;
    // Defer destruction of an old GraphSnapshot whose quiesce wait TIMED OUT.
    // Its output_buffers/input_buffers may still be in use by the RT callback.
    // Drained on the next successful quiesce or on engine shutdown.
    std::unique_ptr<GraphSnapshot> pending_graph_retirement;
    std::unordered_map<std::string, std::unique_ptr<PluginEditorChildWindow>> editor_windows;
    std::unique_ptr<GraphSnapshot> active_graph;
    int last_latency_samples{0};
    int last_total_latency_samples{-1};
    std::unordered_map<std::string, int> last_plugin_latency_samples;

    Impl(std::atomic<double>& input_gain_ref, std::atomic<double>& output_gain_ref)
        : input_gain(input_gain_ref),
          output_gain(output_gain_ref),
          audio_callback(telemetry_fifo, input_gain, output_gain) {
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

    ~Impl() {
        *alive = false;
        // Drain any pending retirements on shutdown. See issue: plugin-audio-static.md (H6).
        for (auto& pending_entry : pending_retirement) {
            if (pending_entry.second.instance) {
                pending_entry.second.instance->suspendProcessing(true);
                pending_entry.second.instance->releaseResources();
            }
        }
        pending_retirement.clear();
        // Drain a previously-deferred graph from a prior timed-out quiesce.
        pending_graph_retirement.reset();
        // H6: destroying editor_windows can fire per-window close callbacks that
        // call editor_windows.erase(key). Erasing from the map while it is being
        // destroyed is undefined behaviour. Detach the map first (move out), then
        // clear the local copy so any re-entrant erase hits the now-empty member
        // map, not the container mid-destruction. (*alive is already false above,
        // so the erase lambdas early-out, but hardening this is cheap insurance.)
        auto local_windows = std::move(editor_windows);
        local_windows.clear();
    }

    void push_event(Event ev) {
        std::lock_guard<std::mutex> lock(evt_mutex);
        evt_queue.push_back(std::move(ev));
    }

    void control_loop() {
        push_event(Event{EVENT_STATUS, 0, "engine control thread started"});
        dbg_log("control_loop: ENTER");
        auto next_telemetry = std::chrono::steady_clock::now() + std::chrono::milliseconds(33);

        while (running.load(std::memory_order_acquire)) {
            std::deque<Command> drained;
            {
                std::unique_lock<std::mutex> lock(cmd_mutex);
                cmd_cv.wait_until(lock, next_telemetry, [this] {
                    return !cmd_queue.empty() || !running.load(std::memory_order_acquire);
                });
                drained.swap(cmd_queue);
            }

            for (auto& c : drained) {
                try {
                    handle_command(c);
                } catch (const std::exception& e) {
                    dbg_logf("control_loop: handle_command threw: %s", e.what());
                } catch (...) {
                    dbg_log("control_loop: handle_command threw unknown exception");
                }
            }

            const auto now = std::chrono::steady_clock::now();
            if (now >= next_telemetry) {
                publish_telemetry();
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

    void handle_command(const Command& c) {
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
                set_plugin_state(juce::String(c.payload));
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
                set_graph(juce::String(c.payload));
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

    void handle_set_gain(const std::string& payload) {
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

    juce::AudioIODeviceType* asio_type() {
        for (auto* type : device_manager.getAvailableDeviceTypes()) {
            if (type != nullptr && type->getTypeName().equalsIgnoreCase(kAsioTypeName)) {
                return type;
            }
        }
        return nullptr;
    }

    void enumerate_asio_devices() {
        auto* type = asio_type();
        if (type == nullptr) {
            push_event(Event{EVENT_DEVICES_LIST, 1, "[]"});
            push_event(Event{EVENT_ERROR, 1, "ASIO device type is unavailable"});
            return;
        }

        type->scanForDevices();
        const auto names = type->getDeviceNames(false);
        juce::String json("[");
        for (int i = 0; i < names.size(); ++i) {
            if (i > 0) {
                json << ",";
            }
            json << "\"" << json_escape(names[i]) << "\"";
        }
        json << "]";
        push_event(Event{EVENT_DEVICES_LIST, 0, json.toStdString()});
    }

    void open_device(const juce::String& requested_name) {
        // ASIO drivers are COM in-process DLLs with thread affinity to the
        // JUCE message thread (Thread 0, where ScopedJuceInitialiser_GUI ran
        // OleInitialize). Calling initialise()/setAudioDeviceSetup() from the
        // control thread causes COM marshaling issues — the device may open
        // but the ASIO callback thread never starts firing. Marshal the entire
        // open sequence to the message thread.
        //
        // NON-BLOCKING (fire-and-forget): the control thread MUST NOT block on
        // the message thread. Blocking here (done->wait) risked timing out and
        // leaving a dangling lambda queued that later ran mid-session. Instead
        // we post the work and return immediately. A session_generation token
        // (captured at post time) lets the lambda detect it is stale (a newer
        // open/close was initiated before it ran) and no-op.
        //
        // The requested_name may be a plain device name (legacy) or a JSON
        // object with "device_name", "input_channels", "output_channels"
        // arrays. The channel arrays specify which ASIO channels to activate
        // (e.g. [2,3] for Voicemeeter IN #2 L/R). This is critical for
        // Voicemeeter Insert ASIO where the active inserts may be on channels
        // 2-3, not the default 0-1.
        DeviceOpenParams params;
        params.device_name = requested_name;
        // Try to parse as JSON; if it fails, treat the whole string as a name.
        const auto parsed = juce::JSON::parse(requested_name);
        if (auto* obj = parsed.getDynamicObject()) {
            const auto name_val = obj->getProperty("device_name");
            if (name_val.isString()) {
                params.device_name = name_val.toString();
            }
            const auto in_arr = obj->getProperty("input_channels").getArray();
            if (in_arr != nullptr) {
                for (const auto& v : *in_arr) {
                    if (v.isInt() || v.isInt64()) {
                        params.input_channels.push_back(static_cast<int>(v));
                    }
                }
            }
            const auto out_arr = obj->getProperty("output_channels").getArray();
            if (out_arr != nullptr) {
                for (const auto& v : *out_arr) {
                    if (v.isInt() || v.isInt64()) {
                        params.output_channels.push_back(static_cast<int>(v));
                    }
                }
            }
        }

        dbg_logf("open_device: ENTER device=\"%s\" in_ch=[%s] out_ch=[%s]",
                 params.device_name.toStdString().c_str(),
                 params.input_channels.empty() ? "default" : "specified",
                 params.output_channels.empty() ? "default" : "specified");

        // Bump the session generation; the value we capture below is what the
        // lambda compares against to detect staleness.
        const std::uint64_t gen = session_generation.fetch_add(1, std::memory_order_release) + 1;

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            dbg_logf("open_device: marshalling to MSG thread via callAsync "
                     "(non-blocking, fire-and-forget) gen=%llu",
                     static_cast<unsigned long long>(gen));
            safe_call_async(mm, [alive = this->alive, this, params, gen] {
                if (!*alive) return;
                const std::uint64_t current = session_generation.load(std::memory_order_acquire);
                if (current != gen) {
                    dbg_logf("open_device: stale open lambda (gen=%llu current=%llu), no-op",
                             static_cast<unsigned long long>(gen),
                             static_cast<unsigned long long>(current));
                    return;
                }
                dbg_log("open_device: callAsync lambda EXECUTING on MSG thread");
                open_device_on_message_thread(params);
                dbg_log("open_device: callAsync lambda DONE");
            });
        } else {
            // Already on the message thread, or no message manager — execute directly.
            dbg_log("open_device: executing directly (already on MSG thread or no MM)");
            open_device_on_message_thread(params);
        }
        dbg_log("open_device: EXIT");
    }

    void open_device_on_message_thread(const DeviceOpenParams& params) {
        const juce::String& requested_name = params.device_name;
        // Diagnostic: confirm we're actually running on the message thread.
        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        const bool on_msg_thread = mm != nullptr && mm->isThisTheMessageThread();
        push_event(Event{EVENT_STATUS, 0,
            "open_device: on_message_thread=" + juce::String(on_msg_thread ? "true" : "false").toStdString()});
        dbg_logf("open_device_on_message_thread: ENTER on_msg_thread=%d initialised=%d cb_registered=%d",
                 on_msg_thread ? 1 : 0, device_manager_initialised ? 1 : 0,
                 audio_callback_registered.load(std::memory_order_acquire) ? 1 : 0);

        const bool is_switching = device_manager_initialised;
        SwitchInProgressGuard switch_guard(device_switch_in_progress, is_switching);

        // For the first open, close_device is a no-op (nothing to close).
        // For subsequent switches, just remove the callback before switching.
        // setAudioDeviceSetup will handle teardown/reopen internally.
        if (!device_manager_initialised) {
            dbg_log("open_device_on_message_thread: first open, calling close_device_on_message_thread(false)");
            close_device_on_message_thread(false);
        } else {
            if (audio_callback_registered.load(std::memory_order_acquire)) {
                dbg_log("open_device_on_message_thread: removing audio callback before switch");
                device_manager.removeAudioCallback(&audio_callback);
                audio_callback_registered.store(false, std::memory_order_release);
            }
        }

        auto* type = asio_type();
        if (type == nullptr) {
            dbg_log("open_device_on_message_thread: ASIO device type is unavailable");
            push_event(Event{EVENT_DEVICE_STATE, 1,
                             device_state_json("Error", requested_name, 0.0, 0, 0, 0,
                                               "ASIO device type is unavailable")});
            return;
        }

        type->scanForDevices();
        const auto names = type->getDeviceNames(false);
        if (!names.contains(requested_name)) {
            dbg_logf("open_device_on_message_thread: device \"%s\" not found in scan",
                     requested_name.toStdString().c_str());
            push_event(Event{EVENT_DEVICE_STATE, 1,
                             device_state_json("Error", requested_name, 0.0, 0, 0, 0,
                                               "ASIO device was not found")});
            return;
        }

        device_manager.setCurrentAudioDeviceType(kAsioTypeName, true);

        int max_inputs = 2;
        int max_outputs = 2;
        if (!is_switching) {
            ProbeResult res;
            if (seh_probe_device(type, &requested_name, &res) && res.success) {
                max_inputs = res.max_inputs;
                max_outputs = res.max_outputs;
                dbg_logf("open_device_on_message_thread: probe device inCh=%d outCh=%d -> cap in=%d out=%d",
                         res.raw_inputs, res.raw_outputs, max_inputs, max_outputs);
            } else {
                dbg_log("open_device_on_message_thread: probe failed or faulted, falling back to stereo");
            }
        }

        juce::AudioDeviceManager::AudioDeviceSetup setup;
        setup.inputDeviceName = requested_name;
        setup.outputDeviceName = requested_name;

        // --- Channel activation: use explicit masks if the frontend specified
        // channels, otherwise fall back to defaults. This is critical for
        // Voicemeeter Insert ASIO where the active inserts may be on channels
        // 2-3 (IN #2), not the default 0-1 (IN #1, which may have inserts
        // bypassed). Without explicit activation, JUCE activates channels 0-1
        // and the user's selected channels (2-3) never receive signal.
        const bool use_explicit_in = !params.input_channels.empty();
        const bool use_explicit_out = !params.output_channels.empty();
        setup.useDefaultInputChannels = !use_explicit_in;
        setup.useDefaultOutputChannels = !use_explicit_out;

        if (use_explicit_in) {
            for (int ch : params.input_channels) {
                setup.inputChannels.setBit(ch);
            }
            max_inputs = static_cast<int>(params.input_channels.size());
            juce::String ch_str;
            for (size_t i = 0; i < params.input_channels.size(); ++i) {
                if (i > 0) ch_str << ",";
                ch_str << juce::String(params.input_channels[i]);
            }
            dbg_logf("open_device_on_message_thread: explicit input channels: [%s] count=%d",
                     ch_str.toStdString().c_str(), max_inputs);
        }
        if (use_explicit_out) {
            for (int ch : params.output_channels) {
                setup.outputChannels.setBit(ch);
            }
            max_outputs = static_cast<int>(params.output_channels.size());
            juce::String ch_str;
            for (size_t i = 0; i < params.output_channels.size(); ++i) {
                if (i > 0) ch_str << ",";
                ch_str << juce::String(params.output_channels[i]);
            }
            dbg_logf("open_device_on_message_thread: explicit output channels: [%s] count=%d",
                     ch_str.toStdString().c_str(), max_outputs);
        }

        // Sample rate / buffer size policy:
        //  - First open: leave sr/bs at 0 so JUCE picks the driver's defaults.
        //  - Channel switches use the live setup returned by JUCE and only
        //    change the active channel bitmasks.
        //  - The channel bitmasks (setup.inputChannels / outputChannels) are
        //    ALWAYS preserved for the first-open initialise call.
        setup.sampleRate = 0.0;
        setup.bufferSize = 0;

        // Use initialise on the first open. For subsequent channel switches,
        // fully close the device (releasing the ASIO COM object) and re-run
        // initialise with the new channel masks. Many virtual/hardware ASIO
        // drivers cannot reconfigure input channel buffers on a live COM
        // object via setAudioDeviceSetup (fails with "Can't create i/o buffers"
        // on Voicemeeter Potato), so a full COM release + CoCreateInstance is
        // required.
        juce::String init_error;
        bool seh_faulted = false;
        if (!is_switching) {
            dbg_logf("open_device_on_message_thread: calling device_manager.initialise(in=%d out=%d)",
                     max_inputs, max_outputs);
            std::string err_std;
            seh_faulted = !seh_initialise(&device_manager, max_inputs, max_outputs, &setup, err_std);
            init_error = juce::String(err_std);
            if (!seh_faulted && init_error.isEmpty()) {
                device_manager_initialised = true;
            }
            dbg_logf("open_device_on_message_thread: initialise returned faulted=%d error=\"%s\"",
                     seh_faulted ? 1 : 0, init_error.toStdString().c_str());
        } else {
            dbg_log("open_device_on_message_thread: tearing down device before channel switch (full COM reload)");

            // Remove callback already done above. Close fully to release the ASIO COM object.
            // closeAudioDevice() destroys the ASIOAudioIODevice -> destructor calls removeCurrentDriver()
            // -> asioObject->Release() -> COM object freed. This is required because Voicemeeter
            // (and many virtual/hardware ASIO drivers) cannot reconfigure input channel buffers
            // on a live COM object via setAudioDeviceSetup (fails with "Can't create i/o buffers").
            const bool close_ok = seh_close_audio_device(&device_manager);
            device_manager_initialised = false;  // force the first-open initialise branch below
            if (!close_ok) {
                dbg_log("open_device_on_message_thread: closeAudioDevice FAULTED (SEH) during switch teardown");
                audio_callback_registered.store(false, std::memory_order_release);
                push_event(Event{EVENT_DEVICE_STATE, 1,
                                 device_state_json("Error", requested_name, 0.0, 0, 0, 0,
                                                   "ASIO driver crashed during close")});
                return;
            }
            dbg_log("open_device_on_message_thread: closeAudioDevice done, COM released");

            // Give virtual ASIO driver helper threads time to exit before CoCreateInstance.
            // Voicemeeter spawns internal threads that need to settle after Release().
            juce::Thread::sleep(100);
            dbg_log("open_device_on_message_thread: post-close quiesce done, re-initialising with new channels");

            // Fresh initialise with new channel masks — forces CoCreateInstance + clean driver state.
            // sr/bs are deliberately zeroed in `setup` (set earlier in the function) so JUCE re-probes
            // defaults. ALWAYS pass &setup so the explicit channel bitmasks survive.
            std::string err_std;
            seh_faulted = !seh_initialise(&device_manager, max_inputs, max_outputs, &setup, err_std);
            init_error = juce::String(err_std);
            if (!seh_faulted && init_error.isEmpty()) {
                device_manager_initialised = true;
            }
            dbg_logf("open_device_on_message_thread: re-initialise returned faulted=%d error=\"%s\"",
                     seh_faulted ? 1 : 0, init_error.toStdString().c_str());
        }

        if (seh_faulted || init_error.isNotEmpty()) {
            dbg_logf("open_device_on_message_thread: init %s, aborting",
                     seh_faulted ? "SEH FAULT" : "error");
            // Always fully clean up on ANY failure so the next open is recoverable.
            // close_device_on_message_thread(false) calls closeAudioDevice() (safe on broken
            // state), resets device_manager_initialised=false (so next open takes the clean
            // first-open initialise branch), and clears active_driver_name. This prevents
            // the "permanently broken device" state where a failed setAudioDeviceSetup left
            // device_manager_initialised=true and all subsequent opens hit the broken path.
            close_device_on_message_thread(false);
            push_event(Event{EVENT_DEVICE_STATE, 1,
                             device_state_json("Error", requested_name, 0.0, 0, 0, 0, init_error)});
            return;
        }

        // NOTE: Do NOT call setAudioDeviceSetup again after this point.
        // A previous "post-open fixup" that called setAudioDeviceSetup to
        // force input channels was stopping the device and causing the ASIO
        // callback to never fire (callback_count stayed at 0). The device is
        // now running — just register the callback.

        // --- Diagnostic: capture device pointer BEFORE addAudioCallback (H5) ---
        // If getCurrentAudioDevice() returns a different pointer after
        // addAudioCallback, the device manager swapped the internal device
        // object and our callback is registered against a stale reference.
        auto* device_before = device_manager.getCurrentAudioDevice();
        dbg_logf("open_device_on_message_thread: device_before addAudioCallback=%p isPlaying=%d",
                 static_cast<void*>(device_before),
                 (device_before != nullptr && device_before->isPlaying()) ? 1 : 0);

        device_manager.addAudioCallback(&audio_callback);
        audio_callback_registered.store(true, std::memory_order_release);
        dbg_log("open_device_on_message_thread: added main audio callback");

        active_driver_name = requested_name;

        auto* device = device_manager.getCurrentAudioDevice();
        // --- Diagnostic: compare device pointer before/after addAudioCallback (H5) ---
        if (device != device_before) {
            dbg_logf("WARNING: device pointer changed across addAudioCallback: "
                     "before=%p after=%p — callback may be on a stale device (H5)",
                     static_cast<void*>(device_before), static_cast<void*>(device));
        }

        const double sr = device != nullptr ? device->getCurrentSampleRate() : audio_callback.sample_rate();
        const int bs = device != nullptr ? device->getCurrentBufferSizeSamples() : audio_callback.buffer_size();

        // Diagnostic: log the actual active channel counts and whether the
        // device is still running after addAudioCallback.
        if (device != nullptr) {
            const auto in_bits = device->getActiveInputChannels();
            const auto out_bits = device->getActiveOutputChannels();
            const bool playing = device->isPlaying();
            dbg_logf("open_device_on_message_thread: device opened in=%d out=%d sr=%.1f bs=%d isPlaying=%d",
                     in_bits.countNumberOfSetBits(), out_bits.countNumberOfSetBits(), sr, bs,
                     playing ? 1 : 0);
            push_event(Event{EVENT_STATUS, 0,
                "device opened: " + requested_name.toStdString()
                + " | active inputs: " + juce::String(in_bits.countNumberOfSetBits()).toStdString()
                + " | active outputs: " + juce::String(out_bits.countNumberOfSetBits()).toStdString()
                + " | sr: " + juce::String(sr, 1).toStdString()
                + " | bs: " + juce::String(bs).toStdString()
                + " | isPlaying: " + juce::String(playing ? "true" : "false").toStdString()});
        }

        int input_latency = 0;
        int output_latency = 0;
        if (device != nullptr) {
            input_latency = device->getInputLatencyInSamples();
            output_latency = device->getOutputLatencyInSamples();
        }

        push_event(Event{EVENT_DEVICE_STATE, 0,
                         device_state_json("Running", active_driver_name, sr, bs, input_latency, output_latency)});
        dbg_log("open_device_on_message_thread: EXIT ok");
    }

    void close_device(bool emit_state = true) {
        // Marshal to the JUCE message thread if possible. During shutdown
        // (called from control_loop exit), the message manager may already be
        // gone — in that case execute directly to avoid a dangling-reference crash.
        //
        // NON-BLOCKING (fire-and-forget): the control thread MUST NOT block on
        // the message thread. We post the close work and return immediately. A
        // session_generation token (captured at post time) lets the lambda
        // detect it is stale (a newer open/close was initiated before it ran)
        // and no-op — this prevents a delayed close lambda from tearing down a
        // device that a subsequent open re-established.
        dbg_logf("close_device: ENTER emit_state=%d cb_registered=%d",
                 emit_state ? 1 : 0,
                 audio_callback_registered.load(std::memory_order_acquire) ? 1 : 0);

        // Bump the session generation; the captured value is what the lambda
        // compares against to detect staleness.
        const std::uint64_t gen = session_generation.fetch_add(1, std::memory_order_release) + 1;

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            dbg_logf("close_device: marshalling to MSG thread via callAsync "
                     "(non-blocking, fire-and-forget) gen=%llu",
                     static_cast<unsigned long long>(gen));
            safe_call_async(mm, [alive = this->alive, this, emit_state, gen] {
                if (!*alive) return;
                const std::uint64_t current = session_generation.load(std::memory_order_acquire);
                if (current != gen) {
                    dbg_logf("close_device: stale close lambda (gen=%llu current=%llu), no-op",
                             static_cast<unsigned long long>(gen),
                             static_cast<unsigned long long>(current));
                    return;
                }
                dbg_log("close_device: callAsync lambda EXECUTING on MSG thread");
                close_device_on_message_thread(emit_state);
                dbg_log("close_device: callAsync lambda DONE");
            });
        } else {
            // Already on the message thread, or no message manager (shutdown).
            dbg_log("close_device: executing directly (already on MSG thread or no MM)");
            close_device_on_message_thread(emit_state);
        }
        dbg_log("close_device: EXIT");
    }

    void close_device_on_message_thread(bool emit_state) {
        dbg_logf("close_device_on_message_thread: ENTER cb_registered=%d",
                 audio_callback_registered.load(std::memory_order_acquire) ? 1 : 0);
        if (audio_callback_registered.load(std::memory_order_acquire)) {
            dbg_log("close_device_on_message_thread: removeAudioCallback(audio_callback)");
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered.store(false, std::memory_order_release);
        }
        dbg_log("close_device_on_message_thread: calling closeAudioDevice");
        const bool close_ok = seh_close_audio_device(&device_manager);
        if (!close_ok) {
            dbg_log("close_device_on_message_thread: closeAudioDevice FAULTED (SEH)");
            device_manager_initialised = false;
            audio_callback_registered.store(false, std::memory_order_release);
            device_switch_in_progress.store(false, std::memory_order_release);
            const auto previous = active_driver_name;
            active_driver_name = {};
            if (emit_state) {
                push_event(Event{EVENT_DEVICE_STATE, 1,
                                 device_state_json("Error", previous, 0.0, 0, 0, 0,
                                                   "ASIO driver crashed during close")});
            }
            dbg_log("close_device_on_message_thread: EXIT (faulted)");
            return;
        }
        dbg_log("close_device_on_message_thread: closeAudioDevice returned");
        // H4: reset the initialised flag so the NEXT open takes the first-open
        // branch (clean initialise with defaults) rather than the re-initialise
        // branch that reads a now-stale getAudioDeviceSetup() (sampleRate=0/
        // bufferSize=0 after the device is closed).
        device_manager_initialised = false;
        const auto previous = active_driver_name;
        active_driver_name = {};
        if (emit_state) {
            push_event(Event{EVENT_DEVICE_STATE, 0,
                             device_state_json("Stopped", previous, 0.0, 0)});
        }
        dbg_log("close_device_on_message_thread: EXIT");
    }

    void load_plugin(const juce::String& path) {
        if (path.isEmpty()) {
            unload_plugin();
            return;
        }

        const bool was_registered = audio_callback_registered.load(std::memory_order_acquire);
        // RISK 3: removeAudioCallback() below blocks until the in-flight callback
        // returns and guarantees no further invocations, so the callback is fully
        // quiesced by the time it returns. No separate quiesce wait is needed.
        if (was_registered) {
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered.store(false, std::memory_order_release);
        }
        audio_callback.set_active_plugin(nullptr);
        close_plugin_editor({}, false);

        juce::OwnedArray<juce::PluginDescription> descriptions;
        for (auto* format : plugin_format_manager.getFormats()) {
            if (format != nullptr) {
                format->findAllTypesForFile(descriptions, path);
            }
        }

        if (descriptions.isEmpty()) {
            if (was_registered) {
                device_manager.addAudioCallback(&audio_callback);
                audio_callback_registered.store(true, std::memory_order_release);
            }
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path, "No VST3 plugin found at path")});
            return;
        }

        auto description = *descriptions[0];
        // Use cached atomics from audio_callback instead of querying the live device.
        // device_manager.getCurrentAudioDevice() can UAF during a device switch (the
        // control thread races the message-thread close+reopen). The callback's
        // sample_rate()/buffer_size() are atomic accessors updated on
        // audioDeviceAboutToStart, so they reflect the last successfully-opened
        // device and are safe to read from any thread.
        const double sr = audio_callback.sample_rate() > 0.0 ? audio_callback.sample_rate() : 48000.0;
        const int bs = audio_callback.buffer_size() > 0 ? audio_callback.buffer_size() : 512;
        juce::String error;
        auto plugin = plugin_format_manager.createPluginInstance(description, sr, bs, error);

        if (plugin == nullptr) {
            if (was_registered) {
                device_manager.addAudioCallback(&audio_callback);
                audio_callback_registered.store(true, std::memory_order_release);
            }
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path, error.isNotEmpty() ? error : "Plugin load failed")});
            return;
        }

        const int ins = std::max(1, audio_callback.input_channels());
        const int outs = std::max(1, audio_callback.output_channels());
        plugin->setPlayConfigDetails(ins, outs, sr, bs);
        plugin->prepareToPlay(sr, bs);
        plugin->suspendProcessing(false);

        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin) {
                active_plugin->suspendProcessing(true);
                active_plugin->releaseResources();
            }
            active_plugin = std::move(plugin);
            active_plugin_path = path;
            audio_callback.set_active_plugin(active_plugin.get());
        }

        if (was_registered) {
            device_manager.addAudioCallback(&audio_callback);
            audio_callback_registered.store(true, std::memory_order_release);
        }

        push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Loaded", path)});
    }

    void unload_plugin() {
        const bool was_registered = audio_callback_registered.load(std::memory_order_acquire);
        // RISK 3: removeAudioCallback() below blocks until the in-flight callback
        // returns and guarantees no further invocations, so the callback is fully
        // quiesced by the time it returns. No separate quiesce wait is needed.
        if (was_registered) {
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered.store(false, std::memory_order_release);
        }
        audio_callback.set_active_plugin(nullptr);
        close_plugin_editor({}, false);

        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin) {
                active_plugin->suspendProcessing(true);
                active_plugin->releaseResources();
                active_plugin.reset();
            }
            active_plugin_path = {};
        }
        if (was_registered) {
            device_manager.addAudioCallback(&audio_callback);
            audio_callback_registered.store(true, std::memory_order_release);
        }
        push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Unloaded")});
    }

    void get_plugin_state() {
        auto run = [alive = this->alive, this] {
            if (!*alive) return;
            juce::MemoryBlock state;
            juce::String path;
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                if (active_plugin == nullptr) {
                    push_event(Event{EVENT_PLUGIN_STATE, 1,
                                     plugin_status_json("Error", {}, "No plugin loaded")});
                    return;
                }
                active_plugin->getStateInformation(state);
                path = active_plugin_path;
            }

            const auto b64 = juce::Base64::toBase64(state.getData(), state.getSize()).toStdString();
            push_event(Event{EVENT_PLUGIN_STATE, 0, b64});
            push_event(Event{EVENT_ACK, 0, "plugin state exported"});
        };

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            safe_call_async(mm, run);
        } else {
            if (mm != nullptr) {
                run();
            } else {
                dbg_log("get_plugin_state: WARNING MessageManager is null, skipping get_plugin_state.");
            }
        }
    }

    void set_plugin_state(const juce::String& base64_state) {
        auto run = [alive = this->alive, this, base64_state] {
            if (!*alive) return;
            juce::MemoryBlock state;
            juce::MemoryOutputStream out(state, false);
            if (!juce::Base64::convertFromBase64(out, base64_state)) {
                push_event(Event{EVENT_PLUGIN_STATE, 1,
                                 plugin_status_json("Error", active_plugin_path, "Invalid base64 plugin state")});
                return;
            }
            out.flush();

            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin == nullptr) {
                push_event(Event{EVENT_PLUGIN_STATE, 1,
                                 plugin_status_json("Error", {}, "No plugin loaded")});
                return;
            }
            active_plugin->setStateInformation(state.getData(), static_cast<int>(state.getSize()));
            push_event(Event{EVENT_ACK, 0, "plugin state restored"});
        };

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            safe_call_async(mm, run);
        } else {
            if (mm != nullptr) {
                run();
            } else {
                dbg_log("set_plugin_state: WARNING MessageManager is null, skipping set_plugin_state.");
            }
        }
    }

    void open_plugin_editor(const juce::String& payload) {
        const auto parsed = juce::JSON::parse(payload);
        const auto node_id = json_string(parsed, "node_id");
        const auto parent_text = json_string(parsed, "parent_hwnd", "0").toStdString();
        const auto parent_hwnd = static_cast<std::size_t>(std::stoull(parent_text.empty() ? "0" : parent_text));
        // Spike: the Tauri editor window hosts a React title-bar strip at the top;
        // the JUCE child is reparented into the bare native region below it.
        // strip_height is logical (CSS) px; scale is the window's DPI factor.
        const auto strip_height_text = json_string(parsed, "strip_height", "50").toStdString();
        const auto scale_text = json_string(parsed, "scale", "1.0").toStdString();
        const int strip_h = std::stoi(strip_height_text.empty() ? "50" : strip_height_text);
        const double scale = std::stod(scale_text.empty() ? "1.0" : scale_text);
        const int strip_height_physical = static_cast<int>(std::round(strip_h * scale));
        auto run = [alive = this->alive, this, node_id, parent_hwnd, strip_height_physical, strip_h, scale] {
            if (!*alive) return;
            std::lock_guard<std::mutex> lock(plugin_mutex);
            auto it = plugin_cache.find(node_id.toStdString());
            auto* plugin = it != plugin_cache.end() ? it->second.instance.get() : active_plugin.get();
            if (plugin == nullptr) {
                push_event(Event{EVENT_WINDOW, 1, "no plugin loaded for node " + node_id.toStdString()});
                return;
            }
            if (!plugin->hasEditor()) {
                push_event(Event{EVENT_WINDOW, 1, "plugin does not provide an editor"});
                return;
            }
            const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
            editor_windows.erase(key);
            auto* editor = plugin->createEditorIfNeeded();
            if (editor == nullptr) {
                push_event(Event{EVENT_WINDOW, 1, "failed to create plugin editor"});
                return;
            }
            editor_windows[key] = std::make_unique<PluginEditorChildWindow>(
                editor, parent_hwnd, strip_height_physical,
                [alive, this, key] {
                    if (!*alive) return;
                    editor_windows.erase(key);
                    // code=2 => closed (disambiguated from code=0 opened / code=1 error).
                    push_event(Event{EVENT_WINDOW, 2, "plugin editor closed:" + key});
                },
                [alive, this, key, scale, strip_h](int w, int h) {
                    // Plugin-driven resize: the VST3 editor changed its own size
                    // (e.g. Kilohearts expanding a preset panel). setContentOwned
                    // auto-resized the DocumentWindow to fit. Emit the new desired
                    // window size (editor + strip) in LOGICAL px so the event pump
                    // can grow the Tauri window.
                    if (!*alive) return;
                    if (w <= 0 || h <= 0) return;
                    const double logical_w = static_cast<double>(w) / scale;
                    const double logical_h = (static_cast<double>(h) / scale)
                                             + static_cast<double>(strip_h);
                    push_event(Event{EVENT_EDITOR_RESIZE, 0,
                        "{\"node_id\":\"" + json_escape(key)
                        + "\",\"width\":" + juce::String(logical_w, 1).toStdString()
                        + ",\"height\":" + juce::String(logical_h, 1).toStdString() + "}"});
                });
            // code=0 => opened.
            push_event(Event{EVENT_WINDOW, 0, "plugin editor opened:" + key});

            // Two-phase sizing: the plugin owns its editor's pixel size (which
            // Rust cannot know before the editor exists). Measure it now and ask
            // Rust to shrink the Tauri window to fit (editor + strip). Emit in
            // LOGICAL px so Rust can use set_size(LogicalSize); the editor size
            // is physical device px, so divide by the DPI scale.
            const int ed_w = editor->getWidth();
            const int ed_h = editor->getHeight();
            if (ed_w > 0 && ed_h > 0) {
                const double logical_w = static_cast<double>(ed_w) / scale;
                const double logical_h = (static_cast<double>(ed_h) / scale)
                                         + static_cast<double>(strip_h);
                push_event(Event{EVENT_EDITOR_RESIZE, 0,
                    "{\"node_id\":\"" + json_escape(key)
                    + "\",\"width\":" + juce::String(logical_w, 1).toStdString()
                    + ",\"height\":" + juce::String(logical_h, 1).toStdString() + "}"});
            }
        };

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            safe_call_async(mm, run);
        } else {
            if (mm != nullptr) {
                run();
            } else {
                dbg_log("open_plugin_editor: WARNING MessageManager is null, skipping open_plugin_editor.");
            }
        }
    }

    void close_plugin_editor(const juce::String& node_id = {}, bool emit = true) {
        auto close_now = [this, node_id, emit] {
            const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
            if (node_id.isEmpty()) {
                editor_windows.clear();
            } else {
                editor_windows.erase(key);
            }
            if (emit) {
                // code=2 => closed (disambiguated from code=0 opened / code=1 error).
                push_event(Event{EVENT_WINDOW, 2, "plugin editor closed:" + key});
            }
        };

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            // Fire-and-forget: the control thread does NOT block waiting for the
            // message thread. The event pump closes the Tauri editor window only
            // after C++ confirms the child is detached (EVENT_WINDOW code=2), so
            // there is no need for the control thread to wait. Blocking here
            // (the old safe_call_async_blocking + wait(2000)) stalled the control
            // thread when the message thread was busy, causing the two-click Hide
            // bug: the first click's close command blocked the queue, and the
            // second click was needed to actually complete the close.
            safe_call_async(mm, [alive = this->alive, close_now] {
                if (!*alive) return;
                close_now();
            });
        } else {
            // Already on the message thread, or no message manager.
            close_now();
        }
    }

    // RISK 6: close editor windows for a specific set of node IDs only, leaving
    // all other open editors (reused plugins, the standalone "active" editor)
    // untouched. Used by set_graph so a graph edit no longer tears down editors
    // for plugins that survive into the new graph. editor_windows is owned by
    // the JUCE message thread, so the erase is marshalled there; the caller must
    // NOT hold plugin_mutex across this blocking marshal (same deadlock rule as
    // close_plugin_editor).
    void close_editors_for_nodes(const std::vector<std::string>& node_ids) {
        if (node_ids.empty()) {
            return;
        }
        auto close_now = [this, node_ids] {
            for (const auto& id : node_ids) {
                editor_windows.erase(id);
            }
        };

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            auto done = std::make_shared<juce::WaitableEvent>();
            auto completed = std::make_shared<std::atomic<bool>>(false);
            safe_call_async_blocking(mm, [alive = this->alive, close_now] {
                if (!*alive) return;
                close_now();
            }, done, completed);
            const bool signaled = done->wait(2000);
            if (!signaled && !completed->load(std::memory_order_acquire)) {
                dbg_log("close_editors_for_nodes: WARNING wait(2000) TIMED OUT — callAsync never executed! The MSG thread may be blocked/dead. The lambda may execute later (dangling this).");
            } else if (!signaled) {
                dbg_log("close_editors_for_nodes: wait timed out but lambda reports completed (race)");
            }
        } else {
            // Already on the message thread, or no message manager.
            close_now();
        }
    }

    // Resize the reparented JUCE child so it fills the area below the strip when
    // the user resizes the Tauri editor window. Payload:
    // {node_id, width, height, strip_height, scale}. width/height/strip_height
    // are LOGICAL px (as Rust sees them); scale is the DPI factor. MoveWindow
    // works in PHYSICAL px, so convert here. editor_windows is owned by the JUCE
    // message thread, so marshal the actual MoveWindow there (fire-and-forget --
    // a resize never needs to block the control thread).
    void resize_editor(const juce::String& payload) {
        const auto parsed = juce::JSON::parse(payload);
        const auto node_id = json_string(parsed, "node_id");
        if (node_id.isEmpty()) {
            return;
        }
        const auto w_text = json_string(parsed, "width", "0").toStdString();
        const auto h_text = json_string(parsed, "height", "0").toStdString();
        const auto strip_text = json_string(parsed, "strip_height", "50").toStdString();
        const auto scale_text = json_string(parsed, "scale", "1.0").toStdString();
        const double logical_w = std::stod(w_text.empty() ? "0" : w_text);
        const double logical_h = std::stod(h_text.empty() ? "0" : h_text);
        const double strip_h = std::stod(strip_text.empty() ? "50" : strip_text);
        const double scale = std::stod(scale_text.empty() ? "1.0" : scale_text);
        const int w_phys = static_cast<int>(std::round(logical_w * scale));
        const int h_phys = static_cast<int>(std::round(logical_h * scale));
        const int strip_phys = static_cast<int>(std::round(strip_h * scale));

        auto run = [alive = this->alive, this, key = node_id.toStdString(), w_phys, h_phys, strip_phys] {
            if (!*alive) return;
            auto it = editor_windows.find(key);
            if (it != editor_windows.end() && it->second != nullptr) {
                it->second->resize_to(w_phys, h_phys, strip_phys);
            }
        };

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr && !mm->isThisTheMessageThread()) {
            safe_call_async(mm, run);
        } else if (mm != nullptr) {
            run();
        }
    }

    std::unique_ptr<juce::AudioPluginInstance> create_plugin_instance(const juce::String& path,
                                                                      int num_inputs,
                                                                      int num_outputs,
                                                                      double sr,
                                                                      int bs,
                                                                      juce::String& error) {
        juce::OwnedArray<juce::PluginDescription> descriptions;
        for (auto* format : plugin_format_manager.getFormats()) {
            if (format != nullptr) {
                format->findAllTypesForFile(descriptions, path);
            }
        }
        if (descriptions.isEmpty()) {
            error = "No VST3 plugin found at path";
            return nullptr;
        }

        auto plugin = plugin_format_manager.createPluginInstance(*descriptions[0], sr, bs, error);
        if (plugin != nullptr) {
            const int ins = std::max(1, num_inputs);
            const int outs = std::max(1, num_outputs);
            plugin->setPlayConfigDetails(ins, outs, sr, bs);
            plugin->prepareToPlay(sr, bs);
            plugin->suspendProcessing(false);
        }
        return plugin;
    }

    void set_graph(const juce::String& graph_json) {
        juce::var parsed = juce::JSON::parse(graph_json);
        if (parsed.isVoid() || !parsed.isObject()) {
            push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: invalid JSON object"});
            return;
        }

        auto* root = parsed.getDynamicObject();
        auto* nodes_array = root->getProperty("nodes").getArray();
        auto* conns_array = root->getProperty("connections").getArray();
        if (nodes_array == nullptr || conns_array == nullptr) {
            push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: expected nodes[] and connections[]"});
            return;
        }

        std::vector<NodeState> parsed_nodes;
        std::vector<Connection> parsed_connections;
        std::unordered_map<std::string, std::size_t> id_to_index;

        for (const auto& node_var : *nodes_array) {
            NodeState node;
            node.id = json_string(node_var, "id");
            node.type = json_string(node_var, "type");
            node.path = json_string(node_var, "path");
            node.state = json_string(node_var, "state");
            node.x = static_cast<double>(json_int(node_var, "x", 0));
            node.y = static_cast<double>(json_int(node_var, "y", 0));
            node.bypassed = json_bool(node_var, "bypassed", false);
            node.num_inputs = std::max(1, json_int(node_var, "num_inputs", node.type == "input" ? 0 : 2));
            node.num_outputs = std::max(1, json_int(node_var, "num_outputs", node.type == "output" ? 0 : 2));

            if (node.id.isEmpty() || node.type.isEmpty()) {
                push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: node missing id/type"});
                return;
            }
            const auto key = node.id.toStdString();
            if (id_to_index.contains(key)) {
                push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: duplicate node id " + key});
                return;
            }
            id_to_index[key] = parsed_nodes.size();
            parsed_nodes.push_back(std::move(node));
        }

        for (const auto& conn_var : *conns_array) {
            Connection c;
            c.source_node_id = json_string(conn_var, "source");
            c.source_node_id_str = c.source_node_id.toStdString();
            c.source_channel = json_int(conn_var, "source_channel", 0);
            c.target_node_id = json_string(conn_var, "target");
            c.target_node_id_str = c.target_node_id.toStdString();
            c.target_channel = json_int(conn_var, "target_channel", 0);
            if (!id_to_index.contains(c.source_node_id_str) ||
                !id_to_index.contains(c.target_node_id_str)) {
                push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: connection references unknown node"});
                return;
            }
            parsed_connections.push_back(std::move(c));
        }

        std::vector<std::vector<std::size_t>> adjacency(parsed_nodes.size());
        for (const auto& c : parsed_connections) {
            adjacency[id_to_index[c.source_node_id_str]].push_back(id_to_index[c.target_node_id_str]);
        }

        std::vector<int> colour(parsed_nodes.size(), 0);
        std::vector<std::size_t> topo;
        std::function<bool(std::size_t)> dfs = [&](std::size_t index) -> bool {
            colour[index] = 1;
            for (auto next : adjacency[index]) {
                if (colour[next] == 1) {
                    return false;
                }
                if (colour[next] == 0 && !dfs(next)) {
                    return false;
                }
            }
            colour[index] = 2;
            topo.push_back(index);
            return true;
        };
        for (std::size_t i = 0; i < parsed_nodes.size(); ++i) {
            if (colour[i] == 0 && !dfs(i)) {
                push_event(Event{EVENT_ERROR, 1, "SetGraph rejected: cycle detected"});
                return;
            }
        }
        std::reverse(topo.begin(), topo.end());

        // Build the new graph off-callback, then atomically swap it in.
        // The callback reads graph_snapshot_ with std::memory_order_acquire each
        // invocation, so the atomic swap is safe without removing/re-adding the
        // audio callback. The previous remove/re-add cycle caused JUCE to call
        // audioDeviceAboutToStart (resetting the telemetry FIFO) and, on some
        // ASIO drivers, failed to restart the callback — resulting in
        // callback_count freezing and no telemetry flowing.
        // Use cached atomics from audio_callback instead of querying the live
        // device. device_manager.getCurrentAudioDevice() can UAF during a device
        // switch (the control thread races the message-thread close+reopen).
        const double sr = audio_callback.sample_rate() > 0.0 ? audio_callback.sample_rate() : 48000.0;
        // Allocate graph buffers to the device's MAXIMUM buffer size, not the current
        // size. This ensures setSize(avoidReallocating=true) in the real-time callback
        // always succeeds (numSamples <= max). See issue: plugin-audio-static.md (H1).
        // The callback only caches the current buffer size (not the max), so use a
        // safe upper bound when the cached value is unavailable.
        const int bs = [&] {
            const int cached_bs = audio_callback.buffer_size();
            if (cached_bs > 0) {
                // Round up to a power-of-two ceiling to cover the driver's max buffer
                // (JUCE reports available sizes as ascending powers of two; the cached
                // current size is one of them, but the max may be larger). Use 4096 as
                // the absolute ceiling — no common ASIO driver exposes a larger max.
                return std::max(cached_bs, 4096);
            }
            return 4096;  // safe fallback when device is not yet open
        }();

        auto graph = std::make_unique<GraphSnapshot>();

        graph->max_block_size = bs;
        std::unordered_map<std::string, PluginCacheEntry> next_cache;

        for (auto source_index : topo) {
            auto node = parsed_nodes[source_index];
            if (node.type == "plugin") {
                const auto key = node.id.toStdString();
                auto existing = plugin_cache.find(key);
                if (existing != plugin_cache.end() &&
                    existing->second.path == node.path &&
                    existing->second.num_inputs == node.num_inputs &&
                    existing->second.num_outputs == node.num_outputs) {
                    node.plugin = existing->second.instance.get();
                    next_cache.emplace(key, std::move(existing->second));
                } else {
                    juce::String error;
                    PluginCacheEntry entry;
                    entry.path = node.path;
                    entry.num_inputs = node.num_inputs;
                    entry.num_outputs = node.num_outputs;
                    entry.instance = create_plugin_instance(node.path, node.num_inputs, node.num_outputs, sr, bs, error);
                    if (entry.instance == nullptr) {
                        node.failed = true;
                        push_event(Event{EVENT_ERROR, 1, "Plugin node failed: " + key + " - " + error.toStdString()});
                    } else {
                        node.plugin = entry.instance.get();
                    }
                    next_cache.emplace(key, std::move(entry));
                }

                if (node.plugin != nullptr) {
                    node.reported_latency_samples.store(node.plugin->getLatencySamples());
                }

                if (node.plugin != nullptr && node.state.isNotEmpty()) {
                    juce::MemoryBlock state_block;
                    juce::MemoryOutputStream out(state_block, false);
                    if (juce::Base64::convertFromBase64(out, node.state)) {
                        out.flush();
                        // Restore plugin state on the message thread. setStateInformation for hosted
                        // VST3 plugins asserts message-thread execution (JUCE_ASSERT_MESSAGE_THREAD +
                        // MessageManagerLock), so we must not call it synchronously on this control
                        // thread. Instead we acquire a MessageManagerLock, which blocks this (non-real-
                        // time) control thread until the message thread is idle, then call
                        // setStateInformation synchronously and safely. This eliminates the previous
                        // callAsync + wait(2000) race where a deferred lambda could fire after the
                        // graph was already published and the plugin was actively processing.
                        // See issue: plugin-audio-static.md (H4).
                        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
                        if (mm == nullptr) {
                            dbg_log("set_graph: WARNING MessageManager is null, skipping setStateInformation.");
                        } else if (mm->isThisTheMessageThread()) {
                            node.plugin->setStateInformation(state_block.getData(), static_cast<int>(state_block.getSize()));
                        } else {
                            const juce::MessageManagerLock mml;
                            if (mml.lockWasGained()) {
                                if (!*alive) {
                                    dbg_log("set_graph: engine torn down during MessageManagerLock — skipping setStateInformation.");
                                } else {
                                    node.plugin->setStateInformation(state_block.getData(), static_cast<int>(state_block.getSize()));
                                }
                            } else {
                                dbg_log("set_graph: WARNING MessageManagerLock failed — skipping setStateInformation.");
                            }
                        }
                    } else {
                        push_event(Event{EVENT_ERROR, 1, "Plugin node state invalid base64: " + key});
                    }
                }
            }

            graph->node_index[node.id.toStdString()] = graph->nodes.size();
            // LAYER 1: pre-allocate buffers using the SAME sizing formula as
            // process_graph (AudioEngineCallback.cpp), which includes
            // getTotalNumInputChannels()/getTotalNumOutputChannels(). This
            // guarantees the pre-allocated buffer is always >= what the RT
            // callback requests, so setSize(avoidReallocating=true) in the RT
            // callback NEVER reallocates — eliminating the RT malloc/free that
            // corrupted the Windows heap allocator metadata. See issue:
            // plugin-audio-static.md (heap corruption).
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
            graph->output_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(out_ch, bs));
            graph->input_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(std::max(1, node.num_inputs), bs));
            graph->nodes.push_back(node);
        }
        graph->connections = parsed_connections;

        std::vector<int> latency(graph->nodes.size(), 0);
        for (std::size_t i = 0; i < graph->nodes.size(); ++i) {
            int incoming = 0;
            for (const auto& c : graph->connections) {
                if (c.target_node_id == graph->nodes[i].id) {
                    auto src = graph->node_index.find(c.source_node_id_str);
                    if (src != graph->node_index.end()) {
                        incoming = std::max(incoming, latency[src->second]);
                    }
                }
            }
            const int node_latency = graph->nodes[i].reported_latency_samples.load();
            latency[i] = incoming + node_latency;
            if (graph->nodes[i].type == "output") {
                graph->total_latency_samples = std::max(graph->total_latency_samples, latency[i]);
            }
        }

        {
            // RISK 6: close editors ONLY for plugins that are being retired,
            // not every open editor. A graph edit used to call
            // close_plugin_editor({}, false) which cleared ALL editor windows —
            // including those for plugins the new graph reuses — so users lost
            // their open editors on any change.
            //
            // Reuse detection: during the topo loop above, a reused plugin (node
            // id present with a matching path) has its PluginCacheEntry *moved*
            // out of plugin_cache into next_cache, leaving a moved-from entry
            // whose instance unique_ptr is null. Therefore the RETIRED plugins
            // are exactly the plugin_cache entries whose instance is still
            // non-null (node removed, or path changed so a fresh instance was
            // built under the same key). We close editors for those node ids
            // only; reused-plugin editors and the standalone "active" editor
            // stay open.
            //
            // This must run BEFORE we acquire plugin_mutex: close_editors_for_nodes
            // is a blocking marshal to the message thread, and acquiring
            // plugin_mutex first would risk the deadlock documented below. It
            // also runs before the retired processors are released further down,
            // so retired editors cannot outlive their backing plugin objects.
            std::vector<std::string> retired_editor_keys;
            for (const auto& entry : plugin_cache) {
                if (entry.second.instance != nullptr) {
                    retired_editor_keys.push_back(entry.first);
                }
            }
            close_editors_for_nodes(retired_editor_keys);

            // RISK 4: the retire below move-assigns plugin_cache and releases
            // retired instances. open_plugin_editor's fire-and-forget callAsync
            // lambda reads plugin_cache under plugin_mutex, so guard the swap +
            // retire with plugin_mutex to prevent a concurrent read vs
            // move-assignment (torn read / UAF).
            //
            // Deadlock-safety: close_editors_for_nodes() above is a *blocking*
            // marshal that completes before we lock, so no pending editor lambda
            // that reads plugin_cache remains. We therefore acquire plugin_mutex
            // AFTER close_editors_for_nodes (never while marshalling to the message
            // thread). The quiesce wait below only touches audio_callback (atomic
            // callback_count + sleep) and the callback itself never takes
            // plugin_mutex, so holding it across the wait cannot deadlock — it
            // just briefly blocks other plugin_mutex users (e.g. get_graph),
            // which is a control-thread op serialized behind this one anyway.
            std::lock_guard<std::mutex> lock(plugin_mutex);

            auto retired_graph = std::move(active_graph);
            auto retired_cache = std::move(plugin_cache);

            active_graph = std::move(graph);
            plugin_cache = std::move(next_cache);

            const auto baseline = audio_callback.callback_count();
            audio_callback.set_graph_snapshot(active_graph.get());

            // Sample after publishing so a callback that starts in the swap
            // window is included in the quiesce target before we retire the
            // old graph and plugin cache.
            const auto quiesce_target = audio_callback.callback_count();

            bool quiesce_timed_out = false;
            if (retired_graph != nullptr && audio_callback.sample_rate() > 0.0) {
                // RISK 2: wait for TWO full callback cycles past the target
                // rather than one. With the acq_rel counter increment in the
                // callback, cycle T+1 is guaranteed to observe the newly
                // published graph_snapshot_ pointer; cycle T+2 guarantees that
                // any callback which may still have loaded the OLD pointer in the
                // swap window has fully completed processBlock before we release
                // the retired graph/plugins below. Two cycles at 44100Hz/256
                // samples is ~12ms, comfortably within the 100ms timeout.
                const auto quiesce_wait_target = quiesce_target + 2;
                dbg_logf("set_graph: quiesce wait start baseline_cb=%llu target_cb=%llu (waiting for +2 cycles -> %llu) sr=%.1f",
                         static_cast<unsigned long long>(baseline),
                         static_cast<unsigned long long>(quiesce_target),
                         static_cast<unsigned long long>(quiesce_wait_target),
                         audio_callback.sample_rate());

                const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(100);
                while (audio_callback.callback_count() < quiesce_wait_target &&
                       std::chrono::steady_clock::now() < deadline) {
                    std::this_thread::sleep_for(std::chrono::milliseconds(1));
                }

                const auto current_cb = audio_callback.callback_count();
                if (current_cb < quiesce_wait_target) {
                    quiesce_timed_out = true;
                    dbg_logf("set_graph: quiesce wait TIMED OUT after 100ms (baseline_cb=%llu target_cb=%llu need>=%llu current_cb=%llu) — deferring retirement",
                             static_cast<unsigned long long>(baseline),
                             static_cast<unsigned long long>(quiesce_target),
                             static_cast<unsigned long long>(quiesce_wait_target),
                             static_cast<unsigned long long>(current_cb));
                } else {
                    dbg_logf("set_graph: quiesce wait complete after 2 cycles (baseline_cb=%llu target_cb=%llu need>=%llu current_cb=%llu)",
                             static_cast<unsigned long long>(baseline),
                             static_cast<unsigned long long>(quiesce_target),
                             static_cast<unsigned long long>(quiesce_wait_target),
                             static_cast<unsigned long long>(current_cb));
                }
            }

            // Drain a previously-deferred graph from a prior timed-out quiesce.
            // The RT callback is now guaranteed past 2 cycles on the NEW graph,
            // so the old graph's buffers are no longer referenced.
            pending_graph_retirement.reset();

            // Drain any previously-pending retirements from a prior timed-out quiesce.
            if (!pending_retirement.empty()) {
                for (auto& pending_entry : pending_retirement) {
                    if (pending_entry.second.instance) {
                        pending_entry.second.instance->suspendProcessing(true);
                        pending_entry.second.instance->releaseResources();
                    }
                }
                pending_retirement.clear();
            }

            if (quiesce_timed_out) {
                // Quiesce timed out — a callback may still be inside processBlock with the
                // old graph. Defer release to the next successful graph swap or shutdown.
                // See issue: plugin-audio-static.md (H6).
                for (auto& retired_entry : retired_cache) {
                    pending_retirement.emplace(std::move(retired_entry.first),
                                               std::move(retired_entry.second));
                }
                // Defer the old graph's destruction too — its output_buffers/input_buffers
                // may still be in use by the RT callback. Drain on next successful quiesce.
                pending_graph_retirement = std::move(retired_graph);
            } else {
                for (auto& retired_entry : retired_cache) {
                    if (retired_entry.second.instance) {
                        retired_entry.second.instance->suspendProcessing(true);
                        retired_entry.second.instance->releaseResources();
                    }
                }
            }
        }

        // --- Diagnostic: dump the applied graph structure to stderr. ---
        // This reveals whether the frontend sent channel indices that match
        // the actual ASIO channel count (2 in / 2 out → channels 0 and 1).
        // The screenshot shows ports labeled "L (Ch 3)" / "R (Ch 4)" — if the
        // frontend sends source_channel=3/target_channel=3, the C++ graph
        // processor will skip them (only channels 0-1 exist), producing
        // silence and choppy output from unfilled buffers.
        {
            juce::String dump;
            dump << "set_graph applied: nodes=" << active_graph->nodes.size()
                 << " connections=" << active_graph->connections.size();
            for (const auto& n : active_graph->nodes) {
                dump << "\n  node[" << n.id << "] type=" << n.type
                     << " num_in=" << n.num_inputs << " num_out=" << n.num_outputs
                     << " plugin=" << (n.plugin != nullptr ? "yes" : "no")
                     << " bypassed=" << (n.bypassed ? 1 : 0);
            }
            for (const auto& c : active_graph->connections) {
                dump << "\n  conn " << c.source_node_id << "[ch" << c.source_channel
                     << "] -> " << c.target_node_id << "[ch" << c.target_channel << "]";
            }
            dump << "\n  ASIO active channels: in=" << audio_callback.input_channels()
                 << " out=" << audio_callback.output_channels();
            dbg_log(dump.toStdString());
        }

        {
            int current_total = active_graph->total_latency_samples;
            std::unordered_map<std::string, int> current_plugin_latencies;
            for (const auto& node : active_graph->nodes) {
                if (node.type == "plugin") {
                    current_plugin_latencies[node.id.toStdString()] = node.reported_latency_samples.load();
                }
            }

            last_total_latency_samples = current_total;
            last_plugin_latency_samples = current_plugin_latencies;
            last_latency_samples = current_total;

            juce::String json;
            json << "{\"latency_samples\":" << current_total
                 << ",\"sample_rate\":" << juce::String(sr, 1)
                 << ",\"plugins\":[";
            bool first = true;
            for (const auto& node : active_graph->nodes) {
                if (node.type == "plugin") {
                    if (!first) json << ",";
                    first = false;
                    json << "{\"node_id\":\"" << json_escape(node.id) << "\""
                         << ",\"latency_samples\":" << node.reported_latency_samples.load() << "}";
                }
            }
            json << "]}";

            push_event(Event{EVENT_LATENCY_CHANGED, current_total, json.toStdString()});
        }
        push_event(Event{EVENT_ACK, 0, "graph snapshot applied"});
    }

    void get_graph() {
        // Pause 30Hz param polling for the duration of capture so callAsync work
        // does not compete with getStateInformation on the message thread.
        graph_capture_pending.store(true, std::memory_order_release);
        // Invalidate any in-flight fire-and-forget param poll lambdas.
        param_poll_generation.fetch_add(1, std::memory_order_acq_rel);

        auto build_graph_json = [this]() -> juce::String {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            juce::String graph_json;
            graph_json << "{\"nodes\":[";
            if (active_graph) {
                for (std::size_t i = 0; i < active_graph->nodes.size(); ++i) {
                    const auto& node = active_graph->nodes[i];
                    if (i > 0) graph_json << ",";
                    graph_json << "{\"id\":\"" << json_escape(node.id) << "\""
                               << ",\"type\":\"" << json_escape(node.type) << "\""
                               << ",\"path\":\"" << json_escape(node.path) << "\""
                               << ",\"bypassed\":" << (node.bypassed ? "true" : "false")
                               << ",\"num_inputs\":" << node.num_inputs
                               << ",\"num_outputs\":" << node.num_outputs
                               << ",\"x\":" << juce::String(node.x, 1)
                               << ",\"y\":" << juce::String(node.y, 1);
                    if (node.plugin != nullptr) {
                        juce::MemoryBlock state;
                        node.plugin->getStateInformation(state);
                        graph_json << ",\"state\":\""
                                   << juce::Base64::toBase64(state.getData(), state.getSize())
                                   << "\"";
                    }
                    graph_json << "}";
                }
            }
            graph_json << "],\"connections\":[";
            if (active_graph) {
                for (std::size_t i = 0; i < active_graph->connections.size(); ++i) {
                    const auto& c = active_graph->connections[i];
                    if (i > 0) graph_json << ",";
                    graph_json << "{\"source\":\"" << json_escape(c.source_node_id) << "\""
                               << ",\"source_channel\":" << c.source_channel
                               << ",\"target\":\"" << json_escape(c.target_node_id) << "\""
                               << ",\"target_channel\":" << c.target_channel << "}";
                }
            }
            graph_json << "],\"latency_samples\":" << (active_graph ? active_graph->total_latency_samples : 0) << "}";
            return graph_json;
        };

        // Capture on the message thread via callAsync (getStateInformation is safest
        // there for hosted VST3). Do NOT use MessageManagerLock here: locking from the
        // control thread while the UI/message thread is busy freezes the app.
        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        juce::String graph_json_out;
        if (mm == nullptr) {
            dbg_log("get_graph: WARNING MessageManager is null, skipping get_graph.");
            graph_json_out = "{}";
        } else if (mm->isThisTheMessageThread()) {
            graph_json_out = build_graph_json();
        } else {
            auto graph_json = std::make_shared<juce::String>();
            auto done = std::make_shared<juce::WaitableEvent>();
            auto completed = std::make_shared<std::atomic<bool>>(false);

            safe_call_async_blocking(mm, [alive = this->alive, build_graph_json, graph_json] {
                if (!*alive) return;
                *graph_json = build_graph_json();
            }, done, completed);

            const bool signaled = done->wait(3000);
            if (!signaled && !completed->load(std::memory_order_acquire)) {
                dbg_log("get_graph: WARNING wait(3000) TIMED OUT — callAsync never executed!");
                graph_json_out = "{}";
            } else {
                if (!signaled) {
                    dbg_log("get_graph: wait timed out but lambda reports completed (race)");
                }
                graph_json_out = *graph_json;
            }
        }

        push_event(Event{EVENT_GRAPH_STATE, 0, graph_json_out.toStdString()});
        graph_capture_pending.store(false, std::memory_order_release);
    }

    // -----------------------------------------------------------------------
    // Phase 7: Parameter-Aware Node UI
    // -----------------------------------------------------------------------

    // CMD_GET_PLUGIN_PARAMS handler. Parses { "node_id": "..." }, looks up the
    // plugin in plugin_cache, marshals discovery to the message thread, and
    // emits EVENT_PLUGIN_PARAMS with the serialized descriptors. Also caches
    // the descriptors on the PluginCacheEntry for meter polling and the
    // performEdit polling fallback.
    void get_plugin_params(const std::string& payload) {
        const auto parsed = juce::JSON::parse(juce::String(payload));
        auto* obj = parsed.getDynamicObject();
        if (obj == nullptr) {
            push_event(Event{EVENT_ERROR, 1, "get_plugin_params: expected JSON object"});
            return;
        }
        const auto node_id = obj->getProperty("node_id").toString();
        if (node_id.isEmpty()) {
            push_event(Event{EVENT_ERROR, 1, "get_plugin_params: missing node_id"});
            return;
        }
        const auto key = node_id.toStdString();

        juce::AudioPluginInstance* plugin = nullptr;
        PluginCacheEntry* entry = nullptr;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            auto it = plugin_cache.find(key);
            if (it == plugin_cache.end()) {
                push_event(Event{EVENT_ERROR, 1, "get_plugin_params: node not in cache: " + key});
                return;
            }
            entry = &it->second;
            plugin = it->second.instance.get();
        }
        if (plugin == nullptr) {
            push_event(Event{EVENT_ERROR, 1, "get_plugin_params: plugin instance is null: " + key});
            return;
        }

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm == nullptr) {
            push_event(Event{EVENT_ERROR, 1, "get_plugin_params: MessageManager is null"});
            return;
        }

        // Marshal discovery to the message thread (getParameterInfo etc. are
        // UI-thread & connected APIs). Use the blocking-safe wrapper so the
        // control thread waits for the result before emitting the event.
        auto descriptors = std::make_shared<juce::Array<ParamDescriptor>>();
        auto done = std::make_shared<juce::WaitableEvent>();
        auto completed = std::make_shared<std::atomic<bool>>(false);
        auto plugin_raw = plugin;

        safe_call_async_blocking(mm, [alive = this->alive, plugin_raw, descriptors] {
            if (!*alive) return;
            *descriptors = discoverParameters(plugin_raw);
        }, done, completed);

        const bool signaled = done->wait(2000);
        if (!signaled && !completed->load(std::memory_order_acquire)) {
            push_event(Event{EVENT_ERROR, 1, "get_plugin_params: discovery timed out for " + key});
            return;
        }

        // Cache descriptors + initialize lastParamValues for the polling fallback.
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            auto it = plugin_cache.find(key);
            if (it != plugin_cache.end()) {
                it->second.paramDescriptors = *descriptors;
                it->second.lastParamValues.assign(static_cast<std::size_t>(descriptors->size()), 0.0);
                // Seed lastParamValues with current values so the first poll
                // doesn't emit a change event for every parameter.
                for (int i = 0; i < descriptors->size(); ++i) {
                    it->second.lastParamValues[static_cast<std::size_t>(i)] = (*descriptors)[i].currentValueNormalized;
                }
            }
        }

        push_event(Event{EVENT_PLUGIN_PARAMS, 0, serializeParamDescriptors(node_id, *descriptors).toStdString()});
    }

    // CMD_SET_PARAM handler. Parses { "node_id": "...", "param_id": N,
    // "value_norm": 0.5 }. Applies parameter edits on the message thread only.
    // The ASIO callback must never call AudioProcessorParameter::setValue():
    // some VST3 plugins notify listeners, acquire locks, or touch UI state there,
    // which can overrun the real-time callback budget and cause choppy audio.
    void set_param(const std::string& payload) {
        const auto parsed = juce::JSON::parse(juce::String(payload));
        auto* obj = parsed.getDynamicObject();
        if (obj == nullptr) {
            push_event(Event{EVENT_ERROR, 1, "set_param: expected JSON object"});
            return;
        }
        const auto node_id = obj->getProperty("node_id").toString();
        const auto param_id_var = obj->getProperty("param_id");
        const auto value_var = obj->getProperty("value_norm");
        if (node_id.isEmpty() || param_id_var.isVoid() || value_var.isVoid()) {
            push_event(Event{EVENT_ERROR, 1, "set_param: missing node_id/param_id/value_norm"});
            return;
        }
        const auto param_id = static_cast<std::uint32_t>(static_cast<int>(param_id_var));
        const double value_norm = static_cast<double>(value_var);
        const auto key = node_id.toStdString();

        bool plugin_exists = false;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            auto it = plugin_cache.find(key);
            if (it == plugin_cache.end()) {
                push_event(Event{EVENT_ERROR, 1, "set_param: node not in cache: " + key});
                return;
            }
            plugin_exists = it->second.instance != nullptr;
        }
        if (!plugin_exists) {
            push_event(Event{EVENT_ERROR, 1, "set_param: plugin instance is null: " + key});
            return;
        }

        // Marshal setParamNormalized to the message thread. JUCE's VST3 wrapper
        // asserts message-thread execution for setParamNormalized.
        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm != nullptr) {
            safe_call_async(mm, [alive = this->alive, this, key, param_id, value_norm] {
                if (!*alive) return;
                std::lock_guard<std::mutex> lock(plugin_mutex);
                auto it = plugin_cache.find(key);
                if (it == plugin_cache.end() || it->second.instance == nullptr) {
                    return;
                }
                auto* plugin = it->second.instance.get();
                auto& params = plugin->getParameters();
                // Find the parameter by VST3 id (via HostedAudioProcessorParameter)
                // or by index fallback.
                for (int i = 0; i < params.size(); ++i) {
                    auto* p = params[i];
                    if (p == nullptr) continue;
                    if (auto* hosted = dynamic_cast<juce::HostedAudioProcessorParameter*>(p)) {
                        std::uint32_t parsed = 0;
                        if (parse_param_id_str(hosted->getParameterID(), parsed) && parsed == param_id) {
                            p->setValue(static_cast<float>(value_norm));
                            return;
                        }
                    }
                }
                // Fallback: if param_id is a valid index, use it directly.
                if (param_id < static_cast<std::uint32_t>(params.size())) {
                    params[static_cast<int>(param_id)]->setValue(static_cast<float>(value_norm));
                }
            });
        }

        push_event(Event{EVENT_ACK, 0, "set_param applied"});
    }

    // 30 Hz meter polling + performEdit polling fallback. Piggybacks on the
    // existing telemetry drain (called from control_loop at 30 Hz). For each
    // active plugin in plugin_cache, reads read-only parameters (meters) and
    // rescans ALL parameters for changes (performEdit fallback), emitting
    // EVENT_METER_UPDATE and EVENT_PARAMETER_CHANGED respectively.
    //
    // Fire-and-forget on the message thread: the control thread must never
    // wait(500) per plugin (that stalled GET_GRAPH and caused UI freezes).
    // Captures are by value; a generation token drops superseded lambdas.
    //
    // MVP NOTE: The proper performEdit capture requires implementing
    // IComponentHandler and passing it to IEditController::setComponentHandler.
    // That is deferred (TODO Phase 7+). This polling fallback rescans all
    // params at 30 Hz and diffs against lastParamValues. It is less efficient
    // but correct, and avoids COM handler implementation complexity.
    void poll_plugin_parameters() {
        if (graph_capture_pending.load(std::memory_order_acquire)) {
            return;
        }

        // Snapshot under lock, then release before posting to the message thread.
        // Descriptors are copied so the lambda never holds pointers into cache
        // that set_graph may relocate. lastValues is written back under the lock.
        struct PollEntry {
            std::string node_id;
            juce::AudioPluginInstance* plugin = nullptr;
            juce::Array<ParamDescriptor> descriptors;
            std::vector<double> lastValuesSnapshot;
        };
        std::vector<PollEntry> entries;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            entries.reserve(plugin_cache.size());
            for (auto& kv : plugin_cache) {
                if (kv.second.instance != nullptr && !kv.second.paramDescriptors.isEmpty()) {
                    PollEntry e;
                    e.node_id = kv.first;
                    e.plugin = kv.second.instance.get();
                    e.descriptors = kv.second.paramDescriptors;
                    e.lastValuesSnapshot = kv.second.lastParamValues;
                    entries.push_back(std::move(e));
                }
            }
        }
        if (entries.empty()) {
            return;
        }

        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm == nullptr) {
            return;
        }

        const auto poll_gen = param_poll_generation.fetch_add(1, std::memory_order_acq_rel) + 1;

        // Fire-and-forget: control thread must not wait. Capture entries by value
        // (no stack refs). Generation + graph_capture_pending drop superseded work.
        safe_call_async(mm, [alive = this->alive, this, poll_gen, entries = std::move(entries)]() mutable {
            if (!*alive) return;
            if (param_poll_generation.load(std::memory_order_acquire) != poll_gen) return;
            if (graph_capture_pending.load(std::memory_order_acquire)) return;

            for (auto& e : entries) {
                if (e.plugin == nullptr) continue;

                auto& params = e.plugin->getParameters();
                juce::String meters;
                meters << "{\"node_id\":\"" << juce::String(e.node_id) << "\",\"meters\":[";
                bool first_meter = true;
                juce::StringArray changed;

                for (int i = 0; i < e.descriptors.size() && i < static_cast<int>(params.size()); ++i) {
                    const auto& d = e.descriptors.getReference(i);
                    auto* p = params[i];
                    if (p == nullptr) continue;
                    const double current = static_cast<double>(p->getValue());

                    if (d.widgetType == WidgetType::Meter) {
                        if (!first_meter) meters << ",";
                        first_meter = false;
                        meters << "{\"param_id\":" << static_cast<juce::int64>(d.id)
                               << ",\"value_norm\":" << juce::String(current, 6)
                               << ",\"plain\":\"" << p->getText(static_cast<float>(current), 1024).replace("\"", "\\\"")
                               << "\"}";
                    }

                    if (i < static_cast<int>(e.lastValuesSnapshot.size())) {
                        const double prev = e.lastValuesSnapshot[static_cast<std::size_t>(i)];
                        if (std::abs(current - prev) > 1e-6) {
                            e.lastValuesSnapshot[static_cast<std::size_t>(i)] = current;
                            juce::String c;
                            c << "{\"node_id\":\"" << juce::String(e.node_id)
                              << "\",\"param_id\":" << static_cast<juce::int64>(d.id)
                              << ",\"value_norm\":" << juce::String(current, 6)
                              << ",\"plain\":\"" << p->getText(static_cast<float>(current), 1024).replace("\"", "\\\"")
                              << "\"}";
                            changed.add(c);
                        }
                    }
                }
                meters << "]}";

                // Write lastValues back under the cache lock (control thread may mutate cache).
                {
                    std::lock_guard<std::mutex> lock(plugin_mutex);
                    auto it = plugin_cache.find(e.node_id);
                    if (it != plugin_cache.end()) {
                        auto& stored = it->second.lastParamValues;
                        if (stored.size() < e.lastValuesSnapshot.size()) {
                            stored.resize(e.lastValuesSnapshot.size(), 0.0);
                        }
                        for (std::size_t i = 0; i < e.lastValuesSnapshot.size() && i < stored.size(); ++i) {
                            stored[i] = e.lastValuesSnapshot[i];
                        }
                    }
                }

                if (!*alive) return;
                if (param_poll_generation.load(std::memory_order_acquire) != poll_gen) return;
                if (graph_capture_pending.load(std::memory_order_acquire)) return;

                if (meters.isNotEmpty()) {
                    push_event(Event{EVENT_METER_UPDATE, 0, meters.toStdString()});
                }
                for (const auto& c : changed) {
                    push_event(Event{EVENT_PARAMETER_CHANGED, 0, c.toStdString()});
                }
            }
        });
    }

    void publish_telemetry() {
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

    void re_evaluate_latency() {
        if (!active_graph) return;
        if (!active_graph->latency_dirty.load(std::memory_order_acquire)) return;

        // Collect current latency of each plugin
        std::unordered_map<std::string, int> per_plugin;
        for (const auto& node : active_graph->nodes) {
            if (node.type == "plugin") {
                per_plugin[node.id.toStdString()] = node.reported_latency_samples.load(std::memory_order_acquire);
            }
        }

        // Recompute the longest-path total latency to the output node
        int computed_total = 0;
        std::vector<int> latency(active_graph->nodes.size(), 0);
        for (std::size_t i = 0; i < active_graph->nodes.size(); ++i) {
            int incoming = 0;
            for (const auto& c : active_graph->connections) {
                if (c.target_node_id == active_graph->nodes[i].id) {
                    auto src = active_graph->node_index.find(c.source_node_id_str);
                    if (src != active_graph->node_index.end()) {
                        incoming = std::max(incoming, latency[src->second]);
                    }
                }
            }
            int node_latency = 0;
            if (active_graph->nodes[i].type == "plugin") {
                node_latency = per_plugin[active_graph->nodes[i].id.toStdString()];
            }
            latency[i] = incoming + node_latency;
            if (active_graph->nodes[i].type == "output") {
                computed_total = std::max(computed_total, latency[i]);
            }
        }
        active_graph->total_latency_samples = computed_total;

        // Check if anything changed
        bool changed = (computed_total != last_total_latency_samples) || (per_plugin != last_plugin_latency_samples);
        if (changed || last_total_latency_samples == -1) {
            const double sr = audio_callback.sample_rate() > 0.0 ? audio_callback.sample_rate() : 48000.0;
            juce::String json;
            json << "{\"latency_samples\":" << computed_total
                 << ",\"sample_rate\":" << juce::String(sr, 1)
                 << ",\"plugins\":[";
            bool first = true;
            for (const auto& node : active_graph->nodes) {
                if (node.type == "plugin") {
                    if (!first) json << ",";
                    first = false;
                    json << "{\"node_id\":\"" << json_escape(node.id) << "\""
                         << ",\"latency_samples\":" << node.reported_latency_samples.load(std::memory_order_acquire) << "}";
                }
            }
            json << "]}";

            push_event(Event{EVENT_LATENCY_CHANGED, computed_total, json.toStdString()});

            last_total_latency_samples = computed_total;
            last_plugin_latency_samples = per_plugin;
            last_latency_samples = computed_total;
        }

        active_graph->latency_dirty.store(false, std::memory_order_release);
    }
};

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

void AudioEngine::send_command(Command cmd) {
    {
        std::lock_guard<std::mutex> lock(impl_->cmd_mutex);
        impl_->cmd_queue.push_back(std::move(cmd));
    }
    impl_->cmd_cv.notify_one();
}

bool AudioEngine::poll_event(Event& out) {
    std::lock_guard<std::mutex> lock(impl_->evt_mutex);
    if (impl_->evt_queue.empty()) {
        return false;
    }
    out = std::move(impl_->evt_queue.front());
    impl_->evt_queue.pop_front();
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
    if (it != impl.editor_windows.end() && it->second != nullptr) {
        it->second->resize_to(width, height, strip_height_physical);
    }
}

}  // namespace patchtray
