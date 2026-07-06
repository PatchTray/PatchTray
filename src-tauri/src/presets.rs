use std::path::{Path, PathBuf};

pub fn validate_preset_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err("invalid preset name".into());
    }
    Ok(())
}

pub fn preset_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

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
    let mut engine: serde_json::Value = serde_json::from_str(engine_graph).map_err(|e| e.to_string())?;
    let ui: serde_json::Value = serde_json::from_str(ui_graph).map_err(|e| e.to_string())?;

    let ui_nodes = ui
        .get("nodes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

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
                if let Some(param_grid) = ui_node.get("paramGrid").cloned() {
                    node["paramGrid"] = param_grid;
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

    serde_json::to_string_pretty(&engine).map_err(|e| e.to_string())
}
