use std::path::{Path, PathBuf};

/// Windows-illegal filename characters. Display names may include these (e.g. `|`
/// as a plugin-initial delimiter); they are percent-encoded in the on-disk stem.
const WINDOWS_ILLEGAL: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// GitHub raw URL for the committed preset JSON Schema (editor `$schema` + docs).
pub const PRESET_SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/preset.schema.json";

/// Current persisted graph format. Older documents are migrated only in
/// memory until the user explicitly saves them.
pub const PRESET_SCHEMA_VERSION: u64 = 3;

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
        return Err(format!("unsupported preset schema_version {version}"));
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

pub fn merge_ui_graph(engine_graph: &str, ui_graph: &str) -> Result<String, String> {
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

    if let Some(affinity) = ui.get("device_affinity").cloned() {
        engine["device_affinity"] = affinity;
    }

    if let Some(nodes) = engine.get_mut("nodes").and_then(|v| v.as_array_mut()) {
        for node in nodes.iter_mut() {
            let id = node.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            if let Some(ui_node) = ui_nodes
                .iter()
                .find(|candidate| candidate.get("id").and_then(|v| v.as_str()) == Some(id))
            {
                if let Some(x) = ui_node.get("x").cloned() {
                    node["x"] = x;
                }
                if let Some(y) = ui_node.get("y").cloned() {
                    node["y"] = y;
                }
                if let Some(port_type) = ui_node.get("portType").cloned() {
                    node["portType"] = port_type;
                }
                if let Some(selected_channels) = ui_node.get("selectedChannels").cloned() {
                    node["selectedChannels"] = selected_channels;
                }
                if let Some(device_binding) = ui_node.get("device_binding").cloned() {
                    node["device_binding"] = device_binding;
                }
                if let Some(param_pages) = ui_node.get("paramPages").cloned() {
                    node["paramPages"] = param_pages;
                }
                if let Some(param_grid) = ui_node.get("paramGrid").cloned() {
                    node["paramGrid"] = param_grid;
                }
                if let Some(page_count) = ui_node.get("pageCount").cloned() {
                    node["pageCount"] = page_count;
                }
                if let Some(plugin_label) = ui_node.get("pluginLabel").cloned() {
                    node["pluginLabel"] = plugin_label;
                }
                if let Some(label) = ui_node.get("label").cloned() {
                    node["label"] = label;
                }
                if node.get("type").and_then(|v| v.as_str()) == Some("midi_input") {
                    if let Some(midi_binding) = ui_node.get("midi_binding").cloned() {
                        node["midi_binding"] = midi_binding;
                    }
                }
                if let Some(current_page) = ui_node.get("currentPage").cloned() {
                    node["currentPage"] = current_page;
                }
                if let Some(collapsed) = ui_node.get("collapsed").cloned() {
                    node["collapsed"] = collapsed;
                }
                if let Some(configure_mode) = ui_node.get("configureMode").cloned() {
                    node["configureMode"] = configure_mode;
                }
            }
            // Hard five-page model applied to every merged node (UI-sourced or
            // stale engine-captured fields alike).
            clamp_param_page_fields(node);
        }

        // Native capture may omit MIDI source nodes because their binding and
        // layout are UI/preset state. Retain those nodes verbatim unless native
        // already returned the same id.
        let engine_ids = nodes
            .iter()
            .filter_map(|node| node.get("id").and_then(|value| value.as_str()))
            .map(str::to_owned)
            .collect::<std::collections::HashSet<_>>();
        nodes.extend(
            ui_nodes
                .iter()
                .filter(|node| {
                    node.get("type").and_then(|value| value.as_str()) == Some("midi_input")
                })
                .filter(|node| {
                    node.get("id")
                        .and_then(|value| value.as_str())
                        .is_some_and(|id| !engine_ids.contains(id))
                })
                .cloned(),
        );
    }

    // Engine capture remains authoritative for audio topology. MIDI routes are
    // UI-owned persisted intent, so replace the captured MIDI subset with the
    // current typed UI routes (including filters).
    let ui_midi_connections = ui
        .get("connections")
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter(|connection| {
            connection.get("kind").and_then(|value| value.as_str()) == Some("midi")
        })
        .cloned()
        .collect::<Vec<_>>();
    if let Some(connections) = engine
        .get_mut("connections")
        .and_then(serde_json::Value::as_array_mut)
    {
        connections.retain(|connection| {
            connection.get("kind").and_then(|value| value.as_str()) != Some("midi")
        });
        connections.extend(ui_midi_connections);
    }

    format_preset_json(engine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_injects_schema_url() {
        let engine = r#"{"nodes":[{"id":"asio-input","type":"input"}],"connections":[],"latency_samples":64}"#;
        let ui = r#"{"nodes":[{"id":"asio-input","type":"input","x":10,"y":20}],"connections":[]}"#;
        let out = merge_ui_graph(engine, ui).expect("merge");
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
        let ui = r#"{"nodes":[{"id":"plugin-1","type":"plugin","x":10,"y":20,"pluginLabel":"My Cool Plugin"}],"connections":[]}"#;
        let out = merge_ui_graph(engine, ui).expect("merge");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["nodes"][0]["pluginLabel"], "My Cool Plugin");
        assert_eq!(v["nodes"][0]["x"], 10.0);
        assert_eq!(v["nodes"][0]["path"], "C:/x/MyPlugin.vst3");
    }

    #[test]
    fn merge_ui_graph_merges_io_node_label() {
        let engine = r#"{"nodes":[{"id":"asio-input","type":"input","num_inputs":0,"num_outputs":2}],"connections":[],"latency_samples":64}"#;
        let ui = r#"{"nodes":[{"id":"asio-input","type":"input","x":10,"y":20,"label":"Main Interface In"}],"connections":[]}"#;
        let out = merge_ui_graph(engine, ui).expect("merge");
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
        let out = merge_ui_graph(engine, ui).expect("merge");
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
    fn legacy_connections_migrate_in_memory_and_save_as_v3() {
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

        let saved: serde_json::Value =
            serde_json::from_str(&format_preset_json(legacy).expect("format")).unwrap();
        assert_eq!(saved["schema_version"], PRESET_SCHEMA_VERSION);
        assert_eq!(saved["connections"][0]["kind"], "audio");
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
            serde_json::from_str(&merge_ui_graph(engine, &ui).expect("merge")).unwrap();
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
            serde_json::from_str(&merge_ui_graph(engine, &ui).expect("merge")).unwrap();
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
            serde_json::from_str(&merge_ui_graph(engine, &ui).expect("merge")).unwrap();
        assert_eq!(merged["nodes"][0]["pageCount"], 1);
        assert_eq!(merged["nodes"][0]["currentPage"], 0);
    }

    #[test]
    fn merge_preserves_midi_intent_and_native_plugin_state() {
        let engine = serde_json::json!({
            "nodes": [{
                "id": "plugin-1", "type": "plugin", "path": "C:/Real.vst3",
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
                    "id": "plugin-1", "type": "plugin", "path": "C:/Fake.vst3",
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
            serde_json::from_str(&merge_ui_graph(&engine, &ui).expect("merge")).unwrap();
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
}
