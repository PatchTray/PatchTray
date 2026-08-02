/**
 * Device-switch binding remap — the V7 escape hatch.
 *
 * Switching to a device with fewer channels leaves I/O nodes pointing at
 * channels that no longer exist. `apply_audio_session` rejects that graph
 * outright (V7, graph_policy.rs), and the transaction rolls back — so the
 * device never opens and the canvas still shows the *old* device's layout,
 * leaving no way to know what to rebind to.
 *
 * These helpers let the picker resolve it in place: it already holds the new
 * capabilities, so it can offer the exact channels the incoming device has.
 * Nothing is rebound without the user confirming it — the plan's rule is to
 * report stale bindings, never silently rebase them.
 */

import type { DeviceBinding, DeviceCapabilities } from "../types";

export interface RemapRow {
  nodeId: string;
  /** "device input 2" — matches how App labels I/O nodes. */
  label: string;
  direction: "input" | "output";
  current: DeviceBinding;
  /** Pre-filled suggestion, or null when the device has nothing free. */
  proposed: DeviceBinding | null;
}

interface SerializedNode {
  id: string;
  type: string;
  device_binding?: DeviceBinding | null;
  [key: string]: unknown;
}

interface SerializedGraph {
  nodes: SerializedNode[];
  connections?: Array<{
    source: string;
    source_channel: number;
    target: string;
    target_channel: number;
  }>;
  [key: string]: unknown;
}

export function formatBindingChannels(binding: DeviceBinding): string {
  return `ch ${binding.channels.map((channel) => channel + 1).join("+")}`;
}

/** Every binding the device can express, canonical stereo pairs plus monos. */
export function bindingOptions(channelCount: number): DeviceBinding[] {
  const options: DeviceBinding[] = [];
  for (let channel = 0; channel + 1 < channelCount; channel += 2) {
    options.push({ mode: "stereo", channels: [channel, channel + 1] });
  }
  for (let channel = 0; channel < channelCount; channel += 1) {
    options.push({ mode: "mono", channels: [channel] });
  }
  return options;
}

function inRange(binding: DeviceBinding, channelCount: number): boolean {
  return binding.channels.every((channel) => channel >= 0 && channel < channelCount);
}

/**
 * Nearest surviving binding: keep the shape if the device still offers one,
 * otherwise drop to the other shape rather than giving up. Ranked by distance
 * from the original channel so the choice stays recognisable.
 */
export function proposeBinding(
  current: DeviceBinding,
  channelCount: number,
  /** Output channels already spoken for; null for inputs, which may fan out. */
  owned: ReadonlySet<number> | null,
): DeviceBinding | null {
  const prefer = current.channels[0] ?? 0;
  const all = bindingOptions(channelCount);
  const sameShape = all.filter((option) => option.mode === current.mode);
  const otherShape = all.filter((option) => option.mode !== current.mode);

  for (const group of [sameShape, otherShape]) {
    const free = group.filter(
      (option) => owned === null || option.channels.every((channel) => !owned.has(channel)),
    );
    if (free.length === 0) continue;
    free.sort(
      (a, b) => Math.abs(a.channels[0] - prefer) - Math.abs(b.channels[0] - prefer)
        || a.channels[0] - b.channels[0],
    );
    return free[0];
  }
  return null;
}

function parseGraph(graphJson: string): SerializedGraph | null {
  try {
    const graph = JSON.parse(graphJson) as SerializedGraph;
    return Array.isArray(graph.nodes) ? graph : null;
  } catch {
    return null;
  }
}

/**
 * Rows for every I/O node the incoming device cannot satisfy. Empty means the
 * graph applies as-is.
 */
export function planBindingRemap(
  graphJson: string | undefined,
  capabilities: DeviceCapabilities,
): RemapRow[] {
  const graph = graphJson ? parseGraph(graphJson) : null;
  if (!graph) return [];

  const counts = {
    input: capabilities.input_channel_names.length,
    output: capabilities.output_channel_names.length,
  };
  const ioNodes = graph.nodes.filter(
    (node) => node.type === "input" || node.type === "output",
  );

  // Outputs that still fit keep their channels, so proposals must route around
  // them — two output nodes may never own the same channel (V9).
  const owned = new Set<number>();
  for (const node of ioNodes) {
    if (node.type !== "output" || !node.device_binding) continue;
    if (inRange(node.device_binding, counts.output)) {
      node.device_binding.channels.forEach((channel) => owned.add(channel));
    }
  }

  const rows: RemapRow[] = [];
  const ordinals = { input: 0, output: 0 };
  for (const node of ioNodes) {
    const direction = node.type as "input" | "output";
    ordinals[direction] += 1;
    const binding = node.device_binding;
    if (!binding) continue;
    if (inRange(binding, counts[direction])) continue;

    const proposed = proposeBinding(
      binding,
      counts[direction],
      direction === "output" ? owned : null,
    );
    if (proposed && direction === "output") {
      proposed.channels.forEach((channel) => owned.add(channel));
    }
    rows.push({
      nodeId: node.id,
      label: `device ${direction} ${ordinals[direction]}`,
      direction,
      current: binding,
      proposed,
    });
  }
  return rows;
}

/**
 * Rewrite the serialized graph with the chosen bindings.
 *
 * `num_inputs`/`num_outputs` track the binding width, and per-channel
 * connections are pruned when a node narrows — a stereo node dropping to mono
 * would otherwise leave connections addressing a channel it no longer has.
 */
export function applyRemapToGraph(
  graphJson: string,
  chosen: Record<string, DeviceBinding>,
): string {
  const graph = parseGraph(graphJson);
  if (!graph) return graphJson;

  const widths = new Map<string, number>();
  graph.nodes = graph.nodes.map((node) => {
    const binding = chosen[node.id];
    if (!binding) return node;
    const width = binding.channels.length;
    widths.set(node.id, width);
    return {
      ...node,
      device_binding: { mode: binding.mode, channels: [...binding.channels] },
      num_inputs: node.type === "input" ? 0 : width,
      num_outputs: node.type === "output" ? 0 : width,
    };
  });

  if (Array.isArray(graph.connections) && widths.size > 0) {
    graph.connections = graph.connections.filter((connection) => {
      const sourceWidth = widths.get(connection.source);
      const targetWidth = widths.get(connection.target);
      if (sourceWidth !== undefined && connection.source_channel >= sourceWidth) return false;
      if (targetWidth !== undefined && connection.target_channel >= targetWidth) return false;
      return true;
    });
  }

  return JSON.stringify(graph);
}
