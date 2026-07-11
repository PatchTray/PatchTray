use crate::bridge::ffi;
use crate::state::EngineState;
use std::pin::Pin;
use std::sync::mpsc;
use std::time::Duration;
use tauri::Manager;

const MAIN_THREAD_DESTRUCTION_TIMEOUT: Duration = Duration::from_secs(15);

fn stop_event_pump(state: &EngineState) -> Result<bool, String> {
    // Take under the mutex, then release it before joining. The pump may be
    // finishing a final iteration that needs access to managed state.
    let handle = state
        .event_pump
        .lock()
        .map_err(|error| error.to_string())?
        .take();
    if let Some(handle) = handle {
        handle.shutdown();
        Ok(true)
    } else {
        Ok(false)
    }
}

fn stop_engine_without_mutex(state: &EngineState) -> Result<bool, String> {
    // SAFETY: shutdown is authoritative before this function runs, every Rust
    // engine entrypoint rechecks that gate under `engine`, and the event pump
    // has already been joined. The pointer remains owned by the UniquePtr in
    // EngineState and is neither moved nor destroyed until engine_stop returns.
    let engine_pointer = {
        let mut guard = state.engine.lock().map_err(|error| error.to_string())?;
        let Some(engine) = guard.as_mut() else {
            return Ok(false);
        };
        unsafe { Pin::get_unchecked_mut(engine) as *mut ffi::AudioEngine }
    };

    unsafe {
        ffi::engine_stop(Pin::new_unchecked(&mut *engine_pointer));
    }
    Ok(true)
}

fn destroy_engine_on_current_thread(state: &EngineState) -> Result<bool, String> {
    let engine = {
        let mut guard = state.engine.lock().map_err(|error| error.to_string())?;
        std::mem::replace(&mut *guard, cxx::UniquePtr::null())
    };
    let had_engine = !engine.is_null();
    // This local must be dropped on the caller's thread. For updater teardown,
    // the caller is the Tauri/JUCE main thread closure below.
    drop(engine);
    Ok(had_engine)
}

/// Deterministic updater teardown. This must only be called from a background
/// worker because it dispatches engine destruction to, and waits on, the main
/// Tauri/JUCE thread.
pub fn shutdown_for_update(app: &tauri::AppHandle) -> Result<(), String> {
    let state = app
        .try_state::<EngineState>()
        .ok_or("engine state is unavailable")?;
    if !state.lifecycle.begin_shutdown() {
        return Err("application shutdown has already begun".into());
    }

    if !stop_event_pump(&state)? {
        return Err("engine event pump was unavailable during update teardown".into());
    }
    if !stop_engine_without_mutex(&state)? {
        return Err("audio engine was unavailable during update teardown".into());
    }

    // No C++ pointer crosses threads: the closure reacquires managed state,
    // takes the UniquePtr, and destroys it entirely on the main thread.
    let main_app = app.clone();
    let (completed_tx, completed_rx) = mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let result = main_app
            .try_state::<EngineState>()
            .ok_or_else(|| "engine state disappeared before destruction".to_string())
            .and_then(|state| destroy_engine_on_current_thread(&state))
            .and_then(|destroyed| {
                if destroyed {
                    Ok(())
                } else {
                    Err("audio engine was already destroyed".into())
                }
            });
        let _ = completed_tx.send(result);
    })
    .map_err(|error| format!("failed to dispatch engine destruction: {error}"))?;

    completed_rx
        .recv_timeout(MAIN_THREAD_DESTRUCTION_TIMEOUT)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => {
                "timed out waiting for main-thread engine destruction".to_string()
            }
            mpsc::RecvTimeoutError::Disconnected => {
                "main-thread engine destruction was interrupted".to_string()
            }
        })??;
    Ok(())
}

/// Exit-path cleanup runs on the Tauri main thread, so it must never dispatch
/// back to that thread and synchronously wait. Every operation tolerates the
/// updater having already taken the corresponding resource.
pub fn shutdown_on_main_thread(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<EngineState>() else {
        return;
    };
    state.lifecycle.begin_shutdown();
    let _ = stop_event_pump(&state);
    let _ = stop_engine_without_mutex(&state);
    let _ = destroy_engine_on_current_thread(&state);
}
