// Prevents an additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The probe child must bypass Tauri entirely. In particular, it must run
    // before the single-instance plug-in can forward these private arguments
    // to the already-running UI and terminate this process without probing.
    if let Some(exit_code) = patchtray_lib::maybe_run_plugin_probe_child() {
        std::process::exit(exit_code);
    }
    patchtray_lib::run()
}
