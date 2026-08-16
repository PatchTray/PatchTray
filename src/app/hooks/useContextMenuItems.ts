import { useMemo } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Edge, Node, ReactFlowInstance } from "@xyflow/react";
import type { DialogOptions } from "../../components/AppDialog";
import type { ToastOptions } from "../../components/AppToast";
import type { ContextMenuItem } from "../../components/ContextMenu";
import type { SettingsTab } from "../../components/SettingsDialog";
import { FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION } from "../../constants";
import type { PatchNodeData, PluginLibraryItem } from "../../types";
import type { GraphCommandId } from "../graphCommands";
import type { FlowPosition, GraphContextMenuState } from "../types";
import { edgeSignalKind } from "../../utils/graphUtils";
import { getGraphSnapshot, useGraphStructureRevision } from "../../stores/graphStore";

type ShowToast = (message: string, options?: ToastOptions) => void;
type ShowConfirm = (options: DialogOptions | string) => Promise<boolean>;

type ContextMenuActions = {
  closeEditor: (id: string) => void;
  openEditor: (id: string, name?: string) => void;
  toggleConfigure: (id: string) => void;
  resetParamPages: (id: string) => void;
  toggleBypass: (id: string) => void;
  deletePlugin: (id: string) => void;
  deleteIoNode: (id: string) => void;
  addIoNode: (kind: "input" | "output", position: FlowPosition) => void | Promise<void>;
  addMidiInput: (position: FlowPosition) => void | Promise<void>;
  addPluginByPath: (name: string, path: string, position?: FlowPosition) => void | Promise<unknown>;
  togglePluginDisabled: (path: string) => void | Promise<void>;
  retryPluginLoad: (path: string) => void | Promise<void>;
  fitView: () => void;
  resetZoom: () => void;
  toggleMiniMap: () => void;
  clearGraph: () => void;
  savePreset: () => void;
  savePresetAs: () => void;
  /** Shared graph commands: the context node is targeted even if the
      right-click did not select it (explicit ID, not select-then-run). */
  cutNode: (id: string) => void;
  copyNode: (id: string) => void;
  duplicateNode: (id: string) => void;
  deleteEdge: (id: string) => void;
  pasteAt: (position: FlowPosition) => void;
  configureMidiEdge: (id: string) => void;
  sendMidiPanic: (target: { kind: "plugin" | "source" | "all"; node_id?: string; identifier?: string }) => void;
};

type UseContextMenuItemsOptions = {
  contextMenu: GraphContextMenuState | null;
  filteredPlugins: PluginLibraryItem[];
  isProActive: boolean;
  selectedPreset: string;
  showMiniMap: boolean;
  reactFlowInstance: ReactFlowInstance<Node<PatchNodeData>, Edge> | null;
  setSettingsOpen: (open: boolean) => void;
  setActiveTab: (tab: SettingsTab) => void;
  setPortConfigNodeId: (id: string | null) => void;
  showDialogConfirm: ShowConfirm;
  showToast: ShowToast;
  actions: ContextMenuActions;
  /** Platform-formatted shortcut hints (from `formatGraphShortcut`). */
  hints: Record<GraphCommandId, string[]>;
  /** Whether an in-memory graph payload is available (pane paste item). */
  hasInMemoryClipboard: boolean;
};

export function useContextMenuItems({
  contextMenu,
  filteredPlugins,
  isProActive,
  selectedPreset,
  showMiniMap,
  reactFlowInstance,
  setSettingsOpen,
  setActiveTab,
  setPortConfigNodeId,
  showDialogConfirm,
  showToast,
  actions,
  hints,
  hasInMemoryClipboard,
}: UseContextMenuItemsOptions): ContextMenuItem[] {
  const structureRevision = useGraphStructureRevision();
  return useMemo(() => {
    if (!contextMenu) return [];
    const { nodes, edges } = getGraphSnapshot();

    const deleteHint = hints["delete-selection"][0];

    switch (contextMenu.type) {
      case "preset-save":
        return [
          { label: "preset", isHeader: true },
          {
            label: selectedPreset ? `save to ${selectedPreset.toLowerCase()}` : "save…",
            shortcut: hints["save-preset"][0],
            onClick: actions.savePreset,
          },
          { label: "save as…", onClick: actions.savePresetAs },
        ];

      case "edge":
        const edge = edges.find((candidate) => candidate.id === contextMenu.targetId);
        return [
          { label: "connections / routing", isHeader: true },
          ...(edge && edgeSignalKind(edge) === "midi" ? [{
            label: "configure midi channels",
            onClick: () => { actions.configureMidiEdge(edge.id); },
          }] : []),
          {
            label: "disconnect",
            shortcut: deleteHint,
            onClick: () => {
              actions.deleteEdge(contextMenu.targetId);
            },
          },
        ];

      case "plugin-node": {
        const node = nodes.find((candidate) => candidate.id === contextMenu.targetId);
        if (!node) return [];
        const loadFailed = node.data.pluginLoadFailure != null;
        return [
          { label: node.data.label.toLowerCase(), isHeader: true },
          {
            label: node.data.editorOpen ? "close editor" : "open editor",
            shortcut: hints["toggle-plugin-editor"][0],
            onClick: () => {
              if (node.data.editorOpen) actions.closeEditor(node.id);
              else actions.openEditor(node.id, node.data.label);
            },
          },
          {
            label: node.data.configureMode ? "exit param config" : "configure params",
            shortcut: hints["toggle-param-config"][0],
            onClick: () => { actions.toggleConfigure(node.id); },
          },
          {
            label: "reset parameter pages",
            onClick: async () => {
              const confirmed = await showDialogConfirm({
                title: "reset parameter pages",
                message: "this removes your custom slot layout on every page, including pages you added, and returns the grid to the plugin's top parameters.",
                confirmLabel: "reset",
                cancelLabel: "cancel",
              });
              if (!confirmed) return;
              actions.resetParamPages(node.id);
            },
          },
          {
            label: node.data.bypassed ? "enable plugin" : "bypass plugin",
            shortcut: hints["toggle-bypass"][0],
            onClick: () => { actions.toggleBypass(node.id); },
          },
          ...(edges.some((edge) => edge.target === node.id && edgeSignalKind(edge) === "midi") ? [{
            label: "send midi panic",
            onClick: () => { actions.sendMidiPanic({ kind: "plugin", node_id: node.id }); },
          }] : []),
          ...(!loadFailed ? [{
            label: "reload plugin",
            onClick: async () => {
              const confirmed = await showDialogConfirm({
                title: "reload plugin",
                message: "this slot will briefly mute and its editor will close while state is restored at the current audio format.",
                confirmLabel: "reload",
                cancelLabel: "cancel",
              });
              if (!confirmed) return;
              try {
                // The confirmation may remain open while the graph changes.
                // Re-resolve the target and MIDI routing at the action boundary.
                const latest = getGraphSnapshot();
                const target = latest.nodes.find((candidate) => candidate.id === node.id);
                if (!target || target.data.type !== "plugin") return;
                if (latest.edges.some((edge) => edge.target === target.id && edgeSignalKind(edge) === "midi")) {
                  actions.sendMidiPanic({ kind: "plugin", node_id: target.id });
                }
                await invoke("reload_plugin", { nodeId: target.id });
              } catch (error) {
                showToast(`failed to reload plugin: ${String(error)}`, { type: "error" });
              }
            },
          }] : []),
          ...(node.data.path ? [{
            label: loadFailed ? "enable and retry plugin" : "quarantine future loads",
            onClick: () => {
              if (loadFailed) void actions.retryPluginLoad(node.data.path!);
              else void actions.togglePluginDisabled(node.data.path!);
            },
          }] : []),
          { isDivider: true },
          {
            label: "cut",
            shortcut: hints.cut[0],
            onClick: () => { actions.cutNode(node.id); },
          },
          {
            label: "copy",
            shortcut: hints.copy[0],
            onClick: () => { actions.copyNode(node.id); },
          },
          {
            label: "duplicate",
            shortcut: hints.duplicate[0],
            onClick: () => { actions.duplicateNode(node.id); },
          },
          { isDivider: true },
          {
            label: "delete node",
            shortcut: deleteHint,
            danger: true,
            onClick: () => { actions.deletePlugin(node.id); },
          },
        ];
      }

      case "midi-node": {
        const node = nodes.find((candidate) => candidate.id === contextMenu.targetId);
        if (!node || node.data.type !== "midi_input") return [];
        return [
          { label: node.data.label.toLowerCase(), isHeader: true },
          { label: `source: ${node.data.midi_binding?.name?.toLowerCase() ?? "unassigned"}`, disabled: true },
          {
            label: "send midi panic",
            onClick: () => actions.sendMidiPanic({
              kind: "source",
              node_id: node.id,
              identifier: node.data.midi_binding?.identifier,
            }),
          },
          { isDivider: true },
          { label: "cut", shortcut: hints.cut[0], onClick: () => actions.cutNode(node.id) },
          { label: "copy", shortcut: hints.copy[0], onClick: () => actions.copyNode(node.id) },
          { label: "duplicate", shortcut: hints.duplicate[0], onClick: () => actions.duplicateNode(node.id) },
          { isDivider: true },
          { label: "delete node", shortcut: deleteHint, danger: true, onClick: () => actions.deletePlugin(node.id) },
        ];
      }

      case "io-node": {
        const node = nodes.find((candidate) => candidate.id === contextMenu.targetId);
        if (!node) return [];
        const sameKindCount = nodes.filter((candidate) => candidate.data.type === node.data.type).length;
        return [
          { label: node.data.label.toLowerCase(), isHeader: true },
          {
            label: "configure channels",
            dataTour: "configure-channels",
            onClick: () => { setPortConfigNodeId(node.id); },
          },
          {
            label: "open audio settings",
            onClick: () => { setSettingsOpen(true); setActiveTab("audio"); },
          },
          { isDivider: true },
          {
            label: sameKindCount <= 1 ? `keep last ${node.data.type}` : "delete node",
            danger: true,
            disabled: sameKindCount <= 1,
            onClick: () => { actions.deleteIoNode(node.id); },
          },
        ];
      }

      case "pane":
        return [
          { label: "canvas controls", isHeader: true },
          {
            label: "paste",
            shortcut: hints.paste[0],
            disabled: !hasInMemoryClipboard,
            onClick: () => { actions.pasteAt(contextMenu.flowPosition); },
          },
          {
            label: "add plugin",
            disabled: filteredPlugins.length === 0,
            submenu: filteredPlugins.length > 0
              ? filteredPlugins.map((plugin) => ({
                  label: `${plugin.name.toLowerCase()} (${plugin.developer.toLowerCase()})`,
                  onClick: () => {
                    void actions.addPluginByPath(plugin.name, plugin.path, {
                      x: contextMenu.flowPosition.x - 104,
                      y: contextMenu.flowPosition.y - 68,
                    });
                  },
                }))
              : [{ label: "no plugins available", disabled: true }],
          },
          {
            label: `add device input${
              !isProActive && nodes.filter((node) => node.data.type === "input").length >= FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION
                ? " [pro]"
                : ""
            }`,
            shortcut: hints["add-device-input"][0],
            onClick: () => {
              void actions.addIoNode("input", {
                x: contextMenu.flowPosition.x - 96,
                y: contextMenu.flowPosition.y - 60,
              });
            },
          },
          {
            label: `add device output${
              !isProActive && nodes.filter((node) => node.data.type === "output").length >= FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION
                ? " [pro]"
                : ""
            }`,
            shortcut: hints["add-device-output"][0],
            onClick: () => {
              void actions.addIoNode("output", {
                x: contextMenu.flowPosition.x - 96,
                y: contextMenu.flowPosition.y - 60,
              });
            },
          },
          {
            label: "add midi input",
            onClick: () => actions.addMidiInput({
              x: contextMenu.flowPosition.x - 110,
              y: contextMenu.flowPosition.y - 70,
            }),
          },
          {
            label: "send all midi panic",
            onClick: () => actions.sendMidiPanic({ kind: "all" }),
          },
          { isDivider: true },
          {
            label: "fit view",
            shortcut: hints["fit-view"][0],
            onClick: actions.fitView,
          },
          {
            label: "reset zoom",
            shortcut: hints["reset-zoom"][0],
            onClick: actions.resetZoom,
          },
          {
            label: showMiniMap ? "hide minimap" : "show minimap",
            shortcut: hints["toggle-minimap"][0],
            onClick: actions.toggleMiniMap,
          },
          { isDivider: true },
          {
            label: "clear routing graph",
            shortcut: hints["clear-graph"][0],
            danger: true,
            onClick: actions.clearGraph,
          },
        ];

      case "sidebar-plugin": {
        const { plugin } = contextMenu;
        return [
          { label: plugin.name.toLowerCase(), isHeader: true },
          {
            label: "add instance to graph",
            onClick: () => {
              let centerPosition: FlowPosition | undefined;
              const container = document.querySelector(".react-flow");
              if (container && reactFlowInstance) {
                const rect = container.getBoundingClientRect();
                const flowPosition = reactFlowInstance.screenToFlowPosition({
                  x: rect.left + rect.width / 2,
                  y: rect.top + rect.height / 2,
                });
                centerPosition = { x: flowPosition.x - 104, y: flowPosition.y - 68 };
              }
              void actions.addPluginByPath(plugin.name, plugin.path, centerPosition);
            },
          },
          {
            label: "blacklist plugin",
            onClick: () => { void actions.togglePluginDisabled(plugin.path); },
          },
          { label: "reveal path in explorer", disabled: true },
        ];
      }
    }
  }, [
    actions,
    contextMenu,
    filteredPlugins,
    hasInMemoryClipboard,
    hints,
    isProActive,
    reactFlowInstance,
    selectedPreset,
    setActiveTab,
    setPortConfigNodeId,
    setSettingsOpen,
    showDialogConfirm,
    showMiniMap,
    showToast,
    structureRevision,
  ]);
}
