import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent, type MouseEvent as ReactMouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  addEdge,
  ReactFlow,
  reconnectEdge,
  type Connection,
  type Edge,
  type Node,
  useEdgesState,
  useNodesState,
  type ReactFlowInstance,
  MiniMap,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";

import { FloatingToolbar } from "./components/FloatingToolbar";


import { Header } from "./components/Header";
import { nodeTypes } from "./components/PatchNode";
import { SettingsDialog } from "./components/SettingsDialog";
import { Sidebar } from "./components/Sidebar";
import { StatusBar } from "./components/StatusBar";
import { ContextMenu, type ContextMenuItem } from "./components/ContextMenu";
import { useAppDialog } from "./components/AppDialog";
import { useAppToast } from "./components/AppToast";
import { eventLabels, channelNames } from "./constants";
import type { DeviceState, EngineEvent, LicenseInfo, PatchNodeData, PluginLibraryItem, Telemetry, ParamDescriptor } from "./types";
import { graphToFlow, parseJson, serializeGraph, graphSignature } from "./utils/graphUtils";
import { parameterStore } from "./stores/parameterStore";
import { meterStore } from "./stores/meterStore";

const initialTelemetry: Telemetry = { cpu_load: 0, headroom_us: 0, peak_load: 0, xrun_count: 0 };
const initialDeviceState: DeviceState = {
  status: "Stopped",
  driver_name: "No ASIO device open",
  sample_rate: 0,
  buffer_size: 0,
  input_latency: 0,
  output_latency: 0,
};

type FlowPosition = { x: number; y: number };

type GraphContextMenuState =
  | { type: "pane"; x: number; y: number; flowPosition: FlowPosition }
  | { type: "plugin-node" | "io-node" | "edge"; x: number; y: number; targetId: string }
  | { type: "sidebar-plugin"; x: number; y: number; plugin: PluginLibraryItem };

type GraphContextMenuEvent = ReactMouseEvent | globalThis.MouseEvent;

function isEditableContextTarget(target: EventTarget | null) {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || target.closest("input, textarea, [contenteditable]") !== null;
}

function App() {
  const {
    alert: showDialogAlert,
    confirm: showDialogConfirm,
    prompt: showDialogPrompt,
  } = useAppDialog();
  const { showToast } = useAppToast();
  const appWindow = getCurrentWindow();

  const edgeReconnectSuccessful = useRef(true);

  const [theme, setTheme] = useState<"dark" | "light">(() => {
    const saved = localStorage.getItem("theme");
    return (saved as "dark" | "light") || "dark";
  });
  const [searchQuery, setSearchQuery] = useState("");

  useEffect(() => {
    localStorage.setItem("theme", theme);
    if (theme === "dark") {
      document.documentElement.classList.add("dark");
    } else {
      document.documentElement.classList.remove("dark");
    }
  }, [theme]);

  const [engineRunning, setEngineRunning] = useState(false);
  const [devices, setDevices] = useState<string[]>([]);
  const [selectedDevice, setSelectedDevice] = useState(() => {
    return localStorage.getItem("selectedDevice") || "";
  });
  const [deviceState, setDeviceState] = useState<DeviceState>(initialDeviceState);
  const [telemetry, setTelemetry] = useState<Telemetry>(initialTelemetry);
  const [latencySamples, setLatencySamples] = useState(0);
  const [pluginLatencies, setPluginLatencies] = useState<Record<string, number>>({});
  const [presets, setPresets] = useState<string[]>([]);
  const [selectedPreset, setSelectedPreset] = useState("");
  const [licenseInfo, setLicenseInfo] = useState<LicenseInfo>({ edition: "PatchTray Free", is_pro: false });
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [portConfigNodeId, setPortConfigNodeId] = useState<string | null>(null);
  const [contextMenu, setContextMenu] = useState<GraphContextMenuState | null>(null);
  const [activeTab, setActiveTab] = useState<"audio" | "preferences" | "license" | "plugins">("audio");
  const [licenseKey, setLicenseKey] = useState("");
  const [showMiniMap, setShowMiniMap] = useState(false);

  const [libraryPlugins, setLibraryPlugins] = useState<PluginLibraryItem[]>([]);
  const [isScanning, setIsScanning] = useState(false);
  const [reactFlowInstance, setReactFlowInstance] = useState<ReactFlowInstance<Node<PatchNodeData>, Edge> | null>(null);

  const [pluginDirs, setPluginDirs] = useState<string[]>(() => {
    const saved = localStorage.getItem("pluginDirs");
    return saved ? JSON.parse(saved) : ["C:\\Program Files\\Common Files\\VST3"];
  });

  const [disabledPlugins, setDisabledPlugins] = useState<string[]>(() => {
    const saved = localStorage.getItem("disabledPlugins");
    return saved ? JSON.parse(saved) : [];
  });

  const [inputGain, setInputGain] = useState<number>(() => {
    const saved = localStorage.getItem("inputGain");
    return saved ? parseFloat(saved) : 0;
  });

  const [outputGain, setOutputGain] = useState<number>(() => {
    const saved = localStorage.getItem("outputGain");
    return saved ? parseFloat(saved) : 0;
  });

  useEffect(() => {
    localStorage.setItem("pluginDirs", JSON.stringify(pluginDirs));
  }, [pluginDirs]);

  useEffect(() => {
    localStorage.setItem("disabledPlugins", JSON.stringify(disabledPlugins));
  }, [disabledPlugins]);

  useEffect(() => {
    localStorage.setItem("inputGain", inputGain.toString());
  }, [inputGain]);

  useEffect(() => {
    localStorage.setItem("outputGain", outputGain.toString());
  }, [outputGain]);

  const scanPlugins = useCallback(async (dirs: string[] | any = pluginDirs) => {
    const dirsArray = Array.isArray(dirs) ? dirs : pluginDirs;
    setIsScanning(true);
    try {
      const plugins = await invoke<PluginLibraryItem[]>("scan_vst3_plugins", { directories: dirsArray });
      setLibraryPlugins(plugins);
    } catch (e) {
      console.error("Failed to scan plugins:", e);
      showToast("failed to scan plugins: " + String(e), { type: "error" });
    } finally {
      setIsScanning(false);
    }
  }, [pluginDirs, showToast]);

  useEffect(() => {
    scanPlugins();
  }, [scanPlugins]);

  const filteredPlugins = useMemo(() => {
    const query = searchQuery.toLowerCase();
    return libraryPlugins
      .filter((plugin) => !disabledPlugins.includes(plugin.path))
      .filter((plugin) =>
        plugin.name.toLowerCase().includes(query) ||
        plugin.developer.toLowerCase().includes(query) ||
        plugin.category.toLowerCase().includes(query),
      );
  }, [libraryPlugins, searchQuery, disabledPlugins]);

  const [startWithWindows, setStartWithWindows] = useState(() => localStorage.getItem("startWithWindows") === "true");
  const [minimizeToTray, setMinimizeToTray] = useState(() => localStorage.getItem("minimizeToTray") !== "false");
  const [hardwareAcceleration, setHardwareAcceleration] = useState(() => localStorage.getItem("hardwareAcceleration") !== "false");
  const [uiScale, setUiScale] = useState(() => Number(localStorage.getItem("uiScale")) || 100);
  const [mockPro, setMockPro] = useState(() => localStorage.getItem("mockPro") === "true");

  const isProActive = licenseInfo.is_pro || mockPro;

  const toggleBypass = useCallback((id: string) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, bypassed: !node.data.bypassed } } : node));
  }, []);

  const deletePlugin = useCallback((id: string) => {
    setNodes((nds) => nds.filter((node) => node.id !== id));
    setEdges((eds) => eds.filter((edge) => edge.source !== id && edge.target !== id));
  }, []);

  const openEditor = useCallback((id: string, name?: string) => {
    runCommand(async () => {
      await invoke("open_plugin_editor", { nodeId: id, pluginName: name ?? id });
    });
  }, []);

  const closeEditor = useCallback((id: string) => {
    runCommand(async () => {
      await invoke("close_plugin_editor", { nodeId: id });
    });
  }, []);

  const toggleCollapse = useCallback((id: string) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, collapsed: !node.data.collapsed } } : node));
  }, []);

  const pageChange = useCallback((id: string, page: number) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, currentPage: page } } : node));
  }, []);

  const toggleConfigure = useCallback((id: string) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, configureMode: !node.data.configureMode } } : node));
  }, []);

  const updateParamGrid = useCallback((id: string, grid: number[]) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, paramGrid: grid } } : node));
  }, []);

  const lastSentParams = useRef<Map<string, { value: number; time: number }>>(new Map());
  const pendingParamTimeouts = useRef<Map<string, any>>(new Map());

  const setParamThrottled = useCallback((nodeId: string, paramId: number, valueNorm: number) => {
    const key = `${nodeId}:${paramId}`;
    const now = Date.now();
    const last = lastSentParams.current.get(key) ?? { value: 0, time: 0 };
    const timeSinceLast = now - last.time;

    const doInvoke = () => {
      lastSentParams.current.set(key, { value: valueNorm, time: Date.now() });
      const pending = pendingParamTimeouts.current.get(key);
      if (pending) {
        clearTimeout(pending);
        pendingParamTimeouts.current.delete(key);
      }
      invoke("set_param", { nodeId, paramId, valueNorm }).catch((e) =>
        console.error("Failed to set param:", e)
      );
    };

    if (timeSinceLast >= 50) {
      doInvoke();
    } else {
      const pending = pendingParamTimeouts.current.get(key);
      if (pending) {
        clearTimeout(pending);
      }
      const timeout = setTimeout(doInvoke, 50 - timeSinceLast);
      pendingParamTimeouts.current.set(key, timeout);
    }
  }, []);

  const handleSetParam = useCallback((id: string, paramId: number, valueNorm: number) => {
    parameterStore.update(`${id}:${paramId}`, valueNorm);
    setParamThrottled(id, paramId, valueNorm);
  }, [setParamThrottled]);

  const [nodes, setNodes, onNodesChange] = useNodesState<Node<PatchNodeData>>([
    {
      id: "asio-input",
      type: "patch",
      position: { x: 50, y: 180 },
      draggable: true,
      deletable: false,
      data: {
        label: "ASIO Input",
        type: "input",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        driverName: initialDeviceState.driver_name,
      },
    },
    {
      id: "asio-output",
      type: "patch",
      position: { x: 820, y: 180 },
      draggable: true,
      deletable: false,
      data: {
        label: "ASIO Output",
        type: "output",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        driverName: initialDeviceState.driver_name,
      },
    },
  ]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);

  useEffect(() => {
    let edgesChanged = false;
    let nodesChanged = false;

    // 1. Compute reachable from Input
    const reachableFromInput = new Set<string>();
    const inputNode = nodes.find((n) => n.data.type === "input");
    if (inputNode) {
      reachableFromInput.add(inputNode.id);
      let changed = true;
      while (changed) {
        changed = false;
        edges.forEach((e) => {
          if (reachableFromInput.has(e.source) && !reachableFromInput.has(e.target)) {
            reachableFromInput.add(e.target);
            changed = true;
          }
        });
      }
    }

    // 2. Compute can reach Output
    const canReachOutput = new Set<string>();
    const outputNode = nodes.find((n) => n.data.type === "output");
    if (outputNode) {
      canReachOutput.add(outputNode.id);
      let changed = true;
      while (changed) {
        changed = false;
        edges.forEach((e) => {
          if (canReachOutput.has(e.target) && !canReachOutput.has(e.source)) {
            canReachOutput.add(e.source);
            changed = true;
          }
        });
      }
    }

    const newNodes = nodes.map((node) => {
      // Only plugin nodes use the isRouted flag for their LED
      if (node.data.type !== "plugin") return node;
      const routed = reachableFromInput.has(node.id) || canReachOutput.has(node.id);
      if (node.data.isRouted !== routed) {
        nodesChanged = true;
        return { ...node, data: { ...node.data, isRouted: routed } };
      }
      return node;
    });

    const newEdges = edges.map((edge) => {
      const sourceNode = nodes.find((n) => n.id === edge.source);
      if (!sourceNode) return edge;

      const isSourceInput = sourceNode.data.type === "input";
      const isBypassed = sourceNode.data.bypassed;

      let stroke = "#00ff66";
      let animated = true;

      if (isSourceInput) {
        stroke = "#ff6600";
      } else if (isBypassed) {
        stroke = "#ff6600";
        animated = true;
      }

      if (
        edge.animated !== animated ||
        edge.style?.stroke !== stroke ||
        edge.style?.strokeWidth !== 2 ||
        edge.style?.strokeDasharray !== "6, 4"
      ) {
        edgesChanged = true;
        return {
          ...edge,
          animated,
          style: { stroke, strokeWidth: 2, strokeDasharray: "6, 4" },
        };
      }
      return edge;
    });

    if (nodesChanged) {
      setNodes(newNodes);
    }
    if (edgesChanged) {
      setEdges(newEdges);
    }
  }, [nodes, edges, setEdges, setNodes]);

  useEffect(() => {
    setNodes((nds) => nds.map((node) => node.data.type === "plugin"
      ? {
          ...node,
          data: {
            ...node.data,
            onToggleBypass: toggleBypass,
            onDelete: deletePlugin,
            onOpenEditor: openEditor,
            onCloseEditor: closeEditor,
            onToggleCollapse: toggleCollapse,
            onPageChange: pageChange,
            onToggleConfigure: toggleConfigure,
            onUpdateParamGrid: updateParamGrid,
            onSetParam: handleSetParam,
          }
        }
      : node));
  }, [closeEditor, deletePlugin, openEditor, setNodes, toggleBypass, toggleCollapse, pageChange, toggleConfigure, updateParamGrid, handleSetParam]);

  const onConnect = useCallback((connection: Connection) => {
    if (connection.source === connection.target) return;
    const sourceNode = nodes.find((n) => n.id === connection.source);
    const isSourceInput = sourceNode?.data.type === "input";
    const isBypassed = sourceNode?.data.bypassed;

    let stroke = "#00ff66";
    let animated = true;

    if (isSourceInput) {
      stroke = "#ff6600";
    } else if (isBypassed) {
      stroke = "#ff6600";
      animated = true;
    }

    setEdges((eds) => addEdge({
      ...connection,
      animated,
      style: { stroke, strokeWidth: 3, strokeDasharray: "6, 4" }
    }, eds));
  }, [nodes, setEdges]);

  const onReconnectStart = useCallback(() => {
    edgeReconnectSuccessful.current = false;
  }, []);

  const onReconnect = useCallback((oldEdge: Edge, newConnection: Connection) => {
    edgeReconnectSuccessful.current = true;
    setEdges((els) => reconnectEdge(oldEdge, newConnection, els));
  }, [setEdges]);

  const onReconnectEnd = useCallback((_: any, edge: Edge) => {
    if (!edgeReconnectSuccessful.current) {
      setEdges((eds) => eds.filter((e) => e.id !== edge.id));
    }
    edgeReconnectSuccessful.current = true;
  }, [setEdges]);

  const onEdgeContextMenu = useCallback((event: GraphContextMenuEvent, edge: Edge) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    setContextMenu({
      type: "edge",
      x: event.clientX,
      y: event.clientY,
      targetId: edge.id,
    });
  }, []);

  const handleNodeContextMenu = useCallback((event: GraphContextMenuEvent, node: Node<PatchNodeData>) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    const type = (node.data.type === "input" || node.data.type === "output") ? "io-node" : "plugin-node";
    setContextMenu({
      type,
      x: event.clientX,
      y: event.clientY,
      targetId: node.id,
    });
  }, []);

  const handlePaneContextMenu = useCallback((event: GraphContextMenuEvent) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    if (!reactFlowInstance) return;

    const screenPos = { x: event.clientX, y: event.clientY };
    const flowPos = reactFlowInstance.screenToFlowPosition(screenPos);

    setContextMenu({
      type: "pane",
      x: event.clientX,
      y: event.clientY,
      flowPosition: flowPos,
    });
  }, [reactFlowInstance]);

  const handleSidebarPluginContextMenu = useCallback((event: ReactMouseEvent, plugin: PluginLibraryItem) => {
    event.preventDefault();
    setContextMenu({
      type: "sidebar-plugin",
      x: event.clientX,
      y: event.clientY,
      plugin,
    });
  }, []);

  const handleSavePortConfig = useCallback((nodeId: string, portType: "mono" | "stereo", selectedChannels: number[]) => {
    // Single stereo/mono port per side — the handle id is always "out-stereo" (input node) or "in-stereo" (output node).
    const activeHandle = nodeId === "asio-input" ? "out-stereo" : "in-stereo";
    const activeHandles = new Set<string>([activeHandle]);

    setNodes((nds) =>
      nds.map((node) => {
        if (node.id === nodeId) {
          const channels = Math.max(...selectedChannels) + 1;
          return {
            ...node,
            data: {
              ...node.data,
              portType,
              selectedChannels,
              channels,
            },
          };
        }
        return node;
      })
    );

    // Remove any edges that were connected to handles that are no longer active on the node.
    setEdges((eds) =>
      eds.filter((edge) => {
        if (edge.source === nodeId) {
          return activeHandles.has(edge.sourceHandle ?? "");
        }
        if (edge.target === nodeId) {
          return activeHandles.has(edge.targetHandle ?? "");
        }
        return true;
      })
    );

    setPortConfigNodeId(null);
  }, [setNodes, setEdges]);

  const configNode = useMemo(() => {
    return nodes.find((n) => n.id === portConfigNodeId);
  }, [nodes, portConfigNodeId]);

  useEffect(() => {
    localStorage.setItem("startWithWindows", String(startWithWindows));
  }, [startWithWindows]);

  useEffect(() => {
    localStorage.setItem("minimizeToTray", String(minimizeToTray));
    invoke("set_minimize_to_tray", { enabled: minimizeToTray }).catch(() => {});
  }, [minimizeToTray]);

  useEffect(() => {
    localStorage.setItem("hardwareAcceleration", String(hardwareAcceleration));
  }, [hardwareAcceleration]);

  useEffect(() => {
    localStorage.setItem("uiScale", String(uiScale));
    const scale = uiScale / 100;
    // Native webview zoom scales client coordinates, getBoundingClientRect and
    // devicePixelRatio consistently, keeping React Flow's coordinate math correct
    // (unlike CSS `zoom` which breaks edge alignment, drop position and node dragging).
    try {
      getCurrentWebview().setZoom(scale).catch(() => {
        document.body.style.zoom = String(scale);
      });
    } catch {
      document.body.style.zoom = String(scale);
    }
  }, [uiScale]);

  useEffect(() => {
    const unlistenEngine = listen<EngineEvent>("engine-event", (event) => {
      const { kind, message } = event.payload;
      const label = eventLabels[kind] ?? `KIND_${kind}`;
      if (kind !== 3) {
        console.log(`${new Date().toLocaleTimeString()} ${label}: ${message}`);
      }
      if (kind === 3) setTelemetry(parseJson<Telemetry>(message) ?? initialTelemetry);
      if (kind === 6) {
        const parsed = parseJson<string[]>(message);
        if (parsed) {
          setDevices(parsed);
          setSelectedDevice((current) => current || parsed[0] || "");
        }
      }
      if (kind === 7) {
        const parsed = parseJson<DeviceState>(message);
        if (parsed) {
          setDeviceState(parsed);
          if (parsed.error_message) showToast(parsed.error_message.toLowerCase(), { type: "error" });
        }
      }
      if (kind === 5) showToast(message.toLowerCase(), { type: "error" });
      if (kind === 4) {
        // EVENT_WINDOW: Authoritative editor status sync from C++ engine (code 0 = open, 2 = closed, 1 = error).
        const openedPrefix = "plugin editor opened:";
        const closedPrefix = "plugin editor closed:";
        if (message.startsWith(openedPrefix) || message.startsWith(closedPrefix)) {
          const isOpen = message.startsWith(openedPrefix);
          const nodeId = message.substring((isOpen ? openedPrefix : closedPrefix).length);
          setNodes((nds) => nds.map((node) =>
            node.id === nodeId ? { ...node, data: { ...node.data, editorOpen: isOpen } } : node
          ));
        } else if (event.payload.code === 1) {
          console.warn("Plugin editor error:", message);
        }
      }
    });
    const unlistenLatency = listen<EngineEvent>("latency-changed", (event) => {
      const parsed = parseJson<{
        latency_samples: number;
        plugins?: Array<{ node_id: string; latency_samples: number }>;
      }>(event.payload.message);
      setLatencySamples(parsed?.latency_samples ?? event.payload.code);

      const latencies: Record<string, number> = {};
      if (parsed?.plugins && Array.isArray(parsed.plugins)) {
        for (const p of parsed.plugins) {
          if (p && typeof p.node_id === "string" && typeof p.latency_samples === "number") {
            latencies[p.node_id] = p.latency_samples;
          }
        }
      }
      setPluginLatencies(latencies);
    });
    const unlistenPluginParams = listen<EngineEvent>("plugin-params", (event) => {
      const { message } = event.payload;
      const parsed = parseJson<{ node_id: string; params: ParamDescriptor[] }>(message);
      if (parsed) {
        const { node_id, params } = parsed;
        setNodes((nds) => nds.map((n) => n.id === node_id ? { ...n, data: { ...n.data, params } } : n));
        for (const p of params) {
          parameterStore.update(`${node_id}:${p.id}`, p.currentValueNormalized, p.currentValuePlain);
        }
      }
    });
    const unlistenParameterChanged = listen<EngineEvent>("parameter-changed", (event) => {
      const { message } = event.payload;
      const parsed = parseJson<{ node_id: string; param_id: number; value_norm: number; plain: string }>(message);
      if (parsed) {
        const { node_id, param_id, value_norm, plain } = parsed;
        parameterStore.update(`${node_id}:${param_id}`, value_norm, plain);
        setNodes((nds) => nds.map((n) => {
          if (n.id !== node_id) return n;
          if (!n.data.params) return n;
          const updatedParams = n.data.params.map((p) =>
            p.id === param_id
              ? { ...p, currentValueNormalized: value_norm, currentValuePlain: plain }
              : p
          );
          return { ...n, data: { ...n.data, params: updatedParams } };
        }));
      }
    });
    const unlistenMeterUpdate = listen<EngineEvent>("meter-update", (event) => {
      const { message } = event.payload;
      const parsed = parseJson<{ node_id: string; meters: { param_id: number; value_norm: number; plain: string }[] }>(message);
      if (parsed) {
        const { node_id, meters } = parsed;
        for (const m of meters) {
          meterStore.update(`${node_id}:${m.param_id}`, m.value_norm, m.plain);
        }
      }
    });
    return () => {
      unlistenEngine.then((fn) => fn());
      unlistenLatency.then((fn) => fn());
      unlistenPluginParams.then((fn) => fn());
      unlistenParameterChanged.then((fn) => fn());
      unlistenMeterUpdate.then((fn) => fn());
    };
  }, []);


  useEffect(() => {
    if (selectedDevice) {
      localStorage.setItem("selectedDevice", selectedDevice);
    }
  }, [selectedDevice]);

  // Sync the ASIO driver name onto the ASIO Input/Output node data so the cards can display it.
  useEffect(() => {
    const driverName = deviceState.driver_name || (deviceState.status === "Running" ? selectedDevice : "No ASIO device open");
    setNodes((nds) => nds.map((node) =>
      (node.data.type === "input" || node.data.type === "output")
        ? { ...node, data: { ...node.data, driverName } }
        : node
    ));
  }, [deviceState.driver_name, deviceState.status, selectedDevice, setNodes]);

  // Sync plugin latencies to nodes
  useEffect(() => {
    setNodes((nds) => nds.map((n) => {
      if (n.data.type !== "plugin") return n;
      const currentLat = n.data.latency ?? 0;
      const targetLat = pluginLatencies[n.id] ?? 0;
      if (currentLat === targetLat) return n;
      return { ...n, data: { ...n.data, latency: targetLat } };
    }));
  }, [pluginLatencies, setNodes]);

  // Open selected ASIO device. CRITICAL: dependency key must be a stable string derived from channel selection (not the raw nodes array) to avoid infinite loops during telemetry/state updates.
  const inputNode = nodes.find((n) => n.data.type === "input");
  const outputNode = nodes.find((n) => n.data.type === "output");
  const inputChannels = inputNode?.data.selectedChannels ?? [0, 1];
  const outputChannels = outputNode?.data.selectedChannels ?? [0, 1];
  const openDeviceKey = `${selectedDevice}|in${inputChannels.join(",")}|out${outputChannels.join(",")}`;

  useEffect(() => {
    if (engineRunning && selectedDevice) {
      const payload = JSON.stringify({
        device_name: selectedDevice,
        input_channels: inputChannels,
        output_channels: outputChannels,
      });
      console.log(`Opening ASIO device: ${selectedDevice} in_ch=[${inputChannels}] out_ch=[${outputChannels}]`);
      invoke("open_device", { deviceName: payload }).catch((e) => {
        console.error("Failed to open device:", e);
        showToast("failed to open device: " + String(e), { type: "error" });
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openDeviceKey, engineRunning, showToast]);


  useEffect(() => {
    const initApp = async () => {
      try {
        const running = await invoke<boolean>("engine_running");
        if (!running) {
          await invoke("start_engine");
        }
        setEngineRunning(true);
        await invoke("enumerate_devices");
      } catch (e) {
        console.error("Failed to start audio engine:", e);
        showToast("failed to start audio engine: " + String(e), { type: "error" });
      }

      invoke<LicenseInfo>("get_license_info").then(setLicenseInfo).catch(() => {});
      invoke<string[]>("list_presets").then((list) => {
        setPresets(list);
        setSelectedPreset((current) => current || list[0] || "");
      }).catch(() => {});
    };
    initApp();
  }, [showToast]);

  const runCommand = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
    } catch (e) {
      showToast(String(e).toLowerCase(), { type: "error" });
    }
  };

  const lastSentGain = useRef<{ input: number; output: number; time: number }>({
    input: 0,
    output: 0,
    time: 0,
  });
  const pendingGainTimeout = useRef<any>(null);

  const applyGainThrottled = (input: number, output: number, force = false) => {
    const now = Date.now();
    const timeSinceLast = now - lastSentGain.current.time;

    const doInvoke = () => {
      lastSentGain.current = { input, output, time: Date.now() };
      if (pendingGainTimeout.current) {
        clearTimeout(pendingGainTimeout.current);
        pendingGainTimeout.current = null;
      }
      invoke("send_command", {
        cmdType: "set_gain",
        payload: JSON.stringify({
          input_gain_db: input,
          output_gain_db: output,
        }),
      }).catch((e) => console.error("Failed to set gain:", e));
    };

    if (force || timeSinceLast >= 50) {
      doInvoke();
    } else {
      if (pendingGainTimeout.current) {
        clearTimeout(pendingGainTimeout.current);
      }
      pendingGainTimeout.current = setTimeout(doInvoke, 50 - timeSinceLast);
    }
  };

  const handleGainChange = (type: "input" | "output", value: number) => {
    let newInput = inputGain;
    let newOutput = outputGain;
    if (type === "input") {
      newInput = value;
      setInputGain(value);
    } else {
      newOutput = value;
      setOutputGain(value);
    }
    applyGainThrottled(newInput, newOutput);
  };


  useEffect(() => {
    if (engineRunning) {
      applyGainThrottled(inputGain, outputGain, true);
    }
  }, [engineRunning]);

  useEffect(() => {
    return () => {
      if (pendingGainTimeout.current) {
        clearTimeout(pendingGainTimeout.current);
      }
      pendingParamTimeouts.current.forEach((timeout) => clearTimeout(timeout));
    };
  }, []);

  const handleToggleEngine = () => runCommand(async () => {
    // Engine control thread runs for app lifetime; interactive toggle only opens/closes the device.
    if (engineRunning) {

      await invoke("close_device");
      setEngineRunning(false);
    } else {

      setEngineRunning(true);
      await invoke("enumerate_devices");
    }
  });

  const addPluginByPath = useCallback(async (name: string, path: string, customPosition?: FlowPosition) => {
    if (!isProActive && nodes.filter((node) => node.data.type === "plugin").length >= 2) {
      await showDialogAlert({
        title: "system // limit",
        message: "free tier is limited to 2 vst3 nodes. unlock pro in settings to add unlimited nodes",
        confirmLabel: "ok"
      });
      setSettingsOpen(true);
      return;
    }
    const id = `plugin-${Date.now()}`;
    const defaultPosition = (nds: Node<PatchNodeData>[]) => ({
      x: 380,
      y: 140 + nds.filter((node) => node.data.type === "plugin").length * 120
    });
    setNodes((nds) => [...nds, {
      id,
      type: "patch",
      position: customPosition ?? defaultPosition(nds),
      draggable: true,
      deletable: true,
      data: {
        label: name,
        type: "plugin",
        path,
        channels: 2,
        bypassed: false,
        onToggleBypass: toggleBypass,
        onDelete: deletePlugin,
        onOpenEditor: openEditor,
        onCloseEditor: closeEditor,
        onToggleCollapse: toggleCollapse,
        onPageChange: pageChange,
        onToggleConfigure: toggleConfigure,
        onUpdateParamGrid: updateParamGrid,
        onSetParam: handleSetParam,
      },
    }]);
  }, [isProActive, nodes, toggleBypass, deletePlugin, openEditor, closeEditor, toggleCollapse, pageChange, toggleConfigure, updateParamGrid, handleSetParam, setNodes, showDialogAlert]);

  const handleAddPluginDir = useCallback((dir: string) => {
    if (pluginDirs.includes(dir)) return;
    const next = [...pluginDirs, dir];
    setPluginDirs(next);
    scanPlugins(next);
  }, [pluginDirs, scanPlugins]);

  const handleRemovePluginDir = useCallback((dir: string) => {
    const next = pluginDirs.filter((d) => d !== dir);
    setPluginDirs(next);
    scanPlugins(next);
  }, [pluginDirs, scanPlugins]);

  const handleTogglePluginDisabled = useCallback((path: string) => {
    setDisabledPlugins((prev) => {
      if (prev.includes(path)) {
        return prev.filter((p) => p !== path);
      } else {
        return [...prev, path];
      }
    });
  }, []);

  const onDragOver = useCallback((event: DragEvent) => {
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
  }, []);

  const onDrop = useCallback(
    (event: DragEvent) => {
      event.preventDefault();

      if (!reactFlowInstance) return;

      const rawData = event.dataTransfer.getData("application/reactflow");
      if (!rawData) return;

      try {
        const { name, path } = JSON.parse(rawData);

        const screenPos = reactFlowInstance.screenToFlowPosition({
          x: event.clientX,
          y: event.clientY,
        });

        const position = {
          x: screenPos.x - 104,
          y: screenPos.y - 68,
        };

        addPluginByPath(name, path, position);
      } catch (e) {
        console.error("Failed to parse drag-and-drop data:", e);
      }
    },
    [reactFlowInstance, addPluginByPath]
  );

  const handlePresetChange = (name: string) => runCommand(async () => {
    setSelectedPreset(name);
    if (!name) return;
    const preset = await invoke<string>("load_preset", { name });
    const restored = graphToFlow(preset);
    
    // Attach all required callbacks to the restored plugin nodes
    const nodesWithCallbacks = restored.nodes.map(node => node.data.type === "plugin" ? {
      ...node,
      data: {
        ...node.data,
        onToggleBypass: toggleBypass,
        onDelete: deletePlugin,
        onOpenEditor: openEditor,
        onCloseEditor: closeEditor,
        onToggleCollapse: toggleCollapse,
        onPageChange: pageChange,
        onToggleConfigure: toggleConfigure,
        onUpdateParamGrid: updateParamGrid,
        onSetParam: handleSetParam,
      }
    } : node);

    setNodes(nodesWithCallbacks);
    setEdges(restored.edges);
    nodesWithCallbacks.forEach((node) => {
      if (node.data.type === "plugin") {
        invoke("get_plugin_params", { nodeId: node.id }).catch((err) => console.error("Rescan params failed:", err));
      }
    });
  });

  const loadPreset = () => runCommand(async () => {
    if (!selectedPreset) return;
    const preset = await invoke<string>("load_preset", { name: selectedPreset });
    const restored = graphToFlow(preset);

    const nodesWithCallbacks = restored.nodes.map(node => node.data.type === "plugin" ? {
      ...node,
      data: {
        ...node.data,
        onToggleBypass: toggleBypass,
        onDelete: deletePlugin,
        onOpenEditor: openEditor,
        onCloseEditor: closeEditor,
        onToggleCollapse: toggleCollapse,
        onPageChange: pageChange,
        onToggleConfigure: toggleConfigure,
        onUpdateParamGrid: updateParamGrid,
        onSetParam: handleSetParam,
      }
    } : node);

    setNodes(nodesWithCallbacks);
    setEdges(restored.edges);
    nodesWithCallbacks.forEach((node) => {
      if (node.data.type === "plugin") {
        invoke("get_plugin_params", { nodeId: node.id }).catch((err) => console.error("Rescan params failed:", err));
      }
    });
  });

  const applyGraph = () => runCommand(() => invoke("set_graph", { graphJson: serializeGraph(nodes, edges) }));

  const refreshPresets = () => invoke<string[]>("list_presets").then((list) => {
    setPresets(list);
    setSelectedPreset((current) => current || list[0] || "");
  });

  const savePreset = () => runCommand(async () => {
    if (!isProActive) {
      setSettingsOpen(true);
      showToast("saving presets requires patchtray pro.", { type: "warning" });
      return;
    }
    const name = await showDialogPrompt({
      title: "system // preset",
      message: "preset name",
      defaultValue: selectedPreset || "Default",
      confirmLabel: "save",
      cancelLabel: "cancel"
    });
    if (!name) return;
    await applyGraph();
    await invoke("save_preset", { name, currentUiGraph: serializeGraph(nodes, edges) });
    await refreshPresets();
    setSelectedPreset(name);
  });

  const deletePreset = () => runCommand(async () => {
    if (!selectedPreset) return;
    await invoke("delete_preset", { name: selectedPreset });
    await refreshPresets();
    setSelectedPreset("");
  });

  const activateLicense = () => runCommand(async () => {
    const info = await invoke<LicenseInfo>("activate_license", { licenseKey });
    setLicenseInfo(info);
    setLicenseKey("");
  });

  const deactivateLicense = () => runCommand(async () => {
    await invoke("deactivate_license");
    setLicenseInfo(await invoke<LicenseInfo>("get_license_info"));
  });

  const handleMockProChange = (checked: boolean) => {
    setMockPro(checked);
    localStorage.setItem("mockPro", String(checked));
  };

  const nodesRef = useRef(nodes);
  const edgesRef = useRef(edges);

  useEffect(() => {
    nodesRef.current = nodes;
  }, [nodes]);

  useEffect(() => {
    edgesRef.current = edges;
  }, [edges]);

  const graphSig = useMemo(() => graphSignature(nodes, edges), [nodes, edges]);

  useEffect(() => {
    if (!engineRunning) return;
    const handle = window.setTimeout(() => {
      void invoke("set_graph", { graphJson: serializeGraph(nodesRef.current, edgesRef.current) })
        .then(() => {
          nodesRef.current.forEach((node) => {
            if (node.data.type === "plugin" && !node.data.params) {
              invoke("get_plugin_params", { nodeId: node.id }).catch(() => {});
            }
          });
        })
        .catch(() => {});
    }, 700);
    return () => window.clearTimeout(handle);
  }, [graphSig, engineRunning]);

  const contextMenuItems = useMemo<ContextMenuItem[]>(() => {
    if (!contextMenu) return [];

    switch (contextMenu.type) {
      case "edge": {
        return [
          { label: "connections / routing", isHeader: true },
          {
            label: "disconnect",
            shortcut: "del",
            onClick: () => {
              setEdges((eds) => eds.filter((e) => e.id !== contextMenu.targetId));
            },
          },
        ];
      }

      case "plugin-node": {
        const node = nodes.find((n) => n.id === contextMenu.targetId);
        if (!node) return [];
        return [
          { label: `${node.data.label.toLowerCase()}`, isHeader: true },
          {
            label: node.data.editorOpen ? "close editor" : "open editor",
            onClick: () => {
              if (node.data.editorOpen) {
                closeEditor(node.id);
              } else {
                openEditor(node.id, node.data.label);
              }
            },
          },
          {
            label: node.data.configureMode ? "exit param config" : "configure params",
            onClick: () => {
              toggleConfigure(node.id);
            },
          },
          {
            label: node.data.bypassed ? "enable plugin" : "bypass plugin",
            onClick: () => {
              toggleBypass(node.id);
            },
          },
          { isDivider: true },
          {
            label: "delete node",
            shortcut: "del",
            danger: true,
            onClick: () => {
              deletePlugin(node.id);
            },
          },
        ];
      }

      case "io-node": {
        const node = nodes.find((n) => n.id === contextMenu.targetId);
        if (!node) return [];
        return [
          { label: `${node.data.label.toLowerCase()}`, isHeader: true },
          {
            label: "configure channels",
            onClick: () => {
              setPortConfigNodeId(node.id);
            },
          },
          {
            label: "open settings (asio)",
            onClick: () => {
              setSettingsOpen(true);
              setActiveTab("audio");
            },
          },
        ];
      }

      case "pane": {
        return [
          { label: "canvas controls", isHeader: true },
          {
            label: "add plugin",
            disabled: filteredPlugins.length === 0,
            submenu: filteredPlugins.length > 0 ? filteredPlugins.map((plugin) => ({
              label: `${plugin.name.toLowerCase()} (${plugin.developer.toLowerCase()})`,
              onClick: () => {
                addPluginByPath(plugin.name, plugin.path, {
                  x: contextMenu.flowPosition.x - 104,
                  y: contextMenu.flowPosition.y - 68,
                });
              },
            })) : [{ label: "no plugins available", disabled: true }],
          },
          { isDivider: true },
          {
            label: "fit view",
            onClick: () => reactFlowInstance?.fitView({ duration: 200 }),
          },
          {
            label: "reset zoom",
            onClick: () => reactFlowInstance?.zoomTo(1),
          },
          {
            label: showMiniMap ? "hide minimap" : "show minimap",
            onClick: () => setShowMiniMap((val) => !val),
          },
          { isDivider: true },
          {
            label: "clear routing graph",
            danger: true,
            onClick: async () => {
              const ok = await showDialogConfirm({
                title: "system // warning",
                message: "are you sure you want to clear the routing graph? this will delete all plugin instances and connections.",
                confirmLabel: "clear graph",
                cancelLabel: "cancel",
                danger: true
              });
              if (ok) {
                setNodes((nds) => nds.filter((n) => n.data.type === "input" || n.data.type === "output"));
                setEdges([]);
              }
            },
          },
        ];
      }

      case "sidebar-plugin": {
        const { plugin } = contextMenu;
        return [
          { label: `${plugin.name.toLowerCase()}`, isHeader: true },
          {
            label: "add instance to graph",
            onClick: () => {
              let centerPos: FlowPosition | undefined;
              const container = document.querySelector(".react-flow");
              if (container && reactFlowInstance) {
                const rect = container.getBoundingClientRect();
                const screenCenter = {
                  x: rect.left + rect.width / 2,
                  y: rect.top + rect.height / 2,
                };
                const flowPos = reactFlowInstance.screenToFlowPosition(screenCenter);
                centerPos = { x: flowPos.x - 104, y: flowPos.y - 68 };
              }
              addPluginByPath(plugin.name, plugin.path, centerPos);
            },
          },
          {
            label: "blacklist plugin",
            onClick: () => {
              handleTogglePluginDisabled(plugin.path);
            },
          },
          {
            label: "reveal path in explorer",
            disabled: true,
          },
        ];
      }

      default:
        return [];
    }
  }, [
    contextMenu,
    nodes,
    filteredPlugins,
    showMiniMap,
    reactFlowInstance,
    closeEditor,
    openEditor,
    toggleConfigure,
    toggleBypass,
    deletePlugin,
    addPluginByPath,
    showDialogConfirm,
    handleTogglePluginDisabled,
    setEdges,
    setNodes,
    confirm,
  ]);

  const statusRunning = deviceState.status === "Running";
  const sampleRate = deviceState.sample_rate || 48000;
  const pluginLatencySamples = latencySamples;
  const pluginLatencyMs = sampleRate > 0 ? (pluginLatencySamples / sampleRate) * 1000 : 0;

  const hardwareLatencySamples = (deviceState.input_latency ?? 0) + (deviceState.output_latency ?? 0);
  const hardwareLatencyMs = sampleRate > 0 ? (hardwareLatencySamples / sampleRate) * 1000 : 0;

  const totalLatencyMs = pluginLatencyMs + hardwareLatencyMs;
  const totalLatencySamples = pluginLatencySamples + hardwareLatencySamples;

  return (
    <main className="flex h-full w-full flex-col overflow-hidden bg-background text-foreground font-sans">
      <Header
        theme={theme}
        isProActive={isProActive}
        presets={presets}
        selectedPreset={selectedPreset}
        onPresetChange={handlePresetChange}
        onLoadPreset={loadPreset}
        onSavePreset={savePreset}
        onDeletePreset={deletePreset}
        onToggleTheme={() => setTheme(theme === "dark" ? "light" : "dark")}
        onOpenSettings={() => setSettingsOpen(true)}
        onMinimizeToTray={() => appWindow.hide()}
        onMinimize={() => appWindow.minimize()}
        onToggleMaximize={() => appWindow.toggleMaximize()}
        onClose={() => appWindow.close()}
      />
      <div className="flex min-h-0 flex-1">
        <Sidebar
          statusRunning={statusRunning}
          telemetry={telemetry}
          pluginLatencyMs={pluginLatencyMs}
          hardwareLatencyMs={hardwareLatencyMs}
          totalLatencyMs={totalLatencyMs}
          searchQuery={searchQuery}
          onSearchQueryChange={setSearchQuery}
          filteredPlugins={filteredPlugins}
          onAddPluginByPath={addPluginByPath}
          onToggleEngine={handleToggleEngine}
          isScanning={isScanning}
          onRefreshPlugins={scanPlugins}
          inputGain={inputGain}
          outputGain={outputGain}
          onGainChange={handleGainChange}
          onPluginContextMenu={handleSidebarPluginContextMenu}
        />

        <section 
          className="min-w-0 flex-1 speaker-grill relative"
          onDragOver={onDragOver}
          onDrop={onDrop}
        >
          <ReactFlow
            nodes={nodes}
            edges={edges}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            onConnect={onConnect}
            onReconnect={onReconnect}
            onReconnectStart={onReconnectStart}
            onReconnectEnd={onReconnectEnd}
            onEdgeContextMenu={onEdgeContextMenu}
            onNodeContextMenu={handleNodeContextMenu}
            onPaneContextMenu={handlePaneContextMenu}
            edgesReconnectable={true}
            reconnectRadius={8}
            nodeTypes={nodeTypes}
            onInit={setReactFlowInstance}
            fitView
            className="bg-transparent"
          >
            <FloatingToolbar
              showMiniMap={showMiniMap}
              onToggleMiniMap={() => setShowMiniMap((value) => !value)}
            />
            {showMiniMap && (
              <div className="absolute bottom-4 right-4 z-50 flex w-[180px] select-none flex-col border border-[#e5e5e5]/15 bg-[#0a090d] font-mono text-[9px] lowercase tracking-[0.08em] text-[#b2b2b2]">
                <div className="flex h-6 items-center justify-between border-b border-[#e5e5e5]/10 bg-[#0f0e12] px-2.5">
                  <span>viewport scope</span>
                  <span className="flex items-center gap-1.5 text-[#666666]">
                    <span className="h-1 w-1 bg-[#ff6600]" />
                    active
                  </span>
                </div>
                <div className="relative h-[92px] bg-black">
                  <MiniMap
                    pannable
                    zoomable
                    position="bottom-right"
                    style={{
                      background: "#000000",
                      border: "none",
                      width: 180,
                      height: 92,
                      margin: 0,
                      borderRadius: 0,
                    }}
                    maskColor="rgba(15, 14, 18, 0.72)"
                    maskStrokeColor="#ff6600"
                    maskStrokeWidth={1}
                    nodeColor="rgba(229, 229, 229, 0.025)"
                    nodeStrokeColor={(node) => {
                      const nodeKind = (node.data as PatchNodeData | undefined)?.type;
                      return nodeKind === "input" || nodeKind === "output"
                        ? "rgba(229, 229, 229, 0.45)"
                        : "rgba(255, 102, 0, 0.75)";
                    }}
                    nodeStrokeWidth={1.5}
                  />
                </div>
              </div>
            )}
          </ReactFlow>
        </section>
      </div>

      <StatusBar
        deviceState={deviceState}
        statusRunning={statusRunning}
        totalLatencyMs={totalLatencyMs}
        totalLatencySamples={totalLatencySamples}
        pluginLatencyMs={pluginLatencyMs}
        hardwareLatencyMs={hardwareLatencyMs}
      />

      {settingsOpen && (
        <SettingsDialog
          activeTab={activeTab}
          onActiveTabChange={setActiveTab}
          isProActive={isProActive}
          devices={devices}
          selectedDevice={selectedDevice}
          onSelectedDeviceChange={setSelectedDevice}
          deviceState={deviceState}
          startWithWindows={startWithWindows}
          onStartWithWindowsChange={setStartWithWindows}
          minimizeToTray={minimizeToTray}
          onMinimizeToTrayChange={setMinimizeToTray}
          hardwareAcceleration={hardwareAcceleration}
          onHardwareAccelerationChange={setHardwareAcceleration}
          uiScale={uiScale}
          onUiScaleChange={setUiScale}
          licenseInfo={licenseInfo}
          licenseKey={licenseKey}
          onLicenseKeyChange={setLicenseKey}
          mockPro={mockPro}
          onMockProChange={handleMockProChange}
          onActivateLicense={activateLicense}
          onDeactivateLicense={deactivateLicense}
          onClose={() => setSettingsOpen(false)}
          libraryPlugins={libraryPlugins}
          pluginDirs={pluginDirs}
          onAddPluginDir={handleAddPluginDir}
          onRemovePluginDir={handleRemovePluginDir}
          disabledPlugins={disabledPlugins}
          onTogglePluginDisabled={handleTogglePluginDisabled}
        />
      )}

      {configNode && (
        <PortConfigDialog
          node={configNode}
          onClose={() => setPortConfigNodeId(null)}
          onSave={(portType, selectedChannels) => handleSavePortConfig(configNode.id, portType, selectedChannels)}
        />
      )}

      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={contextMenuItems}
          onClose={() => setContextMenu(null)}
        />
      )}
    </main>
  );
}

function PortConfigDialog({
  node,
  onClose,
  onSave,
}: {
  node: Node<PatchNodeData>;
  onClose: () => void;
  onSave: (portType: "mono" | "stereo", selectedChannels: number[]) => void;
}) {
  const [portType, setPortType] = useState<"mono" | "stereo">(
    node.data.portType ?? "stereo"
  );
  const [selectedChannels, setSelectedChannels] = useState<number[]>(
    node.data.selectedChannels ?? [0, 1]
  );

  const handlePortTypeChange = (type: "mono" | "stereo") => {
    setPortType(type);
    if (type === "mono") {
      setSelectedChannels([selectedChannels[0] ?? 0]);
    } else {
      const first = selectedChannels[0] ?? 0;
      const second = first === 7 ? 6 : first + 1;
      setSelectedChannels([first, second]);
    }
  };

  const handleToggleChannel = (ch: number) => {
    if (portType === "mono") {
      if (selectedChannels.includes(ch)) {
        setSelectedChannels([]);
      } else {
        setSelectedChannels([ch]);
      }
    } else {
      const isL = ch % 2 === 0;
      if (selectedChannels.includes(ch)) {
        setSelectedChannels(selectedChannels.filter((c) => c !== ch));
      } else {
        const otherChannels = selectedChannels.filter((c) => (c % 2 === 0) !== isL);
        const newSelection = [...otherChannels, ch].sort((a, b) => a - b);
        setSelectedChannels(newSelection);
      }
    }
  };

  const handleSave = () => {
    onSave(portType, selectedChannels);
  };

  const selectedLCh = selectedChannels.find((c) => c % 2 === 0);
  const selectedRCh = selectedChannels.find((c) => c % 2 !== 0);
  const activeCh = selectedChannels[0];

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-6">
      <div className="w-full max-w-md max-h-[calc(100%-4rem)] overflow-hidden flex flex-col border border-[#e5e5e5]/20 bg-[#0f0e12] select-none font-mono text-[11px] tracking-[0.08em] font-light lowercase text-[#b2b2b2] motion-safe:animate-in motion-safe:fade-in motion-safe:zoom-in-95 motion-safe:duration-150">
        {/* Header */}
        <div className="h-10 shrink-0 border-b border-[#e5e5e5]/20 flex items-center justify-between px-5">
          <span className="text-[11px] text-white">
            configure {node.data.label.toLowerCase()} ports
          </span>
          <button
            onClick={onClose}
            className="text-[#b2b2b2] hover:text-white transition-colors cursor-pointer text-[12px] p-1 font-mono focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          >
            [×]
          </button>
        </div>

        {/* Content Body */}
        <div className="p-6 flex flex-col gap-6 bg-[#0f0e12] overflow-y-auto min-h-0">
          
          {/* Mode Selection */}
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2 select-none">
              <span className="text-[10px] text-[#b2b2b2]">mode</span>
              <div className="flex-1 h-[1px] bg-[#e5e5e5]/10" />
            </div>
            <div className="flex gap-6">
              <button
                type="button"
                onClick={() => handlePortTypeChange("mono")}
                className={`relative pb-1.5 text-[11px] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
                  portType === "mono" ? "text-[#ff6600] font-normal" : "text-[#b2b2b2] hover:text-white"
                }`}
              >
                mono
                {portType === "mono" && (
                  <span className="absolute bottom-0 left-0 right-0 h-[2px] bg-[#ff6600]" />
                )}
              </button>
              <button
                type="button"
                onClick={() => handlePortTypeChange("stereo")}
                className={`relative pb-1.5 text-[11px] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
                  portType === "stereo" ? "text-[#ff6600] font-normal" : "text-[#b2b2b2] hover:text-white"
                }`}
              >
                stereo
                {portType === "stereo" && (
                  <span className="absolute bottom-0 left-0 right-0 h-[2px] bg-[#ff6600]" />
                )}
              </button>
            </div>
          </div>

          {/* Channels Grid */}
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2 select-none">
              <span className="text-[10px] text-[#b2b2b2]">channels</span>
              <div className="flex-1 h-[1px] bg-[#e5e5e5]/10" />
            </div>

            <div className="border border-[#e5e5e5]/20 bg-[#070709] w-full">
              {/* L Row */}
              <div className="grid grid-cols-4 border-b border-[#e5e5e5]/20">
                {[0, 1, 2, 3].map((insertIndex) => {
                  const chL = insertIndex * 2;
                  const nameL = channelNames[chL] || `ch ${chL + 1}`;
                  const isSelected = selectedChannels.includes(chL);
                  return (
                    <div
                      key={`L-${insertIndex}`}
                      className="flex flex-col items-center justify-center py-4 border-r border-[#e5e5e5]/20 last:border-r-0"
                    >
                      <button
                        type="button"
                        onClick={() => handleToggleChannel(chL)}
                        title={nameL}
                        className="w-10 h-10 rounded-none border border-neutral-700 hover:border-neutral-200 flex items-center justify-center transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] cursor-pointer focus:outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                        style={{
                          backgroundColor: "transparent",
                          borderColor: isSelected ? "#ffffff" : undefined,
                        }}
                      >
                        {isSelected && (
                          <div className="w-2.5 h-2.5 rounded-none bg-white" />
                        )}
                      </button>
                      <span className="text-[9px] mt-1.5 text-[#b2b2b2] select-none">l</span>
                    </div>
                  );
                })}
              </div>

              {/* R Row */}
              <div className="grid grid-cols-4 border-b border-[#e5e5e5]/20">
                {[0, 1, 2, 3].map((insertIndex) => {
                  const chR = insertIndex * 2 + 1;
                  const nameR = channelNames[chR] || `ch ${chR + 1}`;
                  const isSelected = selectedChannels.includes(chR);
                  return (
                    <div
                      key={`R-${insertIndex}`}
                      className="flex flex-col items-center justify-center py-4 border-r border-[#e5e5e5]/20 last:border-r-0"
                    >
                      <button
                        type="button"
                        onClick={() => handleToggleChannel(chR)}
                        title={nameR}
                        className="w-10 h-10 rounded-none border border-neutral-700 hover:border-neutral-200 flex items-center justify-center transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] cursor-pointer focus:outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                        style={{
                          backgroundColor: "transparent",
                          borderColor: isSelected ? "#ff6600" : undefined,
                        }}
                      >
                        {isSelected && (
                          <div className="w-2.5 h-2.5 rounded-none bg-[#ff6600]" />
                        )}
                      </button>
                      <span className="text-[9px] mt-1.5 text-[#b2b2b2] select-none">r</span>
                    </div>
                  );
                })}
              </div>

              {/* Pair Numbers Row */}
              <div className="grid grid-cols-4 bg-[#0a0a0c]">
                {[1, 2, 3, 4].map((num) => (
                  <div
                    key={`num-${num}`}
                    className="flex items-center justify-center py-2 text-[10px] text-[#b2b2b2] border-r border-[#e5e5e5]/20 last:border-r-0 font-normal select-none"
                  >
                    {num}
                  </div>
                ))}
              </div>
            </div>
          </div>

          {/* OLED Readout */}
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2 select-none">
              <span className="text-[10px] text-[#b2b2b2]">readout</span>
              <div className="flex-1 h-[1px] bg-[#e5e5e5]/10" />
            </div>

            <div className="w-full bg-[#000000] border border-[#e5e5e5]/15 p-3 select-none flex flex-col gap-1 text-[11px] text-[#00ff66] font-mono lowercase">
              {portType === "stereo" ? (
                <>
                  <div className="flex items-center gap-2">
                    <span className="opacity-50">ch l:</span>
                    <span>
                      {selectedLCh !== undefined ? (channelNames[selectedLCh] || `ch ${selectedLCh + 1}`).toLowerCase() : "--- unassigned ---"}
                    </span>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="opacity-50">ch r:</span>
                    <span>
                      {selectedRCh !== undefined ? (channelNames[selectedRCh] || `ch ${selectedRCh + 1}`).toLowerCase() : "--- unassigned ---"}
                    </span>
                  </div>
                </>
              ) : (
                <>
                  <div className="flex items-center gap-2">
                    <span className="opacity-50">mono:</span>
                    <span>
                      {activeCh !== undefined ? (channelNames[activeCh] || `ch ${activeCh + 1}`).toLowerCase() : "--- unassigned ---"}
                    </span>
                  </div>
                  <div className="flex items-center gap-2 opacity-35">
                    <span className="opacity-50">aux:</span>
                    <span>floating</span>
                  </div>
                </>
              )}
            </div>
          </div>

        </div>

        {/* Footer */}
        <div className="h-14 border-t border-[#e5e5e5]/20 flex items-center justify-end px-5 gap-5 bg-[#0f0e12]">
          <button
            onClick={onClose}
            className="text-[#b2b2b2] hover:text-white transition-colors cursor-pointer text-[11px] font-mono focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          >
            [ cancel ]
          </button>
          <button
            onClick={handleSave}
            className="text-[#ff6600] hover:text-white transition-colors cursor-pointer text-[11px] font-mono focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          >
            [ save ]
          </button>
        </div>

      </div>
    </div>
  );
}

export default App;
