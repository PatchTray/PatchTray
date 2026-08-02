import { useCallback, useEffect, useRef, useState, type MutableRefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Edge, Node } from "@xyflow/react";
import { parseIpcError } from "../../audio/deviceCatalog";
import { resolveStartupSampleRate } from "../../audio/startupSampleRate";
import type { ToastOptions } from "../../components/AppToast";
import type {
  AppSettings,
  AudioDeviceConfig,
  DeviceAffinity,
  DeviceCapabilities,
  PatchNodeData,
  SettingsUpdate,
  VoiceMeeterObservation,
} from "../../types";
import { DEFAULT_APP_SETTINGS } from "../../types";
import { graphSignature, serializeGraph } from "../../utils/graphUtils";

type ShowToast = (message: string, options?: ToastOptions) => void;

type UseAudioSessionSyncOptions = {
  engineRunning: boolean;
  hasInvalidBindings: boolean;
  graphSignatureValue: string;
  deviceCapabilities: DeviceCapabilities | null;
  voiceMeeterObservation: VoiceMeeterObservation | null;
  matchDeviceSampleRateOnStartup: boolean;
  setMatchDeviceSampleRateOnStartup: (value: boolean) => void;
  nodesRef: MutableRefObject<Node<PatchNodeData>[]>;
  edgesRef: MutableRefObject<Edge[]>;
  currentDeviceAffinityRef: MutableRefObject<DeviceAffinity | undefined>;
  settingsRef: MutableRefObject<AppSettings>;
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
  nodesRef,
  edgesRef,
  currentDeviceAffinityRef,
  settingsRef,
  showToast,
}: UseAudioSessionSyncOptions) {
  const startupSampleRateMatchDoneRef = useRef(false);
  const lastAppliedSessionKeyRef = useRef<string | null>(null);
  const [startupVmObservationWaitExpired, setStartupVmObservationWaitExpired] = useState(false);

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
    lastAppliedSessionKeyRef.current = JSON.stringify({
      device: config,
      capabilityRevision: capabilities.capability_revision,
      graph: graphSignature(nodesRef.current, edgesRef.current, affinity),
    });
    settingsRef.current = { ...settingsRef.current, audio_device: config };
  }, [edgesRef, nodesRef, settingsRef]);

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
    if (!engineRunning || hasInvalidBindings || !configuredDevice || !deviceCapabilities || capabilityRevision == null) {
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
    });
    const appliedKey = appliedKeyFor(startupDecision.device);
    if (!isStartupApply && lastAppliedSessionKeyRef.current === appliedKey) return;

    let cancelled = false;
    const handle = window.setTimeout(() => {
      if (cancelled) return;
      if (isStartupApply) startupSampleRateMatchDoneRef.current = true;

      const graphPayload: unknown = JSON.parse(serializeGraph(
        nodesRef.current,
        edgesRef.current,
        currentDeviceAffinityRef.current,
      ));
      const commitSuccessfulCandidate = async (candidate: AudioDeviceConfig) => {
        if (cancelled) return;
        lastAppliedSessionKeyRef.current = appliedKeyFor(candidate);
        if (!isStartupApply) return;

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
          if (cancelled) return;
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
          if (!cancelled) {
            showToast("started with an adjusted device format, but failed to save it", { type: "warning" });
          }
        }
      };

      void invoke("apply_audio_session", {
        request: {
          device: startupDecision.device,
          capability_revision: capabilityRevision,
          graph: graphPayload,
        },
      }).then(
        () => commitSuccessfulCandidate(startupDecision.device),
        (error) => {
          if (cancelled) return;
          const info = parseIpcError(error);
          console.error("Failed to apply audio session:", info.message);
          showToast(info.message.toLowerCase(), { type: "error" });
        },
      );
    }, 700);

    return () => {
      cancelled = true;
      window.clearTimeout(handle);
    };
  }, [
    deviceCapabilities,
    engineRunning,
    graphSignatureValue,
    hasInvalidBindings,
    matchDeviceSampleRateOnStartup,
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
  };
}
