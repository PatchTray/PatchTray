//! Tauri adapters for the framework-independent MIDI commands.
use crate::{
    midi_control::{self, BindingApplyResult},
    state::EngineState,
};
use serde_json::Value;

#[tauri::command]
pub fn set_midi_control_bindings(
    bindings: Value,
    graph: Value,
    state: tauri::State<'_, EngineState>,
) -> Result<BindingApplyResult, String> {
    midi_control::set_midi_control_bindings(bindings, graph, state.inner())
}

#[tauri::command]
pub fn start_midi_learn(
    source_identifiers: Option<Vec<String>>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    midi_control::start_midi_learn(source_identifiers, state.inner())
}

#[tauri::command]
pub fn cancel_midi_learn(token: u64, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    midi_control::cancel_midi_learn(token, state.inner())
}

#[tauri::command]
pub fn retry_midi_learn(token: u64, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    midi_control::retry_midi_learn(token, state.inner())
}

#[tauri::command]
pub fn set_node_runtime_control(
    node_id: String,
    action: String,
    value: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    midi_control::set_node_runtime_control(node_id, action, value, state.inner())
}
