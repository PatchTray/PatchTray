//! Entitlement policy for routing graphs.
//!
//! Every graph that reaches the C++ engine must first be authorized here, and
//! the resulting effective plugin-node limit travels with the command so the
//! engine can validate it a second time. There is exactly one way to enqueue a
//! `SET_GRAPH` command — `state::apply_authorized_graph` — and any future graph
//! source (import, migration, scripting) must go through it rather than
//! reaching for `state::enqueue_engine_command` directly.

use crate::presets;
use crate::state;

/// Free tier may host at most four VST3 plug-ins in a graph.
pub const FREE_TIER_VST3_NODE_LIMIT: u32 = 4;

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
        let error =
            authorize_graph(&graph_with_plugins(NATIVE_GRAPH_NODE_LIMIT as usize + 1), true)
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
}
