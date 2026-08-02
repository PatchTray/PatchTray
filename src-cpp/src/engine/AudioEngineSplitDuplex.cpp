// Split-duplex session machinery for same-container WASAPI/DirectSound
// endpoint pairs (general-device-io plan section 4.1 item 4).
//
// "Split" names the two SEPARATE endpoint identities (capture + render IMMDevices
// sharing one container), not two runtime devices. This translation unit opens
// ONE full-duplex juce::AudioIODevice that owns both directional clients on a
// single JUCE thread:
//
//   * createDevice() is called ONCE with both the render (output) and capture
//     (input) names. JUCE builds one device holding both client IDs
//     (juce_WASAPI_windows.cpp:1842-1859; juce_DirectSound_windows.cpp:1271-1284).
//   * open() is called ONCE with both directional masks. JUCE validates the
//     combined format; in exclusive mode it rejects unequal capture/render buffer
//     sizes itself (juce_WASAPI_windows.cpp:1412-1424) and surfaces that as a
//     non-empty open() error string.
//   * start() attaches the engine's AudioIODeviceCallback directly to that one
//     device, ASIO-style. JUCE services both directions from the single callback
//     on its own thread (juce_WASAPI_windows.cpp:1546-1619) — there is no PatchTray
//     FIFO bridging the directions and no sample-rate conversion.
//
// The one-device path removes PatchTray's former bridge/FIFO clocking defect.
// WASAPI-exclusive sub-default periods are nevertheless driver-dependent and
// are empirically cadence-qualified before use (AudioEngineCadenceProbe).
// Duplex open failure is TERMINAL — there is no fallback to a two-device path
// and no hidden buffer floor.
//
// THREADING: open()/start()/close() run on the JUCE message thread (the same COM
// affinity rule as the ASIO path in AudioEngineDevice.cpp) and are serialized
// with it by the caller.
//
// INTEGRATION: the class implemented here is declared in the internal engine
// header AudioEngineSplitDuplex.h — the single definition site, pulled in by
// AudioEngineImpl.h so AudioEngine::Impl can own a SplitDuplexSession. This file
// includes that header and carries the out-of-line member function definitions
// plus the SEH guard helpers (anonymous namespace below).

#include "AudioEngineSplitDuplex.h"

#include "Diagnostics.h"

#include <algorithm>
#include <string>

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

using engine_detail::dbg_logf;

namespace {

// --- SEH guards for driver-facing COM calls ---------------------------------
// Mirrors AudioEngineDevice.cpp: a WASAPI/DirectSound driver fault inside
// createDevice/open/close is a structured exception that catch(...) cannot
// see under /EHsc. Each guard is a pure SEH frame holding only POD/pointers.
// On non-Windows toolchains there is no SEH; the direct call is used.

#if defined(_WIN32)

juce::AudioIODevice* call_create_device_impl(juce::AudioIODeviceType* type,
                                             const juce::String* output_name,
                                             const juce::String* input_name) {
    return type->createDevice(*output_name, *input_name);
}

juce::AudioIODevice* seh_create_device(juce::AudioIODeviceType* type,
                                       const juce::String* output_name,
                                       const juce::String* input_name) noexcept {
    __try {
        return call_create_device_impl(type, output_name, input_name);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        dbg_logf("seh_create_device: CAUGHT SEH 0x%08lX inside createDevice()",
                 static_cast<unsigned long>(GetExceptionCode()));
        return nullptr;
    }
}

void call_open_device_impl(juce::AudioIODevice* device,
                           const juce::BigInteger* input_channels,
                           const juce::BigInteger* output_channels,
                           double sample_rate, int buffer_size,
                           std::string* error_out) {
    *error_out = device->open(*input_channels, *output_channels, sample_rate,
                              buffer_size)
                     .toStdString();
}

bool seh_open_device(juce::AudioIODevice* device,
                     const juce::BigInteger* input_channels,
                     const juce::BigInteger* output_channels,
                     double sample_rate, int buffer_size,
                     std::string* error_out) noexcept {
    __try {
        call_open_device_impl(device, input_channels, output_channels,
                              sample_rate, buffer_size, error_out);
        return true;  // reached the return statement => no SEH fault
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        char buf[256];
        std::snprintf(buf, sizeof(buf),
                      "audio driver faulted inside device open (SEH 0x%08lX)",
                      static_cast<unsigned long>(code));
        *error_out = buf;
        dbg_logf("seh_open_device: CAUGHT SEH 0x%08lX inside device->open()",
                 static_cast<unsigned long>(code));
        return false;
    }
}

void call_close_device_impl(juce::AudioIODevice* device) {
    device->close();
}

bool seh_close_device(juce::AudioIODevice* device) noexcept {
    __try {
        call_close_device_impl(device);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        dbg_logf("seh_close_device: CAUGHT SEH 0x%08lX inside device->close()",
                 static_cast<unsigned long>(GetExceptionCode()));
        return false;
    }
}

void call_start_device_impl(juce::AudioIODevice* device,
                            juce::AudioIODeviceCallback* callback) {
    device->start(callback);
}

bool seh_start_device(juce::AudioIODevice* device,
                      juce::AudioIODeviceCallback* callback) noexcept {
    __try {
        call_start_device_impl(device, callback);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        dbg_logf("seh_start_device: CAUGHT SEH 0x%08lX inside device->start()",
                 static_cast<unsigned long>(GetExceptionCode()));
        return false;
    }
}

void call_stop_device_impl(juce::AudioIODevice* device) {
    // Keep the pre-existing C++ exception tolerance around stop, now inside
    // the SEH frame so a structured driver fault is caught as well.
    try {
        device->stop();
    } catch (...) {
    }
}

bool seh_stop_device(juce::AudioIODevice* device) noexcept {
    __try {
        call_stop_device_impl(device);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        dbg_logf("seh_stop_device: CAUGHT SEH 0x%08lX inside device->stop()",
                 static_cast<unsigned long>(GetExceptionCode()));
        return false;
    }
}

#else  // !defined(_WIN32)

juce::AudioIODevice* seh_create_device(juce::AudioIODeviceType* type,
                                       const juce::String* output_name,
                                       const juce::String* input_name) noexcept {
    return type->createDevice(*output_name, *input_name);
}

bool seh_open_device(juce::AudioIODevice* device,
                     const juce::BigInteger* input_channels,
                     const juce::BigInteger* output_channels,
                     double sample_rate, int buffer_size,
                     std::string* error_out) noexcept {
    *error_out = device->open(*input_channels, *output_channels, sample_rate,
                              buffer_size)
                     .toStdString();
    return true;
}

bool seh_close_device(juce::AudioIODevice* device) noexcept {
    device->close();
    return true;
}

bool seh_start_device(juce::AudioIODevice* device,
                      juce::AudioIODeviceCallback* callback) noexcept {
    device->start(callback);
    return true;
}

bool seh_stop_device(juce::AudioIODevice* device) noexcept {
    try {
        device->stop();
    } catch (...) {
    }
    return true;
}

#endif

}  // namespace

// --- Split session -------------------------------------------------------------

SplitDuplexSession::~SplitDuplexSession() { close(); }

bool SplitDuplexSession::open(const SplitDuplexOpenParams& params) {
    close();
    last_error_ = {};

    if (params.device_type == nullptr) {
        last_error_ = "split device type is unavailable";
        return false;
    }
    if (params.capture_device_name.isEmpty() ||
        params.render_device_name.isEmpty()) {
        last_error_ = "split endpoints are incomplete";
        return false;
    }

    // ONE full-duplex device owns both directions: render name is the output,
    // capture name is the input. JUCE builds a single device holding both client
    // IDs and services both from one callback thread.
    device_.reset(seh_create_device(params.device_type,
                                    &params.render_device_name,
                                    &params.capture_device_name));
    if (device_ == nullptr) {
        last_error_ = "duplex device creation failed";
        close();
        return false;
    }

    // Prefix masks activate the requested channel count in each direction.
    juce::BigInteger input_mask;
    input_mask.setRange(0, std::max(1, params.capture_channels), true);
    juce::BigInteger output_mask;
    output_mask.setRange(0, std::max(1, params.render_channels), true);

    // The requested rate/buffer pass through unchanged: 0 selects the device's
    // combined default, which JUCE resolves from the endpoints' shared format.
    // No manual rate resolution and no buffer floor — exclusive buffer equality
    // is enforced by JUCE inside open() and reported as a non-empty error.
    std::string open_error;
    const bool open_ok =
        seh_open_device(device_.get(), &input_mask, &output_mask,
                        params.sample_rate, params.buffer_size, &open_error) &&
        open_error.empty();
    if (!open_ok) {
        last_error_ = "duplex device open failed: " + juce::String(open_error);
        close();
        return false;
    }

    const double rate = device_->getCurrentSampleRate();
    const int block = device_->getCurrentBufferSizeSamples();
    const int active_in =
        device_->getActiveInputChannels().countNumberOfSetBits();
    const int active_out =
        device_->getActiveOutputChannels().countNumberOfSetBits();
    if (!device_->isOpen() || rate <= 0.0 || block <= 0 || active_in <= 0 ||
        active_out <= 0) {
        last_error_ = "duplex device reported an invalid format";
        close();
        return false;
    }

    is_open_ = true;
    dbg_logf("split endpoint duplex open: sr=%.1f bs=%d in=%d out=%d", rate,
             block, active_in, active_out);
    return true;
}

bool SplitDuplexSession::start() {
    if (device_ == nullptr) {
        last_error_ = "duplex device is not open";
        return false;
    }
    // SEH-guarded: the empirical cadence probe multiplies driver start calls,
    // so a structured fault inside start() must yield an open failure rather
    // than terminate PatchTray. A faulted start leaves the session fully
    // closed — the driver state is unknown and the caller must not retry on
    // this session.
    if (!seh_start_device(device_.get(), &callback_)) {
        last_error_ = "duplex device faulted during start";
        close();
        return false;
    }
    if (!device_->isPlaying()) {
        last_error_ = "duplex device did not start";
        return false;
    }
    is_started_ = true;
    return true;
}

void SplitDuplexSession::close() noexcept {
    if (device_ != nullptr) {
        if (is_started_) {
            // SEH-guarded stop (catches structured driver faults the former
            // catch(...) could not see under /EHsc); a fault here still falls
            // through to the guarded close so the device handle is released.
            seh_stop_device(device_.get());
        }
        seh_close_device(device_.get());
        device_.reset();
    }
    is_open_ = false;
    is_started_ = false;
}

bool SplitDuplexSession::is_playing() const noexcept {
    return is_started_ && device_ != nullptr && device_->isPlaying();
}

double SplitDuplexSession::sample_rate() const noexcept {
    return device_ != nullptr ? device_->getCurrentSampleRate() : 0.0;
}

int SplitDuplexSession::block_frames() const noexcept {
    return device_ != nullptr ? device_->getCurrentBufferSizeSamples() : 0;
}

int SplitDuplexSession::input_latency_samples() const noexcept {
    return device_ != nullptr ? device_->getInputLatencyInSamples() : 0;
}

int SplitDuplexSession::output_latency_samples() const noexcept {
    return device_ != nullptr ? device_->getOutputLatencyInSamples() : 0;
}

int SplitDuplexSession::device_xrun_count() const noexcept {
    return device_ != nullptr ? device_->getXRunCount() : -1;
}

juce::BigInteger SplitDuplexSession::active_input_channels() const noexcept {
    return device_ != nullptr ? device_->getActiveInputChannels()
                              : juce::BigInteger{};
}

juce::BigInteger SplitDuplexSession::active_output_channels() const noexcept {
    return device_ != nullptr ? device_->getActiveOutputChannels()
                              : juce::BigInteger{};
}

}  // namespace patchtray
