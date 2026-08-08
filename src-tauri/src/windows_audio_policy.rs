//! Windows process policy required by the real-time audio engine.
//!
//! JUCE requests a 1 ms multimedia timer period for the process. Windows 11
//! may ignore that request when every window owned by the process is fully
//! occluded, minimized, or hidden and the process is not classified as
//! audible. PatchTray's ASIO path can be treated as non-audible because it
//! bypasses the Windows Audio session stack, which turns a 256-sample/48 kHz
//! callback cadence into roughly 15.6 ms bursts.
//!
//! Taking explicit control of `IGNORE_TIMER_RESOLUTION` and turning it off is
//! the documented way to keep existing and future timer-resolution requests
//! honored. This policy is process-wide and remains in force until the process
//! exits or another caller replaces the process power-throttling policy.

use std::ffi::c_void;
use std::fmt;
use std::mem::size_of;

use windows::Win32::System::Threading::{
    GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppliedTimerResolutionPolicy {
    pub control_mask: u32,
    pub state_mask: u32,
}

#[derive(Debug)]
pub struct TimerResolutionPolicyError(windows::core::Error);

impl fmt::Display for TimerResolutionPolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SetProcessInformation failed: {}", self.0)
    }
}

impl std::error::Error for TimerResolutionPolicyError {}

fn requested_policy() -> PROCESS_POWER_THROTTLING_STATE {
    PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        // Zero turns IGNORE_TIMER_RESOLUTION off: Windows must honor the
        // process's current and future timer-resolution requests.
        StateMask: 0,
    }
}

/// Keep JUCE's multimedia timer-resolution request active when PatchTray is
/// fully occluded, minimized, or hidden.
///
/// The call is safe to repeat. It intentionally controls only the timer-
/// resolution mechanism and does not change EcoQoS, priority class, MMCSS, or
/// any thread scheduling policy.
pub fn ensure_timer_resolution_requests_are_honored(
) -> Result<AppliedTimerResolutionPolicy, TimerResolutionPolicyError> {
    let requested = requested_policy();
    unsafe {
        // SAFETY: GetCurrentProcess returns a valid pseudo-handle for this
        // process, and the pointer/size pair describes `requested` for the
        // entire duration of this synchronous call.
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const requested).cast::<c_void>(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .map_err(TimerResolutionPolicyError)?;
    }

    // SetProcessInformation's successful result is the supported
    // acknowledgement. GetProcessInformation does not expose
    // ProcessPowerThrottling consistently across Windows 11 builds.
    Ok(AppliedTimerResolutionPolicy {
        control_mask: requested.ControlMask,
        state_mask: requested.StateMask,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_policy_disables_only_timer_resolution_throttling() {
        let requested = requested_policy();
        assert_eq!(requested.Version, PROCESS_POWER_THROTTLING_CURRENT_VERSION);
        assert_eq!(
            requested.ControlMask,
            PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION
        );
        assert_eq!(requested.StateMask, 0);
    }

    #[test]
    fn policy_is_accepted_for_the_current_process() {
        let applied = ensure_timer_resolution_requests_are_honored()
            .expect("Windows should accept the timer-resolution policy");
        assert_eq!(
            applied.control_mask & PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION
        );
        assert_eq!(
            applied.state_mask & PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            0
        );
    }
}
