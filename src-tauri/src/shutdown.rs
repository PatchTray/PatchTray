use crate::bridge::ffi;
use crate::state::EngineState;
use std::pin::Pin;
use tauri::Manager;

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
    // C++ joins its own JUCE thread after destroying every native owner there.
    drop(engine);
    Ok(had_engine)
}

/// Deterministic updater teardown. This must only be called from a background
/// worker because it waits for the dedicated JUCE thread to finish teardown.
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

    if !destroy_engine_on_current_thread(&state)? {
        return Err("audio engine was already destroyed".into());
    }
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
