use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Windows-illegal filename characters. Display names may include these (e.g. `|`
/// as a plugin-initial delimiter); they are percent-encoded in the on-disk stem.
const WINDOWS_ILLEGAL: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// GitHub raw URL for the committed preset JSON Schema (editor `$schema` + docs).
pub const PRESET_SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/preset.schema.json";

/// Current persisted graph format. Older documents are migrated only in
/// memory until the user explicitly saves them.
pub const PRESET_SCHEMA_VERSION: u64 = 4;

/// Hard five-page model (mirrors `MAX_PARAM_PAGES` in the frontend): UI graph
/// fields can never persist page indexes >= 5.
pub const MAX_PARAM_PAGES: u64 = 5;

/// Defense-in-depth clamp for UI-owned parameter page fields being merged into
/// the engine-captured graph. Truncates `paramPages` to the first five entries
/// (preserving null auto entries and 6-slot grids), clamps `pageCount` to
/// 1..=5 when present, and `currentPage` to 0..=4.
fn clamp_param_page_fields(node: &mut serde_json::Value) {
    if let Some(pages) = node
        .get_mut("paramPages")
        .and_then(serde_json::Value::as_array_mut)
    {
        pages.truncate(MAX_PARAM_PAGES as usize);
    }
    if let Some(page_count) = node.get_mut("pageCount") {
        clamp_json_number(page_count, 1, MAX_PARAM_PAGES);
    }
    if let Some(current_page) = node.get_mut("currentPage") {
        clamp_json_number(current_page, 0, MAX_PARAM_PAGES - 1);
    }
}

fn clamp_json_number(value: &mut serde_json::Value, min: u64, max: u64) {
    if let Some(number) = value.as_i64() {
        *value = serde_json::json!(number.clamp(min as i64, max as i64));
    } else if let Some(number) = value.as_u64() {
        *value = serde_json::json!(number.clamp(min, max));
    }
}

/// Add the v3 audio discriminant to legacy v1/v2 connections without changing
/// the document's declared version. Callers that loaded a preset can therefore
/// use the migrated graph while leaving the source file byte-for-byte intact.
pub fn migrate_preset_graph(value: &mut serde_json::Value) -> Result<(), String> {
    let root = value
        .as_object_mut()
        .ok_or_else(|| "preset graph root must be an object".to_string())?;
    let version = match root.get("schema_version") {
        None => 1,
        Some(version) => version
            .as_u64()
            .ok_or_else(|| "preset schema_version must be an integer".to_string())?,
    };
    if version == 0 || version > PRESET_SCHEMA_VERSION {
        return Err(format!(
            "BIND_UNSUPPORTED_VERSION: unsupported preset schema_version {version}"
        ));
    }

    // Host-control bindings were introduced by v4. Older documents acquire
    // an empty in-memory authority but are never rewritten until explicit
    // Save/Save As. A v4 missing/wrong root remains untouched so it can be
    // reported as BIND_INVALID_ROOT without blocking the audio graph.
    if version <= 3 {
        root.entry("midi_control_bindings".to_string())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    }

    let connections = root
        .get_mut("connections")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| "preset graph connections must be an array".to_string())?;
    if version <= 2 {
        for connection in connections {
            let connection = connection
                .as_object_mut()
                .ok_or_else(|| "preset graph connections must be objects".to_string())?;
            connection
                .entry("kind".to_string())
                .or_insert_with(|| serde_json::Value::String("audio".to_string()));
        }
    }
    Ok(())
}

fn strip_runtime_node_fields(value: &mut serde_json::Value) {
    let Some(nodes) = value
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for node in nodes {
        if let Some(node) = node.as_object_mut() {
            // Capability is established again by the live plug-in instance. A
            // preset must never turn a stale observation into authority.
            node.remove("accepts_midi");
            node.remove("acceptsMidi");
        }
    }
}

/// Ensure the document carries the canonical `$schema` URL for editor validation.
pub fn inject_preset_schema(value: &mut serde_json::Value) {
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "$schema".to_string(),
            serde_json::Value::String(PRESET_SCHEMA_URL.to_string()),
        );
        obj.insert(
            "schema_version".to_string(),
            serde_json::Value::from(PRESET_SCHEMA_VERSION),
        );
    }
}

/// Pretty-print a preset graph JSON value with `$schema` injected.
pub fn format_preset_json(mut value: serde_json::Value) -> Result<String, String> {
    migrate_preset_graph(&mut value)?;
    if !value
        .get("midi_control_bindings")
        .is_some_and(serde_json::Value::is_array)
    {
        return Err(
            "BIND_INVALID_ROOT: midi_control_bindings must be an array before saving".to_string(),
        );
    }
    let connections = value
        .get("connections")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "preset graph connections must be an array".to_string())?;
    if connections.iter().any(|connection| {
        !matches!(
            connection.get("kind").and_then(serde_json::Value::as_str),
            Some("audio" | "midi")
        )
    }) {
        return Err("preset graph connections need an audio or MIDI kind".to_string());
    }
    strip_runtime_node_fields(&mut value);
    inject_preset_schema(&mut value);
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}

/// Validate a *display* preset name (what the user types / sees in the UI).
/// Path-unsafe characters are allowed here — they are encoded in [`preset_path`].
pub fn validate_preset_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("invalid preset name".into());
    }
    if trimmed.len() > 200 {
        return Err("preset name too long (max 200 characters)".into());
    }
    // Reject control chars and NUL; allow `|` and other display punctuation.
    if trimmed.chars().any(|c| c.is_control() || c == '\0') {
        return Err("invalid preset name".into());
    }
    // Block path traversal tokens even though we encode separators.
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err("invalid preset name".into());
    }
    Ok(())
}

/// Encode a display name into a Windows-safe file stem.
/// Only `%` and Windows-illegal filename chars are percent-encoded so existing
/// plain names (`test`) keep the same on-disk path.
pub fn encode_preset_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c == '%' || WINDOWS_ILLEGAL.contains(&c) {
            for b in c.encode_utf8(&mut [0; 4]).as_bytes() {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Reverse of [`encode_preset_filename`]. Leaves unencoded stems unchanged.
pub fn decode_preset_filename(stem: &str) -> String {
    let bytes = stem.as_bytes();
    let mut out = String::with_capacity(stem.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = bytes[i + 1];
            let h2 = bytes[i + 2];
            if let (Some(a), Some(b)) = (from_hex(h1), from_hex(h2)) {
                out.push(char::from(a << 4 | b));
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn preset_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{}.json", encode_preset_filename(name)))
}

#[allow(dead_code)]
pub fn vst3_node_count(graph_json: &str) -> Result<usize, String> {
    let graph: serde_json::Value = serde_json::from_str(graph_json).map_err(|e| e.to_string())?;
    Ok(graph
        .get("nodes")
        .and_then(|v| v.as_array())
        .map(|nodes| {
            nodes
                .iter()
                .filter(|node| node.get("type").and_then(|v| v.as_str()) == Some("plugin"))
                .count()
        })
        .unwrap_or_default())
}

/// True only when native capture and the authorized UI graph describe the
/// same audio processor slot. A matching id alone is insufficient: reusing an
/// id for another plug-in or channel profile must never transplant the prior
/// processor's opaque state into the replacement.
fn compatible_audio_node_identity(
    engine_node: &serde_json::Value,
    ui_node: &serde_json::Value,
) -> bool {
    let engine_kind = engine_node.get("type").and_then(serde_json::Value::as_str);
    let ui_kind = ui_node.get("type").and_then(serde_json::Value::as_str);
    engine_node.get("id") == ui_node.get("id")
        && engine_kind == ui_kind
        && matches!(ui_kind, Some("input" | "plugin" | "output"))
        && engine_node.get("num_inputs") == ui_node.get("num_inputs")
        && engine_node.get("num_outputs") == ui_node.get("num_outputs")
        && (ui_kind != Some("plugin") || engine_node.get("path") == ui_node.get("path"))
}

pub fn merge_ui_graph(
    engine_graph: &str,
    ui_graph: &str,
    unavailable_node_ids: &[String],
) -> Result<String, String> {
    let mut engine: serde_json::Value =
        serde_json::from_str(engine_graph).map_err(|e| e.to_string())?;
    let mut ui: serde_json::Value = serde_json::from_str(ui_graph).map_err(|e| e.to_string())?;
    migrate_preset_graph(&mut engine)?;
    migrate_preset_graph(&mut ui)?;

    let ui_nodes = ui
        .get("nodes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let engine_nodes = engine
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let unavailable_node_ids = unavailable_node_ids
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();

    if let Some(affinity) = ui.get("device_affinity").cloned() {
        engine["device_affinity"] = affinity;
    }
    if let Some(bindings) = ui.get("midi_control_bindings").cloned() {
        engine["midi_control_bindings"] = bindings;
    } else if let Some(engine) = engine.as_object_mut() {
        // Absence in a v4 UI document is itself authoritative invalid state;
        // do not let native/default data manufacture an empty valid root.
        engine.remove("midi_control_bindings");
    }

    // UI membership and identity are authoritative. Build the saved node list
    // from the authorized UI graph so an engine-only node cannot be resurrected
    // after deletion. The only native field overlaid is freshly captured
    // opaque plug-in state, and only for an exact compatible live identity.
    // Explicitly unavailable nodes retain the UI state verbatim because native
    // still represents an older committed instance with the same id/path.
    let mut merged_nodes = ui_nodes.clone();
    for ui_node in &mut merged_nodes {
        let id = ui_node
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if ui_node.get("type").and_then(serde_json::Value::as_str) == Some("plugin")
            && !unavailable_node_ids.contains(id)
        {
            if let Some(engine_node) = engine_nodes
                .iter()
                .find(|engine_node| compatible_audio_node_identity(engine_node, ui_node))
            {
                if let Some(state) = engine_node.get("state").and_then(serde_json::Value::as_str) {
                    ui_node["state"] = serde_json::Value::String(state.to_string());
                }
            }
        }
        clamp_param_page_fields(ui_node);
    }
    engine["nodes"] = serde_json::Value::Array(merged_nodes);

    // Connections are desired UI intent, not processor state. Keeping native
    // capture here creates a race with the frontend's debounced live apply: a
    // save can otherwise resurrect the previous route. The UI graph has
    // already crossed the complete authorization gate, so persist its typed
    // audio and MIDI topology as a unit.
    engine["connections"] = ui["connections"].clone();

    format_preset_json(engine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_injects_schema_url() {
        let engine = r#"{"nodes":[{"id":"asio-input","type":"input"}],"connections":[],"latency_samples":64}"#;
        let ui = r#"{"nodes":[{"id":"asio-input","type":"input","x":10,"y":20}],"connections":[]}"#;
        let out = merge_ui_graph(engine, ui, &[]).expect("merge");
        assert!(out.contains(PRESET_SCHEMA_URL));
        assert!(out.contains("\"$schema\""));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["nodes"][0]["x"], 10.0);
        assert_eq!(v["latency_samples"], 64);
        assert_eq!(v["schema_version"], PRESET_SCHEMA_VERSION);
    }

    #[test]
    fn merge_ui_graph_merges_plugin_label() {
        let engine = r#"{"nodes":[{"id":"plugin-1","type":"plugin","path":"C:/x/MyPlugin.vst3"}],"connections":[],"latency_samples":0}"#;
        let ui = r#"{"nodes":[{"id":"plugin-1","type":"plugin","path":"C:/x/MyPlugin.vst3","x":10,"y":20,"pluginLabel":"My Cool Plugin"}],"connections":[]}"#;
        let out = merge_ui_graph(engine, ui, &[]).expect("merge");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["nodes"][0]["pluginLabel"], "My Cool Plugin");
        assert_eq!(v["nodes"][0]["x"], 10.0);
        assert_eq!(v["nodes"][0]["path"], "C:/x/MyPlugin.vst3");
    }

    #[test]
    fn merge_ui_graph_merges_io_node_label() {
        let engine = r#"{"nodes":[{"id":"asio-input","type":"input","num_inputs":0,"num_outputs":2}],"connections":[],"latency_samples":64}"#;
        let ui = r#"{"nodes":[{"id":"asio-input","type":"input","num_inputs":0,"num_outputs":2,"x":10,"y":20,"label":"Main Interface In"}],"connections":[]}"#;
        let out = merge_ui_graph(engine, ui, &[]).expect("merge");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["nodes"][0]["label"], "Main Interface In");
        assert_eq!(v["nodes"][0]["x"], 10.0);
        assert_eq!(v["nodes"][0]["num_outputs"], 2);
        assert_eq!(v["latency_samples"], 64);
    }

    #[test]
    fn merge_ui_graph_persists_device_affinity() {
        let engine = r#"{"nodes":[],"connections":[]}"#;
        let ui = r#"{
            "device_affinity": {
                "backend": "asio",
                "juce_type_name": "ASIO",
                "input_endpoint_id": null,
                "output_endpoint_id": null,
                "container_id": null,
                "input_endpoint_name": "Multi I/O Test Device",
                "output_endpoint_name": "Multi I/O Test Device",
                "layout_fingerprint": "layout-a"
            },
            "nodes": [],
            "connections": []
        }"#;
        let out = merge_ui_graph(engine, ui, &[]).expect("merge");
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["schema_version"], PRESET_SCHEMA_VERSION);
        assert_eq!(value["device_affinity"]["layout_fingerprint"], "layout-a");
    }

    #[test]
    fn format_preset_json_injects_schema() {
        let v = serde_json::json!({
            "nodes": [],
            "connections": []
        });
        let out = format_preset_json(v).unwrap();
        assert!(out.contains(PRESET_SCHEMA_URL));
    }

    #[test]
    fn legacy_connections_and_bindings_migrate_in_memory_and_save_as_v4() {
        let mut legacy = serde_json::json!({
            "schema_version": 2,
            "nodes": [],
            "connections": [{
                "source": "in",
                "source_channel": 0,
                "target": "out",
                "target_channel": 0
            }]
        });
        migrate_preset_graph(&mut legacy).expect("migrate");
        assert_eq!(legacy["schema_version"], 2);
        assert_eq!(legacy["connections"][0]["kind"], "audio");
        assert_eq!(legacy["midi_control_bindings"], serde_json::json!([]));

        let saved: serde_json::Value =
            serde_json::from_str(&format_preset_json(legacy).expect("format")).unwrap();
        assert_eq!(saved["schema_version"], PRESET_SCHEMA_VERSION);
        assert_eq!(saved["connections"][0]["kind"], "audio");
    }

    #[test]
    fn v4_binding_root_is_required_by_validation_but_migration_preserves_invalid_state() {
        let mut missing = serde_json::json!({
            "schema_version": 4,
            "nodes": [],
            "connections": []
        });
        migrate_preset_graph(&mut missing).expect("audio migration remains usable");
        assert!(missing.get("midi_control_bindings").is_none());

        let mut wrong = serde_json::json!({
            "schema_version": 4,
            "nodes": [],
            "connections": [],
            "midi_control_bindings": {}
        });
        migrate_preset_graph(&mut wrong).expect("wrong binding root remains inert");
        assert!(wrong["midi_control_bindings"].is_object());

        let mut future = serde_json::json!({
            "schema_version": 5,
            "nodes": [],
            "connections": [],
            "midi_control_bindings": []
        });
        assert!(migrate_preset_graph(&mut future)
            .unwrap_err()
            .contains("BIND_UNSUPPORTED_VERSION"));
    }

    #[test]
    fn merge_uses_raw_ui_binding_authority() {
        let engine = r#"{"nodes":[],"connections":[],"midi_control_bindings":[{"id":"native"}]}"#;
        let ui = r#"{"schema_version":4,"nodes":[],"connections":[],"midi_control_bindings":[{"id":"ui-invalid"}]}"#;
        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(engine, ui, &[]).expect("merge")).unwrap();
        assert_eq!(merged["midi_control_bindings"][0]["id"], "ui-invalid");
        assert_eq!(merged["schema_version"], 4);
    }

    #[test]
    fn in_memory_migration_does_not_rewrite_the_source_file() {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("legacy.json");
        let original = r#"{"schema_version":2,"nodes":[],"connections":[{"source":"in","source_channel":0,"target":"out","target_channel":0}]}"#;
        std::fs::write(&path, original).expect("write fixture");

        let mut loaded: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        migrate_preset_graph(&mut loaded).expect("migrate");

        assert_eq!(loaded["connections"][0]["kind"], "audio");
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn v3_connections_do_not_gain_a_missing_discriminant() {
        let mut graph = serde_json::json!({
            "schema_version": 3,
            "nodes": [],
            "connections": [{"source":"in","target":"out"}]
        });
        migrate_preset_graph(&mut graph).expect("migration itself is version-aware");
        assert!(graph["connections"][0].get("kind").is_none());
        assert!(format_preset_json(graph).is_err());
    }

    #[test]
    fn merge_clamps_param_pages_page_count_and_current_page() {
        let engine = r#"{"nodes":[{"id":"plugin-1","type":"plugin"}],"connections":[]}"#;
        let pages: Vec<serde_json::Value> = (0..7)
            .map(|page| serde_json::json!([page * 10 + 1, -1, -1, -1, -1, -1]))
            .collect();
        let ui = serde_json::json!({
            "nodes": [{
                "id": "plugin-1",
                "type": "plugin",
                "paramPages": pages,
                "pageCount": 22,
                "currentPage": 9
            }],
            "connections": []
        })
        .to_string();

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(engine, &ui, &[]).expect("merge")).unwrap();
        let node = &merged["nodes"][0];
        let merged_pages = node["paramPages"].as_array().unwrap();
        assert_eq!(merged_pages.len(), MAX_PARAM_PAGES as usize);
        assert_eq!(merged_pages[0], serde_json::json!([1, -1, -1, -1, -1, -1]));
        assert_eq!(merged_pages[4], serde_json::json!([41, -1, -1, -1, -1, -1]));
        assert_eq!(node["pageCount"], 5);
        assert_eq!(node["currentPage"], 4);
    }

    #[test]
    fn merge_preserves_null_pages_and_six_slot_grids_within_the_cap() {
        let engine = r#"{"nodes":[{"id":"plugin-1","type":"plugin"}],"connections":[]}"#;
        let ui = serde_json::json!({
            "nodes": [{
                "id": "plugin-1",
                "type": "plugin",
                "paramPages": [null, [101, 202, -1, -1, -1, -1]],
                "pageCount": 2,
                "currentPage": 1
            }],
            "connections": []
        })
        .to_string();

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(engine, &ui, &[]).expect("merge")).unwrap();
        let node = &merged["nodes"][0];
        assert!(node["paramPages"][0].is_null());
        assert_eq!(
            node["paramPages"][1],
            serde_json::json!([101, 202, -1, -1, -1, -1])
        );
        assert_eq!(node["pageCount"], 2);
        assert_eq!(node["currentPage"], 1);
    }

    #[test]
    fn merge_clamps_out_of_range_page_counts() {
        let engine = r#"{"nodes":[{"id":"plugin-1","type":"plugin"}],"connections":[]}"#;
        let ui = serde_json::json!({
            "nodes": [{
                "id": "plugin-1",
                "type": "plugin",
                "pageCount": 0,
                "currentPage": 0
            }],
            "connections": []
        })
        .to_string();

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(engine, &ui, &[]).expect("merge")).unwrap();
        assert_eq!(merged["nodes"][0]["pageCount"], 1);
        assert_eq!(merged["nodes"][0]["currentPage"], 0);
    }

    #[test]
    fn merge_preserves_midi_intent_and_native_plugin_state() {
        let engine = serde_json::json!({
            "nodes": [{
                "id": "plugin-1", "type": "plugin", "path": "C:/Real.vst3",
                "num_inputs": 2, "num_outputs": 2,
                "state": "native-state", "accepts_midi": true
            }],
            "connections": []
        })
        .to_string();
        let ui = serde_json::json!({
            "nodes": [
                {
                    "id": "midi-1", "type": "midi_input", "x": 12, "y": 34,
                    "label": "Keys", "midi_binding": {
                        "identifier": "stable-id", "name": "Controller", "protocol": "midi1"
                    }
                },
                {
                    "id": "plugin-1", "type": "plugin", "path": "C:/Real.vst3",
                    "num_inputs": 2, "num_outputs": 2,
                    "state": "ui-state", "x": 90, "y": 91
                }
            ],
            "connections": [{
                "kind": "midi", "source": "midi-1", "target": "plugin-1",
                "filter": {"channels": [1, 16]}
            }]
        })
        .to_string();

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(&engine, &ui, &[]).expect("merge")).unwrap();
        let plugin = merged["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "plugin-1")
            .unwrap();
        let midi = merged["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "midi-1")
            .unwrap();
        assert_eq!(plugin["path"], "C:/Real.vst3");
        assert_eq!(plugin["state"], "native-state");
        assert_eq!(plugin["x"], 90);
        assert!(plugin.get("accepts_midi").is_none());
        assert_eq!(midi["x"], 12);
        assert_eq!(midi["label"], "Keys");
        assert_eq!(midi["midi_binding"]["identifier"], "stable-id");
        assert_eq!(merged["connections"][0]["kind"], "midi");
        assert_eq!(
            merged["connections"][0]["filter"]["channels"],
            serde_json::json!([1, 16])
        );
    }

    #[test]
    fn merge_preserves_ui_only_failed_plugin_and_its_audio_topology() {
        let engine = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [
                {"kind":"audio","source":"in","source_channel":0,
                 "target":"out","target_channel":0}
            ],
            "latency_samples": 0
        })
        .to_string();
        let ui = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"failed","type":"plugin","path":"C:/Unsafe.vst3",
                 "state":"saved-state","num_inputs":2,"num_outputs":2,"x":300,"y":100},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [
                {"kind":"audio","source":"in","source_channel":0,
                 "target":"failed","target_channel":0},
                {"kind":"audio","source":"failed","source_channel":0,
                 "target":"out","target_channel":0}
            ]
        })
        .to_string();

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(&engine, &ui, &[]).expect("merge")).unwrap();
        let nodes = merged["nodes"].as_array().unwrap();
        let failed = nodes
            .iter()
            .find(|node| node["id"] == "failed")
            .expect("failed node retained");
        assert_eq!(failed["path"], "C:/Unsafe.vst3");
        assert_eq!(failed["state"], "saved-state");
        assert_eq!(failed["x"], 300);
        assert_eq!(merged["connections"].as_array().unwrap().len(), 2);
        assert!(merged["connections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|connection| connection["target"] != "out" || connection["source"] == "failed"));
    }

    #[test]
    fn merge_same_id_changed_path_keeps_ui_state_and_audio_topology() {
        let engine = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"slot","type":"plugin","path":"C:/Old.vst3",
                 "state":"old-native-state","num_inputs":2,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [{"kind":"audio","source":"in","source_channel":0,
                              "target":"out","target_channel":0}]
        })
        .to_string();
        let ui = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"slot","type":"plugin","path":"C:/Replacement.vst3",
                 "state":"replacement-ui-state","num_inputs":2,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [
                {"kind":"audio","source":"in","source_channel":0,
                 "target":"slot","target_channel":0},
                {"kind":"audio","source":"slot","source_channel":0,
                 "target":"out","target_channel":0}
            ]
        })
        .to_string();

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(&engine, &ui, &[]).expect("merge")).unwrap();
        let slot = merged["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "slot")
            .unwrap();
        assert_eq!(slot["path"], "C:/Replacement.vst3");
        assert_eq!(slot["state"], "replacement-ui-state");
        assert_eq!(merged["connections"].as_array().unwrap().len(), 2);
        assert!(merged["connections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|connection| connection["target"] == "slot"));
    }

    #[test]
    fn merge_same_identity_unavailable_keeps_ui_state_and_audio_topology() {
        let engine = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"slot","type":"plugin","path":"C:/Unsafe.vst3",
                 "state":"old-native-state","num_inputs":2,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [{"kind":"audio","source":"in","source_channel":0,
                              "target":"out","target_channel":0}]
        })
        .to_string();
        let ui = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"slot","type":"plugin","path":"C:/Unsafe.vst3",
                 "state":"desired-ui-state","num_inputs":2,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [
                {"kind":"audio","source":"in","source_channel":0,
                 "target":"slot","target_channel":0},
                {"kind":"audio","source":"slot","source_channel":0,
                 "target":"out","target_channel":0}
            ]
        })
        .to_string();
        let unavailable = vec!["slot".to_string()];

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(&engine, &ui, &unavailable).expect("merge"))
                .unwrap();
        let slot = merged["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "slot")
            .unwrap();
        assert_eq!(slot["state"], "desired-ui-state");
        assert_eq!(merged["connections"].as_array().unwrap().len(), 2);
        assert!(merged["connections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|connection| connection["target"] == "slot"));
    }

    #[test]
    fn merge_drops_engine_only_stale_node() {
        let engine = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"stale","type":"plugin","path":"C:/Stale.vst3",
                 "state":"native-state","num_inputs":2,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [
                {"kind":"audio","source":"in","source_channel":0,
                 "target":"stale","target_channel":0},
                {"kind":"audio","source":"stale","source_channel":0,
                 "target":"out","target_channel":0}
            ]
        })
        .to_string();
        let ui = serde_json::json!({
            "nodes": [
                {"id":"in","type":"input","num_inputs":0,"num_outputs":2},
                {"id":"out","type":"output","num_inputs":2,"num_outputs":0}
            ],
            "connections": [{"kind":"audio","source":"in","source_channel":0,
                              "target":"out","target_channel":0}]
        })
        .to_string();

        let merged: serde_json::Value =
            serde_json::from_str(&merge_ui_graph(&engine, &ui, &[]).expect("merge")).unwrap();
        assert!(merged["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|node| node["id"] != "stale"));
        assert_eq!(merged["connections"].as_array().unwrap().len(), 1);
        assert_eq!(merged["connections"][0]["source"], "in");
        assert_eq!(merged["connections"][0]["target"], "out");
    }
}
