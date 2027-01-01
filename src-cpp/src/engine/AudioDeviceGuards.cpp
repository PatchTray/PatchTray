#include "AudioDeviceGuards.h"

#include "Diagnostics.h"

#include <cstdio>

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

namespace patchtray::engine_detail {

// Each guard is a pure SEH frame holding only POD and pointers (MSVC C2712); the
// call_*_impl helpers own any C++ objects.

#if defined(_WIN32)

static juce::AudioIODevice* call_create_device_impl(
    juce::AudioIODeviceType* type, const juce::String* output_name,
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

static void call_open_device_impl(juce::AudioIODevice* device,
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

static void call_close_device_impl(juce::AudioIODevice* device) {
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

static void call_start_device_impl(juce::AudioIODevice* device,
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

static void call_stop_device_impl(juce::AudioIODevice* device) {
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

}  // namespace patchtray::engine_detail
