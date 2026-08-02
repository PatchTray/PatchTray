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

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Input,
        Plugin,
        Output,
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
            _ => {
                return Err(rule_error(
                    audio_config::codes::V25,
                    "The routing graph is invalid: unsupported node type.",
                ))
            }
        };
        let default_inputs = if kind == Kind::Input { 0 } else { 2 };
        let default_outputs = if kind == Kind::Output { 0 } else { 2 };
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
        if kind == Kind::Input || kind == Kind::Output {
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
    let mut tuples = HashSet::<(usize, usize, usize, usize)>::new();
    for connection in connections {
        let source_id = connection
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_id = connection
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("");
        let source = *index.get(source_id).ok_or_else(|| {
            rule_error(
                audio_config::codes::V25,
                "The routing graph is invalid: connection references an unknown endpoint.",
            )
        })?;
        let target = *index.get(target_id).ok_or_else(|| {
            rule_error(
                audio_config::codes::V25,
                "The routing graph is invalid: connection references an unknown endpoint.",
            )
        })?;
        let source_channel = connection
            .get("source_channel")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0);
        let target_channel = connection
            .get("target_channel")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0);
        if info[source].kind == Kind::Output
            || info[target].kind == Kind::Input
            || source_channel >= info[source].outputs
            || target_channel >= info[target].inputs
        {
            return Err(rule_error(
                audio_config::codes::V25,
                "The routing graph is invalid: connection direction or channel is invalid.",
            ));
        }
        if !tuples.insert((source, source_channel, target, target_channel)) {
            return Err(rule_error(
                audio_config::codes::V24,
                "This channel connection already exists and would duplicate the signal.",
            ));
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
}
