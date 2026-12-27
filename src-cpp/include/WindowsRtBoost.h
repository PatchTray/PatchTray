#pragma once

// Windows MMCSS scheduling for device callback threads. JUCE registers its
// WASAPI threads. For ASIO and DirectSound the host requests Pro Audio by
// default. PATCHTRAY_RT_MMCSS=0 opts out before launch.
//
// Device setup reads the environment and selects the backend. On the first
// eligible callback per OS thread we register once, leaving any existing
// driver registration alone. Only a handle we acquired is reverted, on its
// owning thread at exit. The VST3 has no scheduling code. No application
// priority, thread affinity, timer resolution or power setting changes here.

#include <cstddef>
#include <cstdint>

namespace patchtray {

// Stable, advisory status of the one-shot MMCSS registration attempt. The
// string form (rt_boost_status_string) is part of the additive telemetry
// contract and must not change.
enum class RtBoostStatus {
    disabled = 0,   // opted out, ineligible backend or device-start thread
    active,         // this thread registered the MMCSS task (revert armed)
    already_active, // thread was already MMCSS-registered; nothing to do
    unavailable,    // MMCSS registration could not be performed at all
    failed,         // registration API call failed (see latched error)
};

// Stable string form for telemetry JSON and the ~1 Hz stderr line.
const char* rt_boost_status_string(RtBoostStatus status) noexcept;

// Maps registration errors that mean the ASIO driver already placed this
// callback thread in an MMCSS task. Pure so the Win32 ABI values are testable
// without touching the machine's scheduler service.
RtBoostStatus rt_boost_classify_register_failure(unsigned long error) noexcept;

// An unset variable enables scheduling. Explicit values retain their old
// interpretation. Only 1, true or on (case-insensitive) enable the request.
bool rt_boost_env_enabled(const char* value) noexcept;
bool rt_boost_applies_to_type(const char* type_name) noexcept;

// Called on the device-start thread, never during processing. A driver that
// calls back synchronously must not register this control thread.
bool rt_boost_prepare(const char* type_name, const char* setting) noexcept;

// Outcome of one registration attempt. `handle` transfers ownership to the
// caller on success and must be reverted on the same thread.
struct RtBoostAttempt {
    RtBoostStatus status = RtBoostStatus::failed;
    unsigned long error = 0;  // GetLastError() when status == failed
    void* handle = nullptr;   // avrt handle; non-null only when active
    unsigned long task_index = 0;
};

using RtBoostRegistrar = RtBoostAttempt (*)() noexcept;
using RtBoostRevertFn = void (*)(void* handle) noexcept;

// One-shot per-OS-thread registration state machine. Production keeps one
// instance in a thread_local so the handle is reverted on the same thread
// when it exits; tests inject fake registrar/revert function pointers to
// prove one-shot/latch semantics without a machine's MMCSS service.
// Failures are latched too. No retries or logging on the callback thread.
class RtBoostGate {
public:
    RtBoostGate(RtBoostRegistrar registrar, RtBoostRevertFn revert) noexcept
        : registrar_(registrar), revert_(revert) {}

    RtBoostGate(const RtBoostGate&) = delete;
    RtBoostGate& operator=(const RtBoostGate&) = delete;

    ~RtBoostGate() {
        if (handle_ != nullptr && revert_ != nullptr) {
            revert_(handle_);
            handle_ = nullptr;
        }
    }

    // Steady-state cost: one branch on `attempted_`. The first call may
    // perform one registration (or latch disabled/unavailable); the status is
    // latched forever after, even if `wanted` changes.
    RtBoostStatus entry(bool wanted) noexcept {
        if (!attempted_) {
            attempted_ = true;
            if (!wanted) {
                status_ = RtBoostStatus::disabled;
            } else if (registrar_ != nullptr) {
                const RtBoostAttempt attempt = registrar_();
                status_ = attempt.status;
                error_ = attempt.error;
                handle_ = attempt.handle;
            } else {
                status_ = RtBoostStatus::unavailable;
            }
        }
        return status_;
    }

    unsigned long last_error() const noexcept { return error_; }

private:
    RtBoostRegistrar registrar_;
    RtBoostRevertFn revert_;
    RtBoostStatus status_ = RtBoostStatus::disabled;
    unsigned long error_ = 0;
    void* handle_ = nullptr;
    bool attempted_ = false;
};

#if defined(_WIN32)
// Real avrt-backed registration/revert (defined in WindowsRtBoost.cpp).
RtBoostAttempt rt_boost_register_avrt() noexcept;
void rt_boost_revert_avrt(void* handle) noexcept;
#endif

// The callback skips this entirely when the session did not request MMCSS.
// The platform stub returns disabled on non-Windows builds.
RtBoostStatus rt_boost_callback_entry(bool wanted) noexcept;

// Latched GetLastError from the one-shot registration attempt (0 when none).
unsigned long rt_boost_last_error() noexcept;

}  // namespace patchtray
