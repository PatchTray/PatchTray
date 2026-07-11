use crate::bridge::ffi;
use crate::presets;
use crate::state::{EngineEventPayload, EngineState};
use std::fs;
use std::thread;
use std::time::Duration;
use tauri::{Emitter, Manager};

pub struct EventPumpHandle {
    pub shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub join_handle: std::sync::Mutex<Option<thread::JoinHandle<()>>>,
}

impl EventPumpHandle {
    pub fn shutdown(&self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let handle = self
            .join_handle
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    pub fn is_alive(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::Acquire)
            && !self.shutdown.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Spawns a background thread to drain the C++ engine events and emit them to the frontend.
pub fn spawn_event_pump(app: tauri::AppHandle) -> EventPumpHandle {
    struct PolledEvent {
        kind: u32,
        code: i32,
        message: String,
    }

    let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shutdown_clone = shutdown.clone();
    let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let running_clone = running.clone();

    let join_handle = thread::spawn(move || {
        struct RunningGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for RunningGuard {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _running_guard = RunningGuard(running_clone);
        loop {
            if shutdown_clone.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }

            let mut forwarded_any = false;
            let mut batch = Vec::new();

            if let Some(state) = app.try_state::<EngineState>() {
                if let Ok(mut guard) = state.engine.lock() {
                    if let Some(mut engine) = guard.as_mut() {
                        // Drain everything currently queued before sleeping.
                        let mut ev = ffi::EngineEvent {
                            kind: 0,
                            code: 0,
                            message: String::new(),
                        };
                        while ffi::engine_poll_event(engine.as_mut(), &mut ev) {
                            if shutdown_clone.load(std::sync::atomic::Ordering::SeqCst) {
                                break;
                            }
                            batch.push(PolledEvent {
                                kind: ev.kind,
                                code: ev.code,
                                message: std::mem::take(&mut ev.message),
                            });
                        }
                    }
                }
            }

            let state_opt = app.try_state::<EngineState>();

            for ev in batch {
                forwarded_any = true;
                let payload = EngineEventPayload {
                    kind: ev.kind,
                    code: ev.code,
                    message: ev.message,
                };
                if payload.kind == 9 {
                    let _ = app.emit("latency-changed", payload.clone());
                }
                if payload.kind == 13 {
                    let _ = app.emit("plugin-params", payload.clone());
                }
                if payload.kind == 14 {
                    let _ = app.emit("parameter-changed", payload.clone());
                }
                if payload.kind == 15 {
                    let _ = app.emit("meter-update", payload.clone());
                }
                if payload.kind == 11 {
                    if let Some(ref state) = state_opt {
                        if let Ok(mut pending) = state.pending_save.lock() {
                            if let Some(save) = pending.take() {
                                let write_ui_fallback =
                                    |presets_dir: &std::path::Path,
                                     preset_name: &str,
                                     ui_graph: &str|
                                     -> Result<(), String> {
                                        let path = presets::preset_path(presets_dir, preset_name);
                                        let body = match serde_json::from_str::<serde_json::Value>(
                                            ui_graph,
                                        ) {
                                            Ok(v) => presets::format_preset_json(v)?,
                                            Err(_) => ui_graph.to_string(),
                                        };
                                        fs::write(path, body).map_err(|e| e.to_string())
                                    };

                                let result = if payload.message.trim().is_empty()
                                    || payload.message.trim() == "{}"
                                {
                                    // Engine capture failed/empty — still persist UI layout/routing.
                                    write_ui_fallback(
                                        &state.presets_dir,
                                        &save.name,
                                        &save.ui_graph,
                                    )
                                    .map(|_| {
                                        // Mark as partial so UI can still treat as success.
                                        "ui-fallback".to_string()
                                    })
                                } else {
                                    match presets::merge_ui_graph(&payload.message, &save.ui_graph)
                                    {
                                        Ok(final_json) => {
                                            let path = presets::preset_path(
                                                &state.presets_dir,
                                                &save.name,
                                            );
                                            fs::write(&path, final_json)
                                                .map(|_| "merged".to_string())
                                                .map_err(|e| e.to_string())
                                        }
                                        Err(err) => {
                                            // Merge failed — fall back to UI graph write.
                                            write_ui_fallback(
                                                &state.presets_dir,
                                                &save.name,
                                                &save.ui_graph,
                                            )
                                            .map(
                                                |_| format!("ui-fallback-after-merge-error: {err}"),
                                            )
                                        }
                                    }
                                };

                                match result {
                                    Ok(_) => {
                                        let _ = app.emit(
                                            "preset-saved",
                                            serde_json::json!({
                                                "ok": true,
                                                "name": save.name,
                                            }),
                                        );
                                    }
                                    Err(err) => {
                                        let _ = app.emit(
                                            "preset-saved",
                                            serde_json::json!({
                                                "ok": false,
                                                "name": save.name,
                                                "error": err,
                                            }),
                                        );
                                        let _ = app.emit(
                                            "engine-event",
                                            EngineEventPayload {
                                                kind: 5,
                                                code: 1,
                                                message: format!("preset save failed: {err}"),
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                if payload.kind == 12 {
                    // EVENT_EDITOR_RESIZE: resize and lock the Tauri editor window to fit the plugin editor and title-bar strip.
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&payload.message)
                    {
                        if let (Some(node_id), Some(width), Some(height)) = (
                            parsed.get("node_id").and_then(|v| v.as_str()),
                            parsed.get("width").and_then(|v| v.as_f64()),
                            parsed.get("height").and_then(|v| v.as_f64()),
                        ) {
                            let label = format!("editor-{node_id}");
                            if let Some(editor_win) = app.get_window(&label) {
                                // Only handle initial resize if hidden. Subsequent resizes happen synchronously on the Win32 level.
                                if !editor_win.is_visible().unwrap_or(false) {
                                    // Set initial size and re-apply position centered on cursor before showing to avoid (0,0) reset.
                                    let _ =
                                        editor_win.set_size(tauri::LogicalSize::new(width, height));

                                    // Center using actual plugin size instead of builder default.
                                    let scale = editor_win.scale_factor().unwrap_or(1.0);
                                    #[cfg(windows)]
                                    {
                                        use windows::Win32::Foundation::POINT;
                                        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
                                        let mut point = POINT { x: 0, y: 0 };
                                        if unsafe { GetCursorPos(&mut point) }.is_ok() {
                                            let cursor_x = point.x as f64 / scale;
                                            let cursor_y = point.y as f64 / scale;
                                            let pos_x = (cursor_x - width / 2.0).max(0.0);
                                            let pos_y = (cursor_y - height / 2.0).max(0.0);
                                            let _ = editor_win.set_position(
                                                tauri::LogicalPosition::new(pos_x, pos_y),
                                            );
                                        }
                                    }

                                    // Show immediately — no 50ms delay, no separate thread.
                                    let _ = editor_win.show();

                                    // Resize the strip webview to match the new window width.
                                    let strip_label = format!("strip-editor-{node_id}");
                                    if let Some(strip) = app.get_webview(&strip_label) {
                                        let _ =
                                            strip.set_size(tauri::LogicalSize::new(width, 32.0));
                                    }
                                } else {
                                    // Subsequent resizes must use set_size to bypass tao's non-resizable constraints.
                                    let _ =
                                        editor_win.set_size(tauri::LogicalSize::new(width, height));
                                }
                            }
                        }
                    }
                }
                if payload.kind == 4 {
                    // EVENT_WINDOW lifecycle: track open editors and destroy the window upon closure.
                    if let Some(ref state) = state_opt {
                        if payload.message.starts_with("plugin editor opened:") {
                            let id = payload
                                .message
                                .strip_prefix("plugin editor opened:")
                                .unwrap_or("")
                                .to_string();
                            if !id.is_empty() {
                                if let Ok(mut guard) = state.open_editors.lock() {
                                    guard.insert(id);
                                }
                            }
                        } else if payload.message.starts_with("plugin editor closed:") {
                            let node_id = payload
                                .message
                                .strip_prefix("plugin editor closed:")
                                .unwrap_or("")
                                .to_string();
                            if !node_id.is_empty() {
                                if let Ok(mut guard) = state.open_editors.lock() {
                                    guard.remove(&node_id);
                                }
                                // Destroy the Tauri window now that the C++ child is detached (bypassing CloseRequested).
                                let label = format!("editor-{node_id}");
                                if let Some(editor_win) = app.get_window(&label) {
                                    let _ = editor_win.hide();
                                    let _ = editor_win.destroy();
                                }
                            }
                        }
                    }
                }
                let _ = app.emit("engine-event", payload);
            }

            if shutdown_clone.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }

            // Poll faster when active, back off when idle.
            thread::sleep(if forwarded_any {
                Duration::from_millis(10)
            } else {
                Duration::from_millis(50)
            });
        }
    });

    EventPumpHandle {
        shutdown,
        running,
        join_handle: std::sync::Mutex::new(Some(join_handle)),
    }
}
