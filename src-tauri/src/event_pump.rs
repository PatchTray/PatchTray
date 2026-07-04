use std::fs;
use std::thread;
use std::time::Duration;
use tauri::{Emitter, Manager};
use crate::bridge::ffi;
use crate::state::{EngineState, EngineEventPayload};
use crate::presets;

pub struct EventPumpHandle {
    pub shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub join_handle: std::sync::Mutex<Option<thread::JoinHandle<()>>>,
}

impl EventPumpHandle {
    pub fn shutdown(&self) {
        self.shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut guard) = self.join_handle.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Background thread: drains the C++ engine event queue and forwards each event
/// to the frontend over the `"engine-event"` channel. Polls on a modest cadence
/// so it never busy-spins.
pub fn spawn_event_pump(app: tauri::AppHandle) -> EventPumpHandle {
    let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shutdown_clone = shutdown.clone();

    let join_handle = thread::spawn(move || loop {
        if shutdown_clone.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }

        let mut forwarded_any = false;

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
                        forwarded_any = true;
                        let payload = EngineEventPayload {
                            kind: ev.kind,
                            code: ev.code,
                            message: std::mem::take(&mut ev.message),
                        };
                        if payload.kind == 9 {
                            let _ = app.emit("latency-changed", payload.clone());
                        }
                        if payload.kind == 11 {
                            if let Ok(mut pending) = state.pending_save.lock() {
                                if let Some(save) = pending.take() {
                                    match presets::merge_ui_graph(&payload.message, &save.ui_graph) {
                                        Ok(final_json) => {
                                            let path = presets::preset_path(&state.presets_dir, &save.name);
                                            let _ = fs::write(path, final_json);
                                        }
                                        Err(err) => {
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
                        if payload.kind == 12 {
                            // EVENT_EDITOR_RESIZE: fit the Tauri editor window to
                            // the plugin editor + strip (logical px + strip=50).
                            // Also lock min_size = max_size = the new size so the
                            // user can't drag-resize (which would create black gaps
                            // on fixed-size plugins), while still allowing the
                            // plugin to resize the window programmatically.
                            if let Ok(parsed) =
                                serde_json::from_str::<serde_json::Value>(&payload.message)
                            {
                                if let (Some(node_id), Some(width), Some(height)) = (
                                    parsed.get("node_id").and_then(|v| v.as_str()),
                                    parsed.get("width").and_then(|v| v.as_f64()),
                                    parsed.get("height").and_then(|v| v.as_f64()),
                                ) {
                                    let label = format!("editor-{node_id}");
                                    if let Some(editor_win) = app.get_window(&label) {
                                        let _ = editor_win
                                            .set_size(tauri::LogicalSize::new(width, height));
                                        // Show the window now that it's sized to
                                        // fit the plugin. Created with visible(false)
                                        // to avoid the default-size white flash.
                                        // A small delay lets the strip webview paint
                                        // its dark background before the window
                                        // becomes visible, avoiding a white flash.
                                        let win_clone = editor_win.clone();
                                        std::thread::spawn(move || {
                                            std::thread::sleep(std::time::Duration::from_millis(50));
                                            let _ = win_clone.show();
                                        });
                                        // Track the strip webview width to the new
                                        // window width.
                                        let strip_label = format!("strip-editor-{node_id}");
                                        if let Some(strip) = app.get_webview(&strip_label) {
                                            let _ = strip
                                                .set_size(tauri::LogicalSize::new(width, 32.0));
                                        }
                                    }
                                }
                            }
                        }
                        if payload.kind == 4 {
                            // EVENT_WINDOW lifecycle. Track confirmed-open editors
                            // (code=0 "opened") and tear down the Tauri window on
                            // close (code=2 "closed"). The open_editors set guards
                            // close_plugin_editor against the open/hide race.
                            if let Some(state) = app.try_state::<EngineState>() {
                                if payload.message.starts_with("plugin editor opened:") {
                                    let id = payload.message.strip_prefix("plugin editor opened:").unwrap_or("").to_string();
                                    if !id.is_empty() {
                                        if let Ok(mut guard) = state.open_editors.lock() {
                                            guard.insert(id);
                                        }
                                    }
                                } else if payload.message.starts_with("plugin editor closed:") {
                                    let node_id = payload.message.strip_prefix("plugin editor closed:").unwrap_or("").to_string();
                                    if !node_id.is_empty() {
                                        if let Ok(mut guard) = state.open_editors.lock() {
                                            guard.remove(&node_id);
                                        }
                                        // The C++ child is detached + destroyed; safe
                                        // to tear down the Tauri window. destroy()
                                        // bypasses CloseRequested (intercepted in lib.rs
                                        // to enqueue the C++ close), avoiding a loop.
                                        let label = format!("editor-{node_id}");
                                        if let Some(editor_win) = app.get_window(&label) {
                                            let _ = editor_win.destroy();
                                        }
                                    }
                                }
                            }
                        }
                        let _ = app.emit("engine-event", payload);
                    }
                }
            }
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
    });

    EventPumpHandle {
        shutdown,
        join_handle: std::sync::Mutex::new(Some(join_handle)),
    }
}
