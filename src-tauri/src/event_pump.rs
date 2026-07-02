use std::fs;
use std::thread;
use std::time::Duration;
use tauri::{Emitter, Manager};
use crate::bridge::ffi;
use crate::state::{EngineState, EngineEventPayload};
use crate::presets;

/// Background thread: drains the C++ engine event queue and forwards each event
/// to the frontend over the `"engine-event"` channel. Polls on a modest cadence
/// so it never busy-spins.
pub fn spawn_event_pump(app: tauri::AppHandle) {
    thread::spawn(move || loop {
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
                        let _ = app.emit("engine-event", payload);
                    }
                }
            }
        }

        // Poll faster when active, back off when idle.
        thread::sleep(if forwarded_any {
            Duration::from_millis(10)
        } else {
            Duration::from_millis(50)
        });
    });
}
