import type { Node } from "@xyflow/react";
import type {
  DeviceBinding,
  DeviceCapabilities,
  PatchNodeData,
} from "../types";
import { INITIAL_DEVICE_STATE } from "./defaults";

/**
 * Next free "<stem> <n>" for a save-as prompt: bump a trailing number when the
 * name already has one, otherwise start at 2, then skip names already taken.
 */
export function suggestPresetName(base: string, existing: string[]): string {
  const trimmed = base.trim() || "Preset";
  const numbered = /^(.*?)\s*(\d+)$/.exec(trimmed);
  const stem = numbered ? numbered[1].trim() || trimmed : trimmed;
  const taken = new Set(existing.map((preset) => preset.toLowerCase()));
  let ordinal = numbered ? Number(numbered[2]) + 1 : 2;
  while (taken.has(`${stem} ${ordinal}`.toLowerCase())) ordinal += 1;
  return `${stem} ${ordinal}`;
}

export function isEditableContextTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return (
    target.isContentEditable ||
    target.closest("input, textarea, select, [contenteditable]") !== null
  );
}

export function nodeBinding(node: Node<PatchNodeData>): DeviceBinding | null {
  if (node.data.type !== "input" && node.data.type !== "output") return null;
  const channels = node.data.device_binding?.channels ?? node.data.selectedChannels ?? [0, 1];
  return {
    mode: node.data.device_binding?.mode ?? node.data.portType ?? (channels.length === 1 ? "mono" : "stereo"),
    channels: [...channels],
  };
}

export function validateIoBindings(
  nodes: Node<PatchNodeData>[],
  capabilities: DeviceCapabilities | null,
): Map<string, string> {
  const errors = new Map<string, string>();
  const outputOwners = new Map<number, string[]>();
  for (const node of nodes) {
    const binding = nodeBinding(node);
    if (!binding) continue;
    const { channels, mode } = binding;
    const shapeValid =
      (mode === "mono" && channels.length === 1) ||
      (mode === "stereo" && channels.length === 2 && channels[0] % 2 === 0 && channels[1] === channels[0] + 1);
    if (!shapeValid || new Set(channels).size !== channels.length || channels.some((channel) => !Number.isInteger(channel) || channel < 0)) {
      errors.set(node.id, "Choose one channel for mono or one adjacent L/R pair for stereo.");
      continue;
    }
    const available = node.data.type === "input"
      ? capabilities?.input_channel_names.length
      : capabilities?.output_channel_names.length;
    const unavailableChannel = available === undefined
      ? undefined
      : channels.find((channel) => channel >= available);
    if (available !== undefined && unavailableChannel !== undefined) {
      errors.set(
        node.id,
        `“${node.data.label}” references ${node.data.type} channel ${unavailableChannel + 1}, but this device exposes channels 1–${available}.`,
      );
    }
    if (node.data.type === "output") {
      for (const channel of channels) {
        const owners = outputOwners.get(channel) ?? [];
        owners.push(node.id);
        outputOwners.set(channel, owners);
      }
    }
  }
  for (const [channel, owners] of outputOwners) {
    if (owners.length < 2) continue;
    const firstOwner = nodes.find((node) => node.id === owners[0]);
    for (const owner of owners.slice(1)) {
      errors.set(
        owner,
        `Output channel ${channel + 1} is already owned by “${firstOwner?.data.label ?? owners[0]}”. Sum signals before a single output node.`,
      );
    }
  }
  return errors;
}

export function genericChannelNames(count: number, direction: "input" | "output"): string[] {
  return Array.from({ length: Math.max(1, count) }, (_, index) => `${direction} ${index + 1}`);
}

export function createInitialNodes(): Node<PatchNodeData>[] {
  return [
    {
      id: "device-input-1",
      type: "patch",
      position: { x: 50, y: 180 },
      draggable: true,
      // The shared graph deletion policy, rather than a permanently protected
      // node, keeps the final input alive. This lets either input be removed
      // once the graph contains more than one.
      deletable: true,
      data: {
        label: "Device Input",
        type: "input",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        device_binding: { mode: "stereo", channels: [0, 1] },
        driverName: INITIAL_DEVICE_STATE.driver_name,
      },
    },
    {
      id: "device-output-1",
      type: "patch",
      position: { x: 820, y: 180 },
      draggable: true,
      deletable: true,
      data: {
        label: "Device Output",
        type: "output",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        device_binding: { mode: "stereo", channels: [0, 1] },
        driverName: INITIAL_DEVICE_STATE.driver_name,
      },
    },
  ];
}
