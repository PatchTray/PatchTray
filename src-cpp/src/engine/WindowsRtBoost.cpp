#include "WindowsRtBoost.h"

#include <cstring>

// System headers and compiler directives belong at global scope, before the
// project namespace opens. Windows-only; the rest of this translation unit
// (and the whole project) must stay compilable on non-Windows.
#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <avrt.h>
#pragma comment(lib, "avrt.lib")
#endif  // defined(_WIN32)

namespace patchtray {

namespace {

// ASCII-only case-insensitive equality: allocation-free, locale-independent,
// noexcept. Folds 'A'-'Z' to lowercase; every other byte compares as-is.
bool ascii_iequals(const char* a, const char* b) noexcept {
    if (a == nullptr || b == nullptr) return false;
    for (;;) {
        const unsigned char ca = static_cast<unsigned char>(*a);
        const unsigned char cb = static_cast<unsigned char>(*b);
        if (ca == '\0' && cb == '\0') return true;
        if (ca == '\0' || cb == '\0') return false;
        const auto fold = [](unsigned char c) noexcept {
            return c >= 'A' && c <= 'Z' ? static_cast<unsigned char>(c + ('a' - 'A'))
                                        : c;
        };
        if (fold(ca) != fold(cb)) return false;
        ++a;
        ++b;
    }
}

}  // namespace

const char* rt_boost_status_string(RtBoostStatus status) noexcept {
    switch (status) {
        case RtBoostStatus::disabled:
            return "disabled";
        case RtBoostStatus::active:
            return "active";
        case RtBoostStatus::already_active:
            return "already_active";
        case RtBoostStatus::unavailable:
            return "unavailable";
        case RtBoostStatus::failed:
            return "failed";
    }
    return "unknown";
}

RtBoostStatus rt_boost_classify_register_failure(unsigned long error) noexcept {
    // Stable Win32 ABI values: ERROR_ALREADY_EXISTS,
    // ERROR_ALREADY_REGISTERED, and ERROR_THREAD_ALREADY_IN_TASK.
    return error == 183UL || error == 1242UL || error == 1552UL
               ? RtBoostStatus::already_active
               : RtBoostStatus::failed;
}

bool rt_boost_env_enabled(const char* value) noexcept {
    if (value == nullptr) return true;
    return ascii_iequals(value, "1") || ascii_iequals(value, "true") ||
           ascii_iequals(value, "on");
}

bool rt_boost_applies_to_type(const char* type_name) noexcept {
    // JUCE 8.0.14 already requests Pro Audio in its WASAPI run loop.
    return ascii_iequals(type_name, "ASIO") || ascii_iequals(type_name, "DirectSound");
}

#if defined(_WIN32)

namespace {
// audioDeviceAboutToStart runs on the control thread. An inline callback
// there must never promote the UI, even transiently.
thread_local bool t_device_control = false;
}

bool rt_boost_prepare(const char* type_name, const char* setting) noexcept {
    if (!rt_boost_applies_to_type(type_name) || !rt_boost_env_enabled(setting)) return false;
    t_device_control = true;
    return true;
}

// One-shot per-OS-thread state: the first requested callback entry on a
// thread performs at most one MMCSS registration; the handle is reverted on
// the SAME thread when the thread exits.
namespace {
thread_local RtBoostGate t_rt_boost_gate{rt_boost_register_avrt,
                                         rt_boost_revert_avrt};
}

RtBoostAttempt rt_boost_register_avrt() noexcept {
    RtBoostAttempt attempt;
    DWORD task_index = 0;
    HANDLE handle = AvSetMmThreadCharacteristicsW(L"Pro Audio", &task_index);
    if (handle != nullptr) {
        attempt.status = RtBoostStatus::active;
        attempt.handle = static_cast<void*>(handle);
        attempt.task_index = static_cast<unsigned long>(task_index);
    } else {
        attempt.error = static_cast<unsigned long>(GetLastError());
        // The ASIO driver may already have registered its callback thread;
        // there is then nothing for PatchTray to do or revert.
        attempt.status = rt_boost_classify_register_failure(attempt.error);
    }
    return attempt;
}

void rt_boost_revert_avrt(void* handle) noexcept {
    if (handle != nullptr) {
        AvRevertMmThreadCharacteristics(static_cast<HANDLE>(handle));
    }
}

RtBoostStatus rt_boost_callback_entry(bool wanted) noexcept {
    if (!wanted || t_device_control) return RtBoostStatus::disabled;
    return t_rt_boost_gate.entry(true);
}

unsigned long rt_boost_last_error() noexcept {
    return t_rt_boost_gate.last_error();
}

#else  // !defined(_WIN32)

bool rt_boost_prepare(const char*, const char*) noexcept {
    return false;
}

RtBoostStatus rt_boost_callback_entry(bool /*wanted*/) noexcept {
    return RtBoostStatus::disabled;
}

unsigned long rt_boost_last_error() noexcept {
    return 0;
}

#endif  // defined(_WIN32)

}  // namespace patchtray
