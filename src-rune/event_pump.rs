//! Rune adapter for the event pump in `src-core/event_pump.rs`.

#[path = "../src-core/event_pump.rs"]
mod shared;

pub use shared::{EventPumpHandle, PluginMeterBatch};

use crate::state::{EngineEventPayload, EngineState, MainWindowActivityState};
use serde_json::{Map, Value};
use shared::{PumpHost, PumpPayload};
use std::sync::{Arc, Weak};

struct RuneHost<F> {
    state: Weak<EngineState>,
    backgrounded: Arc<MainWindowActivityState>,
    emit: F,
}

impl<F> PumpHost for RuneHost<F>
where
    F: Fn(&'static str, Value) + Send + Sync + 'static,
{
    fn with_state<R>(&self, f: impl FnOnce(&EngineState) -> R) -> Option<R> {
        let state = self.state.upgrade()?;
        Some(f(&state))
    }

    fn is_backgrounded(&self) -> bool {
        self.backgrounded.is_backgrounded()
    }

    fn emit(&self, channel: &'static str, payload: PumpPayload) {
        (self.emit)(channel, into_value(payload));
    }
}

/// Produces the same JSON the Tauri frontend receives. Engine messages can be
/// megabytes long (parameter catalogs), so they are moved rather than run
/// through the serializer, which would copy them.
fn into_value(payload: PumpPayload) -> Value {
    let converted = match payload {
        PumpPayload::Engine(EngineEventPayload {
            kind,
            code,
            message,
        }) => {
            let mut event = Map::new();
            event.insert("kind".into(), kind.into());
            event.insert("code".into(), code.into());
            event.insert("message".into(), message.into());
            return Value::Object(event);
        }
        PumpPayload::Json(value) => return value,
        PumpPayload::DeviceCatalog(catalog) => serde_json::to_value(catalog),
        PumpPayload::DeviceCapabilities(capabilities) => serde_json::to_value(capabilities),
        PumpPayload::VoiceMeeter(observation) => serde_json::to_value(observation),
    };
    converted.expect("cached device types always serialize")
}

/// Spawns the background thread that drains the C++ engine and passes each
/// frontend event to `emit` as `(channel, payload)`.
///
/// `emit` runs on the pump thread. It should hand the event to the UI and
/// return: a call that waits for the UI thread delays every later event, and
/// stalls shutdown when that thread is the one shutting the pump down. It must
/// not own an `Arc<EngineState>`. The state owns the returned handle, so that
/// would be a cycle and the state could never drop; capture a `Weak` instead.
///
/// The pump stops when `EventPumpHandle::shutdown` is called or when the last
/// `Arc<EngineState>` is gone.
pub fn spawn_event_pump(
    state: Weak<EngineState>,
    backgrounded: Arc<MainWindowActivityState>,
    emit: impl Fn(&'static str, Value) + Send + Sync + 'static,
) -> EventPumpHandle {
    shared::spawn(RuneHost {
        state,
        backgrounded,
        emit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn engine_payloads_match_their_serialized_form() {
        let payload = EngineEventPayload {
            kind: 13,
            code: -2,
            message: r#"{"node_id":"a"}"#.into(),
        };
        let serialized = serde_json::to_value(&payload).expect("serializes");
        assert_eq!(into_value(PumpPayload::Engine(payload)), serialized);
    }

    #[test]
    fn dropping_the_last_state_reference_stops_the_pump() {
        let state = Arc::new(shared::tests::detached_state());
        let (alive, pump_exited) = mpsc::channel::<()>();
        let handle = spawn_event_pump(
            Arc::downgrade(&state),
            Arc::new(MainWindowActivityState::new(false)),
            // `emit` is dropped with the pump thread, which disconnects this.
            move |_, _| {
                let _ = alive.send(());
            },
        );
        *state.event_pump.lock().expect("lock") = Some(handle);
        let weak = Arc::downgrade(&state);

        // Whichever thread ends up running `EngineState::drop`, neither may
        // wait on the other or on itself.
        drop(state);

        assert_eq!(
            pump_exited.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(weak.upgrade().is_none());
    }
}
