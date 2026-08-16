import { useCallback, useEffect, useRef, useState, type MutableRefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Edge, Node } from "@xyflow/react";
import { parseIpcError, type IpcErrorInfo } from "../../audio/deviceCatalog";
import { resolveStartupSampleRate } from "../../audio/startupSampleRate";
import type { ToastOptions } from "../../components/AppToast";
import { getGraphSnapshot } from "../../stores/graphStore";
import type {
  AppSettings,
  AudioDeviceConfig,
  DeviceAffinity,
  DeviceCapabilities,
  MidiControlBindingRecord,
  PatchNodeData,
  SettingsUpdate,
  VoiceMeeterObservation,
} from "../../types";
import { DEFAULT_APP_SETTINGS } from "../../types";
import { graphSignature, serializeGraphValue } from "../../utils/graphUtils";
import { LatestOnlyTaskQueue } from "../latestOnlyTaskQueue";

type ShowToast = (message: string, options?: ToastOptions) => void;

type UseAudioSessionSyncOptions = {
  engineRunning: boolean;
  hasInvalidBindings: boolean;
  graphSignatureValue: string;
  deviceCapabilities: DeviceCapabilities | null;
  voiceMeeterObservation: VoiceMeeterObservation | null;
  matchDeviceSampleRateOnStartup: boolean;
  setMatchDeviceSampleRateOnStartup: (value: boolean) => void;
  currentDeviceAffinityRef: MutableRefObject<DeviceAffinity | undefined>;
  midiControlBindingsRef: MutableRefObject<MidiControlBindingRecord[]>;
  settingsRef: MutableRefObject<AppSettings>;
  /** Suppresses the normal graph debounce while load_preset owns the apply. */
  presetLoadInProgressRef: MutableRefObject<number>;
  pluginQuarantineReady: boolean;
  /** Explicit retry generation; changing it reapplies an otherwise-identical graph. */
  pluginRetryRevision: number;
  onPluginApplyError?: (info: IpcErrorInfo) => void;
  showToast: ShowToast;
};

/** Debounces graph/device changes into result-bearing native audio-session transactions. */
export function useAudioSessionSync({
  engineRunning,
  hasInvalidBindings,
  graphSignatureValue,
  deviceCapabilities,
  voiceMeeterObservation,
  matchDeviceSampleRateOnStartup,
  setMatchDeviceSampleRateOnStartup,
  currentDeviceAffinityRef,
  midiControlBindingsRef,
  settingsRef,
  presetLoadInProgressRef,
  pluginQuarantineReady,
  pluginRetryRevision,
  onPluginApplyError,
  showToast,
}: UseAudioSessionSyncOptions) {
  const startupSampleRateMatchDoneRef = useRef(false);
  const lastAppliedSessionKeyRef = useRef<string | null>(null);
  const applyQueueRef = useRef<LatestOnlyTaskQueue<() => Promise<boolean>> | null>(null);
  const sessionIntentRevisionRef = useRef(0);
  const mountedRef = useRef(false);
  const [startupVmObservationWaitExpired, setStartupVmObservationWaitExpired] = useState(false);
  const [requestedSyncRevision, setRequestedSyncRevision] = useState(0);

  const requestSessionSync = useCallback(() => {
    setRequestedSyncRevision((revision) => revision + 1);
  }, []);

  const beginPresetSessionTransition = useCallback(() => {
    // Native apply coordination will supersede older work. Mirror that intent
    // in the WebView so a late result from the outgoing canvas cannot update
    // the incoming preview's quarantine state or applied-session key.
    sessionIntentRevisionRef.current += 1;
  }, []);

  // React effect clean-up cannot cancel a native transaction already in
  // flight. Serialize applies instead, retaining only the newest desired
  // state while one transaction is active.
  useEffect(() => {
    mountedRef.current = true;
    const queue = new LatestOnlyTaskQueue<() => Promise<boolean>>((work) => work());
    applyQueueRef.current = queue;
    return () => {
      mountedRef.current = false;
      queue.dispose();
      if (applyQueueRef.current === queue) applyQueueRef.current = null;
    };
  }, []);

  const resetStartupPolicy = useCallback(() => {
    startupSampleRateMatchDoneRef.current = false;
    setStartupVmObservationWaitExpired(false);
  }, []);

  const markStartupPolicyComplete = useCallback(() => {
    startupSampleRateMatchDoneRef.current = true;
  }, []);

  const resetAppliedSession = useCallback(() => {
    lastAppliedSessionKeyRef.current = null;
  }, []);

  const recordManualDeviceApply = useCallback((
    config: AudioDeviceConfig,
    capabilities: DeviceCapabilities,
  ) => {
    startupSampleRateMatchDoneRef.current = true;
    const layoutFingerprint = capabilities.layout_fingerprint ?? config.last_layout_fingerprint;
    const affinity: DeviceAffinity | undefined = layoutFingerprint
      ? {
          backend: config.backend,
          juce_type_name: config.juce_type_name,
          input_endpoint_id: config.input_endpoint_id,
          output_endpoint_id: config.output_endpoint_id,
          container_id: config.container_id,
          input_endpoint_name: config.input_endpoint_name,
          output_endpoint_name: config.output_endpoint_name,
          layout_fingerprint: layoutFingerprint,
        }
      : undefined;
    const { nodes, edges } = getGraphSnapshot();
    lastAppliedSessionKeyRef.current = JSON.stringify({
      device: config,
      capabilityRevision: capabilities.capability_revision,
      graph: graphSignature(nodes, edges, affinity),
      pluginRetryRevision,
    });
    settingsRef.current = { ...settingsRef.current, audio_device: config };
  }, [pluginRetryRevision, settingsRef]);

  /**
   * load_preset can commit the replacement graph as part of its backend
   * transaction. Record that exact result so the graph-sync effect does not
   * enqueue the same session again after React adopts the returned canvas.
   */
  const recordPresetSessionApplied = useCallback((
    appliedNodes: Node<PatchNodeData>[],
    appliedEdges: Edge[],
    affinity: DeviceAffinity | undefined,
  ) => {
    const configuredDevice = settingsRef.current.audio_device;
    const capabilityRevision = deviceCapabilities?.capability_revision;
    if (!configuredDevice || capabilityRevision == null) return;
    lastAppliedSessionKeyRef.current = JSON.stringify({
      device: configuredDevice,
      capabilityRevision,
      graph: graphSignature(appliedNodes, appliedEdges, affinity),
      pluginRetryRevision,
    });
  }, [deviceCapabilities?.capability_revision, pluginRetryRevision, settingsRef]);

  useEffect(() => {
    const waitingForVoiceMeeter =
      !startupSampleRateMatchDoneRef.current &&
      matchDeviceSampleRateOnStartup &&
      !startupVmObservationWaitExpired &&
      deviceCapabilities?.vm_profile != null &&
      (
        voiceMeeterObservation == null ||
        (
          voiceMeeterObservation.status === "connected" &&
          (
            voiceMeeterObservation.option_sample_rate_hz <= 0 ||
            voiceMeeterObservation.a1_sample_rate_hz == null
          )
        )
      );
    if (!waitingForVoiceMeeter) return;
    const handle = window.setTimeout(() => {
      setStartupVmObservationWaitExpired(true);
    }, 1500);
    return () => { window.clearTimeout(handle); };
  }, [
    deviceCapabilities?.vm_profile,
    matchDeviceSampleRateOnStartup,
    startupVmObservationWaitExpired,
    voiceMeeterObservation?.a1_sample_rate_hz,
    voiceMeeterObservation?.option_sample_rate_hz,
    voiceMeeterObservation?.status,
  ]);

  useEffect(() => {
    const configuredDevice = settingsRef.current.audio_device;
    const capabilityRevision = deviceCapabilities?.capability_revision;
    if (
      presetLoadInProgressRef.current > 0 ||
      !pluginQuarantineReady ||
      !engineRunning ||
      hasInvalidBindings ||
      !configuredDevice ||
      !deviceCapabilities ||
      capabilityRevision == null
    ) {
      return;
    }

    const voiceMeeterEngineStopped =
      deviceCapabilities.vm_profile != null &&
      voiceMeeterObservation != null &&
      (
        voiceMeeterObservation.status === "disconnected" ||
        voiceMeeterObservation.option_sample_rate_hz <= 0
      );
    if (voiceMeeterEngineStopped) return;

    const isStartupApply = !startupSampleRateMatchDoneRef.current;
    const startupDecision = isStartupApply
      ? resolveStartupSampleRate(
          configuredDevice,
          deviceCapabilities,
          voiceMeeterObservation,
          matchDeviceSampleRateOnStartup,
          startupVmObservationWaitExpired,
        )
      : {
          ready: true as const,
          device: configuredDevice,
          matched: false,
          repairedUnsupportedBuffer: false,
        };
    if (!startupDecision.ready) return;
    const startupFormatAdjusted = startupDecision.matched || startupDecision.repairedUnsupportedBuffer;
    const appliedKeyFor = (device: AudioDeviceConfig) => JSON.stringify({
      device,
      capabilityRevision,
      graph: graphSignatureValue,
      pluginRetryRevision,
    });
    const appliedKey = appliedKeyFor(startupDecision.device);
    if (!isStartupApply && lastAppliedSessionKeyRef.current === appliedKey) return;
    const sessionIntentRevision = sessionIntentRevisionRef.current;

    const handle = window.setTimeout(() => {
      // A preset preview may have painted after this timer was armed. Its
      // result-bearing load_preset transaction is the sole native apply owner.
      if (presetLoadInProgressRef.current > 0) return;
      if (isStartupApply) startupSampleRateMatchDoneRef.current = true;

      const { nodes, edges } = getGraphSnapshot();
      const graphPayload: unknown = serializeGraphValue(
        nodes,
        edges,
        currentDeviceAffinityRef.current,
        midiControlBindingsRef.current,
      );
      const commitSuccessfulCandidate = async (candidate: AudioDeviceConfig) => {
        lastAppliedSessionKeyRef.current = appliedKeyFor(candidate);
        if (!isStartupApply || !mountedRef.current) return;

        const formatChanged =
          candidate.sample_rate_hz !== configuredDevice.sample_rate_hz ||
          candidate.buffer_size_samples !== configuredDevice.buffer_size_samples;
        if (!startupFormatAdjusted && !formatChanged) return;

        settingsRef.current = { ...settingsRef.current, audio_device: candidate };
        const current = settingsRef.current;
        const next: SettingsUpdate = {
          $schema: current.$schema,
          schema_version: 2,
          audio_device: candidate,
          preferences: current.preferences,
          plugin_directories: current.plugin_directories,
          setup: current.setup ?? DEFAULT_APP_SETTINGS.setup,
          tutorial: current.tutorial ?? DEFAULT_APP_SETTINGS.tutorial,
        };
        try {
          const saved = await invoke<AppSettings>("update_settings", { next });
          if (!mountedRef.current) return;
          settingsRef.current = saved;
          setMatchDeviceSampleRateOnStartup(saved.preferences.match_device_sample_rate_on_startup !== false);
          if (startupDecision.repairedUnsupportedBuffer) {
            const savedBuffer = configuredDevice.buffer_size_samples === null
              ? "device-default"
              : `${configuredDevice.buffer_size_samples}-sample`;
            const recoveredBuffer = candidate.buffer_size_samples === null
              ? "device default"
              : `${candidate.buffer_size_samples} samples`;
            const recoveredRate = candidate.sample_rate_hz === null
              ? "device default"
              : `${candidate.sample_rate_hz}`;
            showToast(
              `the saved ${savedBuffer} format is no longer advertised by the driver; started at ${recoveredRate} hz / ${recoveredBuffer} and updated the saved device setting`,
              { type: "warning" },
            );
          }
        } catch (error) {
          console.error("Failed to persist startup audio-format adjustment:", error);
          if (mountedRef.current) {
            showToast("started with an adjusted device format, but failed to save it", { type: "warning" });
          }
        }
      };

      applyQueueRef.current?.enqueue({
        key: appliedKey,
        value: async () => {
          if (sessionIntentRevisionRef.current !== sessionIntentRevision) return false;
          try {
            await invoke("apply_audio_session", {
              request: {
                device: startupDecision.device,
                capability_revision: capabilityRevision,
                graph: graphPayload,
              },
            });
            if (sessionIntentRevisionRef.current !== sessionIntentRevision) return false;
            await commitSuccessfulCandidate(startupDecision.device);
            return true;
          } catch (error) {
            if (sessionIntentRevisionRef.current !== sessionIntentRevision) return false;
            if (!mountedRef.current) return false;
            const info = parseIpcError(error);
            console.error("Failed to apply audio session:", info.message);
            if (
              info.path != null ||
              info.node_id != null ||
              info.code?.startsWith("plugin_")
            ) {
              onPluginApplyError?.(info);
            }
            showToast(info.message.toLowerCase(), { type: "error" });
            return false;
          }
        },
      });
    }, 700);

    return () => {
      window.clearTimeout(handle);
    };
  }, [
    deviceCapabilities,
    engineRunning,
    graphSignatureValue,
    hasInvalidBindings,
    matchDeviceSampleRateOnStartup,
    onPluginApplyError,
    pluginQuarantineReady,
    pluginRetryRevision,
    presetLoadInProgressRef,
    requestedSyncRevision,
    settingsRef,
    showToast,
    startupVmObservationWaitExpired,
    voiceMeeterObservation?.a1_sample_rate_hz,
    voiceMeeterObservation?.option_sample_rate_hz,
    voiceMeeterObservation?.status,
  ]);

  return {
    resetStartupPolicy,
    markStartupPolicyComplete,
    resetAppliedSession,
    recordManualDeviceApply,
    recordPresetSessionApplied,
    beginPresetSessionTransition,
    requestSessionSync,
  };
}
