import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  addEdge,
  Background,
  ReactFlow,
  reconnectEdge,
  type Connection,
  type Edge,
  type Node,
  useEdgesState,
  useNodesState,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";

import { Header } from "./components/Header";
import { nodeTypes } from "./components/PatchNode";
import { SettingsDialog } from "./components/SettingsDialog";
import { Sidebar } from "./components/Sidebar";
import { StatusBar } from "./components/StatusBar";
import { eventLabels, inputChannels, outputChannels } from "./constants";
import type { DeviceState, EngineEvent, LicenseInfo, PatchNodeData, PluginLibraryItem, Telemetry } from "./types";
import { graphToFlow, parseJson, serializeGraph } from "./utils/graphUtils";

const initialTelemetry: Telemetry = { cpu_load: 0, headroom_us: 0, peak_load: 0, xrun_count: 0 };
const initialDeviceState: DeviceState = {
  status: "Stopped",
  driver_name: "No ASIO device open",
  sample_rate: 0,
  buffer_size: 0,
};

function App() {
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

  const libraryPlugins = useMemo<PluginLibraryItem[]>(() => [
    { name: "Valhalla VintageVerb", developer: "Valhalla DSP", category: "Reverb", path: "C:\\Program Files\\Common Files\\VST3\\ValhallaVintageVerb.vst3" },
    { name: "FabFilter Pro-Q 3", developer: "FabFilter", category: "EQ", path: "C:\\Program Files\\Common Files\\VST3\\FabFilter Pro-Q 3.vst3" },
    { name: "ReaComp", developer: "Cockos", category: "Dynamics", path: "C:\\Program Files\\Common Files\\VST3\\ReaComp.vst3" },
    { name: "Soundtoys Decapitator", developer: "Soundtoys", category: "Saturation", path: "C:\\Program Files\\Common Files\\VST3\\Decapitator.vst3" },
    { name: "Ozone Imager", developer: "iZotope", category: "Stereo", path: "C:\\Program Files\\Common Files\\VST3\\Ozone Imager.vst3" },
    { name: "L2 Limiter", developer: "Waves", category: "Dynamics", path: "C:\\Program Files\\Common Files\\VST3\\L2.vst3" },
  ], []);

  const filteredPlugins = useMemo(() => {
    const query = searchQuery.toLowerCase();
    return libraryPlugins.filter((plugin) =>
      plugin.name.toLowerCase().includes(query) ||
      plugin.developer.toLowerCase().includes(query) ||
      plugin.category.toLowerCase().includes(query),
    );
  }, [libraryPlugins, searchQuery]);

  const [engineRunning, setEngineRunning] = useState(false);
  const [devices, setDevices] = useState<string[]>([]);
  const [selectedDevice, setSelectedDevice] = useState("");
  const [deviceState, setDeviceState] = useState<DeviceState>(initialDeviceState);
  const [telemetry, setTelemetry] = useState<Telemetry>(initialTelemetry);
  const [pluginPath, setPluginPath] = useState("");
  const [latencySamples, setLatencySamples] = useState(0);
  const [presets, setPresets] = useState<string[]>([]);
  const [selectedPreset, setSelectedPreset] = useState("");
  const [licenseInfo, setLicenseInfo] = useState<LicenseInfo>({ edition: "PatchTray Free", is_pro: false });
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [activeTab, setActiveTab] = useState<"audio" | "preferences" | "license">("audio");
  const [licenseKey, setLicenseKey] = useState("");
  const [error, setError] = useState("");

  const [activeChannels, setActiveChannels] = useState<number[]>(() => {
    const saved = localStorage.getItem("activeChannels");
    return saved ? parseJson<number[]>(saved) ?? [0, 1, 2, 3, 4, 5, 6, 7] : [0, 1, 2, 3, 4, 5, 6, 7];
  });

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

  const openEditor = useCallback((id: string) => {
    runCommand(async () => {
      await invoke("open_plugin_editor", { nodeId: id });
      setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, editorOpen: true } } : node));
    });
  }, []);

  const closeEditor = useCallback((id: string) => {
    runCommand(async () => {
      await invoke("close_plugin_editor", { nodeId: id });
      setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, editorOpen: false } } : node));
    });
  }, []);

  const savedActiveChannels = useMemo(() => activeChannels, [activeChannels]);

  const [nodes, setNodes, onNodesChange] = useNodesState<Node<PatchNodeData>>([
    {
      id: "asio-input",
      type: "patch",
      position: { x: 50, y: 180 },
      draggable: true,
      deletable: false,
      data: { label: "ASIO Input", type: "input", channels: inputChannels, activeChannels: savedActiveChannels },
    },
    {
      id: "asio-output",
      type: "patch",
      position: { x: 820, y: 180 },
      draggable: true,
      deletable: false,
      data: { label: "ASIO Output", type: "output", channels: outputChannels, activeChannels: savedActiveChannels },
    },
  ]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);

  useEffect(() => {
    setNodes((nds) => nds.map((node) => node.data.type === "plugin"
      ? { ...node, data: { ...node.data, onToggleBypass: toggleBypass, onDelete: deletePlugin, onOpenEditor: openEditor, onCloseEditor: closeEditor } }
      : node));
  }, [closeEditor, deletePlugin, openEditor, setNodes, toggleBypass]);

  const onConnect = useCallback((connection: Connection) => {
    if (connection.source === connection.target) return;
    setEdges((eds) => addEdge({ ...connection, animated: true, style: { stroke: "#3b82f6", strokeWidth: 2 } }, eds));
  }, [setEdges]);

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

  const onEdgeContextMenu = useCallback((event: any, edge: Edge) => {
    event.preventDefault();
    setEdges((eds) => eds.filter((e) => e.id !== edge.id));
  }, [setEdges]);

  useEffect(() => {
    localStorage.setItem("activeChannels", JSON.stringify(activeChannels));
    setNodes((nds) => nds.map((node) => {
      if (node.id === "asio-input" || node.id === "asio-output") {
        return {
          ...node,
          data: {
            ...node.data,
            activeChannels,
          },
        };
      }
      return node;
    }));
  }, [activeChannels, setNodes]);

  useEffect(() => {
    localStorage.setItem("startWithWindows", String(startWithWindows));
  }, [startWithWindows]);

  useEffect(() => {
    localStorage.setItem("minimizeToTray", String(minimizeToTray));
  }, [minimizeToTray]);

  useEffect(() => {
    localStorage.setItem("hardwareAcceleration", String(hardwareAcceleration));
  }, [hardwareAcceleration]);

  useEffect(() => {
    localStorage.setItem("uiScale", String(uiScale));
  }, [uiScale]);

  const handleToggleChannel = (index: number) => {
    setActiveChannels((prev) => {
      const next = prev.includes(index)
        ? prev.filter((channelIndex) => channelIndex !== index)
        : [...prev, index].sort((a, b) => a - b);
      return next;
    });
  };

  useEffect(() => {
    const unlistenEngine = listen<EngineEvent>("engine-event", (event) => {
      const { kind, message } = event.payload;
      const label = eventLabels[kind] ?? `KIND_${kind}`;
      console.log(`${new Date().toLocaleTimeString()} ${label}: ${message}`);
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
          if (parsed.error_message) setError(parsed.error_message);
        }
      }
      if (kind === 5) setError(message);
    });
    const unlistenLatency = listen<EngineEvent>("latency-changed", (event) => {
      const parsed = parseJson<{ latency_samples: number }>(event.payload.message);
      setLatencySamples(parsed?.latency_samples ?? event.payload.code);
    });
    return () => {
      unlistenEngine.then((fn) => fn());
      unlistenLatency.then((fn) => fn());
    };
  }, []);

  useEffect(() => {
    invoke<boolean>("engine_running").then(setEngineRunning).catch(() => {});
    invoke<LicenseInfo>("get_license_info").then(setLicenseInfo).catch(() => {});
    invoke<string[]>("list_presets").then((list) => {
      setPresets(list);
      setSelectedDevice((current) => current || "");
      setSelectedPreset((current) => current || list[0] || "");
    }).catch(() => {});
  }, []);

  const runCommand = async (fn: () => Promise<unknown>) => {
    try {
      setError("");
      await fn();
    } catch (e) {
      setError(String(e));
    }
  };

  const handleToggleEngine = () => runCommand(async () => {
    if (engineRunning) {
      await invoke("close_device");
      await invoke("stop_engine");
      setEngineRunning(false);
    } else {
      await invoke("start_engine");
      setEngineRunning(true);
      await invoke("enumerate_devices");
    }
  });

  const addPluginByPath = (name: string, path: string) => {
    if (!isProActive && nodes.filter((node) => node.data.type === "plugin").length >= 2) {
      window.alert("Free tier is limited to 2 VST3 nodes. Unlock Pro in Settings to add unlimited nodes!");
      setSettingsOpen(true);
      return;
    }
    const id = `plugin-${Date.now()}`;
    setNodes((nds) => [...nds, {
      id,
      type: "patch",
      position: { x: 380, y: 140 + nds.filter((node) => node.data.type === "plugin").length * 120 },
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
      },
    }]);
  };

  const addPluginNode = () => {
    if (!pluginPath) return;
    addPluginByPath("VST3 Plugin", pluginPath);
  };

  const handlePresetChange = (name: string) => runCommand(async () => {
    setSelectedPreset(name);
    if (!name) return;
    const preset = await invoke<string>("load_preset", { name });
    const restored = graphToFlow(preset, activeChannels);
    setNodes(restored.nodes);
    setEdges(restored.edges);
  });

  const loadPreset = () => runCommand(async () => {
    if (!selectedPreset) return;
    const preset = await invoke<string>("load_preset", { name: selectedPreset });
    const restored = graphToFlow(preset, activeChannels);
    setNodes(restored.nodes);
    setEdges(restored.edges);
  });

  const applyGraph = () => runCommand(() => invoke("set_graph", { graphJson: serializeGraph(nodes, edges) }));

  const refreshPresets = () => invoke<string[]>("list_presets").then((list) => {
    setPresets(list);
    setSelectedPreset((current) => current || list[0] || "");
  });

  const savePreset = () => runCommand(async () => {
    if (!isProActive) {
      setSettingsOpen(true);
      throw new Error("Saving presets requires PatchTray Pro.");
    }
    const name = window.prompt("Preset name", selectedPreset || "Default");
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

  useEffect(() => {
    if (!engineRunning) return;
    const handle = window.setTimeout(() => {
      void invoke("set_graph", { graphJson: serializeGraph(nodes, edges) }).catch(() => {});
    }, 700);
    return () => window.clearTimeout(handle);
  }, [edges, engineRunning, nodes]);

  const statusRunning = deviceState.status === "Running";
  const latencyMs = deviceState.sample_rate > 0 ? (latencySamples / deviceState.sample_rate) * 1000 : 0;

  return (
    <main className="flex h-screen w-screen flex-col overflow-hidden bg-background text-foreground font-sans" style={{ zoom: uiScale / 100 }}>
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

      {error && <div className="border-b border-red-955/60 bg-red-955/40 px-5 py-2 text-xs text-red-350">{error}</div>}

      <div className="flex min-h-0 flex-1">
        <Sidebar
          statusRunning={statusRunning}
          telemetry={telemetry}
          latencyMs={latencyMs}
          searchQuery={searchQuery}
          onSearchQueryChange={setSearchQuery}
          filteredPlugins={filteredPlugins}
          onAddPluginByPath={addPluginByPath}
          pluginPath={pluginPath}
          onPluginPathChange={setPluginPath}
          onAddPluginNode={addPluginNode}
          onToggleEngine={handleToggleEngine}
        />

        <section className="min-w-0 flex-1 bg-background relative">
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
            edgesReconnectable={true}
            reconnectRadius={8}
            nodeTypes={nodeTypes}
            fitView
            className="bg-[radial-gradient(circle_at_top,rgba(37,99,235,0.06),transparent_40%)]"
          >
            <Background />
          </ReactFlow>
        </section>
      </div>

      <StatusBar
        deviceState={deviceState}
        statusRunning={statusRunning}
        latencyMs={latencyMs}
        latencySamples={latencySamples}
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
          activeChannels={activeChannels}
          onToggleChannel={handleToggleChannel}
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
        />
      )}
    </main>
  );
}

export default App;
