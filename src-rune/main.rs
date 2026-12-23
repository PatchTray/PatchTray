#![cfg_attr(
    all(not(debug_assertions), not(feature = "inspection")),
    windows_subsystem = "windows"
)]

mod app;
mod devices;
mod editor;
mod engine;
mod file_dialog;
mod graph;
mod insert_advice;
mod levels;
mod library;
mod mapping;
mod pages;
mod parameters;
mod placement;
mod remap;
#[cfg(feature = "inspection")]
mod scenes;
mod shell;
mod shortcuts;
mod storage;
mod ui;
mod updates;
#[cfg(all(windows, feature = "inspection"))]
mod window_probe;

// Keep the mature, tested native host contracts in one place. These are
// Rust sources shared with the previous shell, with no WebView dependency.
#[path = "../src-tauri/src/audio_config.rs"]
pub mod audio_config;
#[path = "../src-tauri/src/bridge.rs"]
pub mod bridge;
#[path = "../src-core/controls.rs"]
pub mod controls;
pub mod event_pump;
#[path = "../src-tauri/src/graph_policy.rs"]
pub mod graph_policy;
#[path = "../src-tauri/src/license_manager.rs"]
pub mod license_manager;
#[path = "../src-tauri/src/midi_control.rs"]
pub mod midi_control;
#[path = "../src-tauri/src/plugin_probe.rs"]
pub mod plugin_probe;
#[path = "../src-tauri/src/preset_policy.rs"]
pub mod preset_policy;
#[path = "../src-tauri/src/presets.rs"]
pub mod presets;
#[path = "../src-tauri/src/settings.rs"]
pub mod settings;
#[path = "../src-tauri/src/state.rs"]
pub mod state;
#[path = "../src-tauri/src/utils.rs"]
mod utils;
#[path = "../src-tauri/src/voicemeeter_remote.rs"]
pub mod voicemeeter_remote;
#[path = "../src-tauri/src/windows_audio_policy.rs"]
mod windows_audio_policy;

mod runtime {
    use std::sync::OnceLock;
    pub use tokio::task::spawn_blocking;

    // Only control-plane work uses this pool. JUCE owns every audio callback
    // and its message thread. No UI handler waits for a plug-in or a driver.
    pub fn pool() -> &'static tokio::runtime::Runtime {
        static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .max_blocking_threads(8)
                .thread_name("patchtray-control")
                .enable_all()
                .build()
                .expect("create PatchTray worker runtime")
        })
    }

    #[cfg(test)]
    pub fn block_on<F: std::future::Future>(task: F) -> F::Output {
        pool().block_on(task)
    }
}

fn main() {
    // A probe child never opens UI, touches user state or claims the tray.
    if let Some(code) = plugin_probe::maybe_run_child(std::env::args_os().skip(1)) {
        std::process::exit(code);
    }
    if cfg!(feature = "session-fixture") {
        eprintln!("This test build uses a simulated audio device. Rebuild without session-fixture to launch PatchTray.");
        std::process::exit(2);
    }
    #[cfg(all(windows, feature = "inspection"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--inspect-window")) {
        std::process::exit(window_probe::run(std::env::args_os().skip(2)));
    }
    #[cfg(feature = "inspection")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--benchmark-ui")) {
        scenes::measure();
        return;
    }
    #[cfg(feature = "plugin-probe-diagnostic")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--probe-plugin")) {
        std::process::exit(plugin_probe::run_diagnostic_cli(
            std::env::args_os().skip(2),
        ));
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-engine")) {
        if let Err(error) = engine::check() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    app::run();
}
