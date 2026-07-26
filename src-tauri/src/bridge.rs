//! Rust <-> C++ FFI bridge for the PatchTray audio engine.
//!
//! This module defines the `cxx` bridge: shared POD structs that cross the
//! boundary by value, the opaque C++ `AudioEngine` type, and the free
//! functions that wrap its methods. No C++ exception may unwind across this
//! boundary; the C++ side catches at the edge and reports failures as events.

#[cxx::bridge(namespace = "patchtray")]
pub mod ffi {
    /// A coarse-grained command from Rust to the C++ engine. `kind` is a
    /// discriminant understood by the control thread; `payload` carries any
    /// string argument (e.g. a gain value).
    ///
    /// `max_plugin_nodes` carries the entitlement decision for `SET_GRAPH`: it
    /// is the maximum number of plug-in nodes the authorized graph may contain,
    /// and the control thread validates it again before instantiating anything.
    /// Every other command kind leaves it zero. Zero is fail-closed — it permits
    /// no plug-in nodes at all — so a graph path that forgets to authorize
    /// breaks loudly instead of silently granting Pro.
    #[derive(Clone, Debug)]
    struct EngineCommand {
        kind: u32,
        id: u64,
        payload: String,
        max_plugin_nodes: u32,
    }

    /// An event published by the C++ engine back to Rust. `kind` selects the
    /// category (status/ack/telemetry/window/error), `code` is an optional
    /// numeric detail, and `message` is a human-readable description.
    #[derive(Clone, Debug)]
    struct EngineEvent {
        kind: u32,
        code: i32,
        message: String,
    }

    unsafe extern "C++" {
        include!("AudioEngine.h");

        /// Opaque handle to the C++ engine instance.
        type AudioEngine;

        /// Constructs a new (stopped) engine.
        #[cxx_name = "new_audio_engine"]
        fn new_audio_engine() -> UniquePtr<AudioEngine>;

        /// Starts the control + simulated-audio threads. Returns false if the
        /// engine was already running.
        #[cxx_name = "engine_start"]
        fn engine_start(engine: Pin<&mut AudioEngine>) -> bool;

        /// Stops the engine threads and joins them.
        #[cxx_name = "engine_stop"]
        fn engine_stop(engine: Pin<&mut AudioEngine>);

        /// Enqueues a command for the control thread to drain. Returns false
        /// when the native queue rejects the command.
        #[cxx_name = "engine_send_command"]
        fn engine_send_command(engine: Pin<&mut AudioEngine>, cmd: EngineCommand) -> bool;

        /// Pops the next pending event into `out`. Returns false if none.
        #[cxx_name = "engine_poll_event"]
        fn engine_poll_event(engine: Pin<&mut AudioEngine>, out: &mut EngineEvent) -> bool;

        /// Whether the engine threads are currently running.
        #[cxx_name = "engine_is_running"]
        fn engine_is_running(engine: &AudioEngine) -> bool;
    }
}

// Bypasses the cxx bridge for resize_editor to avoid type mismatch with CMake-compiled headers, using plain extern "C".
#[cfg(windows)]
extern "C" {
    pub fn patchtray_resize_editor(
        engine: *mut ffi::AudioEngine,
        node_id: *const u8,
        node_id_len: usize,
        width: i32,
        height: i32,
        strip_height_physical: i32,
    );
}
