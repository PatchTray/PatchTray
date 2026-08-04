use std::path::{Path, PathBuf};

/// Windows-illegal filename characters. Display names may include these (e.g. `|`
/// as a plugin-initial delimiter); they are percent-encoded in the on-disk stem.
const WINDOWS_ILLEGAL: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// GitHub raw URL for the committed preset JSON Schema (editor `$schema` + docs).
pub const PRESET_SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/preset.schema.json";

/// Ensure the document carries the canonical `$schema` URL for editor validation.
pub fn inject_preset_schema(value: &mut serde_json::Value) {
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "$schema".to_string(),
            serde_json::Value::String(PRESET_SCHEMA_URL.to_string()),
        );
        obj.insert("schema_version".to_string(), serde_json::Value::from(2));
    }
}

/// Pretty-print a preset graph JSON value with `$schema` injected.
pub fn format_preset_json(mut value: serde_json::Value) -> Result<String, String> {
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
    let ui: serde_json::Value = serde_json::from_str(ui_graph).map_err(|e| e.to_string())?;

    let ui_nodes = ui
        .get("nodes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if let Some(affinity) = ui.get("device_affinity").cloned() {
        engine["device_affinity"] = affinity;
    }

    if let Some(nodes) = engine.get_mut("nodes").and_then(|v| v.as_array_mut()) {
        for node in nodes {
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
        }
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
        assert_eq!(value["schema_version"], 2);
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
}
