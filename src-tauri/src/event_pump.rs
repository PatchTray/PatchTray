//! Tauri adapter for the event pump in `src-core/event_pump.rs`.

#[path = "../../src-core/event_pump.rs"]
mod shared;

pub use shared::EventPumpHandle;

use crate::state::{EngineState, MainWindowActivityState};
use shared::{PumpHost, PumpPayload};
use tauri::{Emitter, Manager};

struct TauriHost(tauri::AppHandle);

impl PumpHost for TauriHost {
    fn with_state<R>(&self, f: impl FnOnce(&EngineState) -> R) -> Option<R> {
        self.0
            .try_state::<EngineState>()
            .map(|state| f(state.inner()))
    }

    fn is_backgrounded(&self) -> bool {
        self.0
            .try_state::<MainWindowActivityState>()
            .is_some_and(|state| state.is_backgrounded())
    }

    fn emit(&self, channel: &'static str, payload: PumpPayload) {
        let _ = self.0.emit_to("main", channel, payload);
    }
}

/// Spawns a background thread to drain the C++ engine events and emit them to
/// the frontend. `EngineState` must already be managed by `app`.
pub fn spawn_event_pump(app: tauri::AppHandle) -> EventPumpHandle {
    shared::spawn(TauriHost(app))
}
