import { useMemo, type MutableRefObject } from "react";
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

type ShowToast = (message: string, options?: ToastOptions) => void;
type ShowConfirm = (options: DialogOptions | string) => Promise<boolean>;

type ContextMenuActions = {
  closeEditor: (id: string) => void;
  openEditor: (id: string, name?: string) => void;
  toggleConfigure: (id: string) => void;
  toggleBypass: (id: string) => void;
  deletePlugin: (id: string) => void;
  deleteIoNode: (id: string) => void;
  addIoNode: (kind: "input" | "output", position: FlowPosition) => void | Promise<void>;
  addPluginByPath: (name: string, path: string, position?: FlowPosition) => void | Promise<unknown>;
  togglePluginDisabled: (path: string) => void;
  clearCanvasToBlank: () => void;
  savePreset: () => void;
  savePresetAs: () => void;
  /** Shared graph commands: the context node is targeted even if the
      right-click did not select it (explicit ID, not select-then-run). */
  cutNode: (id: string) => void;
  copyNode: (id: string) => void;
  duplicateNode: (id: string) => void;
  deleteEdge: (id: string) => void;
  pasteAt: (position: FlowPosition) => void;
};

type UseContextMenuItemsOptions = {
  contextMenu: GraphContextMenuState | null;
  nodes: Node<PatchNodeData>[];
  filteredPlugins: PluginLibraryItem[];
  isProActive: boolean;
  selectedPreset: string;
  showMiniMap: boolean;
  reactFlowInstance: ReactFlowInstance<Node<PatchNodeData>, Edge> | null;
  userMovedCamera: MutableRefObject<boolean>;
  setShowMiniMap: (visible: boolean | ((current: boolean) => boolean)) => void;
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
  nodes,
  filteredPlugins,
  isProActive,
  selectedPreset,
  showMiniMap,
  reactFlowInstance,
  userMovedCamera,
  setShowMiniMap,
  setSettingsOpen,
  setActiveTab,
  setPortConfigNodeId,
  showDialogConfirm,
  showToast,
  actions,
  hints,
  hasInMemoryClipboard,
}: UseContextMenuItemsOptions): ContextMenuItem[] {
  return useMemo(() => {
    if (!contextMenu) return [];

    const deleteHint = hints["delete-selection"][0];

    switch (contextMenu.type) {
      case "preset-save":
        return [
          { label: "preset", isHeader: true },
          {
            label: selectedPreset ? `save to ${selectedPreset.toLowerCase()}` : "save…",
            onClick: actions.savePreset,
          },
          { label: "save as…", onClick: actions.savePresetAs },
        ];

      case "edge":
        return [
          { label: "connections / routing", isHeader: true },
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
        return [
          { label: node.data.label.toLowerCase(), isHeader: true },
          {
            label: node.data.editorOpen ? "close editor" : "open editor",
            onClick: () => {
              if (node.data.editorOpen) actions.closeEditor(node.id);
              else actions.openEditor(node.id, node.data.label);
            },
          },
          {
            label: node.data.configureMode ? "exit param config" : "configure params",
            onClick: () => { actions.toggleConfigure(node.id); },
          },
          {
            label: node.data.bypassed ? "enable plugin" : "bypass plugin",
            onClick: () => { actions.toggleBypass(node.id); },
          },
          {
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
                await invoke("reload_plugin", { nodeId: node.id });
              } catch (error) {
                showToast(`failed to reload plugin: ${String(error)}`, { type: "error" });
              }
            },
          },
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
            onClick: () => {
              void actions.addIoNode("output", {
                x: contextMenu.flowPosition.x - 96,
                y: contextMenu.flowPosition.y - 60,
              });
            },
          },
          { isDivider: true },
          {
            label: "fit view",
            onClick: () => {
              userMovedCamera.current = true;
              void reactFlowInstance?.fitView({ duration: 200 });
            },
          },
          {
            label: "reset zoom",
            onClick: () => {
              userMovedCamera.current = true;
              void reactFlowInstance?.zoomTo(1);
            },
          },
          {
            label: showMiniMap ? "hide minimap" : "show minimap",
            onClick: () => { setShowMiniMap((visible) => !visible); },
          },
          { isDivider: true },
          {
            label: "clear routing graph",
            danger: true,
            onClick: async () => {
              const extraIoNodes =
                Math.max(0, nodes.filter((node) => node.data.type === "input").length - 1) +
                Math.max(0, nodes.filter((node) => node.data.type === "output").length - 1);
              const confirmed = await showDialogConfirm({
                title: "system // warning",
                message: extraIoNodes > 0
                  ? `are you sure you want to clear the routing graph? this will delete all plugin instances and connections, and remove ${extraIoNodes} extra device i/o node${extraIoNodes === 1 ? "" : "s"} — one input and one output are kept.`
                  : "are you sure you want to clear the routing graph? this will delete all plugin instances and connections.",
                confirmLabel: "clear graph",
                cancelLabel: "cancel",
                danger: true,
              });
              if (confirmed) actions.clearCanvasToBlank();
            },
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
            onClick: () => { actions.togglePluginDisabled(plugin.path); },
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
    nodes,
    reactFlowInstance,
    selectedPreset,
    setActiveTab,
    setPortConfigNodeId,
    setSettingsOpen,
    setShowMiniMap,
    showDialogConfirm,
    showMiniMap,
    showToast,
    userMovedCamera,
  ]);
}
