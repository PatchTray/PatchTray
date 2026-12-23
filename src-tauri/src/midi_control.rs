use crate::state::{self, cmd_kind, EngineState, MidiInputCatalogCache};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const MAX_BINDINGS: usize = 128;
pub const MAX_CONTROL_SOURCES: usize = 32;
const MAX_BINDING_ID_BYTES: usize = 64;
const MAX_DEVICE_IDENTIFIER_BYTES: usize = 1024;
const MAX_DEVICE_NAME_BYTES: usize = 256;
const MAX_NODE_ID_BYTES: usize = 128;

pub mod codes {
    pub const INVALID_ROOT: &str = "BIND_INVALID_ROOT";
    pub const INVALID_RECORD: &str = "BIND_INVALID_RECORD";
    pub const LIMIT_REACHED: &str = "BIND_LIMIT_REACHED";
    pub const DUPLICATE_SOURCE: &str = "BIND_DUPLICATE_SOURCE";
    pub const DUPLICATE_TARGET: &str = "BIND_DUPLICATE_TARGET";
    pub const UNKNOWN_NODE: &str = "BIND_UNKNOWN_NODE";
    pub const PARAM_NOT_ELIGIBLE: &str = "BIND_PARAM_NOT_ELIGIBLE";
    pub const ACTION_UNSUPPORTED: &str = "BIND_ACTION_UNSUPPORTED";
    pub const SOURCE_MISMATCH: &str = "BIND_SOURCE_MISMATCH";
    pub const BAD_RANGE: &str = "BIND_BAD_RANGE";
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BindingIssue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "binding_index")]
    pub index: Option<usize>,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BindingApplyResult {
    pub applied_count: usize,
    pub issues: Vec<BindingIssue>,
}

#[derive(Debug, Clone)]
pub struct ValidatedBindings {
    pub result: BindingApplyResult,
    compiled: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SourceKey {
    device_identifier: String,
    protocol: String,
    channel: Option<u8>,
    kind: String,
    number: Option<u8>,
}

impl SourceKey {
    fn overlaps(&self, other: &Self) -> bool {
        self.device_identifier == other.device_identifier
            && self.protocol == other.protocol
            && self.kind == other.kind
            && self.number == other.number
            && (self.channel.is_none() || other.channel.is_none() || self.channel == other.channel)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TargetKey {
    Param { node_id: String, param_id: u64 },
    Action { node_id: String, action: String },
}

struct ParsedRecord {
    canonical: Value,
    id: String,
    enabled: bool,
    source: SourceKey,
    target: TargetKey,
}

fn issue(
    index: Option<usize>,
    id: Option<String>,
    code: &'static str,
    message: impl Into<String>,
) -> BindingIssue {
    BindingIssue {
        binding_id: id,
        index,
        code,
        message: message.into(),
    }
}

fn record_id(record: &Value) -> Option<String> {
    record
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= MAX_BINDING_ID_BYTES)
        .map(str::to_owned)
}

fn required_object<'a>(
    value: &'a Value,
    field: &str,
) -> Result<&'a Map<String, Value>, (&'static str, String)> {
    value
        .get(field)
        .and_then(Value::as_object)
        .ok_or_else(|| (codes::INVALID_RECORD, format!("{field} must be an object")))
}

fn bounded_string<'a>(
    object: &'a Map<String, Value>,
    field: &str,
    max_bytes: usize,
) -> Result<&'a str, (&'static str, String)> {
    let value = object
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| (codes::INVALID_RECORD, format!("{field} must be a string")))?;
    if value.is_empty() || value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err((
            codes::INVALID_RECORD,
            format!("{field} must be non-empty, bounded UTF-8 without control characters"),
        ));
    }
    Ok(value)
}

fn reject_unknown_fields(
    object: &Map<String, Value>,
    allowed: &[&str],
    path: &str,
) -> Result<(), (&'static str, String)> {
    if let Some(field) = object
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
    {
        return Err((
            codes::INVALID_RECORD,
            format!("{path}.{field} is not supported"),
        ));
    }
    Ok(())
}

fn assigned_param_status(node: &Value, param_id: u64) -> Option<bool> {
    if let Some(pages) = node.get("paramPages").and_then(Value::as_array) {
        for page in pages.iter().take(5) {
            let Some(slots) = page.as_array() else {
                continue;
            };
            if slots.iter().any(|slot| slot.as_u64() == Some(param_id)) {
                return Some(true);
            }
        }
        // Missing/null/trailing pages are auto-populated from the live
        // catalog, which is intentionally absent from the preset graph. Rust
        // can confirm explicit membership but cannot prove non-membership;
        // native validates the descriptor and active assignment authoritatively.
        return None;
    }
    if let Some(slots) = node.get("paramGrid").and_then(Value::as_array) {
        return slots
            .iter()
            .any(|slot| slot.as_u64() == Some(param_id))
            .then_some(true);
    }
    // No persisted customization means the frontend derives auto pages from
    // the live parameter catalog, which is not part of the preset graph.
    None
}

fn validate_transform(
    transform: &Map<String, Value>,
    target_is_action: bool,
    message_kind: &str,
) -> Result<(), (&'static str, String)> {
    let behavior = transform.get("behavior").and_then(Value::as_str);
    if target_is_action || behavior.is_some() {
        if ["mode", "pickup", "invert", "min", "max", "sensitivity"]
            .iter()
            .any(|field| transform.contains_key(*field))
        {
            return Err((
                codes::INVALID_RECORD,
                "discrete transforms must not contain continuous fields".into(),
            ));
        }
        let behavior = behavior.unwrap_or("toggle");
        if !matches!(behavior, "toggle" | "momentary" | "on_only" | "off_only") {
            return Err((
                codes::INVALID_RECORD,
                "transform.behavior is unsupported".into(),
            ));
        }
        if !matches!(message_kind, "cc" | "note" | "program_change") {
            return Err((
                codes::SOURCE_MISMATCH,
                "this MIDI message cannot drive a discrete target".into(),
            ));
        }
        if behavior == "momentary" && message_kind == "program_change" {
            return Err((
                codes::SOURCE_MISMATCH,
                "program change has no release and cannot be momentary".into(),
            ));
        }
        return Ok(());
    }

    if !matches!(message_kind, "cc" | "pitch_bend" | "channel_pressure") {
        return Err((
            codes::SOURCE_MISMATCH,
            "this MIDI message cannot drive a continuous target".into(),
        ));
    }
    let mode = transform
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("absolute");
    if !matches!(
        mode,
        "absolute" | "relative_twos_complement" | "relative_binary_offset"
    ) {
        return Err((
            codes::INVALID_RECORD,
            "transform.mode is unsupported".into(),
        ));
    }
    if mode != "absolute" && message_kind != "cc" {
        return Err((
            codes::SOURCE_MISMATCH,
            "relative modes require a CC source".into(),
        ));
    }
    for field in ["pickup", "invert"] {
        if transform
            .get(field)
            .is_some_and(|value| !value.is_boolean())
        {
            return Err((
                codes::INVALID_RECORD,
                format!("transform.{field} must be boolean"),
            ));
        }
    }
    let min = finite_number(transform.get("min"), 0.0, "transform.min")?;
    let max = finite_number(transform.get("max"), 1.0, "transform.max")?;
    if !(0.0..=1.0).contains(&min) || !(0.0..=1.0).contains(&max) || min >= max {
        return Err((
            codes::BAD_RANGE,
            "transform requires 0 <= min < max <= 1".into(),
        ));
    }
    let sensitivity = finite_number(transform.get("sensitivity"), 1.0, "transform.sensitivity")?;
    if !(0.01..=4.0).contains(&sensitivity) {
        return Err((
            codes::BAD_RANGE,
            "transform.sensitivity must be between 0.01 and 4.0".into(),
        ));
    }
    Ok(())
}

fn finite_number(
    value: Option<&Value>,
    default: f64,
    field: &str,
) -> Result<f64, (&'static str, String)> {
    let number = match value {
        None => default,
        Some(value) => value.as_f64().ok_or_else(|| {
            (
                codes::INVALID_RECORD,
                format!("{field} must be a finite number"),
            )
        })?,
    };
    if !number.is_finite() {
        return Err((codes::INVALID_RECORD, format!("{field} must be finite")));
    }
    Ok(number)
}

fn graph_node_lookup(graph: &Value) -> HashMap<&str, &Value> {
    let graph_nodes = graph.get("nodes").and_then(Value::as_array);
    let capacity = graph_nodes
        .map(Vec::len)
        .unwrap_or_default()
        .min(crate::graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize);
    let mut nodes = HashMap::with_capacity(capacity);
    for node in graph_nodes
        .into_iter()
        .flatten()
        .take(crate::graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize)
    {
        if let Some(id) = node.get("id").and_then(Value::as_str) {
            nodes.entry(id).or_insert(node);
        }
    }
    nodes
}

fn parse_record(
    record: &Value,
    nodes: &HashMap<&str, &Value>,
) -> Result<ParsedRecord, (&'static str, String)> {
    let object = record.as_object().ok_or_else(|| {
        (
            codes::INVALID_RECORD,
            "binding record must be an object".into(),
        )
    })?;
    reject_unknown_fields(
        object,
        &["id", "enabled", "source", "match", "transform", "target"],
        "binding",
    )?;
    let id = bounded_string(object, "id", MAX_BINDING_ID_BYTES)?.to_owned();
    let enabled = match object.get("enabled") {
        None => true,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| (codes::INVALID_RECORD, "enabled must be boolean".into()))?,
    };

    let source = required_object(record, "source")?;
    reject_unknown_fields(
        source,
        &["device_identifier", "protocol", "device_name"],
        "source",
    )?;
    let device_identifier =
        bounded_string(source, "device_identifier", MAX_DEVICE_IDENTIFIER_BYTES)?.to_owned();
    if source.get("protocol").and_then(Value::as_str) != Some("midi1") {
        return Err((
            codes::INVALID_RECORD,
            "source.protocol must be \"midi1\"".into(),
        ));
    }
    if let Some(name) = source.get("device_name") {
        let name = name.as_str().ok_or_else(|| {
            (
                codes::INVALID_RECORD,
                "source.device_name must be a string".into(),
            )
        })?;
        if name.len() > MAX_DEVICE_NAME_BYTES || name.chars().any(char::is_control) {
            return Err((
                codes::INVALID_RECORD,
                "source.device_name exceeds its UTF-8 bound".into(),
            ));
        }
    }

    let matcher = required_object(record, "match")?;
    reject_unknown_fields(matcher, &["channel", "message"], "match")?;
    let channel = match matcher.get("channel") {
        Some(Value::Null) => None,
        None => {
            return Err((
                codes::INVALID_RECORD,
                "match.channel must be present (null means any channel)".into(),
            ))
        }
        Some(value) => {
            let value = value.as_u64().ok_or_else(|| {
                (
                    codes::BAD_RANGE,
                    "match.channel must be null or 1..16".into(),
                )
            })?;
            if !(1..=16).contains(&value) {
                return Err((
                    codes::BAD_RANGE,
                    "match.channel must be null or 1..16".into(),
                ));
            }
            Some(value as u8)
        }
    };
    let message = matcher
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            (
                codes::INVALID_RECORD,
                "match.message must be an object".into(),
            )
        })?;
    reject_unknown_fields(message, &["kind", "number"], "match.message")?;
    let kind = message
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| {
            matches!(
                *kind,
                "cc" | "note" | "pitch_bend" | "channel_pressure" | "program_change"
            )
        })
        .ok_or_else(|| {
            (
                codes::INVALID_RECORD,
                "match.message.kind is unsupported".into(),
            )
        })?;
    let numbered = matches!(kind, "cc" | "note" | "program_change");
    let number = match message.get("number") {
        Some(value) if numbered => {
            let value = value.as_u64().ok_or_else(|| {
                (
                    codes::BAD_RANGE,
                    "message number must be an integer from 0 to 127".into(),
                )
            })?;
            if value > 127 {
                return Err((
                    codes::BAD_RANGE,
                    "message number must be an integer from 0 to 127".into(),
                ));
            }
            Some(value as u8)
        }
        None if numbered => {
            return Err((
                codes::INVALID_RECORD,
                "this message kind requires number".into(),
            ))
        }
        None => None,
        Some(_) => {
            return Err((
                codes::INVALID_RECORD,
                "this message kind must not have number".into(),
            ))
        }
    };

    let transform = required_object(record, "transform")?;
    reject_unknown_fields(
        transform,
        &[
            "mode",
            "pickup",
            "invert",
            "min",
            "max",
            "sensitivity",
            "behavior",
        ],
        "transform",
    )?;
    let target = required_object(record, "target")?;
    let node_id = bounded_string(target, "node_id", MAX_NODE_ID_BYTES)?;
    let node = nodes.get(node_id).copied().ok_or_else(|| {
        (
            codes::UNKNOWN_NODE,
            format!("target node {node_id:?} is not in the active graph"),
        )
    })?;

    let target_key = match target.get("type").and_then(Value::as_str) {
        Some("node_param") => {
            reject_unknown_fields(target, &["type", "node_id", "param_id"], "target")?;
            if node.get("type").and_then(Value::as_str) != Some("plugin") {
                return Err((
                    codes::PARAM_NOT_ELIGIBLE,
                    "only plugin nodes expose parameter targets".into(),
                ));
            }
            let param_id = target
                .get("param_id")
                .and_then(Value::as_u64)
                .filter(|value| *value <= u32::MAX as u64)
                .ok_or_else(|| {
                    (
                        codes::BAD_RANGE,
                        "target.param_id must be a non-negative u32".into(),
                    )
                })?;
            if assigned_param_status(node, param_id) == Some(false) {
                return Err((
                    codes::PARAM_NOT_ELIGIBLE,
                    "target parameter is not assigned to a curated page".into(),
                ));
            }
            validate_transform(transform, false, kind)?;
            TargetKey::Param {
                node_id: node_id.to_owned(),
                param_id,
            }
        }
        Some("node_action") => {
            reject_unknown_fields(target, &["type", "node_id", "action"], "target")?;
            let action = target
                .get("action")
                .and_then(Value::as_str)
                .filter(|action| matches!(*action, "bypass" | "mute"))
                .ok_or_else(|| {
                    (
                        codes::ACTION_UNSUPPORTED,
                        "target action must be bypass or mute".into(),
                    )
                })?;
            if node.get("type").and_then(Value::as_str) != Some("plugin") {
                return Err((
                    codes::ACTION_UNSUPPORTED,
                    "only plugin nodes support bypass or mute".into(),
                ));
            }
            validate_transform(transform, true, kind)?;
            TargetKey::Action {
                node_id: node_id.to_owned(),
                action: action.to_owned(),
            }
        }
        _ => return Err((codes::INVALID_RECORD, "target.type is unsupported".into())),
    };

    let mut canonical = record.clone();
    canonical["enabled"] = Value::Bool(enabled);
    let canonical_transform =
        if matches!(target_key, TargetKey::Action { .. }) || transform.get("behavior").is_some() {
            serde_json::json!({
                "behavior": transform
                    .get("behavior")
                    .and_then(Value::as_str)
                    .unwrap_or("toggle")
            })
        } else {
            serde_json::json!({
                "mode": transform.get("mode").and_then(Value::as_str).unwrap_or("absolute"),
                "pickup": transform.get("pickup").and_then(Value::as_bool).unwrap_or(true),
                "invert": transform.get("invert").and_then(Value::as_bool).unwrap_or(false),
                "min": transform.get("min").and_then(Value::as_f64).unwrap_or(0.0),
                "max": transform.get("max").and_then(Value::as_f64).unwrap_or(1.0),
                "sensitivity": transform.get("sensitivity").and_then(Value::as_f64).unwrap_or(1.0)
            })
        };
    canonical["transform"] = canonical_transform;
    Ok(ParsedRecord {
        canonical,
        id,
        enabled,
        source: SourceKey {
            device_identifier,
            protocol: "midi1".into(),
            channel,
            kind: kind.to_owned(),
            number,
        },
        target: target_key,
    })
}

pub fn validate_and_compile(bindings: &Value, graph: &Value) -> ValidatedBindings {
    let Some(records) = bindings.as_array() else {
        return ValidatedBindings {
            result: BindingApplyResult {
                applied_count: 0,
                issues: vec![issue(
                    None,
                    None,
                    codes::INVALID_ROOT,
                    "midi_control_bindings must be an array",
                )],
            },
            compiled: Vec::new(),
        };
    };

    let mut issues = Vec::new();
    let mut compiled = Vec::with_capacity(records.len().min(MAX_BINDINGS));
    let mut ids = HashSet::with_capacity(records.len().min(MAX_BINDINGS));
    let mut sources: Vec<SourceKey> = Vec::with_capacity(records.len().min(MAX_BINDINGS));
    let mut targets = HashSet::with_capacity(records.len().min(MAX_BINDINGS));
    let nodes = graph_node_lookup(graph);
    for (index, record) in records.iter().take(MAX_BINDINGS).enumerate() {
        let id_hint = record_id(record);
        let parsed = match parse_record(record, &nodes) {
            Ok(parsed) => parsed,
            Err((code, message)) => {
                issues.push(issue(Some(index), id_hint, code, message));
                continue;
            }
        };
        if !ids.insert(parsed.id.clone()) {
            issues.push(issue(
                Some(index),
                Some(parsed.id),
                codes::INVALID_RECORD,
                "binding id is duplicated",
            ));
            continue;
        }
        if sources.iter().any(|source| source.overlaps(&parsed.source)) {
            issues.push(issue(
                Some(index),
                Some(parsed.id),
                codes::DUPLICATE_SOURCE,
                "binding source overlaps an earlier binding",
            ));
            continue;
        }
        if !targets.insert(parsed.target.clone()) {
            issues.push(issue(
                Some(index),
                Some(parsed.id),
                codes::DUPLICATE_TARGET,
                "binding target is already mapped",
            ));
            continue;
        }
        sources.push(parsed.source);
        if parsed.enabled {
            compiled.push(parsed.canonical);
        }
    }
    if records.len() > MAX_BINDINGS {
        issues.push(issue(
            Some(MAX_BINDINGS),
            record_id(&records[MAX_BINDINGS]),
            codes::LIMIT_REACHED,
            format!("a preset may contain at most {MAX_BINDINGS} MIDI control bindings"),
        ));
    }
    let mut validated = ValidatedBindings {
        result: BindingApplyResult {
            applied_count: compiled.len(),
            issues,
        },
        compiled,
    };
    enforce_source_union_cap(graph, &mut validated);
    validated
}

fn enforce_source_union_cap(graph: &Value, validated: &mut ValidatedBindings) {
    let mut identifiers = HashSet::with_capacity(MAX_CONTROL_SOURCES + 1);
    for binding in &validated.compiled {
        if let Some(identifier) = binding
            .get("source")
            .and_then(|source| source.get("device_identifier"))
            .and_then(Value::as_str)
        {
            identifiers.insert(identifier);
        }
    }
    let routed_nodes: HashSet<&str> = graph
        .get("connections")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(crate::graph_policy::NATIVE_GRAPH_CONNECTION_LIMIT)
        .filter(|connection| connection.get("kind").and_then(Value::as_str) == Some("midi"))
        .take(crate::graph_policy::MAX_MIDI_CONNECTIONS)
        .filter_map(|connection| connection.get("source").and_then(Value::as_str))
        .collect();
    for node in graph
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(crate::graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize)
    {
        if node.get("type").and_then(Value::as_str) != Some("midi_input")
            || !node
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| routed_nodes.contains(id))
        {
            continue;
        }
        if let Some(identifier) = node
            .get("midi_binding")
            .and_then(|binding| binding.get("identifier"))
            .and_then(Value::as_str)
        {
            identifiers.insert(identifier);
        }
    }
    if identifiers.len() > MAX_CONTROL_SOURCES {
        validated.result.issues.push(issue(
            None,
            None,
            codes::LIMIT_REACHED,
            format!("MIDI routes and enabled bindings may reference at most {MAX_CONTROL_SOURCES} distinct sources"),
        ));
        validated.compiled.clear();
        validated.result.applied_count = 0;
    }
}

pub fn bindings_from_graph(graph: &Value) -> Value {
    graph
        .get("midi_control_bindings")
        .cloned()
        .unwrap_or(Value::Null)
}

/// Produce the native audio-graph projection. Preset v4 is intentionally not
/// part of the native graph protocol: bindings travel through command 23.
pub fn strip_for_audio_session(graph: &mut Value) {
    if let Some(root) = graph.as_object_mut() {
        root.remove("midi_control_bindings");
        if root.get("schema_version").and_then(Value::as_u64) == Some(4) {
            root.insert("schema_version".into(), Value::from(3));
        }
    }
}

fn reserve_generation(gate: &Mutex<()>, latest: &AtomicU64) -> Result<u64, String> {
    reserve_generation_after(gate, latest, || Ok(()))
}

fn reserve_generation_after(
    gate: &Mutex<()>,
    latest: &AtomicU64,
    action: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    let _guard = gate.lock().map_err(|error| error.to_string())?;
    let mut generation = latest.load(Ordering::Acquire).wrapping_add(1);
    if generation == 0 {
        generation = 1;
    }
    action()?;
    latest.store(generation, Ordering::Release);
    Ok(generation)
}

fn publish_generation_if_current(
    gate: &Mutex<()>,
    latest: &AtomicU64,
    generation: u64,
    publish: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    let _guard = gate.lock().map_err(|error| error.to_string())?;
    if latest.load(Ordering::Acquire) != generation {
        return Ok(false);
    }
    publish()?;
    Ok(true)
}

pub fn reserve_publication(state: &EngineState) -> Result<u64, String> {
    reserve_generation(
        &state.midi_binding_publish_gate,
        &state.latest_midi_binding_generation,
    )
}

pub(crate) fn reserve_publication_after(
    state: &EngineState,
    action: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    reserve_generation_after(
        &state.midi_binding_publish_gate,
        &state.latest_midi_binding_generation,
        action,
    )
}

pub fn publish_validated_if_current(
    state: &EngineState,
    generation: u64,
    validated: &ValidatedBindings,
) -> Result<bool, String> {
    let payload = serde_json::json!({ "bindings": validated.compiled });
    let payload = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
    publish_generation_if_current(
        &state.midi_binding_publish_gate,
        &state.latest_midi_binding_generation,
        generation,
        || state::enqueue_engine_command(state, cmd_kind::APPLY_MIDI_CONTROL_BINDINGS, payload),
    )
}

pub fn set_midi_control_bindings(
    bindings: Value,
    graph: Value,
    state: &EngineState,
) -> Result<BindingApplyResult, String> {
    let generation = reserve_publication(state)?;
    let validated = validate_and_compile(&bindings, &graph);
    publish_validated_if_current(state, generation, &validated)?;
    Ok(validated.result)
}

fn validate_selected_sources(
    catalog: &MidiInputCatalogCache,
    identifiers: &[String],
) -> Result<(), String> {
    if identifiers.is_empty() || identifiers.len() > MAX_CONTROL_SOURCES {
        return Err(format!(
            "source_identifiers must contain 1..={MAX_CONTROL_SOURCES} entries"
        ));
    }
    let mut seen = HashSet::with_capacity(identifiers.len());
    for identifier in identifiers {
        if identifier.is_empty()
            || identifier.len() > MAX_DEVICE_IDENTIFIER_BYTES
            || identifier.chars().any(char::is_control)
        {
            return Err(
                "source identifier is empty, overlong, or contains control characters".into(),
            );
        }
        if !seen.insert(identifier.as_str()) {
            return Err("source_identifiers must be unique".into());
        }
        if !catalog.inputs.iter().any(|input| {
            input.identifier == *identifier && input.protocol == "midi1" && input.available
        }) {
            return Err("selected MIDI source is not an exact available catalog entry".into());
        }
    }
    Ok(())
}

pub fn start_midi_learn(
    source_identifiers: Option<Vec<String>>,
    state: &EngineState,
) -> Result<(), String> {
    if let Some(ref identifiers) = source_identifiers {
        let catalog = state
            .midi_input_catalog
            .read()
            .map_err(|error| error.to_string())?;
        validate_selected_sources(&catalog, identifiers)?;
    }
    let payload = match source_identifiers {
        Some(source_identifiers) => serde_json::json!({ "source_identifiers": source_identifiers }),
        None => serde_json::json!({}),
    };
    state::enqueue_engine_command(
        state,
        cmd_kind::START_MIDI_LEARN,
        serde_json::to_string(&payload).map_err(|error| error.to_string())?,
    )
}

fn validate_learn_token(state: &EngineState, token: u64) -> Result<(), String> {
    if token == 0 {
        return Err("MIDI learn token must be non-zero".into());
    }
    let active = state.active_midi_learn_token.load(Ordering::Acquire);
    if active != token {
        return Err("stale MIDI learn token".into());
    }
    Ok(())
}

fn send_learn_token_command(state: &EngineState, kind: u32, token: u64) -> Result<(), String> {
    validate_learn_token(state, token)?;
    state::enqueue_engine_command(
        state,
        kind,
        serde_json::json!({ "token": token }).to_string(),
    )
}

pub fn cancel_midi_learn(token: u64, state: &EngineState) -> Result<(), String> {
    send_learn_token_command(state, cmd_kind::CANCEL_MIDI_LEARN, token)
}

pub fn retry_midi_learn(token: u64, state: &EngineState) -> Result<(), String> {
    send_learn_token_command(state, cmd_kind::RETRY_MIDI_LEARN, token)
}

pub fn set_node_runtime_control(
    node_id: String,
    action: String,
    value: bool,
    state: &EngineState,
) -> Result<(), String> {
    request_node_runtime_control(node_id, action, value, state).map(drop)
}

/// Request numbers start at 1, so an engine that has handled none reports 0.
static NEXT_RUNTIME_CONTROL_REQUEST: AtomicU64 = AtomicU64::new(1);

/// Switches bypass or mute like [`set_node_runtime_control`] and returns the
/// number of the request. Every switch the engine reports names the last
/// request it had handled (`after_request`), which tells the caller whether a
/// report is older or newer than this one. The numbers only order requests
/// made from one thread.
pub fn request_node_runtime_control(
    node_id: String,
    action: String,
    value: bool,
    state: &EngineState,
) -> Result<u64, String> {
    if node_id.is_empty()
        || node_id.len() > MAX_NODE_ID_BYTES
        || node_id.chars().any(char::is_control)
    {
        return Err("node_id is empty, overlong, or contains control characters".into());
    }
    if !matches!(action.as_str(), "bypass" | "mute") {
        return Err("action must be bypass or mute".into());
    }
    let request = NEXT_RUNTIME_CONTROL_REQUEST.fetch_add(1, Ordering::Relaxed);
    state::enqueue_engine_command(
        state,
        cmd_kind::SET_NODE_RUNTIME_CONTROL,
        serde_json::json!({
            "node_id": node_id,
            "action": action,
            "value": value,
            "request_id": request,
        })
        .to_string(),
    )
    .map(|()| request)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> Value {
        serde_json::json!({
            "schema_version": 4,
            "nodes": [{"id":"plugin-1","type":"plugin"}],
            "connections": [],
            "midi_control_bindings": []
        })
    }

    fn binding(id: &str, channel: Value, param_id: u64) -> Value {
        serde_json::json!({
            "id": id,
            "enabled": true,
            "source": {"device_identifier":"device-1","protocol":"midi1","device_name":"Controller"},
            "match": {"channel":channel,"message":{"kind":"cc","number":74}},
            "transform": {"mode":"absolute","pickup":true,"invert":false,"min":0.0,"max":1.0,"sensitivity":1.0},
            "target": {"type":"node_param","node_id":"plugin-1","param_id":param_id}
        })
    }

    #[test]
    fn any_channel_overlaps_exact_and_bad_ranges_are_inert() {
        let mut overlap = binding("two", Value::from(3), 8);
        overlap["match"]["message"]["number"] = Value::from(74);
        let mut bad_range = binding("bad", Value::from(17), 9);
        bad_range["match"]["message"]["number"] = Value::from(75);
        let validated = validate_and_compile(
            &Value::Array(vec![binding("one", Value::Null, 7), overlap, bad_range]),
            &graph(),
        );
        assert_eq!(validated.result.applied_count, 1);
        assert!(validated
            .result
            .issues
            .iter()
            .any(|issue| issue.code == codes::DUPLICATE_SOURCE));
        assert!(validated
            .result
            .issues
            .iter()
            .any(|issue| issue.code == codes::BAD_RANGE));
    }

    #[test]
    fn binding_cap_keeps_the_valid_bounded_prefix() {
        let mut values: Vec<Value> = (0..MAX_BINDINGS)
            .map(|index| {
                let mut value = binding(&format!("id-{index}"), Value::from(1), index as u64);
                value["match"]["message"]["number"] = Value::from((index % 128) as u64);
                value
            })
            .collect();
        values.resize(10_000, Value::Null);
        let validated = validate_and_compile(&Value::Array(values), &graph());
        assert_eq!(validated.result.applied_count, MAX_BINDINGS);
        assert_eq!(validated.result.issues.len(), 1);
        assert_eq!(validated.result.issues[0].code, codes::LIMIT_REACHED);
        assert_eq!(validated.result.issues[0].index, Some(MAX_BINDINGS));
        let serialized = serde_json::to_value(&validated.result).unwrap();
        assert_eq!(
            serialized["issues"][0]["binding_index"],
            Value::from(MAX_BINDINGS)
        );
        assert!(serialized["issues"][0].get("index").is_none());
    }

    #[test]
    fn newer_binding_intent_suppresses_a_delayed_publication() {
        let gate = Mutex::new(());
        let latest = AtomicU64::new(0);
        let published = AtomicU64::new(0);

        let delayed_apply = reserve_generation(&gate, &latest).unwrap();
        let newer_set = reserve_generation(&gate, &latest).unwrap();
        assert!(
            !publish_generation_if_current(&gate, &latest, delayed_apply, || {
                published.store(delayed_apply, Ordering::Release);
                Ok(())
            })
            .unwrap()
        );
        assert!(
            publish_generation_if_current(&gate, &latest, newer_set, || {
                published.store(newer_set, Ordering::Release);
                Ok(())
            })
            .unwrap()
        );
        assert_eq!(published.load(Ordering::Acquire), newer_set);
    }

    #[test]
    fn failed_newer_intent_does_not_suppress_an_older_publication() {
        let gate = Mutex::new(());
        let latest = AtomicU64::new(0);
        let older = reserve_generation(&gate, &latest).unwrap();

        assert!(reserve_generation_after(&gate, &latest, || Err("rejected".into())).is_err());
        assert_eq!(latest.load(Ordering::Acquire), older);
        assert!(publish_generation_if_current(&gate, &latest, older, || Ok(())).unwrap());
    }

    #[test]
    fn source_union_scan_counts_midi_routes_after_audio_edges() {
        let mut graph = graph();
        graph["connections"] = Value::Array(
            (0..256)
                .map(|_| serde_json::json!({"kind":"audio"}))
                .collect(),
        );
        for index in 0..MAX_CONTROL_SOURCES {
            graph["nodes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "id": format!("midi-{index}"),
                    "type": "midi_input",
                    "midi_binding": {"identifier": format!("route-device-{index}")}
                }));
            graph["connections"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "kind": "midi",
                    "source": format!("midi-{index}")
                }));
        }

        let validated = validate_and_compile(
            &Value::Array(vec![binding("control", Value::from(1), 7)]),
            &graph,
        );
        assert_eq!(validated.result.applied_count, 0);
        assert_eq!(validated.result.issues[0].code, codes::LIMIT_REACHED);
    }

    #[test]
    fn sparse_auto_page_targets_are_not_rejected_without_the_live_catalog() {
        let mut graph = graph();
        graph["nodes"][0]["paramPages"] = serde_json::json!([[7, -1, -1, -1, -1, -1]]);
        let sparse = validate_and_compile(
            &serde_json::json!([binding("auto-page", Value::from(1), 8)]),
            &graph,
        );
        assert_eq!(sparse.result.applied_count, 1);
        assert!(sparse.result.issues.is_empty());
    }

    #[test]
    fn invalid_root_and_audio_projection_are_safe() {
        let graph = graph();
        let invalid = validate_and_compile(&serde_json::json!({}), &graph);
        assert_eq!(invalid.result.issues[0].code, codes::INVALID_ROOT);

        let mut projected = graph;
        strip_for_audio_session(&mut projected);
        assert_eq!(projected["schema_version"], 3);
        assert!(projected.get("midi_control_bindings").is_none());
    }

    #[test]
    fn compiled_records_materialize_native_transform_defaults() {
        let mut continuous = binding("continuous", Value::from(1), 7);
        continuous["transform"] = serde_json::json!({});
        let mut action = binding("action", Value::from(2), 8);
        action["match"]["message"] = serde_json::json!({"kind":"note","number":60});
        action["transform"] = serde_json::json!({});
        action["target"] = serde_json::json!({
            "type":"node_action","node_id":"plugin-1","action":"bypass"
        });
        let validated = validate_and_compile(&serde_json::json!([continuous, action]), &graph());
        assert_eq!(validated.result.applied_count, 2);
        assert_eq!(validated.compiled[0]["transform"]["min"], 0.0);
        assert_eq!(validated.compiled[1]["transform"]["behavior"], "toggle");
    }
}
