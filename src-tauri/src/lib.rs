mod audio_config;
mod bridge;
mod commands;
mod event_pump;
mod graph_policy;
mod license_manager;
mod midi_control;
mod plugin_probe;
mod preset_policy;
mod presets;
mod settings;
mod shutdown;
mod state;
#[cfg(windows)]
mod tray_dismiss;
mod updater;
mod utils;
mod voicemeeter_remote;
#[cfg(windows)]
mod windows_audio_policy;

use std::fs;
use std::sync::{Mutex, RwLock};
use std::thread;
use tauri::tray::{TrayIconBuilder, TrayIconEvent};
use tauri::Emitter;
use tauri::Manager;
use tauri_plugin_autostart::ManagerExt;

/// Dispatch the private, fault-contained VST3 probe mode before Tauri starts.
/// `main.rs` is deliberately the only caller.
pub fn maybe_run_plugin_probe_child() -> Option<i32> {
    plugin_probe::maybe_run_child(std::env::args_os().skip(1))
}

/// Opt-in developer diagnostic. This directly supervises one sacrificial
/// probe and deliberately does not load or update persistent quarantine.
#[cfg(feature = "plugin-probe-diagnostic")]
pub fn run_plugin_probe_diagnostic(args: impl IntoIterator<Item = std::ffi::OsString>) -> i32 {
    plugin_probe::run_diagnostic_cli(args)
}

#[derive(Default)]
struct TrayMenuAnchor(std::sync::Mutex<Option<(tauri::Rect, tauri::PhysicalPosition<f64>)>>);

const MAIN_WINDOW_BACKGROUNDED_EVENT: &str = "main-window-backgrounded";

#[cfg(windows)]
static MAIN_WEBVIEW_LOW_MEMORY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Ask WebView2 to shed caches and lower its working-set target while the main
/// UI is hidden or minimized. Scripts remain functional; the runtime treats
/// this as best effort and we restore Normal before the window is activated.
#[cfg(windows)]
fn set_main_webview_memory_usage(app: &tauri::AppHandle, low: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL,
    };
    use windows_core::Interface;

    if MAIN_WEBVIEW_LOW_MEMORY.swap(low, std::sync::atomic::Ordering::AcqRel) == low {
        return;
    }

    let Some(window) = app.get_webview_window("main") else {
        MAIN_WEBVIEW_LOW_MEMORY.store(!low, std::sync::atomic::Ordering::Release);
        return;
    };
    let dispatch_result = window.with_webview(move |platform_webview| {
        let result = (|| -> windows_core::Result<()> {
            let core_webview = unsafe { platform_webview.controller().CoreWebView2()? };
            let core_webview_19: ICoreWebView2_19 = core_webview.cast()?;
            let level = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL(if low { 1 } else { 0 });
            unsafe { core_webview_19.SetMemoryUsageTargetLevel(level)? };
            Ok(())
        })();
        if let Err(error) = result {
            MAIN_WEBVIEW_LOW_MEMORY.store(!low, std::sync::atomic::Ordering::Release);
            eprintln!("webview memory target update failed: {error}");
        }
    });
    if let Err(error) = dispatch_result {
        MAIN_WEBVIEW_LOW_MEMORY.store(!low, std::sync::atomic::Ordering::Release);
        eprintln!("webview memory target dispatch failed: {error}");
    }
}

#[cfg(not(windows))]
fn set_main_webview_memory_usage(_app: &tauri::AppHandle, _low: bool) {}

/// Updates every consumer of the main-window lifecycle from one authoritative
/// native state. WebView2 leaves `document.hidden` false for hidden/minimized
/// Tauri windows, so the frontend cannot infer this reliably on its own.
fn set_main_window_backgrounded(app: &tauri::AppHandle, backgrounded: bool) {
    set_main_webview_memory_usage(app, backgrounded);
    let Some(activity) = app.try_state::<state::MainWindowActivityState>() else {
        return;
    };
    if activity.set_backgrounded(backgrounded) {
        let _ = app.emit_to("main", MAIN_WINDOW_BACKGROUNDED_EVENT, backgrounded);
    }
}

fn hide_main_window_to_tray(app: &tauri::AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "main window is unavailable".to_string())?;

    // Pause frontend work and lower WebView2's target before the native hide.
    // A Focused(false) event can arrive while the HWND still reports visible;
    // the focus handler deliberately does not undo this transition.
    set_main_window_backgrounded(app, true);
    if let Err(error) = window.hide() {
        set_main_window_backgrounded(app, false);
        return Err(error.to_string());
    }
    Ok(())
}

fn reveal_main_window(app: &tauri::AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "main window is unavailable".to_string())?;

    // Restore Normal before the WebView becomes visible so its first frame is
    // not rendered under the background working-set target.
    set_main_window_backgrounded(app, false);
    if let Err(error) = window.show() {
        set_main_window_backgrounded(app, true);
        return Err(error.to_string());
    }
    let _ = window.unminimize();
    let _ = window.set_focus();
    Ok(())
}

#[tauri::command]
fn hide_main_to_tray(app: tauri::AppHandle) -> Result<(), String> {
    hide_main_window_to_tray(&app)
}

#[tauri::command]
fn show_main_window(app: tauri::AppHandle) -> Result<(), String> {
    reveal_main_window(&app)
}

#[tauri::command]
fn get_main_window_backgrounded(state: tauri::State<'_, state::MainWindowActivityState>) -> bool {
    state.is_backgrounded()
}

/// Launch size for the main window, in physical pixels, from the primary
/// monitor's work area.
///
/// The window takes 70% of the work area's height and derives its width from a
/// fixed 16:9 ratio. Scaling both axes by 70% turned ultrawide monitors into a
/// full-width strip, and it is the height that governs how much of the routing
/// canvas is actually visible. When 16:9 is wider than the work area allows
/// (portrait or unusually narrow desktops), the width is capped and the height
/// follows from the ratio so the window still fits on screen.
fn launch_window_size(work_area_width: u32, work_area_height: u32) -> (u32, u32) {
    let available_width = u64::from(work_area_width).max(1);
    let mut height = ((u64::from(work_area_height) * 7 + 5) / 10).max(1);
    let mut width = (height * 16 + 4) / 9;
    if width > available_width {
        width = available_width;
        height = ((width * 9 + 8) / 16).max(1);
    }
    (width as u32, height as u32)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(windows)]
    match windows_audio_policy::ensure_timer_resolution_requests_are_honored() {
        Ok(policy) => eprintln!(
            "windows audio timer policy applied: control=0x{:08x} state=0x{:08x}",
            policy.control_mask, policy.state_mask
        ),
        // Do not brick application startup on an older/locked-down Windows
        // installation. The failure remains prominent in stderr diagnostics;
        // audio can still run while the main window stays visible.
        Err(error) => eprintln!("windows audio timer policy failed: {error}"),
    }

    tauri::Builder::default()
        // Single-instance must be the FIRST plugin so a second launch exits
        // before any other plugin/setup runs. On a second launch, show and
        // focus the existing main window (it may be hidden to tray).
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // The installer launches `patchtray.exe --quit` to ask a running
            // instance to shut down before files are replaced. Restart Manager
            // cannot do this for us — see commands::QUIT_ARG.
            //
            // shutdown_for_update dispatches engine destruction to the main
            // thread and blocks on it, and this callback runs on that same
            // thread, so it has to move to a worker.
            if args.iter().any(|arg| arg == commands::QUIT_ARG) {
                let quit_app = app.clone();
                thread::spawn(move || {
                    // On failure, exit anyway: RunEvent::Exit still runs
                    // shutdown_on_main_thread as a second teardown path, and
                    // the caller is waiting on this process to go away.
                    let _ = shutdown::shutdown_for_update(&quit_app);
                    quit_app.exit(0);
                });
                return;
            }

            let _ = reveal_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        // Official clipboard plugin: only read_text/write_text are granted in
        // the main-window capability; image/html/clear stay unpermitted.
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Per-user auto-start (HKCU Run entry). Registered after single-instance
        // so a second launch still exits before any autostart logic runs. The
        // `--autostart` arg is appended to the Run entry so the launched process
        // can keep the main window hidden in the tray. The arg constant is the
        // single source of truth defined in `commands::AUTOSTART_ARG`.
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args([commands::AUTOSTART_ARG])
                .app_name("PatchTray")
                .build(),
        )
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
                            let _ = hide_main_window_to_tray(app);
                        }
                        // If should_minimize is false, do nothing — the window closes normally
                    } else if label == "tray-menu" {
                        // Tray menu closing — uninstall the outside-click hook.
                        #[cfg(windows)]
                        tray_dismiss::uninstall();
                    } else if label.starts_with("editor-") {
                        // Editor window: never close directly (Alt+F4 / OS close).
                        // Intercept close requests, enqueuing C++ CLOSE_PLUGIN_EDITOR; event pump handles destruction.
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
                    // Synchronously resize the child webview and JUCE editor via direct FFI to avoid control thread lag.
                    let label = window.label();
                    if label == "main" {
                        let minimized = window.is_minimized().unwrap_or(false);
                        let visible = window.is_visible().unwrap_or(false);
                        set_main_window_backgrounded(window.app_handle(), minimized || !visible);
                    } else if label.starts_with("editor-") {
                        let app = window.app_handle();
                        let node_id = label.strip_prefix("editor-").unwrap_or("").to_string();
                        if !node_id.is_empty() {
                            let scale = window.scale_factor().unwrap_or(1.0);
                            let logical_w = physical_size.width as f64 / scale;
                            let strip_label = format!("strip-editor-{node_id}");
                            if let Some(strip) = app.get_webview(&strip_label) {
                                let _ = strip.set_size(tauri::LogicalSize::new(logical_w, 32.0));
                            }
                            // Direct FFI call resizes JUCE child synchronously on the main thread.
                            let strip_phys = (32.0 * scale) as i32;
                            let w_phys = physical_size.width as i32;
                            let h_phys = physical_size.height as i32;
                            if let Some(state) = app.try_state::<state::EngineState>() {
                                if state.lifecycle.ensure_engine_work_allowed().is_err() {
                                    return;
                                }
                                if let Ok(guard) = state.engine.lock() {
                                    if state.lifecycle.ensure_engine_work_allowed().is_err() {
                                        return;
                                    }
                                    if let Some(engine) = guard.as_ref() {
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
                tauri::WindowEvent::Focused(focused) if window.label() == "main" => {
                    let minimized = window.is_minimized().unwrap_or(false);
                    let visible = window.is_visible().unwrap_or(false);
                    if *focused {
                        set_main_window_backgrounded(window.app_handle(), false);
                    } else if minimized || !visible {
                        // Losing focus while still visible is not a background
                        // transition. Hide can deliver Focused(false) before
                        // its HWND visibility flag changes, so only commit the
                        // transition when the OS state confirms it.
                        set_main_window_backgrounded(window.app_handle(), true);
                    }
                }
                _ => {}
            }
        })
        .setup(|app| {
            let app_local_data_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
            fs::create_dir_all(&app_local_data_dir).map_err(|e| e.to_string())?;
            let crash_dir = app_local_data_dir.join("crashes");
            utils::install_panic_hook(crash_dir);

            let sentinel_store = updater::SentinelStore::new(&app_local_data_dir);
            let running_version = app.package_info().version.to_string();
            let startup_status = match sentinel_store
                .evaluate_startup(&running_version, updater::unix_timestamp())
            {
                Ok(status) => status,
                Err(_) => {
                    // A corrupt/inaccessible sentinel must not brick startup or
                    // create a false recovery gate.
                    let _ = sentinel_store.clear();
                    updater::StartupStatus::normal(running_version)
                }
            };
            let lifecycle = updater::lifecycle_for_status(&startup_status);

            let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
            fs::create_dir_all(&app_data_dir).map_err(|e| e.to_string())?;
            let presets_dir = app_data_dir.join("presets");
            fs::create_dir_all(&presets_dir).map_err(|e| e.to_string())?;
            let settings_path = settings::settings_path(&app_data_dir);
            let loaded_settings = settings::load_settings(&settings_path);
            let license_path = app_local_data_dir.join("license.dat");
            let loaded_license = match license_manager::load_local_license(&license_path) {
                Ok(Some(state)) => Some(state),
                _ => None,
            };
            app.manage(state::EngineState {
                engine: Mutex::new(bridge::ffi::new_audio_engine()),
                plugin_probe: plugin_probe::PluginProbeState::load(plugin_probe::quarantine_path(
                    &app_local_data_dir,
                )),
                presets_dir,
                pending_graph_request: Mutex::new(None),
                event_pump: Mutex::new(None),
                open_editors: Mutex::new(std::collections::HashSet::new()),
                lifecycle: lifecycle.clone(),
                device_catalog: RwLock::new(state::DeviceCatalogCache::default()),
                midi_input_catalog: RwLock::new(state::MidiInputCatalogCache::default()),
                active_midi_learn_token: std::sync::atomic::AtomicU64::new(0),
                latest_midi_learn_token: std::sync::atomic::AtomicU64::new(0),
                completed_midi_learn_token: std::sync::atomic::AtomicU64::new(0),
                midi_binding_publish_gate: Mutex::new(()),
                latest_midi_binding_generation: std::sync::atomic::AtomicU64::new(0),
                device_capabilities: RwLock::new(None),
                voicemeeter_observation: RwLock::new(None),
                session_request: RwLock::new(None),
                // WIN-11: apply correlation IDs start at one; zero is reserved
                // for legacy/non-correlated commands.
                next_command_id: std::sync::atomic::AtomicU64::new(1),
                latest_apply_intent: std::sync::atomic::AtomicU64::new(0),
                apply_intent_gate: Mutex::new(()),
                // GET_GRAPH capture tokens start at one; zero is reserved.
                next_capture_token: std::sync::atomic::AtomicU64::new(1),
                pending_applies: Mutex::new(std::collections::HashMap::new()),
            });
            app.manage(updater::UpdateRuntimeState::new(
                sentinel_store,
                startup_status,
            ));
            app.manage(state::AppLicenseState {
                state: RwLock::new(loaded_license.clone()),
                license_path: license_path.clone(),
            });
            app.manage(state::MinimizeToTrayState {
                enabled: RwLock::new(loaded_settings.preferences.minimize_to_system_tray),
            });
            let launched_with_autostart = commands::was_launched_with_autostart();
            app.manage(state::MainWindowActivityState::new(launched_with_autostart));

            // Respect the user's Windows-level Startup enable/disable. Query the
            // OS autostart manager once and treat a successful OS result as
            // authoritative: if it differs from the persisted
            // `start_with_windows`, update the loaded settings value to match
            // the OS before managing it, and persist the corrected value back
            // to settings.json best-effort. We do NOT call enable()/disable()
            // during setup — only `update_settings` mutates the OS state, so
            // the user's OS-level choice is never overridden silently.
            //
            // If `is_enabled()` itself fails (e.g. registry inaccessible), log
            // the error and retain the persisted setting as-is.
            let mut loaded_settings = loaded_settings;
            match app.autolaunch().is_enabled() {
                Ok(os_enabled) => {
                    if os_enabled != loaded_settings.preferences.start_with_windows {
                        loaded_settings.preferences.start_with_windows = os_enabled;
                        // Best-effort persist of the corrected value. A failure
                        // here is non-fatal — the in-memory state is already
                        // authoritative for this session; the next successful
                        // save will reconcile disk.
                        if let Err(e) = settings::save_settings(&settings_path, &loaded_settings) {
                            eprintln!(
                                "autostart: OS reported start_with_windows={os_enabled} \
                                 but persisting the corrected value failed: {e}"
                            );
                        }
                    }
                }
                Err(e) => {
                    eprintln!(
                        "autostart: failed to query OS startup state, retaining persisted \
                         start_with_windows={}: {e}",
                        loaded_settings.preferences.start_with_windows
                    );
                }
            }

            app.manage(state::AppSettingsState {
                path: settings_path,
                settings: RwLock::new(loaded_settings),
                preset_load_intent: Mutex::new(0),
            });
            app.manage(TrayMenuAnchor::default());

            if let Some(local) = loaded_license.filter(license_manager::should_refresh) {
                let handle = app.handle().clone();
                let license_path_clone = license_path.clone();
                thread::spawn(move || {
                    let validation = license_manager::validate_license(&local);
                    if let Some(license_state) = handle.try_state::<state::AppLicenseState>() {
                        match validation {
                            Ok(updated) => {
                                let info = license_manager::LicenseInfo::from_state(&updated);
                                let _ = license_manager::save_local_license(
                                    &license_path_clone,
                                    &updated,
                                );
                                if let Ok(mut guard) = license_state.state.write() {
                                    *guard = Some(updated);
                                }
                                let _ = handle.emit_to("main", "license-updated", info);
                            }
                            Err(error) => {
                                // An expired admin-managed entitlement retains its
                                // DPAPI-protected key so an administrator can renew the
                                // term and the app can validate it again. Other terminal
                                // states still remove unusable credentials.
                                if error.is_expired() && local.management_mode == "admin" {
                                    let _ = handle.emit_to(
                                        "main",
                                        "license-updated",
                                        license_manager::LicenseInfo::from_state(&local),
                                    );
                                } else if error.is_terminal() {
                                    let _ =
                                        license_manager::delete_local_license(&license_path_clone);
                                    if let Ok(mut guard) = license_state.state.write() {
                                        *guard = None;
                                    }
                                    let _ = handle.emit_to(
                                        "main",
                                        "license-updated",
                                        license_manager::LicenseInfo::free(),
                                    );
                                }
                            }
                        }
                    }
                });
            }
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        rect,
                        position,
                        button,
                        button_state,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        match (button, button_state) {
                            (tauri::tray::MouseButton::Left, tauri::tray::MouseButtonState::Up) => {
                                if let Some(window) = app.get_webview_window("main") {
                                    let is_visible = window.is_visible().unwrap_or(false);
                                    if is_visible {
                                        let _ = hide_main_window_to_tray(app);
                                    } else {
                                        let _ = reveal_main_window(app);
                                    }
                                }
                            }
                            (
                                tauri::tray::MouseButton::Right,
                                tauri::tray::MouseButtonState::Up,
                            ) => {
                                let _ = spawn_tray_menu(app.clone(), rect, position);
                            }
                            _ => {}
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
            updater::spawn_health_check(app.handle().clone());

            if let (Ok(Some(monitor)), Some(window)) =
                (app.primary_monitor(), app.get_webview_window("main"))
            {
                let work_area = monitor.work_area();
                let (width, height) =
                    launch_window_size(work_area.size.width, work_area.size.height);
                let x = work_area.position.x
                    + ((i64::from(work_area.size.width) - i64::from(width)) / 2) as i32;
                let y = work_area.position.y
                    + ((i64::from(work_area.size.height) - i64::from(height)) / 2) as i32;
                let _ = window.set_size(tauri::PhysicalSize { width, height });
                let _ = window.set_position(tauri::PhysicalPosition { x, y });
            }

            if launched_with_autostart {
                set_main_window_backgrounded(app.handle(), true);
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            finalize_tray_menu,
            tray_action,
            hide_main_to_tray,
            show_main_window,
            get_main_window_backgrounded,
            commands::start_engine,
            commands::stop_engine,
            commands::engine_running,
            commands::set_gain,
            commands::get_license_info,
            commands::activate_license,
            commands::refresh_license,
            commands::deactivate_license,
            commands::request_license_recovery,
            commands::confirm_license_recovery,
            commands::set_minimize_to_tray,
            commands::get_settings,
            commands::update_settings,
            commands::list_system_fonts,
            commands::was_launched_with_autostart,
            commands::enumerate_devices,
            commands::list_midi_inputs,
            commands::midi_panic,
            midi_control::set_midi_control_bindings,
            midi_control::start_midi_learn,
            midi_control::cancel_midi_learn,
            midi_control::retry_midi_learn,
            midi_control::set_node_runtime_control,
            commands::close_device,
            commands::probe_device,
            commands::apply_audio_session,
            commands::load_plugin,
            commands::get_plugin_state,
            commands::set_plugin_state,
            commands::get_plugin_params,
            commands::set_param,
            commands::open_plugin_editor,
            commands::close_plugin_editor,
            commands::reload_plugin,
            commands::list_plugin_quarantine,
            commands::set_plugin_quarantine,
            commands::clear_plugin_quarantine,
            commands::save_preset,
            commands::capture_plugin_states,
            commands::load_preset,
            commands::list_presets,
            commands::delete_preset,
            commands::rename_preset,
            commands::scan_vst3_plugins,
            commands::pick_folder,
            updater::check_for_update,
            updater::install_update,
            updater::get_startup_status,
            updater::retry_after_update_recovery,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                shutdown::shutdown_on_main_thread(app_handle);
            }
        });
}

fn spawn_tray_menu(
    app: tauri::AppHandle,
    rect: tauri::Rect,
    position: tauri::PhysicalPosition<f64>,
) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::Manager;
    const LABEL: &str = "tray-menu";
    // Toggle: if already open, close it.
    if let Some(existing) = app.get_webview_window(LABEL) {
        let _ = existing.close();
        return Ok(());
    }
    // Debounce: if the hook just dismissed the menu, don't re-open it.
    // This prevents the double-toggle bug where clicking the tray icon
    // while the menu is open causes: hook closes menu → tray click reopens it.
    #[cfg(windows)]
    if tray_dismiss::recently_dismissed() {
        return Ok(());
    }
    if let Some(state) = app.try_state::<TrayMenuAnchor>() {
        *state.0.lock().unwrap() = Some((rect, position));
    }
    let scale = app
        .get_webview_window("main")
        .and_then(|w| w.scale_factor().ok())
        .unwrap_or(1.0);
    // Initial position at the cursor (logical px) to avoid flashing in the
    // wrong spot before finalize_tray_menu repositions. The cursor position is
    // the actual click point and is reliable across all tray implementations.
    let init_x = (position.x / scale).max(0.0);
    let init_y = (position.y / scale).max(0.0);
    let win = tauri::WebviewWindowBuilder::new(
        &app,
        LABEL,
        tauri::WebviewUrl::App("index.html?view=tray-menu".into()),
    )
    .decorations(false)
    .resizable(false)
    .always_on_top(true)
    .visible(false)
    .inner_size(160.0, 1.0)
    .position(init_x, init_y)
    .background_color(tauri::utils::config::Color(0x0a, 0x09, 0x0d, 0xff))
    .build()?;

    #[cfg(windows)]
    if let Ok(hwnd) = win.hwnd() {
        set_square_corners(hwnd.0 as usize);
    }

    // Install the outside-click dismissal hook now that the menu window exists.
    #[cfg(windows)]
    tray_dismiss::install(&app);

    Ok(())
}

#[cfg(windows)]
fn set_square_corners(hwnd: usize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DWM_WINDOW_CORNER_PREFERENCE,
    };
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let preference = DWMWCP_DONOTROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };
}

#[tauri::command]
fn finalize_tray_menu(
    width: f64,
    height: f64,
    app: tauri::AppHandle,
    state: tauri::State<TrayMenuAnchor>,
) {
    use tauri::Manager;
    let Some(win) = app.get_webview_window("tray-menu") else {
        return;
    };
    let anchor = *state.0.lock().unwrap();
    let (_rect, cursor) = match anchor {
        Some(a) => a,
        None => return,
    };
    let scale = win.scale_factor().unwrap_or(1.0);

    // Cursor position in physical pixels — the actual click point. This is
    // reliable across all tray implementations (standard taskbar, YASB, etc.),
    // unlike the tray icon `rect` whose coordinates can be wrong for custom bars.
    let (cx, cy) = (cursor.x, cursor.y);

    // Frontend reports CSS/logical px; convert to physical.
    let menu_w = width * scale;
    let menu_h = height * scale;

    // Work area of the monitor containing the cursor (physical px).
    let (wx, wy, ww, wh) = match app.monitor_from_point(cx, cy) {
        Ok(Some(mon)) => {
            let wa = mon.work_area();
            (
                wa.position.x as f64,
                wa.position.y as f64,
                wa.size.width as f64,
                wa.size.height as f64,
            )
        }
        _ => match app.primary_monitor() {
            Ok(Some(mon)) => {
                let wa = mon.work_area();
                (
                    wa.position.x as f64,
                    wa.position.y as f64,
                    wa.size.width as f64,
                    wa.size.height as f64,
                )
            }
            _ => (cx, cy, 10000.0, 10000.0),
        },
    };

    const PAD: f64 = 4.0;
    let pad = PAD * scale;

    // Anchor the menu's top-left at the cursor, then clamp fully inside the
    // work area. This mirrors how native context menus behave (open at cursor)
    // and works regardless of where the tray icon lives.
    let mut x = cx;
    let mut y = cy;

    // If the menu would overflow the right edge, open it to the left of the cursor.
    if x + menu_w > wx + ww - pad {
        x = (cx - menu_w).max(wx + pad);
    }
    // If the menu would overflow the bottom edge, open it above the cursor.
    if y + menu_h > wy + wh - pad {
        y = (cy - menu_h).max(wy + pad);
    }

    // Final clamp to stay inside the work area.
    x = x.clamp(wx + pad, (wx + ww - menu_w - pad).max(wx + pad));
    y = y.clamp(wy + pad, (wy + wh - menu_h - pad).max(wy + pad));

    let _ = win.set_size(tauri::PhysicalSize::new(menu_w as u32, menu_h as u32));
    let _ = win.set_position(tauri::PhysicalPosition::new(x as i32, y as i32));
    let _ = win.show();
    let _ = win.set_focus();
}

#[tauri::command]
fn tray_action(action: String, app: tauri::AppHandle) {
    use tauri::Manager;
    match action.as_str() {
        "show" => {
            let _ = reveal_main_window(&app);
        }
        "hide" => {
            let _ = hide_main_window_to_tray(&app);
        }
        "settings" => {
            if let Some(w) = app.get_webview_window("main") {
                let _ = reveal_main_window(&app);
                let _ = w.emit("open-settings", ());
            }
        }
        "exit" => {
            app.exit(0);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window is 16:9 to within the rounding of a whole pixel.
    fn assert_16_by_9(width: u32, height: u32) {
        let expected = (u64::from(height) * 16).div_ceil(9) as i64;
        assert!(
            (i64::from(width) - expected).abs() <= 1,
            "{width}x{height} is not 16:9"
        );
    }

    #[test]
    fn launch_size_keeps_the_height_percentage_and_narrows_ultrawides_to_16_by_9() {
        // 3440x1440 ultrawide, minus a 40px taskbar.
        let (width, height) = launch_window_size(3440, 1400);
        assert_eq!(height, 980, "height stays at 70% of the work area");
        assert_16_by_9(width, height);
        assert!(width < 3440 * 7 / 10, "narrower than the old 70% width");
    }

    #[test]
    fn launch_size_is_16_by_9_on_common_desktop_work_areas() {
        for (work_width, work_height) in
            [(1920u32, 1040u32), (2560, 1400), (1920, 1160), (3840, 2120)]
        {
            let (width, height) = launch_window_size(work_width, work_height);
            assert_eq!(u64::from(height), (u64::from(work_height) * 7 + 5) / 10);
            assert_16_by_9(width, height);
            assert!(
                width <= work_width && height <= work_height,
                "{width}x{height} does not fit in {work_width}x{work_height}"
            );
        }
    }

    #[test]
    fn launch_size_fits_the_width_on_portrait_work_areas() {
        let (width, height) = launch_window_size(1080, 1880);
        assert_eq!(width, 1080, "capped to the available width");
        assert_16_by_9(width, height);
        assert!(height < 1880 * 7 / 10);
    }

    #[test]
    fn launch_size_never_returns_a_zero_dimension() {
        for (work_width, work_height) in [(0u32, 0u32), (1, 1), (16, 9)] {
            let (width, height) = launch_window_size(work_width, work_height);
            assert!(
                width >= 1 && height >= 1,
                "{width}x{height} has a zero side"
            );
        }
    }

    #[test]
    #[ignore = "requires a machine-specific VST3 installation under Program Files"]
    fn test_scan_vst3_plugins() {
        let plugins =
            commands::scan_vst3_plugins(vec!["C:\\Program Files\\Common Files\\VST3".to_string()]);
        println!("Found {} plugins", plugins.len());
        for p in &plugins {
            println!(
                "Plugin: {} by {} ({}) - {}",
                p.name, p.developer, p.category, p.path
            );
            assert!(!p.name.is_empty());
            assert!(!p.developer.is_empty());
            assert!(!p.category.is_empty());
            assert!(!p.path.is_empty());
        }
    }
}
