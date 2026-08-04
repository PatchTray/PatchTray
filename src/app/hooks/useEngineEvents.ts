import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Node } from "@xyflow/react";
import { eventLabels } from "../../constants";
import { configMatchesDescriptor, resolveVoiceMeeterChannelMap } from "../../audio/deviceCatalog";
import { displayedDeviceDriver, isHeldMutedSession } from "../../audio/deviceSessionPresentation";
import type { ToastOptions } from "../../components/AppToast";
import { ioMeterStore, type IoMeterFrame } from "../../stores/ioMeterStore";
import { meterStore } from "../../stores/meterStore";
import { parameterStore } from "../../stores/parameterStore";
import type {
  AppSettings,
  DeviceCapabilities,
  DeviceCatalogSnapshot,
  DeviceDescriptor,
  DeviceState,
  EngineEvent,
  ParamDescriptor,
  PatchNodeData,
  Telemetry,
  VoiceMeeterObservation,
} from "../../types";
import { parseJson } from "../../utils/graphUtils";
import { INITIAL_DEVICE_STATE, INITIAL_TELEMETRY } from "../defaults";

type ShowToast = (message: string, options?: ToastOptions) => void;

type UseEngineEventsOptions = {
  selectedDevice: string;
  settingsRef: MutableRefObject<AppSettings>;
  setupInProgressRef: MutableRefObject<boolean>;
  nodesRef: MutableRefObject<Node<PatchNodeData>[]>;
  setNodes: Dispatch<SetStateAction<Node<PatchNodeData>[]>>;
  paramsDirtyRef: MutableRefObject<boolean>;
  suppressParamDirtyRef: MutableRefObject<boolean>;
  backgroundedRef: MutableRefObject<boolean>;
  showToast: ShowToast;
};

/** Subscribes to the native engine and exposes its current presentation state. */
export function useEngineEvents({
  selectedDevice,
  settingsRef,
  setupInProgressRef,
  nodesRef,
  setNodes,
  paramsDirtyRef,
  suppressParamDirtyRef,
  backgroundedRef,
  showToast,
}: UseEngineEventsOptions) {
  const [deviceState, setDeviceState] = useState<DeviceState>(INITIAL_DEVICE_STATE);
  const [probedDeviceCapabilities, setProbedDeviceCapabilities] = useState<DeviceCapabilities | null>(null);
  const [deviceCatalog, setDeviceCatalog] = useState<DeviceCatalogSnapshot | null>(null);
  const [voiceMeeterObservation, setVoiceMeeterObservation] = useState<VoiceMeeterObservation | null>(null);
  const [telemetry, setTelemetry] = useState<Telemetry>(INITIAL_TELEMETRY);
  const [latencySamples, setLatencySamples] = useState(0);
  const [pluginLatencies, setPluginLatencies] = useState<Record<string, number>>({});
  const capabilityProbeTargetRef = useRef<string | null>(null);
  const instabilityToastStateRef = useRef({
    sampleRateHz: 0,
    bufferSizeSamples: 0,
    emitted: false,
  });

  const voiceMeeterConnected = voiceMeeterObservation?.status === "connected";
  const voiceMeeterType = voiceMeeterObservation?.voicemeeter_type ?? null;
  const voiceMeeterRemoteType = useMemo(() => {
    const profile = probedDeviceCapabilities?.vm_profile;
    if (!profile) return null;
    return voiceMeeterConnected ? voiceMeeterType : profile === "banana_insert" ? 2 : 3;
  }, [probedDeviceCapabilities?.vm_profile, voiceMeeterConnected, voiceMeeterType]);

  const deviceCapabilities = useMemo<DeviceCapabilities | null>(() => {
    const capabilities = probedDeviceCapabilities;
    if (!capabilities || !capabilities.vm_profile) return capabilities;
    const map = resolveVoiceMeeterChannelMap(
      voiceMeeterRemoteType,
      capabilities.input_channel_names.length,
      capabilities.output_channel_names.length,
    );
    return {
      ...capabilities,
      input_channel_names: map.inputNames,
      output_channel_names: map.outputNames,
      vm_profile: map.profile,
      vm_layout_warning: map.warning,
    };
  }, [probedDeviceCapabilities, voiceMeeterRemoteType]);

  useEffect(() => {
    if (deviceCapabilities?.vm_layout_warning) {
      showToast(deviceCapabilities.vm_layout_warning, { type: "warning", duration: 7000 });
    }
  }, [deviceCapabilities?.vm_layout_warning, showToast]);

  useEffect(() => {
    const unlistenCatalog = listen<{ revision: number; descriptors: DeviceDescriptor[] }>(
      "audio-device-catalog",
      ({ payload }) => {
        setDeviceCatalog(payload);
        const configured = settingsRef.current.audio_device;
        if (!configured) return;
        const descriptor = payload.descriptors.find((candidate) =>
          candidate.duplex && configMatchesDescriptor(configured, candidate));
        if (!descriptor) return;
        capabilityProbeTargetRef.current = descriptor.catalog_id;
        void invoke("probe_device", { descriptor }).catch(() => {});
      },
    );
    const unlistenCapabilities = listen<DeviceCapabilities>(
      "audio-device-capabilities",
      ({ payload }) => {
        if (capabilityProbeTargetRef.current === payload.catalog_id) {
          setProbedDeviceCapabilities(payload);
        }
      },
    );
    const unlistenEngine = listen<EngineEvent>("engine-event", (event) => {
      const { kind, message } = event.payload;
      const label = eventLabels[kind] ?? `KIND_${kind}`;
      // Production consoles retain messages for later DevTools inspection.
      // High-rate engine diagnostics therefore inflated the renderer's
      // working set even with DevTools closed. Keep the useful trace in dev
      // builds only; release errors still use the explicit warning/error paths.
      if (import.meta.env.DEV && kind !== 3) {
        console.debug(`${new Date().toLocaleTimeString()} ${label}: ${message}`);
      }
      if (kind === 3 && !backgroundedRef.current) {
        setTelemetry(parseJson<Telemetry>(message) ?? INITIAL_TELEMETRY);
      }
      if (kind === 7) {
        const parsed = parseJson<DeviceState>(message);
        if (parsed) {
          setDeviceState(parsed);
          const sampleRateHz = Math.round(parsed.sample_rate);
          const bufferSizeSamples = parsed.buffer_size;
          const instabilityState = instabilityToastStateRef.current;
          if (
            sampleRateHz > 0 &&
            bufferSizeSamples > 0 &&
            (instabilityState.sampleRateHz !== sampleRateHz || instabilityState.bufferSizeSamples !== bufferSizeSamples)
          ) {
            instabilityToastStateRef.current = {
              sampleRateHz,
              bufferSizeSamples,
              emitted: false,
            };
          }
          if (parsed.error_message && !setupInProgressRef.current) {
            const transitional =
              parsed.error_code === "V26" ||
              parsed.error_code === "V17" ||
              parsed.error_code === "V33" ||
              parsed.error_code === "V34" ||
              parsed.retry_delay_ms != null;
            const terminalApplyError = parsed.status === "Error" && parsed.retry_delay_ms == null;
            const duplicateInstabilityWarning =
              parsed.error_code === "V34" && instabilityToastStateRef.current.emitted;
            if (!terminalApplyError && !duplicateInstabilityWarning) {
              showToast(parsed.error_message.toLowerCase(), {
                type: transitional ? "warning" : "error",
              });
              if (parsed.error_code === "V34") instabilityToastStateRef.current.emitted = true;
            }
          }
        }
      }
      if (kind === 5 && !setupInProgressRef.current) {
        showToast(message.toLowerCase(), { type: "error" });
      }
      if (kind === 2 && message.startsWith("audio session transaction applied:")) {
        nodesRef.current.forEach((node) => {
          if (node.data.type === "plugin" && !node.data.params) {
            void invoke("get_plugin_params", { nodeId: node.id }).catch((error) => {
              console.error("Rescan params failed:", error);
            });
          }
        });
      }
      if (kind === 4) {
        const openedPrefix = "plugin editor opened:";
        const closedPrefix = "plugin editor closed:";
        if (message.startsWith(openedPrefix) || message.startsWith(closedPrefix)) {
          const isOpen = message.startsWith(openedPrefix);
          const nodeId = message.substring((isOpen ? openedPrefix : closedPrefix).length);
          setNodes((nodes) => nodes.map((node) =>
            node.id === nodeId ? { ...node, data: { ...node.data, editorOpen: isOpen } } : node,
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
      for (const plugin of parsed?.plugins ?? []) {
        if (plugin && typeof plugin.node_id === "string" && typeof plugin.latency_samples === "number") {
          latencies[plugin.node_id] = plugin.latency_samples;
        }
      }
      setPluginLatencies(latencies);
    });
    const unlistenPluginParams = listen<EngineEvent>("plugin-params", (event) => {
      const parsed = parseJson<{ node_id: string; params: ParamDescriptor[] }>(event.payload.message);
      if (!parsed) return;
      const { node_id: nodeId, params } = parsed;
      setNodes((nodes) => nodes.map((node) =>
        node.id === nodeId ? { ...node, data: { ...node.data, params } } : node,
      ));
      for (const parameter of params) {
        parameterStore.update(
          `${nodeId}:${parameter.id}`,
          parameter.currentValueNormalized,
          parameter.currentValuePlain,
        );
      }
    });
    const unlistenParameterChanged = listen<EngineEvent>("parameter-changed", (event) => {
      const parsed = parseJson<{
        node_id: string;
        param_id: number;
        value_norm: number;
        plain: string;
      }>(event.payload.message);
      if (!parsed) return;
      const { node_id: nodeId, param_id: paramId, value_norm: valueNorm, plain } = parsed;
      if (!suppressParamDirtyRef.current) paramsDirtyRef.current = true;
      parameterStore.update(`${nodeId}:${paramId}`, valueNorm, plain);
      setNodes((nodes) => nodes.map((node) => {
        if (node.id !== nodeId || !node.data.params) return node;
        const params = node.data.params.map((parameter) =>
          parameter.id === paramId
            ? { ...parameter, currentValueNormalized: valueNorm, currentValuePlain: plain }
            : parameter,
        );
        return { ...node, data: { ...node.data, params } };
      }));
    });
    const unlistenMeterUpdate = listen<EngineEvent>("meter-update", (event) => {
      if (backgroundedRef.current) return;
      const parsed = parseJson<{
        node_id: string;
        meters: Array<{ param_id: number; value_norm: number; plain: string }>;
      }>(event.payload.message);
      if (!parsed) return;
      for (const meter of parsed.meters) {
        meterStore.update(`${parsed.node_id}:${meter.param_id}`, meter.value_norm, meter.plain);
      }
    });
    const unlistenIoMeterUpdate = listen<EngineEvent>("io-meter-update", (event) => {
      if (backgroundedRef.current) return;
      const parsed = parseJson<IoMeterFrame>(event.payload.message);
      if (parsed) ioMeterStore.ingest(parsed);
    });
    const unlistenVoiceMeeter = listen<VoiceMeeterObservation>("voicemeeter-observation", (event) => {
      setVoiceMeeterObservation((current) =>
        !current || event.payload.observation_generation >= current.observation_generation
          ? event.payload
          : current,
      );
    });

    return () => {
      void unlistenCatalog.then((unlisten) => { unlisten(); });
      void unlistenCapabilities.then((unlisten) => { unlisten(); });
      void unlistenEngine.then((unlisten) => { unlisten(); });
      void unlistenLatency.then((unlisten) => { unlisten(); });
      void unlistenPluginParams.then((unlisten) => { unlisten(); });
      void unlistenParameterChanged.then((unlisten) => { unlisten(); });
      void unlistenMeterUpdate.then((unlisten) => { unlisten(); });
      void unlistenIoMeterUpdate.then((unlisten) => { unlisten(); });
      void unlistenVoiceMeeter.then((unlisten) => { unlisten(); });
    };
  }, []);

  useEffect(() => {
    const driverName = displayedDeviceDriver(deviceState, selectedDevice);
    const sessionMuted = isHeldMutedSession(deviceState);
    setNodes((nodes) => nodes.map((node) =>
      node.data.type === "input" || node.data.type === "output"
        ? { ...node, data: { ...node.data, driverName, sessionMuted } }
        : node,
    ));
  }, [deviceState.driver_name, deviceState.retry_delay_ms, deviceState.status, selectedDevice, setNodes]);

  useEffect(() => {
    if (deviceState.status !== "Running") ioMeterStore.reset();
  }, [deviceState.status]);

  useEffect(() => {
    setNodes((nodes) => nodes.map((node) => {
      if (node.data.type !== "plugin") return node;
      const latency = pluginLatencies[node.id] ?? 0;
      return (node.data.latency ?? 0) === latency
        ? node
        : { ...node, data: { ...node.data, latency } };
    }));
  }, [pluginLatencies, setNodes]);

  return {
    deviceState,
    probedDeviceCapabilities,
    deviceCapabilities,
    deviceCatalog,
    voiceMeeterObservation,
    telemetry,
    latencySamples,
    capabilityProbeTargetRef,
    setProbedDeviceCapabilities,
  };
}
