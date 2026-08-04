import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react";
import type { Node } from "@xyflow/react";
import type { DialogOptions } from "../../components/AppDialog";
import type { ToastOptions } from "../../components/AppToast";
import {
  FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION,
  FREE_TIER_IO_UPSELL_MESSAGE,
} from "../../constants";
import type {
  AppSettings,
  DeviceAffinity,
  DeviceBinding,
  DeviceCapabilities,
  PatchNodeData,
} from "../../types";
import { nodeBinding, validateIoBindings } from "../graphModel";
import type { FlowPosition } from "../types";
import type {
  DeleteGraphElementsRequest,
  DeleteGraphElementsResult,
} from "./useGraphEditor";

type ShowToast = (message: string, options?: ToastOptions) => void;
type ShowAlert = (options: DialogOptions | string) => Promise<void>;

type UseIoNodesOptions = {
  nodes: Node<PatchNodeData>[];
  nodesRef: MutableRefObject<Node<PatchNodeData>[]>;
  setNodes: Dispatch<SetStateAction<Node<PatchNodeData>[]>>;
  deleteGraphElementsWithHistory: (
    request: DeleteGraphElementsRequest,
  ) => Promise<DeleteGraphElementsResult>;
  /**
   * Called at the exact point an I/O node will actually be inserted (after
   * entitlement and binding checks pass). Used to commit a history entry.
   */
  onBeforeGraphMutation: () => void;
  deviceCapabilities: DeviceCapabilities | null;
  deviceDriverName: string;
  selectedDevice: string;
  isProActive: boolean;
  settingsRef: MutableRefObject<AppSettings>;
  showDialogAlert: ShowAlert;
  showToast: ShowToast;
  openLicenseSettings: () => void;
};

/** Owns device I/O node limits, bindings, validation, and affinity. */
export function useIoNodes({
  nodes,
  nodesRef,
  setNodes,
  deleteGraphElementsWithHistory,
  onBeforeGraphMutation,
  deviceCapabilities,
  deviceDriverName,
  selectedDevice,
  isProActive,
  settingsRef,
  showDialogAlert,
  showToast,
  openLicenseSettings,
}: UseIoNodesOptions) {
  const nextIoNodeId = useRef(1);

  const applyBindingRemap = useCallback((bindings: Record<string, DeviceBinding>) => {
    setNodes((current) => current.map((node) => {
      const binding = bindings[node.id];
      if (!binding) return node;
      return {
        ...node,
        data: {
          ...node.data,
          device_binding: { mode: binding.mode, channels: [...binding.channels] },
          selectedChannels: [...binding.channels],
          portType: binding.mode,
          channels: binding.channels.length,
        },
      };
    }));
  }, [setNodes]);

  const deleteIoNode = useCallback((id: string) => {
    const node = nodesRef.current.find((candidate) => candidate.id === id);
    if (!node || (node.data.type !== "input" && node.data.type !== "output")) return;
    void deleteGraphElementsWithHistory({ nodeIds: [id] })
      .then((result) => {
        if (result.protectedNodeIds.includes(id)) {
          showToast(`the graph must keep at least one ${node.data.type} node`, { type: "warning" });
        }
      })
      .catch((error) => {
        showToast(String(error).toLowerCase(), { type: "error" });
      });
  }, [deleteGraphElementsWithHistory, nodesRef, showToast]);

  const addIoNode = useCallback(async (kind: "input" | "output", position: FlowPosition) => {
    const current = nodesRef.current;
    const existingCount = current.filter((node) => node.data.type === kind).length;
    if (!isProActive && existingCount >= FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION) {
      await showDialogAlert({
        title: "system // pro feature",
        message: FREE_TIER_IO_UPSELL_MESSAGE,
        confirmLabel: "ok",
      });
      openLicenseSettings();
      return;
    }

    const configuredNames = kind === "input"
      ? deviceCapabilities?.input_channel_names
      : deviceCapabilities?.output_channel_names;
    const boundChannels = current
      .filter((node) => node.data.type === kind)
      .flatMap((node) => nodeBinding(node)?.channels ?? []);
    const channelCount = configuredNames?.length ?? Math.max(2, ...boundChannels.map((channel) => channel + 1));
    const occupied = new Set(
      kind === "output"
        ? current
            .filter((node) => node.data.type === "output")
            .flatMap((node) => nodeBinding(node)?.channels ?? [])
        : [],
    );

    let binding: DeviceBinding | null = null;
    for (let channel = 0; channel + 1 < channelCount; channel += 2) {
      if (kind === "input" || (!occupied.has(channel) && !occupied.has(channel + 1))) {
        binding = { mode: "stereo", channels: [channel, channel + 1] };
        break;
      }
    }
    if (!binding) {
      const mono = Array.from({ length: channelCount }, (_, channel) => channel)
        .find((channel) => kind === "input" || !occupied.has(channel));
      if (mono !== undefined) binding = { mode: "mono", channels: [mono] };
    }
    if (!binding) {
      showToast("all available output channels are already owned", { type: "warning" });
      return;
    }

    // The node will actually be inserted: commit the pre-change history entry
    // and write refs + state synchronously so rapid commands stay current.
    onBeforeGraphMutation();
    const ordinal = current.filter((node) => node.data.type === kind).length + 1;
    const id = `device-${kind}-${Date.now()}-${nextIoNodeId.current++}`;
    const next = [...current, {
      id,
      type: "patch",
      position,
      draggable: true,
      deletable: true,
      data: {
        label: `Device ${kind === "input" ? "Input" : "Output"} ${ordinal}`,
        type: kind,
        channels: binding.channels.length,
        portType: binding.mode,
        selectedChannels: [...binding.channels],
        device_binding: binding,
        driverName: deviceDriverName,
      },
    }];
    nodesRef.current = next;
    setNodes(next);
  }, [
    deviceCapabilities,
    deviceDriverName,
    isProActive,
    nodesRef,
    onBeforeGraphMutation,
    openLicenseSettings,
    setNodes,
    showDialogAlert,
    showToast,
  ]);

  const bindingErrors = useMemo(
    () => validateIoBindings(nodes, deviceCapabilities),
    [deviceCapabilities, nodes],
  );
  const hasInvalidBindings = bindingErrors.size > 0;

  const currentDeviceAffinity = useMemo<DeviceAffinity | undefined>(() => {
    const config = settingsRef.current.audio_device;
    const layoutFingerprint = deviceCapabilities?.layout_fingerprint ?? config?.last_layout_fingerprint;
    if (!config || !layoutFingerprint) return undefined;
    return {
      backend: config.backend,
      juce_type_name: config.juce_type_name,
      input_endpoint_id: config.input_endpoint_id,
      output_endpoint_id: config.output_endpoint_id,
      container_id: config.container_id,
      input_endpoint_name: config.input_endpoint_name,
      output_endpoint_name: config.output_endpoint_name,
      layout_fingerprint: layoutFingerprint,
    };
  }, [deviceCapabilities?.layout_fingerprint, selectedDevice, settingsRef]);
  const currentDeviceAffinityRef = useRef(currentDeviceAffinity);

  useEffect(() => {
    currentDeviceAffinityRef.current = currentDeviceAffinity;
  }, [currentDeviceAffinity]);

  useEffect(() => {
    setNodes((current) => {
      let changed = false;
      const next = current.map((node) => {
        if (node.data.type !== "input" && node.data.type !== "output") return node;
        const bindingError = bindingErrors.get(node.id);
        if (node.data.bindingError === bindingError) return node;
        changed = true;
        return { ...node, data: { ...node.data, bindingError } };
      });
      return changed ? next : current;
    });
  }, [bindingErrors, setNodes]);

  return {
    applyBindingRemap,
    deleteIoNode,
    addIoNode,
    hasInvalidBindings,
    currentDeviceAffinity,
    currentDeviceAffinityRef,
  };
}
