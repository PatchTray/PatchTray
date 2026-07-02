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
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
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
            });
            app.manage(state::AppLicenseState {
                state: RwLock::new(loaded_license.clone()),
                license_path: license_path.clone(),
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

            event_pump::spawn_event_pump(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::greet,
            commands::start_engine,
            commands::stop_engine,
            commands::engine_running,
            commands::send_command,
            commands::get_license_info,
            commands::activate_license,
            commands::deactivate_license,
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
            commands::open_test_window,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
