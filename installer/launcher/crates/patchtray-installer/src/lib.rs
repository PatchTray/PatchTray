#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Production library component for the PatchTray Evergreen Installer.
//!
//! Provides the secure execution boundary, compiled production policy, acquisition lifecycle,
//! and canonical environment block construction for launching the verified installer payload via `CreateProcessW`.

/// Compiled offline production policy.
#[allow(missing_docs)]
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/generated_policy.rs"));
}

pub mod lifecycle;
pub mod process;
pub mod runtime;
pub mod ui;

pub use lifecycle::{
    build_runtime_policy, run_production_lifecycle, run_production_lifecycle_with_cancellation,
    CancellationAvailability, LifecycleCancellation,
};
pub use process::{LaunchAttemptBoundary, LaunchAttemptSnapshot, LaunchedProcess};
pub use runtime::{
    initialize_process_hardening, validate_runtime_platform, Architecture, RuntimePlatform,
    SessionAcquisition, SessionGuard, MINIMUM_WINDOWS_BUILD, SESSION_MUTEX_NAME,
};
pub use ui::run_native_launcher;
