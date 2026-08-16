import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MutableRefObject,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { eventLabels } from "../../constants";
import { configMatchesDescriptor, resolveVoiceMeeterChannelMap } from "../../audio/deviceCatalog";
import { displayedDeviceDriver, isHeldMutedSession } from "../../audio/deviceSessionPresentation";
import type { ToastOptions } from "../../components/AppToast";
import { ioMeterStore, type IoMeterFrame } from "../../stores/ioMeterStore";
import { meterStore } from "../../stores/meterStore";
import { parameterStore } from "../../stores/parameterStore";
import { telemetryStore } from "../../stores/telemetryStore";
import { getGraphNodes, setGraphNodes } from "../../stores/graphStore";
import {
  flushStagedPresetParamRequests,
  markPluginParamApplyComplete,
  markPluginParamHydrationSettled,
  markPluginParamMetadataReceived,
  markPluginParamSnapshotReceived,
  markPluginParamsInvalidated,
  markPluginParamsNativeFailed,
  pluginParamRequestTokenMatches,
  requestPluginParams,
} from "../pluginParamRequests";
import { setPluginParamDiscoveryPending } from "../../stores/pluginParamDiscoveryStore";
import { measurePluginParamWork } from "../pluginParamDiagnostics";
import {
  applyPluginParamMetadata,
  getPluginParamCatalogState,
  installPluginParamCatalog,
  pluginParamCatalogIdentityEqual,
  setPluginParamCatalogPending,
  type PluginParamCatalogIdentity,
  type PluginParamMetadataPatch,
} from "../../stores/pluginParamCatalogStore";
import type {
  AppSettings,
  DeviceCapabilities,
  DeviceCatalogSnapshot,
  DeviceDescriptor,
  DeviceState,
  EngineEvent,
  MidiInputCatalog,
  MidiInputDescriptor,
  MidiControlDeviceState,
  MidiSourceStatus,
  ParamDescriptor,
  PluginMidiCapabilities,
  Telemetry,
  VoiceMeeterObservation,
} from "../../types";
import { parseJson } from "../../utils/graphUtils";
import { INITIAL_DEVICE_STATE, INITIAL_TELEMETRY } from "../defaults";

type ShowToast = (message: string, options?: ToastOptions) => void;

function pluginParamIdentity(payload: {
  plugin_generation?: unknown;
  catalog_revision?: unknown;
}): PluginParamCatalogIdentity | undefined {
  if (
    typeof payload.plugin_generation !== "string" ||
    !/^[1-9]\d*$/.test(payload.plugin_generation) ||
    BigInt(payload.plugin_generation) > 18446744073709551615n ||
    !Number.isSafeInteger(payload.catalog_revision) ||
    (payload.catalog_revision as number) <= 0
  ) {
    return undefined;
  }
  return {
    pluginGeneration: payload.plugin_generation,
    catalogRevision: payload.catalog_revision as number,
  };
}

function midiCapabilitiesEqual(a: PluginMidiCapabilities, b: PluginMidiCapabilities): boolean {
  return (
    a.status === b.status &&
    a.accepts_midi === b.accepts_midi &&
    a.produces_midi === b.produces_midi &&
    a.is_midi_effect === b.is_midi_effect &&
    a.supports_mpe === b.supports_mpe &&
    a.error === b.error
  );
}

const PENDING_PLUGIN_MIDI_CAPABILITIES: PluginMidiCapabilities = { status: "pending" };

function midiInputDescriptorsEqual(a: MidiInputDescriptor[], b: MidiInputDescriptor[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i];
    const y = b[i];
    if (x.identifier !== y.identifier || x.name !== y.name || x.protocol !== y.protocol || x.available !== y.available) {
      return false;
    }
  }
  return true;
}

type UseEngineEventsOptions = {
  selectedDevice: string;
  settingsRef: MutableRefObject<AppSettings>;
  setupInProgressRef: MutableRefObject<boolean>;
  presetLoadInProgressRef: MutableRefObject<number>;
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
  presetLoadInProgressRef,
  paramsDirtyRef,
  suppressParamDirtyRef,
  backgroundedRef,
  showToast,
}: UseEngineEventsOptions) {
  const [deviceState, setDeviceState] = useState<DeviceState>(INITIAL_DEVICE_STATE);
  const [probedDeviceCapabilities, setProbedDeviceCapabilities] = useState<DeviceCapabilities | null>(null);
  const [deviceCatalog, setDeviceCatalog] = useState<DeviceCatalogSnapshot | null>(null);
  const [voiceMeeterObservation, setVoiceMeeterObservation] = useState<VoiceMeeterObservation | null>(null);
  const [midiInputCatalog, setMidiInputCatalog] = useState<MidiInputCatalog>({ revision: 0, inputs: [] });
  const [midiControlDeviceStates, setMidiControlDeviceStates] = useState<MidiControlDeviceState[]>([]);
  const [latencySamples, setLatencySamples] = useState(0);
  const [pluginLatencies, setPluginLatencies] = useState<Record<string, number>>({});
  const capabilityProbeTargetRef = useRef<string | null>(null);
  const instabilityToastStateRef = useRef({
    sampleRateHz: 0,
    bufferSizeSamples: 0,
    emitted: false,
  });
  const lastMidiOverflowToastAtRef = useRef(0);
  const midiCatalogRevisionRef = useRef(0);
  const midiCatalogContentRef = useRef<MidiInputCatalog | null>(null);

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

  const adoptMidiCatalog = useCallback((catalog: MidiInputCatalog) => {
    if (catalog.revision < midiCatalogRevisionRef.current) return;
    // Same revision with byte-identical descriptors is a duplicate emission:
    // skip the catalog state write and the node status remap entirely.
    if (
      catalog.revision === midiCatalogRevisionRef.current &&
      midiCatalogContentRef.current !== null &&
      midiInputDescriptorsEqual(midiCatalogContentRef.current.inputs, catalog.inputs)
    ) {
      return;
    }
    midiCatalogRevisionRef.current = catalog.revision;
    midiCatalogContentRef.current = catalog;
    setMidiInputCatalog(catalog);
    const available = new Set(catalog.inputs.filter((input) => input.available).map((input) => input.identifier));
    setGraphNodes((nodes) => {
      let changed = false;
      const next = nodes.map((node) => {
        if (node.data.type !== "midi_input") return node;
        const identifier = node.data.midi_binding?.identifier ?? "";
        const nextStatus: MidiSourceStatus = identifier && available.has(identifier) ? "opening" : "missing";
        if (node.data.midiStatus === "connected" && nextStatus === "opening") return node;
        if (node.data.midiStatus === nextStatus) return node;
        changed = true;
        return { ...node, data: { ...node.data, midiStatus: nextStatus } };
      });
      return changed ? next : nodes;
    });
  }, []);

  useEffect(() => {
    let cancelled = false;
    void invoke<MidiInputCatalog | MidiInputDescriptor[]>("list_midi_inputs").then((result) => {
      if (!cancelled) {
        adoptMidiCatalog(Array.isArray(result) ? { revision: 0, inputs: result } : result);
      }
    }).catch(() => {});
    return () => { cancelled = true; };
  }, [adoptMidiCatalog]);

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
      if (import.meta.env.DEV && kind !== 3 && kind !== 21) {
        console.debug(`${new Date().toLocaleTimeString()} ${label}: ${message}`);
      }
      if (kind === 3 && !backgroundedRef.current) {
        telemetryStore.set(parseJson<Telemetry>(message) ?? INITIAL_TELEMETRY);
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
        // The engine has published the applied graph to its plugin cache:
        // staged preset parameter requests can now enqueue safely. Flush them
        // first so manual hydrate IDs establish pending state, then fall back
        // to the generic base-request loop for nodes without metadata (those
        // dedupe against the staged hydration's catalog-bearing invoke).
        markPluginParamApplyComplete();
        // A graph apply that was already in flight for the outgoing canvas can
        // acknowledge after the incoming preset preview has painted. The
        // result-bearing load_preset continuation owns the target transaction
        // and flushes its staged IDs only after that exact apply settles.
        if (presetLoadInProgressRef.current > 0) {
          return;
        }
        void flushStagedPresetParamRequests().catch((error) => {
          console.error("Staged preset param requests failed:", error);
        });
        getGraphNodes().forEach((node) => {
          if (
            node.data.type === "plugin" &&
            getPluginParamCatalogState(node.id).status !== "ready"
          ) {
            void requestPluginParams(node.id).catch((error) => {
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
          setGraphNodes((nodes) => nodes.map((node) =>
            node.id === nodeId ? { ...node, data: { ...node.data, editorOpen: isOpen } } : node,
          ));
        } else if (event.payload.code === 1) {
          console.warn("Plugin editor error:", message);
        }
      }
      if (kind === 19) {
        const parsed = parseJson<MidiInputCatalog>(message);
        if (parsed && Array.isArray(parsed.inputs)) adoptMidiCatalog(parsed);
      }
      if (kind === 20) {
        type MidiSourceStateEvent = {
          identifier: string;
          name?: string;
          node_id?: string;
          node_ids?: string[];
          state: string;
          error_code?: string;
          reference_reasons?: Array<"graph_route" | "enabled_binding" | "active_learn">;
        };
        const parsed = parseJson<MidiSourceStateEvent | { sources: MidiSourceStateEvent[] }>(message);
        const isSnapshot = Boolean(parsed && "sources" in parsed && Array.isArray(parsed.sources));
        const updates = parsed && "sources" in parsed
          ? Array.isArray(parsed.sources) ? parsed.sources : []
          : parsed ? [parsed] : [];
        if (isSnapshot || updates.length > 0) {
          setMidiControlDeviceStates(updates
            .filter((update) => typeof update.identifier === "string" && update.identifier.length > 0)
            .map((update) => ({
              device_identifier: update.identifier,
              state: (update.state === "unresolved"
                ? "missing"
                : ["missing", "opening", "connected", "disconnected", "reconnecting", "error"].includes(update.state)
                  ? update.state
                : "error") as MidiControlDeviceState["state"],
              ...(update.error_code ? { error_code: update.error_code } : {}),
              ...(Array.isArray(update.reference_reasons) ? { reasons: update.reference_reasons } : {}),
            })));
          const byNodeId = new Map<string, MidiSourceStateEvent>();
          const byIdentifier = new Map<string, MidiSourceStateEvent>();
          for (const update of updates) {
            if (update.identifier) byIdentifier.set(update.identifier, update);
            if (update.node_id) byNodeId.set(update.node_id, update);
            for (const nodeId of update.node_ids ?? []) byNodeId.set(nodeId, update);
          }
          setGraphNodes((nodes) => {
            let changed = false;
            const next = nodes.map((node) => {
              if (node.data.type !== "midi_input") return node;
              const update = byNodeId.get(node.id) ?? byIdentifier.get(node.data.midi_binding?.identifier ?? "");
              if (!update) {
                if (!isSnapshot || node.data.midiStatus === "disconnected") return node;
                changed = true;
                return { ...node, data: { ...node.data, midiStatus: "disconnected" as const, midiErrorCode: undefined } };
              }
              const state: MidiSourceStatus = update.state === "unresolved"
                ? "missing"
                : (["missing", "opening", "connected", "disconnected", "reconnecting", "error"].includes(update.state)
                  ? update.state as MidiSourceStatus
                  : "error");
              if (node.data.midiStatus === state && node.data.midiErrorCode === update.error_code) return node;
              changed = true;
              return { ...node, data: { ...node.data, midiStatus: state, midiErrorCode: update.error_code } };
            });
            return changed ? next : nodes;
          });
        }
      }
      if (kind === 21 && !backgroundedRef.current) {
        type MidiActivityEvent = {
          identifier: string;
          node_id?: string;
          node_ids?: string[];
          recent_message_count?: number;
          message_count?: number;
          last_event_age_ms?: number | null;
          overflow_delta?: number;
          overflow_count?: number;
        };
        const parsed = parseJson<MidiActivityEvent | { sources: MidiActivityEvent[] }>(message);
        const updates = parsed && "sources" in parsed ? parsed.sources : parsed ? [parsed] : [];
        if (updates.length > 0) {
          const byNodeId = new Map<string, MidiActivityEvent>();
          const byIdentifier = new Map<string, MidiActivityEvent>();
          for (const update of updates) {
            if (update.identifier) byIdentifier.set(update.identifier, update);
            if (update.node_id) byNodeId.set(update.node_id, update);
            for (const nodeId of update.node_ids ?? []) byNodeId.set(nodeId, update);
          }
          setGraphNodes((nodes) => {
            let changed = false;
            const next = nodes.map((node) => {
              if (node.data.type !== "midi_input") return node;
              const update = byNodeId.get(node.id) ?? byIdentifier.get(node.data.midi_binding?.identifier ?? "");
              if (!update) return node;
              const priorOverflow = node.data.midiActivity?.overflow_count ?? 0;
              const priorTotal = node.data.midiActivity?.total_message_count ?? 0;
              const recentMessageCount = Math.max(0, update.recent_message_count ?? update.message_count ?? 0);
              const overflowCount = Math.max(0, update.overflow_count ?? priorOverflow + (update.overflow_delta ?? 0));
              // A steady stream reports the same `recent_message_count` every
              // poll, so comparing only the deltas would coalesce it into "no
              // change" and let the activity indicator time out mid-play. The
              // cumulative total keeps advancing while messages keep arriving.
              const totalMessageCount = Math.max(0, update.message_count ?? priorTotal + recentMessageCount);
              if (
                node.data.midiActivity?.recent_message_count === recentMessageCount &&
                node.data.midiActivity.overflow_count === overflowCount &&
                node.data.midiActivity.total_message_count === totalMessageCount
              ) return node;
              changed = true;
              return {
                ...node,
                data: {
                  ...node.data,
                  midiActivity: {
                    recent_message_count: recentMessageCount,
                    last_event_age_ms: update.last_event_age_ms ?? null,
                    overflow_count: overflowCount,
                    total_message_count: totalMessageCount,
                  },
                },
              };
            });
            return changed ? next : nodes;
          });
          const now = Date.now();
          if (
            updates.some((update) => (update.overflow_delta ?? 0) > 0) &&
            now - lastMidiOverflowToastAtRef.current >= 4000
          ) {
            lastMidiOverflowToastAtRef.current = now;
            showToast("midi input overflowed; held notes were reset", { type: "warning" });
          }
        }
      }
      if (kind === 22) {
        const parsed = parseJson<{
          node_id: string;
          plugin_generation?: string;
          catalog_revision?: number;
          accepts_midi?: boolean;
          produces_midi?: boolean;
          is_midi_effect?: boolean;
          supports_mpe?: boolean;
          error?: string;
        }>(message);
        if (parsed?.node_id) {
          const identity = pluginParamIdentity(parsed);
          if (
            !identity ||
            !pluginParamCatalogIdentityEqual(
              getPluginParamCatalogState(parsed.node_id).identity,
              identity,
            )
          ) return;
          // Kind-22 is asynchronous and can arrive after deletion or node-ID
          // reuse. The exact catalog identity is authoritative; path remains a
          // second guard inside the functional React update.
          const currentPlugin = getGraphNodes().find(
            (node) => node.id === parsed.node_id && node.data.type === "plugin",
          );
          if (!currentPlugin) return;
          const expectedPluginPath = currentPlugin.data.path;
          const nextCapabilities: PluginMidiCapabilities = {
            status: parsed.error ? "error" : "ready",
            accepts_midi: parsed.accepts_midi === true,
            produces_midi: parsed.produces_midi === true,
            is_midi_effect: parsed.is_midi_effect === true,
            supports_mpe: parsed.supports_mpe === true,
            error: parsed.error,
          };
          setGraphNodes((nodes) => {
            let changed = false;
            const next = nodes.map((node) => {
              if (
                node.id !== parsed.node_id ||
                node.data.type !== "plugin" ||
                node.data.path !== expectedPluginPath
              ) return node;
              const current = node.data.midiCapabilities;
              if (current && midiCapabilitiesEqual(current, nextCapabilities)) return node;
              changed = true;
              return { ...node, data: { ...node.data, midiCapabilities: nextCapabilities } };
            });
            return changed ? next : nodes;
          });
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
      const parsed = measurePluginParamWork("snapshot-parse", () =>
        parseJson<{
          schema_version?: number;
          node_id?: string;
          plugin_generation?: string;
          catalog_revision?: number;
          params?: ParamDescriptor[];
        }>(event.payload.message));
      const identity = parsed ? pluginParamIdentity(parsed) : undefined;
      if (
        parsed?.schema_version !== 2 ||
        typeof parsed.node_id !== "string" ||
        !identity ||
        !Array.isArray(parsed.params)
      ) return;
      const nodeId = parsed.node_id;
      // A terminal event may already be queued when its node is deleted or
      // its ID is reused by a non-plugin node. Ignore it before touching the
      // generation store, coordinator, or parameter value store.
      const target = getGraphNodes().find((node) => node.id === nodeId);
      if (!target || target.data.type !== "plugin") return;
      const installed = measurePluginParamWork("snapshot-apply", () =>
        installPluginParamCatalog(nodeId, identity, parsed.params!));
      if (!installed) return;
      markPluginParamSnapshotReceived(nodeId, identity, parsed.params);
    });
    const unlistenPluginParamMetadata = listen<EngineEvent>("plugin-param-metadata", (event) => {
      const parsed = measurePluginParamWork("delta-parse", () =>
        parseJson<{
          schema_version?: number;
          node_id?: string;
          plugin_generation?: string;
          catalog_revision?: number;
          patches?: PluginParamMetadataPatch[];
        }>(event.payload.message));
      const identity = parsed ? pluginParamIdentity(parsed) : undefined;
      if (
        parsed?.schema_version !== 1 ||
        typeof parsed.node_id !== "string" ||
        !identity ||
        !Array.isArray(parsed.patches)
      ) return;
      const target = getGraphNodes().find((node) => node.id === parsed.node_id);
      if (!target || target.data.type !== "plugin") return;
      const result = measurePluginParamWork("delta-apply", () =>
        applyPluginParamMetadata(parsed.node_id!, identity, parsed.patches!));
      if (result.accepted) {
        markPluginParamMetadataReceived(parsed.node_id, identity, result.knownIds);
      }
    });
    const unlistenParamDiscovery = listen<EngineEvent>("plugin-param-discovery", (event) => {
      const parsed = parseJson<{
        node_id?: string;
        plugin_generation?: string;
        catalog_revision?: number;
        request_token?: string;
        status?: string;
        phase?: string;
        scope?: string;
        error?: string;
        settled_param_ids?: number[];
        unknown_param_ids?: number[];
        failed_param_ids?: number[];
        stale_request?: boolean;
      }>(event.payload.message);
      const nodeId = parsed?.node_id;
      const identity = parsed ? pluginParamIdentity(parsed) : undefined;
      if (!parsed || typeof nodeId !== "string" || nodeId.length === 0) return;
      const target = getGraphNodes().find((node) => node.id === nodeId);
      if (!identity) {
        // A valid request can race removal before native has any hosted
        // instance from which to derive a generation. Accept only that narrow
        // pre-identity catalog failure; all state-bearing lifecycle events
        // still require the exact tuple.
        if (
          parsed.status === "error" &&
          target?.data.type === "plugin" &&
          pluginParamRequestTokenMatches(nodeId, parsed.request_token) &&
          !getPluginParamCatalogState(nodeId).identity
        ) {
          markPluginParamsNativeFailed(
            nodeId,
            typeof parsed.error === "string" && parsed.error.length > 0
              ? parsed.error
              : "plugin parameter discovery failed",
          );
        }
        return;
      }
      if (parsed.status === "discovering") {
        if (!target || target.data.type !== "plugin") return;
        if (parsed.phase === "catalog") {
          if (!pluginParamRequestTokenMatches(nodeId, parsed.request_token)) return;
          const currentIdentity = getPluginParamCatalogState(nodeId).identity;
          if (currentIdentity && !pluginParamCatalogIdentityEqual(currentIdentity, identity)) return;
          setPluginParamCatalogPending(nodeId, identity);
          setPluginParamDiscoveryPending(nodeId);
        }
      } else if (parsed.status === "settled" && parsed.phase === "enrichment") {
        markPluginParamHydrationSettled(
          nodeId,
          identity,
          parsed.settled_param_ids ?? [],
          parsed.unknown_param_ids ?? [],
          parsed.failed_param_ids ?? [],
          parsed.error,
          parsed.request_token,
          parsed.stale_request === true,
        );
      } else if (parsed.status === "error") {
        if (!target || target.data.type !== "plugin") return;
        const catalogError = parsed.scope !== "enrichment" && parsed.phase !== "enrichment";
        if (
          catalogError &&
          !pluginParamRequestTokenMatches(nodeId, parsed.request_token)
        ) return;
        markPluginParamsNativeFailed(
          nodeId,
          typeof parsed.error === "string" && parsed.error.length > 0
            ? parsed.error
            : "plugin parameter discovery failed",
          identity,
          parsed.scope === "enrichment" || parsed.phase === "enrichment"
            ? "enrichment"
            : "catalog",
          parsed.failed_param_ids ?? [],
        );
      } else if (parsed.status === "invalidated") {
        const { invalidated, replacementRequestIsStaged } =
          markPluginParamsInvalidated(nodeId, identity, parsed.request_token);
        if (!invalidated) return;
        // A removal also invalidates its native job. Release bookkeeping but
        // do not recreate a request/error entry for a node that no longer
        // exists (or whose id was reused by a non-plugin node).
        if (!target || target.data.type !== "plugin") return;
        const invalidatedPluginPath = target.data.path;
        setGraphNodes((nodes) => {
          let changed = false;
          const next = nodes.map((node) => {
            if (
              node.id !== nodeId ||
              node.data.type !== "plugin" ||
              node.data.path !== invalidatedPluginPath
            ) {
              return node;
            }
            const capabilitiesAlreadyPending =
              node.data.midiCapabilities !== undefined &&
              midiCapabilitiesEqual(node.data.midiCapabilities, PENDING_PLUGIN_MIDI_CAPABILITIES);
            if (capabilitiesAlreadyPending) return node;
            changed = true;
            return {
              ...node,
              data: {
                ...node.data,
                midiCapabilities: PENDING_PLUGIN_MIDI_CAPABILITIES,
              },
            };
          });
          return changed ? next : nodes;
        });
        // Native invalidation also precedes load_preset's resolved value. Do
        // not recreate discovery for an outgoing ID while the frontend is
        // still waiting to install and stage the incoming graph.
        if (!replacementRequestIsStaged && presetLoadInProgressRef.current === 0) {
          void requestPluginParams(nodeId).catch((error) => {
            console.error("Replacement param discovery failed:", error);
          });
        }
      }
    });
    const unlistenParameterChanged = listen<EngineEvent>("parameter-changed", (event) => {
      const parsed = parseJson<{
        node_id: string;
        plugin_generation?: string;
        catalog_revision?: number;
        param_id: number;
        value_norm: number;
        plain: string;
      }>(event.payload.message);
      if (!parsed) return;
      const { node_id: nodeId, param_id: paramId, value_norm: valueNorm, plain } = parsed;
      const identity = pluginParamIdentity(parsed);
      if (
        !identity ||
        !pluginParamCatalogIdentityEqual(
          getPluginParamCatalogState(nodeId).identity,
          identity,
        )
      ) return;
      if (!suppressParamDirtyRef.current) paramsDirtyRef.current = true;
      // Live values never touch node state: parameterStore's per-key equal-value
      // guard already prevents emits for unchanged values, so a knob drag that
      // the engine echoes back does not re-render the React Flow graph.
      parameterStore.update(`${nodeId}:${paramId}`, valueNorm, plain);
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
      void unlistenPluginParamMetadata.then((unlisten) => { unlisten(); });
      void unlistenParamDiscovery.then((unlisten) => { unlisten(); });
      void unlistenParameterChanged.then((unlisten) => { unlisten(); });
      void unlistenMeterUpdate.then((unlisten) => { unlisten(); });
      void unlistenIoMeterUpdate.then((unlisten) => { unlisten(); });
      void unlistenVoiceMeeter.then((unlisten) => { unlisten(); });
    };
  }, []);

  useEffect(() => {
    const driverName = displayedDeviceDriver(deviceState, selectedDevice);
    const sessionMuted = isHeldMutedSession(deviceState);
    setGraphNodes((nodes) => nodes.map((node) =>
      node.data.type === "input" || node.data.type === "output"
        ? { ...node, data: { ...node.data, driverName, sessionMuted } }
        : node,
    ));
  }, [deviceState.driver_name, deviceState.retry_delay_ms, deviceState.status, selectedDevice]);

  useEffect(() => {
    if (deviceState.status !== "Running") ioMeterStore.reset();
  }, [deviceState.status]);

  useEffect(() => {
    setGraphNodes((nodes) => nodes.map((node) => {
      if (node.data.type !== "plugin") return node;
      const latency = pluginLatencies[node.id] ?? 0;
      return (node.data.latency ?? 0) === latency
        ? node
        : { ...node, data: { ...node.data, latency } };
    }));
  }, [pluginLatencies]);

  return {
    deviceState,
    probedDeviceCapabilities,
    deviceCapabilities,
    deviceCatalog,
    voiceMeeterObservation,
    midiInputCatalog,
    midiControlDeviceStates,
    latencySamples,
    capabilityProbeTargetRef,
    setProbedDeviceCapabilities,
  };
}
