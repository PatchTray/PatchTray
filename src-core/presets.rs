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

#[cfg(test)]
mod tests {
    use super::*;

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
}
