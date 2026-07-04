// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/

mod bridge;
mod license_manager;
mod state;
mod presets;
mod utils;
mod commands;
mod event_pump;

use std::fs;
use std::sync::{Mutex, RwLock};
use std::thread;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{TrayIconBuilder, TrayIconEvent};
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let label = window.label();
                    if label == "main" {
                        // Main window minimizes to tray (or exits if disabled).
                        let app = window.app_handle();
                        let minimize_state = app.state::<state::MinimizeToTrayState>();
                        let should_minimize = minimize_state
                            .enabled
                            .read()
                            .map(|guard| *guard)
                            .unwrap_or(true);
                        if should_minimize {
                            api.prevent_close();
                            let _ = window.hide();
                        }
                        // If should_minimize is false, do nothing — the window closes normally
                    } else if label.starts_with("editor-") {
                        // Editor window: never close directly (Alt+F4 / OS close).
                        // Prevent the close, enqueue the C++ detach first; the event
                        // pump destroys this window after C++ confirms via EVENT_WINDOW.
                        api.prevent_close();
                        let app = window.app_handle();
                        let node_id = label.strip_prefix("editor-").unwrap_or("").to_string();
                        if !node_id.is_empty() {
                            if let Some(state) = app.try_state::<state::EngineState>() {
                                let _ = state::enqueue_engine_command(
                                    &state,
                                    state::cmd_kind::CLOSE_PLUGIN_EDITOR,
                                    node_id,
                                );
                            }
                        }
                    }
                }
                tauri::WindowEvent::Resized(physical_size) => {
                    // When the Tauri editor window resizes (from the plugin-driven
                    // EVENT_EDITOR_RESIZE -> set_size), resize the strip webview and
                    // the JUCE child. This runs on the main thread (= JUCE message
                    // thread), so we call the C++ resize directly via FFI instead
                    // of enqueuing through the control thread — that queue hop was
                    // the source of the choppy resize ("low fps" feeling).
                    let label = window.label();
                    if label.starts_with("editor-") {
                        let app = window.app_handle();
                        let node_id = label.strip_prefix("editor-").unwrap_or("").to_string();
                        if !node_id.is_empty() {
                            let scale = window.scale_factor().unwrap_or(1.0);
                            let logical_w = physical_size.width as f64 / scale;
                            let strip_label = format!("strip-editor-{node_id}");
                            if let Some(strip) = app.get_webview(&strip_label) {
                                let _ = strip.set_size(tauri::LogicalSize::new(logical_w, 32.0));
                            }
                            // Direct FFI call: resize the JUCE child synchronously
                            // on this thread (main = JUCE message thread). Bypasses
                            // the control-thread queue that caused choppy resizing.
                            let strip_phys = (32.0 * scale) as i32;
                            let w_phys = physical_size.width as i32;
                            let h_phys = physical_size.height as i32;
                            if let Some(state) = app.try_state::<state::EngineState>() {
                                if let Ok(guard) = state.engine.lock() {
                                    if let Some(engine) = guard.as_ref() {
                                        // cxx UniquePtr -> &AudioEngine -> *const AudioEngine
                                        let engine_ref: &crate::bridge::ffi::AudioEngine = engine;
                                        let engine_ptr = engine_ref as *const _ as *mut _;
                                        let node_bytes = node_id.as_bytes();
                                        #[cfg(windows)]
                                        unsafe {
                                            crate::bridge::patchtray_resize_editor(
                                                engine_ptr,
                                                node_bytes.as_ptr(),
                                                node_bytes.len(),
                                                w_phys,
                                                h_phys,
                                                strip_phys,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        })
        .setup(|app| {
            let crash_dir = app
                .path()
                .app_local_data_dir()
                .map_err(|e| e.to_string())?
                .join("crashes");
            utils::install_panic_hook(crash_dir);
            let _has_updater_config = utils::updater_config_exists(app.handle());

            let presets_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| e.to_string())?
                .join("presets");
            fs::create_dir_all(&presets_dir).map_err(|e| e.to_string())?;
            let license_path = app
                .path()
                .app_local_data_dir()
                .map_err(|e| e.to_string())?
                .join("license.dat");
            let loaded_license = match license_manager::load_local_license(&license_path) {
                Ok(Some(state)) if license_manager::is_fresh(&state) => Some(state),
                _ => None,
            };
            app.manage(state::EngineState {
                engine: Mutex::new(bridge::ffi::new_audio_engine()),
                presets_dir,
                pending_save: Mutex::new(None),
                event_pump: Mutex::new(None),
                open_editors: Mutex::new(std::collections::HashSet::new()),
            });
            app.manage(state::AppLicenseState {
                state: RwLock::new(loaded_license.clone()),
                license_path: license_path.clone(),
            });
            app.manage(state::MinimizeToTrayState {
                enabled: RwLock::new(true),  // default: minimize to tray
            });

            if let Some(local) = loaded_license {
                let handle = app.handle().clone();
                let license_path_clone = license_path.clone();
                thread::spawn(move || {
                    let validation = license_manager::validate_license(&local);
                    if let Some(license_state) = handle.try_state::<state::AppLicenseState>() {
                        match validation {
                            Ok(updated) => {
                                let _ = license_manager::save_local_license(&license_path_clone, &updated);
                                if let Ok(mut guard) = license_state.state.write() {
                                    *guard = Some(updated);
                                }
                            }
                            Err(_) => {
                                let _ = license_manager::delete_local_license(&license_path_clone);
                                if let Ok(mut guard) = license_state.state.write() {
                                    *guard = None;
                                }
                            }
                        }
                    }
                });
            }
            let show_item = MenuItem::with_id(app, "show", "Show Main Window", true, None::<&str>)?;
            let hide_item = MenuItem::with_id(app, "hide", "Hide to Tray", true, None::<&str>)?;
            let separator = tauri::menu::PredefinedMenuItem::separator(app)?;
            let exit_item = MenuItem::with_id(app, "exit", "Exit PatchTray", true, None::<&str>)?;

            let tray_menu = Menu::with_items(
                app,
                &[
                    &show_item,
                    &hide_item,
                    &separator,
                    &exit_item,
                ],
            )?;

            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&tray_menu)
                .on_menu_event(|app, event| {
                    match event.id.as_ref() {
                        "show" => {
                            if let Some(window) = app.get_webview_window("main") {
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                        "hide" => {
                            if let Some(window) = app.get_webview_window("main") {
                                let _ = window.hide();
                            }
                        }
                        "exit" => {
                            app.exit(0);
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let is_visible = window.is_visible().unwrap_or(false);
                            if is_visible {
                                let _ = window.hide();
                            } else {
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                    }
                })
                .build(app)?;

            let event_pump_handle = event_pump::spawn_event_pump(app.handle().clone());
            if let Some(state) = app.try_state::<state::EngineState>() {
                if let Ok(mut guard) = state.event_pump.lock() {
                    *guard = Some(event_pump_handle);
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::start_engine,
            commands::stop_engine,
            commands::engine_running,
            commands::send_command,
            commands::get_license_info,
            commands::activate_license,
            commands::deactivate_license,
            commands::set_minimize_to_tray,
            commands::enumerate_devices,
            commands::open_device,
            commands::close_device,
            commands::load_plugin,
            commands::get_plugin_state,
            commands::set_plugin_state,
            commands::open_plugin_editor,
            commands::close_plugin_editor,
            commands::set_graph,
            commands::save_preset,
            commands::load_preset,
            commands::list_presets,
            commands::delete_preset,
            commands::scan_vst3_plugins,
            commands::pick_folder,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app_handle.try_state::<state::EngineState>() {
                    // Explicitly stop the engine control thread and ASIO device before dropping.
                    // Note: C++ stop() joins the control thread, which finishes quickly (< 100ms)
                    // because BUG 1's tearing_down fix prevents deadlocking on the message thread.
                    if let Ok(mut guard) = state.engine.lock() {
                        if let Some(mut engine) = guard.as_mut() {
                            bridge::ffi::engine_stop(engine.as_mut());
                        }
                    }
                    if let Ok(mut guard) = state.event_pump.lock() {
                        if let Some(handle) = guard.take() {
                            handle.shutdown();
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Instant, Duration};

    #[test]
    fn test_enumerate_and_open_device() {
        let mut engine = bridge::ffi::new_audio_engine();
        assert!(bridge::ffi::engine_start(engine.as_mut().unwrap()));

        // 1. Enumerate
        let cmd = bridge::ffi::EngineCommand {
            kind: state::cmd_kind::ENUMERATE_DEVICES,
            id: 0,
            payload: String::new(),
        };
        bridge::ffi::engine_send_command(engine.as_mut().unwrap(), cmd);

        let start = Instant::now();
        let mut devices_list = Vec::new();

        while start.elapsed() < Duration::from_secs(5) {
            let mut ev = bridge::ffi::EngineEvent {
                kind: 0,
                code: 0,
                message: String::new(),
            };
            if bridge::ffi::engine_poll_event(engine.as_mut().unwrap(), &mut ev) {
                println!("Received event: kind={}, code={}, message={}", ev.kind, ev.code, ev.message);
                if ev.kind == 6 { // EVENT_DEVICES_LIST
                    if let Ok(parsed) = serde_json::from_str::<Vec<String>>(&ev.message) {
                        devices_list = parsed;
                    }
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        assert!(!devices_list.is_empty(), "No ASIO devices found in the system for testing");

        let mut success_devices = Vec::new();
        let mut failed_devices = Vec::new();

        for test_device in &devices_list {
            println!("--- Testing device: {} ---", test_device);

            // 2. Open Device
            let cmd_open = bridge::ffi::EngineCommand {
                kind: state::cmd_kind::OPEN_DEVICE,
                id: 0,
                payload: test_device.clone(),
            };
            bridge::ffi::engine_send_command(engine.as_mut().unwrap(), cmd_open);

            let start = Instant::now();
            let mut device_running = false;

            while start.elapsed() < Duration::from_secs(5) {
                let mut ev = bridge::ffi::EngineEvent {
                    kind: 0,
                    code: 0,
                    message: String::new(),
                };
                if bridge::ffi::engine_poll_event(engine.as_mut().unwrap(), &mut ev) {
                    println!("Received event: kind={}, code={}, message={}", ev.kind, ev.code, ev.message);
                    if ev.kind == 7 { // EVENT_DEVICE_STATE
                        if ev.message.contains("\"Running\"") || ev.message.contains("\"status\":\"Running\"") {
                            device_running = true;
                            break;
                        } else if ev.message.contains("\"Error\"") || ev.message.contains("\"status\":\"Error\"") {
                            break;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }

            if device_running {
                println!("Successfully opened device: {}", test_device);
                success_devices.push(test_device.clone());
                // Close it before testing the next one
                let cmd_close = bridge::ffi::EngineCommand {
                    kind: state::cmd_kind::CLOSE_DEVICE,
                    id: 0,
                    payload: String::new(),
                };
                bridge::ffi::engine_send_command(engine.as_mut().unwrap(), cmd_close);
                std::thread::sleep(Duration::from_millis(200));
            } else {
                println!("Failed to open device: {}", test_device);
                failed_devices.push(test_device.clone());
            }
        }

        bridge::ffi::engine_stop(engine.as_mut().unwrap());

        println!("Test summary:");
        println!("  Successful devices: {:?}", success_devices);
        println!("  Failed devices: {:?}", failed_devices);

        assert!(!success_devices.is_empty(), "None of the available ASIO devices could be opened!");
    }

    #[test]
    fn test_scan_vst3_plugins() {
        let plugins = commands::scan_vst3_plugins(vec!["C:\\Program Files\\Common Files\\VST3".to_string()]);
        println!("Found {} plugins", plugins.len());
        for p in &plugins {
            println!("Plugin: {} by {} ({}) - {}", p.name, p.developer, p.category, p.path);
            assert!(!p.name.is_empty());
            assert!(!p.developer.is_empty());
            assert!(!p.category.is_empty());
            assert!(!p.path.is_empty());
        }
    }
}
