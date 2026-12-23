//! Entitlement policy for routing graphs.
//!
//! Every graph that reaches the C++ engine must first be authorized here, and
//! the resulting effective plugin-node limit travels with the command so the
//! engine can validate it a second time. There is exactly one way to enqueue a
//! complete-session command — `state::apply_authorized_session` — and any future graph
//! source (import, migration, scripting) must go through it rather than
//! reaching for `state::enqueue_engine_command` directly.

use crate::audio_config::{self, DeviceBinding, DeviceCapabilities};
use crate::presets;
use crate::state;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

/// Free tier may host at most four VST3 plug-ins in a graph.
pub const FREE_TIER_VST3_NODE_LIMIT: u32 = 4;

/// Free tier may bind one graph endpoint in each device direction.
pub const FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION: usize = 1;
pub const FREE_TIER_IO_UPSELL_MESSAGE: &str =
    "Free tier includes 1 device input node and 1 device output node. Unlock Pro to add additional I/O nodes.";

/// Mirrors `patchtray::safety_limits::kGraphNodes` (src-cpp/include/SafetyLimits.h).
/// Pro is bounded by the native safety limit rather than by entitlement.
pub const NATIVE_GRAPH_NODE_LIMIT: u32 = 128;
pub const NATIVE_GRAPH_CONNECTION_LIMIT: usize = 512;

/// Initial MIDI safety ceilings from the MIDI architecture specification.
pub const MAX_MIDI_INPUT_NODES: usize = 32;
pub const MAX_MIDI_CONNECTIONS: usize = 256;

pub const MIDI_03: &str = "MIDI-03";
pub const MIDI_04: &str = "MIDI-04";

/// The maximum number of plug-in nodes the current entitlement permits.
pub fn effective_plugin_node_limit(is_pro: bool) -> u32 {
    if is_pro {
        NATIVE_GRAPH_NODE_LIMIT
    } else {
        FREE_TIER_VST3_NODE_LIMIT
    }
}

/// Validates a graph against the current entitlement and returns the effective
/// plug-in node limit to hand to the engine. Rejects by UTF-8 byte length before
/// parsing so an oversized request never spends time in semantic parsing.
#[allow(dead_code)]
pub fn authorize_graph(graph_json: &str, is_pro: bool) -> Result<u32, String> {
    state::validate_engine_command_payload_size(graph_json.len())?;
    let limit = effective_plugin_node_limit(is_pro);
    let count = presets::vst3_node_count(graph_json)?;
    if count as u64 > limit as u64 {
        if is_pro {
            return Err(format!(
                "graph contains {count} plug-in nodes; the maximum is {limit}"
            ));
        }
        return Err(format!(
            "Free tier is limited to {FREE_TIER_VST3_NODE_LIMIT} VST3 nodes. Please purchase PatchTray Pro."
        ));
    }
    Ok(limit)
}

fn rule_error(code: &str, message: impl Into<String>) -> String {
    serde_json::json!({ "code": code, "message": message.into() }).to_string()
}

fn midi_route_error(reason: impl AsRef<str>) -> String {
    rule_error(
        MIDI_04,
        format!("The MIDI route is invalid: {}.", reason.as_ref()),
    )
}

fn midi_target_error(node: &Value, fallback: &str) -> String {
    let name = node
        .get("pluginLabel")
        .or_else(|| node.get("label"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback);
    rule_error(MIDI_03, format!("“{name}” does not accept MIDI input."))
}

fn validate_midi_binding(node: &Value) -> Result<(), String> {
    let binding = node
        .get("midi_binding")
        .and_then(Value::as_object)
        .ok_or_else(|| midi_route_error("a MIDI input needs a valid MIDI binding"))?;
    if binding
        .keys()
        .any(|field| !matches!(field.as_str(), "identifier" | "name" | "protocol"))
    {
        return Err(midi_route_error(
            "the MIDI binding contains an unsupported field",
        ));
    }
    for field in ["identifier", "name"] {
        if binding
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .is_empty()
        {
            return Err(midi_route_error(format!(
                "midi_binding.{field} must not be empty"
            )));
        }
    }
    let identifier_bytes = binding
        .get("identifier")
        .and_then(Value::as_str)
        .map_or(0, str::len);
    let name_bytes = binding
        .get("name")
        .and_then(Value::as_str)
        .map_or(0, str::len);
    if identifier_bytes > 1024 {
        return Err(midi_route_error(
            "midi_binding.identifier exceeds 1024 UTF-8 bytes",
        ));
    }
    if name_bytes > 256 {
        return Err(midi_route_error(
            "midi_binding.name exceeds 256 UTF-8 bytes",
        ));
    }
    if binding.get("protocol").and_then(Value::as_str) != Some("midi1") {
        return Err(midi_route_error("midi_binding.protocol must be \"midi1\""));
    }
    Ok(())
}

fn validate_midi_filter(connection: &Value) -> Result<(), String> {
    let Some(filter_value) = connection.get("filter") else {
        return Ok(());
    };
    let filter = filter_value
        .as_object()
        .ok_or_else(|| midi_route_error("the channel filter must be an object"))?;
    if filter.keys().any(|field| field != "channels") {
        return Err(midi_route_error(
            "the channel filter contains an unsupported field",
        ));
    }
    let Some(channels_value) = filter.get("channels") else {
        return Ok(());
    };
    let channels = channels_value
        .as_array()
        .ok_or_else(|| midi_route_error("filter channels must be an array"))?;
    if channels.len() > 16 {
        return Err(midi_route_error(
            "filter channels may contain at most 16 channels",
        ));
    }
    let mut seen_channels = 0u16;
    for channel in channels {
        let channel = channel
            .as_u64()
            .filter(|channel| (1..=16).contains(channel))
            .ok_or_else(|| midi_route_error("filter channels must be integers from 1 to 16"))?;
        let channel_bit = 1u16 << (channel - 1);
        if seen_channels & channel_bit != 0 {
            return Err(midi_route_error("filter channels must be unique"));
        }
        seen_channels |= channel_bit;
    }
    Ok(())
}

fn binding_for_node(node: &Value) -> Result<DeviceBinding, String> {
    if let Some(value) = node.get("device_binding") {
        let binding: DeviceBinding = serde_json::from_value(value.clone()).map_err(|_| {
            rule_error(
                audio_config::codes::V31,
                "Every I/O node must have a valid device channel binding.",
            )
        })?;
        audio_config::validate_binding_shape(&binding).map_err(|error| {
            rule_error(
                error.code,
                match error.code {
                    audio_config::codes::V6 => {
                        "Choose one channel for mono or one adjacent L/R pair for stereo."
                            .to_string()
                    }
                    _ => error.message,
                },
            )
        })?;
        return Ok(binding);
    }

    let port_type = node.get("portType").and_then(Value::as_str);
    let selected = node
        .get("selectedChannels")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .map(|value| {
                    value
                        .as_u64()
                        .and_then(|channel| u32::try_from(channel).ok())
                        .ok_or_else(|| {
                            rule_error(
                                audio_config::codes::V7,
                                "Device channel bindings must contain non-negative integers.",
                            )
                        })
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    let binding = audio_config::device_binding_from_legacy(port_type, selected.as_deref());
    audio_config::validate_binding_shape(&binding).map_err(|error| {
        rule_error(
            error.code,
            if error.code == audio_config::codes::V6 {
                "Choose one channel for mono or one adjacent L/R pair for stereo.".to_string()
            } else {
                error.message
            },
        )
    })?;
    Ok(binding)
}

/// Phase 2 policy for a complete session. This validates entitlement and every
/// blocking graph rule before CMD_APPLY_AUDIO_SESSION can cross FFI.
pub fn authorize_session_graph(
    graph: &Value,
    is_pro: bool,
    capabilities: Option<&DeviceCapabilities>,
) -> Result<u32, String> {
    let encoded = serde_json::to_string(graph).map_err(|e| e.to_string())?;
    state::validate_engine_command_payload_size(encoded.len())?;
    let root = graph.as_object().ok_or_else(|| {
        rule_error(
            audio_config::codes::V25,
            "The routing graph is invalid: root must be an object.",
        )
    })?;
    if let Some(version) = root.get("schema_version") {
        let supported = version
            .as_u64()
            .is_some_and(|version| (1..=presets::PRESET_SCHEMA_VERSION).contains(&version));
        if !supported {
            return Err(rule_error(
                audio_config::codes::V25,
                "The routing graph is invalid: unsupported preset schema version.",
            ));
        }
    }
    let schema_version = root
        .get("schema_version")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let nodes = root.get("nodes").and_then(Value::as_array).ok_or_else(|| {
        rule_error(
            audio_config::codes::V25,
            "The routing graph is invalid: nodes must be an array.",
        )
    })?;
    let connections = root
        .get("connections")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            rule_error(
                audio_config::codes::V25,
                "The routing graph is invalid: connections must be an array.",
            )
        })?;
    if nodes.len() > NATIVE_GRAPH_NODE_LIMIT as usize {
        return Err(rule_error(
            audio_config::codes::V25,
            format!(
                "The routing graph is invalid: a graph may contain at most {NATIVE_GRAPH_NODE_LIMIT} nodes."
            ),
        ));
    }
    if connections.len() > NATIVE_GRAPH_CONNECTION_LIMIT {
        return Err(rule_error(
            audio_config::codes::V25,
            format!(
                "The routing graph is invalid: a graph may contain at most {NATIVE_GRAPH_CONNECTION_LIMIT} connections."
            ),
        ));
    }

    let limit = effective_plugin_node_limit(is_pro);
    let plugin_count = nodes
        .iter()
        .filter(|node| node.get("type").and_then(Value::as_str) == Some("plugin"))
        .count();
    if plugin_count as u64 > limit as u64 {
        if is_pro {
            return Err(format!(
                "graph contains {plugin_count} plug-in nodes; the maximum is {limit}"
            ));
        }
        return Err(format!(
            "Free tier is limited to {FREE_TIER_VST3_NODE_LIMIT} VST3 nodes. Please purchase PatchTray Pro."));
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Kind {
        Input,
        Plugin,
        Output,
        MidiInput,
    }
    struct NodeInfo {
        kind: Kind,
        inputs: usize,
        outputs: usize,
    }

    let mut index = HashMap::<String, usize>::new();
    let mut info = Vec::<NodeInfo>::with_capacity(nodes.len());
    let mut input_count = 0usize;
    let mut output_count = 0usize;
    let mut midi_input_count = 0usize;
    let mut output_owners = HashMap::<u32, String>::new();
    for node in nodes {
        let id = node
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                rule_error(
                    audio_config::codes::V25,
                    "The routing graph is invalid: every node needs an id.",
                )
            })?;
        if index.contains_key(id) {
            return Err(rule_error(
                audio_config::codes::V25,
                format!("The routing graph is invalid: duplicate node id {id}."),
            ));
        }
        let kind = match node.get("type").and_then(Value::as_str) {
            Some("input") => Kind::Input,
            Some("plugin") => Kind::Plugin,
            Some("output") => Kind::Output,
            Some("midi_input") => Kind::MidiInput,
            Some(kind) if kind.starts_with("midi") => {
                return Err(midi_route_error(format!(
                    "unsupported MIDI node kind \"{kind}\""
                )))
            }
            _ => {
                return Err(rule_error(
                    audio_config::codes::V25,
                    "The routing graph is invalid: unsupported node type.",
                ))
            }
        };
        let default_inputs = if matches!(kind, Kind::Input | Kind::MidiInput) {
            0
        } else {
            2
        };
        let default_outputs = if matches!(kind, Kind::Output | Kind::MidiInput) {
            0
        } else {
            2
        };
        let mut inputs = node
            .get("num_inputs")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(default_inputs);
        let mut outputs = node
            .get("num_outputs")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(default_outputs);
        if kind == Kind::MidiInput {
            if schema_version < 3 {
                return Err(midi_route_error(
                    "MIDI input nodes require preset schema version 3",
                ));
            }
            midi_input_count += 1;
            if midi_input_count > MAX_MIDI_INPUT_NODES {
                return Err(midi_route_error(format!(
                    "a graph may contain at most {MAX_MIDI_INPUT_NODES} MIDI input nodes"
                )));
            }
            validate_midi_binding(node)?;
            if node.get("device_binding").is_some() {
                return Err(midi_route_error(
                    "MIDI input nodes cannot have an audio device binding",
                ));
            }
            let invalid_input_count = node
                .get("num_inputs")
                .is_some_and(|value| value.as_u64() != Some(0));
            let invalid_output_count = node
                .get("num_outputs")
                .is_some_and(|value| value.as_u64() != Some(0));
            if invalid_input_count || invalid_output_count || inputs != 0 || outputs != 0 {
                return Err(midi_route_error(
                    "MIDI input nodes cannot expose audio channels",
                ));
            }
        } else if node.get("midi_binding").is_some() {
            return Err(midi_route_error(
                "only midi_input nodes may have a MIDI binding",
            ));
        } else if kind == Kind::Input || kind == Kind::Output {
            let binding = binding_for_node(node)?;
            let width = binding.channels.len();
            if kind == Kind::Input {
                input_count += 1;
                if inputs != 0 || outputs != width {
                    return Err(rule_error(
                        audio_config::codes::V6,
                        "Choose one channel for mono or one adjacent L/R pair for stereo.",
                    ));
                }
                outputs = width;
                if let Some(caps) = capabilities {
                    for channel in &binding.channels {
                        if *channel as usize >= caps.input_channel_names.len() {
                            return Err(rule_error(audio_config::codes::V7, format!(
                                "“{id}” references input channel {}, but this device exposes channels 1–{}.",
                                channel + 1, caps.input_channel_names.len())));
                        }
                    }
                }
            } else {
                output_count += 1;
                if outputs != 0 || inputs != width {
                    return Err(rule_error(
                        audio_config::codes::V6,
                        "Choose one channel for mono or one adjacent L/R pair for stereo.",
                    ));
                }
                inputs = width;
                if let Some(caps) = capabilities {
                    for channel in &binding.channels {
                        if *channel as usize >= caps.output_channel_names.len() {
                            return Err(rule_error(audio_config::codes::V7, format!(
                                "“{id}” references output channel {}, but this device exposes channels 1–{}.",
                                channel + 1, caps.output_channel_names.len())));
                        }
                    }
                }
                for channel in binding.channels {
                    if let Some(owner) = output_owners.insert(channel, id.to_string()) {
                        return Err(rule_error(audio_config::codes::V9, format!(
                            "Output channel {} is already owned by “{owner}”. Sum signals before a single output node.",
                            channel + 1)));
                    }
                }
            }
        } else if node.get("device_binding").is_some() {
            return Err(rule_error(
                audio_config::codes::V25,
                "The routing graph is invalid: only I/O nodes may have device bindings.",
            ));
        }
        index.insert(id.to_string(), info.len());
        info.push(NodeInfo {
            kind,
            inputs,
            outputs,
        });
    }
    if !is_pro
        && (input_count > FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION
            || output_count > FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION)
    {
        return Err(FREE_TIER_IO_UPSELL_MESSAGE.to_string());
    }
    if input_count == 0 || output_count == 0 {
        return Err(rule_error(
            audio_config::codes::V15,
            "A runnable graph needs at least one input node and one output node.",
        ));
    }

    let mut adjacency = vec![Vec::<usize>::new(); info.len()];
    let mut indegree = vec![0usize; info.len()];
    let mut audio_tuples = HashSet::<(usize, usize, usize, usize)>::new();
    let mut midi_tuples = HashSet::<(usize, usize)>::new();
    let legacy_connections = schema_version <= 2;
    let mut midi_connection_count = 0usize;
    for connection in connections {
        let connection_kind = match connection.get("kind") {
            Some(Value::String(kind)) if kind == "audio" => "audio",
            Some(Value::String(kind)) if kind == "midi" && !legacy_connections => "midi",
            Some(Value::String(kind)) if kind == "midi" => {
                return Err(midi_route_error(
                    "MIDI connections require preset schema version 3",
                ))
            }
            None if legacy_connections => "audio",
            None => return Err(midi_route_error("every v3 connection needs a kind")),
            _ => return Err(midi_route_error("the connection kind is unsupported")),
        };
        let source_id = connection
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_id = connection
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("");
        let endpoint_error = || {
            if connection_kind == "midi" {
                midi_route_error("the connection references an unknown endpoint")
            } else {
                rule_error(
                    audio_config::codes::V25,
                    "The routing graph is invalid: connection references an unknown endpoint.",
                )
            }
        };
        let source = *index.get(source_id).ok_or_else(&endpoint_error)?;
        let target = *index.get(target_id).ok_or_else(endpoint_error)?;

        if connection_kind == "audio" {
            if connection.as_object().is_some_and(|connection| {
                connection.keys().any(|field| {
                    !matches!(
                        field.as_str(),
                        "kind"
                            | "source"
                            | "source_channel"
                            | "target"
                            | "target_channel"
                            | "filter"
                    )
                })
            }) {
                return Err(rule_error(
                    audio_config::codes::V25,
                    "The routing graph is invalid: audio connection contains an unsupported field.",
                ));
            }
            if connection.get("filter").is_some() {
                return Err(midi_route_error(
                    "audio connections cannot have a MIDI channel filter",
                ));
            }
            let source_channel = connection
                .get("source_channel")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| {
                    rule_error(
                        audio_config::codes::V25,
                        "The routing graph is invalid: audio connections require a source channel.",
                    )
                })?;
            let target_channel = connection
                .get("target_channel")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| {
                    rule_error(
                        audio_config::codes::V25,
                        "The routing graph is invalid: audio connections require a target channel.",
                    )
                })?;
            if matches!(info[source].kind, Kind::Output | Kind::MidiInput)
                || matches!(info[target].kind, Kind::Input | Kind::MidiInput)
                || source_channel >= info[source].outputs
                || target_channel >= info[target].inputs
            {
                return Err(rule_error(
                    audio_config::codes::V25,
                    "The routing graph is invalid: connection direction or channel is invalid.",
                ));
            }
            if !audio_tuples.insert((source, source_channel, target, target_channel)) {
                return Err(rule_error(
                    audio_config::codes::V24,
                    "This channel connection already exists and would duplicate the signal.",
                ));
            }
        } else {
            if connection.as_object().is_some_and(|connection| {
                connection
                    .keys()
                    .any(|field| !matches!(field.as_str(), "kind" | "source" | "target" | "filter"))
            }) {
                return Err(midi_route_error(
                    "the connection contains an unsupported field",
                ));
            }
            midi_connection_count += 1;
            if midi_connection_count > MAX_MIDI_CONNECTIONS {
                return Err(midi_route_error(format!(
                    "a graph may contain at most {MAX_MIDI_CONNECTIONS} MIDI connections"
                )));
            }
            if connection.get("source_channel").is_some()
                || connection.get("target_channel").is_some()
            {
                return Err(midi_route_error(
                    "MIDI connections cannot contain audio channel indices",
                ));
            }
            if info[source].kind != Kind::MidiInput {
                return Err(midi_route_error(
                    "a MIDI connection must start at a MIDI input node",
                ));
            }
            if info[target].kind != Kind::Plugin {
                return Err(midi_target_error(&nodes[target], target_id));
            }
            let accepts_midi = nodes[target]
                .get("accepts_midi")
                .or_else(|| nodes[target].get("acceptsMidi"))
                .and_then(Value::as_bool);
            if accepts_midi == Some(false) {
                return Err(midi_target_error(&nodes[target], target_id));
            }
            validate_midi_filter(connection)?;
            if !midi_tuples.insert((source, target)) {
                return Err(midi_route_error("this MIDI connection already exists"));
            }
        }
        adjacency[source].push(target);
        indegree[target] += 1;
    }
    let mut queue: VecDeque<usize> = indegree
        .iter()
        .enumerate()
        .filter_map(|(i, degree)| (*degree == 0).then_some(i))
        .collect();
    let mut visited = 0usize;
    while let Some(node) = queue.pop_front() {
        visited += 1;
        for target in &adjacency[node] {
            indegree[*target] -= 1;
            if indegree[*target] == 0 {
                queue.push_back(*target);
            }
        }
    }
    if visited != info.len() {
        return Err(rule_error(
            audio_config::codes::V25,
            "The routing graph is invalid: graph contains a cycle.",
        ));
    }
    Ok(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph_with_plugins(count: usize) -> String {
        let nodes: Vec<String> = (0..count)
            .map(|i| format!(r#"{{"id":"p{i}","type":"plugin","path":"c:/p{i}.vst3"}}"#))
            .collect();
        format!(
            r#"{{"nodes":[{{"id":"in","type":"input"}},{},{{"id":"out","type":"output"}}],"connections":[]}}"#,
            nodes.join(",")
        )
    }

    #[test]
    fn free_tier_allows_four_vst3_nodes_and_rejects_five() {
        assert_eq!(
            authorize_graph(&graph_with_plugins(4), false).unwrap(),
            FREE_TIER_VST3_NODE_LIMIT
        );
        let error = authorize_graph(&graph_with_plugins(5), false).unwrap_err();
        assert!(error.contains("Free tier is limited to 4 VST3 nodes"));
    }

    #[test]
    fn pro_is_bounded_by_the_native_safety_limit() {
        assert_eq!(
            authorize_graph(&graph_with_plugins(5), true).unwrap(),
            NATIVE_GRAPH_NODE_LIMIT
        );
        assert_eq!(
            authorize_graph(&graph_with_plugins(NATIVE_GRAPH_NODE_LIMIT as usize), true).unwrap(),
            NATIVE_GRAPH_NODE_LIMIT
        );
        let error = authorize_graph(
            &graph_with_plugins(NATIVE_GRAPH_NODE_LIMIT as usize + 1),
            true,
        )
        .unwrap_err();
        assert!(error.contains("129 plug-in nodes"));
    }

    #[test]
    fn effective_limit_matches_the_tier() {
        assert_eq!(effective_plugin_node_limit(false), 4);
        assert_eq!(effective_plugin_node_limit(true), 128);
        // Pinned against patchtray::safety_limits::kGraphNodes. If the native
        // limit changes, update SafetyLimits.h and this constant together.
        assert_eq!(NATIVE_GRAPH_NODE_LIMIT, 128);
    }

    #[test]
    fn non_plugin_nodes_are_not_counted() {
        let io_only = r#"{"nodes":[{"id":"in","type":"input"},{"id":"out","type":"output"}],"connections":[]}"#;
        assert!(authorize_graph(io_only, false).is_ok());
    }

    #[test]
    fn malformed_graph_is_rejected_before_reaching_the_engine() {
        assert!(authorize_graph("not json", false).is_err());
        assert!(authorize_graph("not json", true).is_err());
    }

    #[test]
    fn oversized_graph_is_rejected_without_parsing() {
        let oversized = "x".repeat(state::MAX_ENGINE_COMMAND_PAYLOAD_BYTES + 1);
        let error = authorize_graph(&oversized, true).unwrap_err();
        assert!(error.contains("engine command payload"));
    }

    fn io_node(id: &str, kind: &str, channels: &[u32]) -> Value {
        let mode = if channels.len() == 1 {
            "mono"
        } else {
            "stereo"
        };
        serde_json::json!({
            "id": id,
            "type": kind,
            "num_inputs": if kind == "output" { channels.len() } else { 0 },
            "num_outputs": if kind == "input" { channels.len() } else { 0 },
            "device_binding": { "mode": mode, "channels": channels }
        })
    }

    #[test]
    fn session_allows_duplicate_inputs_but_rejects_duplicate_outputs_v9() {
        let allowed = serde_json::json!({
            "nodes": [
                io_node("in-a", "input", &[2,3]),
                io_node("in-b", "input", &[2,3]),
                io_node("out-a", "output", &[2,3])
            ],
            "connections": []
        });
        authorize_session_graph(&allowed, true, None).expect("duplicate input fan-out");

        let rejected = serde_json::json!({
            "nodes": [
                io_node("in-a", "input", &[2,3]),
                io_node("out-a", "output", &[2,3]),
                io_node("out-b", "output", &[2,3])
            ],
            "connections": []
        });
        let error = authorize_session_graph(&rejected, true, None).unwrap_err();
        assert!(error.contains("\"code\":\"V9\""));
        assert!(error.contains("Output channel 3 is already owned"));
    }

    #[test]
    fn free_tier_allows_one_io_node_per_direction_and_rejects_more() {
        let allowed = serde_json::json!({
            "nodes": [
                io_node("in", "input", &[0,1]),
                io_node("out", "output", &[0,1])
            ],
            "connections": []
        });
        assert_eq!(
            authorize_session_graph(&allowed, false, None).unwrap(),
            FREE_TIER_VST3_NODE_LIMIT
        );

        let too_many_inputs = serde_json::json!({
            "nodes": [
                io_node("in-a", "input", &[0,1]),
                io_node("in-b", "input", &[2,3]),
                io_node("out", "output", &[0,1])
            ],
            "connections": []
        });
        assert_eq!(
            authorize_session_graph(&too_many_inputs, false, None).unwrap_err(),
            FREE_TIER_IO_UPSELL_MESSAGE
        );

        let too_many_outputs = serde_json::json!({
            "nodes": [
                io_node("in", "input", &[0,1]),
                io_node("out-a", "output", &[0,1]),
                io_node("out-b", "output", &[2,3])
            ],
            "connections": []
        });
        assert_eq!(
            authorize_session_graph(&too_many_outputs, false, None).unwrap_err(),
            FREE_TIER_IO_UPSELL_MESSAGE
        );
    }

    #[test]
    fn pro_tier_allows_multiple_io_nodes_per_direction() {
        let graph = serde_json::json!({
            "nodes": [
                io_node("in-a", "input", &[0,1]),
                io_node("in-b", "input", &[2,3]),
                io_node("out-a", "output", &[0,1]),
                io_node("out-b", "output", &[2,3])
            ],
            "connections": []
        });
        assert_eq!(
            authorize_session_graph(&graph, true, None).unwrap(),
            NATIVE_GRAPH_NODE_LIMIT
        );
    }

    #[test]
    fn session_validates_stereo_shape_and_connection_duplicates() {
        let invalid_pair = serde_json::json!({
            "nodes": [
                io_node("in", "input", &[1,2]),
                io_node("out", "output", &[0,1])
            ],
            "connections": []
        });
        assert!(authorize_session_graph(&invalid_pair, true, None)
            .unwrap_err()
            .contains("\"code\":\"V6\""));

        let duplicate_edge = serde_json::json!({
            "nodes": [
                io_node("in", "input", &[0]),
                io_node("out", "output", &[0])
            ],
            "connections": [
                {"source":"in","source_channel":0,"target":"out","target_channel":0},
                {"source":"in","source_channel":0,"target":"out","target_channel":0}
            ]
        });
        assert!(authorize_session_graph(&duplicate_edge, true, None)
            .unwrap_err()
            .contains("\"code\":\"V24\""));
    }

    fn midi_session() -> Value {
        serde_json::json!({
            "schema_version": 3,
            "nodes": [
                io_node("in", "input", &[0, 1]),
                {
                    "id": "midi", "type": "midi_input",
                    "midi_binding": {
                        "identifier": "not-currently-connected-is-still-valid",
                        "name": "Saved Controller",
                        "protocol": "midi1"
                    }
                },
                {
                    "id": "plugin", "type": "plugin", "pluginLabel": "Synth",
                    "num_inputs": 2, "num_outputs": 2, "accepts_midi": true
                },
                io_node("out", "output", &[0, 1])
            ],
            "connections": [
                {
                    "kind": "audio", "source": "in", "source_channel": 0,
                    "target": "plugin", "target_channel": 0
                },
                {
                    "kind": "midi", "source": "midi", "target": "plugin",
                    "filter": {"channels": [1, 16]}
                }
            ]
        })
    }

    #[test]
    fn midi_session_accepts_saved_binding_without_hardware_lookup() {
        authorize_session_graph(&midi_session(), true, None)
            .expect("saved hardware identity is representable while disconnected");
    }

    #[test]
    fn midi_binding_is_required_only_on_midi_inputs() {
        for binding in [
            serde_json::json!(null),
            serde_json::json!({"identifier":"", "name":"Controller", "protocol":"midi1"}),
            serde_json::json!({"identifier":"id", "name":" ", "protocol":"midi1"}),
            serde_json::json!({"identifier":"id", "name":"Controller", "protocol":"midi2"}),
        ] {
            let mut graph = midi_session();
            graph["nodes"][1]["midi_binding"] = binding;
            assert!(authorize_session_graph(&graph, true, None)
                .unwrap_err()
                .contains("\"code\":\"MIDI-04\""));
        }

        let mut graph = midi_session();
        graph["nodes"][2]["midi_binding"] = serde_json::json!({
            "identifier": "id", "name": "Controller", "protocol": "midi1"
        });
        assert!(authorize_session_graph(&graph, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));

        let mut extra_binding_field = midi_session();
        extra_binding_field["nodes"][1]["midi_binding"]["device_index"] = 7.into();
        assert!(authorize_session_graph(&extra_binding_field, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));

        let mut audio_channels = midi_session();
        audio_channels["nodes"][1]["num_outputs"] = "two".into();
        assert!(authorize_session_graph(&audio_channels, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));
    }

    #[test]
    fn discriminated_connections_enforce_audio_and_midi_fields() {
        let mut missing_audio_channel = midi_session();
        missing_audio_channel["connections"][0]
            .as_object_mut()
            .unwrap()
            .remove("source_channel");
        assert!(authorize_session_graph(&missing_audio_channel, true, None)
            .unwrap_err()
            .contains("require a source channel"));

        let mut midi_with_audio_channel = midi_session();
        midi_with_audio_channel["connections"][1]["source_channel"] = 0.into();
        assert!(
            authorize_session_graph(&midi_with_audio_channel, true, None)
                .unwrap_err()
                .contains("\"code\":\"MIDI-04\"")
        );

        let mut v3_without_kind = midi_session();
        v3_without_kind["connections"][0]
            .as_object_mut()
            .unwrap()
            .remove("kind");
        assert!(authorize_session_graph(&v3_without_kind, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));

        let legacy = serde_json::json!({
            "schema_version": 2,
            "nodes": [io_node("in", "input", &[0]), io_node("out", "output", &[0])],
            "connections": [{
                "source": "in", "source_channel": 0,
                "target": "out", "target_channel": 0
            }]
        });
        authorize_session_graph(&legacy, true, None).expect("legacy audio discriminant");

        let mut legacy_midi = midi_session();
        legacy_midi["schema_version"] = 2.into();
        assert!(authorize_session_graph(&legacy_midi, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));
    }

    #[test]
    fn midi_filters_are_bounded_unique_channel_sets() {
        let mut all_channels = midi_session();
        all_channels["connections"][1]["filter"]["channels"] = serde_json::json!([]);
        authorize_session_graph(&all_channels, true, None)
            .expect("an empty list has the same all-channel meaning as an omitted filter");

        for channels in [
            serde_json::json!([0]),
            serde_json::json!([17]),
            serde_json::json!([1, 1]),
            serde_json::json!([1.5]),
        ] {
            let mut graph = midi_session();
            graph["connections"][1]["filter"]["channels"] = channels;
            assert!(authorize_session_graph(&graph, true, None)
                .unwrap_err()
                .contains("\"code\":\"MIDI-04\""));
        }
    }

    #[test]
    fn midi_endpoint_direction_capability_and_duplicates_use_stable_codes() {
        let mut unknown = midi_session();
        unknown["connections"][1]["source"] = "missing".into();
        assert!(authorize_session_graph(&unknown, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));

        let mut wrong_source = midi_session();
        wrong_source["connections"][1]["source"] = "plugin".into();
        assert!(authorize_session_graph(&wrong_source, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));

        let mut wrong_target = midi_session();
        wrong_target["connections"][1]["target"] = "out".into();
        assert!(authorize_session_graph(&wrong_target, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-03\""));

        let mut rejects_midi = midi_session();
        rejects_midi["nodes"][2]["accepts_midi"] = false.into();
        let error = authorize_session_graph(&rejects_midi, true, None).unwrap_err();
        assert!(error.contains("\"code\":\"MIDI-03\""));
        assert!(error.contains("Synth"));

        let mut duplicate = midi_session();
        let route = duplicate["connections"][1].clone();
        duplicate["connections"].as_array_mut().unwrap().push(route);
        assert!(authorize_session_graph(&duplicate, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));
    }

    #[test]
    fn midi_node_and_route_limits_are_enforced() {
        let mut too_many_nodes = midi_session();
        let nodes = too_many_nodes["nodes"].as_array_mut().unwrap();
        for index in 1..=32 {
            nodes.push(serde_json::json!({
                "id": format!("midi-{index}"),
                "type": "midi_input",
                "midi_binding": {
                    "identifier": format!("id-{index}"),
                    "name": format!("Controller {index}"),
                    "protocol": "midi1"
                }
            }));
        }
        assert!(authorize_session_graph(&too_many_nodes, true, None)
            .unwrap_err()
            .contains("at most 32 MIDI input nodes"));

        let mut too_many_routes = serde_json::json!({
            "schema_version": 3,
            "nodes": [io_node("in", "input", &[0]), io_node("out", "output", &[0])],
            "connections": []
        });
        for source in 0..32 {
            too_many_routes["nodes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "id": format!("midi-{source}"), "type": "midi_input",
                    "midi_binding": {
                        "identifier": format!("id-{source}"),
                        "name": format!("Controller {source}"), "protocol": "midi1"
                    }
                }));
        }
        for target in 0..9 {
            too_many_routes["nodes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "id": format!("plugin-{target}"), "type": "plugin", "accepts_midi": true
                }));
        }
        for route in 0..=MAX_MIDI_CONNECTIONS {
            too_many_routes["connections"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "kind": "midi",
                    "source": format!("midi-{}", route % 32),
                    "target": format!("plugin-{}", route / 32)
                }));
        }
        assert!(authorize_session_graph(&too_many_routes, true, None)
            .unwrap_err()
            .contains("at most 256 MIDI connections"));
    }

    #[test]
    fn unsupported_midi_node_kind_uses_midi_04() {
        let mut graph = midi_session();
        graph["nodes"][1]["type"] = "midi_output".into();
        assert!(authorize_session_graph(&graph, true, None)
            .unwrap_err()
            .contains("\"code\":\"MIDI-04\""));
    }
}
