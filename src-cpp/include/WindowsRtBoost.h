#pragma once

// Opt-in Windows real-time thread boost experiment (MMCSS "Pro Audio" task).
//
// DEFAULT OFF. Enabled only when the environment variable PATCHTRAY_RT_MMCSS
// is set to an affirmative value ("1", "true", or "on", case-insensitive) AND
// the active device is an ASIO device (JUCE type name "ASIO"). WASAPI and
// DirectSound paths are never altered; neither is thread priority, priority
// class, MMCSS task priority, or process power policy.
//
// The environment is parsed ONLY at a non-RT lifecycle point
// (audioDeviceAboutToStart); the audio callback never calls getenv. On the
// actual callback thread, registration happens at most once per OS thread via
// a thread_local owner whose destructor reverts on the SAME thread. Failures
// latch a status and are never retried or logged from the callback.
//
// Behavior-neutral DEFAULT-OFF contract: while the per-session requested flag
// is false, the production callback never touches the thread_local gate at
// all — no TLS initialization, no latching, no helper work — and the
// published status/error stay disabled/0 (reset at every device start). The
// gate is entered only after a device start requested the experiment, which
// also allows a later start in the same process to enable it on a reused
// thread.
//
// All values here are advisory telemetry: they feed no health, reconnect, or
// cadence decision. The class compiles on non-Windows (stubs return
// disabled), so the engine and test runner remain portable.

#include <cstddef>
#include <cstdint>

namespace patchtray {

// Stable, advisory status of the one-shot MMCSS registration attempt. The
// string form (rt_boost_status_string) is part of the additive telemetry
// contract and must not change.
enum class RtBoostStatus {
    disabled = 0,   // not requested: env off, or the device is not ASIO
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

// Parses the PATCHTRAY_RT_MMCSS value. Affirmative (case-insensitive):
// "1", "true", "on". Unset/null/empty and every other value are disabled.
bool rt_boost_env_enabled(const char* value) noexcept;

// The experiment applies only to ASIO devices ("ASIO", case-insensitive).
bool rt_boost_applies_to_type(const char* type_name) noexcept;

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
// The first entry() performs at most one registration; every later entry
// returns the latched status. No allocation, no logging, no retry.
//
// Production contract: AudioEngineCallback calls entry() ONLY with
// wanted==true and ONLY after the per-session requested flag was set at
// device start. The wanted==false one-shot path (latch disabled without
// touching the registrar) exists for unit-testing the latch and is never
// used by the production callback, which skips the gate entirely while the
// experiment is off.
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

// Called from the audio callback ONLY when the session requests the boost
// (default-off sessions never enter the gate; see AudioEngineCallback). The
// thread_local gate performs at most one registration per OS thread and
// returns the latched status. On non-Windows this is a stub returning
// disabled.
RtBoostStatus rt_boost_callback_entry(bool wanted) noexcept;

// Latched GetLastError from the one-shot registration attempt (0 when none).
unsigned long rt_boost_last_error() noexcept;

}  // namespace patchtray
