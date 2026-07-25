#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "MessageThreadHelpers.h"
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
#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::dbg_logf;
using engine_detail::safe_call_async;

namespace {

constexpr auto kAsioTypeName = "ASIO";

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

}  // namespace

juce::AudioIODeviceType* AudioEngine::Impl::asio_type() {
    for (auto* type : device_manager.getAvailableDeviceTypes()) {
        if (type != nullptr && type->getTypeName().equalsIgnoreCase(kAsioTypeName)) {
            return type;
        }
    }
    return nullptr;
}

void AudioEngine::Impl::enumerate_asio_devices() {
    auto* type = asio_type();
    if (type == nullptr) {
        push_event(Event{EVENT_DEVICES_LIST, 1, "[]"});
        push_event(Event{EVENT_ERROR, 1, "ASIO device type is unavailable"});
        return;
    }

    type->scanForDevices();
    const auto names = type->getDeviceNames(false);
    juce::Array<juce::var> devices;
    devices.ensureStorageAllocated(names.size());
    for (const auto& name : names) {
        devices.add(name);
    }
    push_event(Event{EVENT_DEVICES_LIST, 0,
                     json_to_string(juce::var(std::move(devices)))});
}

void AudioEngine::Impl::open_device(const juce::String& requested_name) {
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
            if (!alive->load(std::memory_order_acquire)) return;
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

void AudioEngine::Impl::open_device_on_message_thread(const DeviceOpenParams& params) {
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
        bool removed_callback = false;
        {
            std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
            if (audio_callback_registered.load(std::memory_order_acquire)) {
                dbg_log("open_device_on_message_thread: removing audio callback before switch");
                device_manager.removeAudioCallback(&audio_callback);
                audio_callback_registered.store(false, std::memory_order_release);
                removed_callback = true;
            }
        }
        if (removed_callback) {
            drain_retired_graphs(true);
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

    {
        std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
        // Publish the conservative state before JUCE can invoke the callback.
        // Graph retirement must never interpret an in-progress registration as
        // proof that old raw pointers are safe to destroy.
        audio_callback_registered.store(true, std::memory_order_release);
        try {
            device_manager.addAudioCallback(&audio_callback);
        } catch (...) {
            // addAudioCallback has no transactional contract.  Prove
            // quiescence with a removal before publishing false; if removal
            // itself fails, keep the conservative true state.
            try {
                device_manager.removeAudioCallback(&audio_callback);
                audio_callback_registered.store(false, std::memory_order_release);
            } catch (...) {
                audio_callback_registered.store(true, std::memory_order_release);
            }
            throw;
        }
    }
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

void AudioEngine::Impl::close_device(bool emit_state) {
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
            if (!alive->load(std::memory_order_acquire)) return;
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

void AudioEngine::Impl::close_device_on_message_thread(bool emit_state) {
    dbg_logf("close_device_on_message_thread: ENTER cb_registered=%d",
             audio_callback_registered.load(std::memory_order_acquire) ? 1 : 0);
    {
        std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
        if (audio_callback_registered.load(std::memory_order_acquire)) {
            dbg_log("close_device_on_message_thread: removeAudioCallback(audio_callback)");
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered.store(false, std::memory_order_release);
        }
    }
    // removeAudioCallback is synchronous: after it returns, no callback can
    // still reference any retired graph generation.
    drain_retired_graphs(true);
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

}  // namespace patchtray
