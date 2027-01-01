/**
 * Grouped logical-device picker — General Device I/O Phase 1
 * (docs/general-device-io-plan.md §3.1, §3.2, §3.5, §8.1).
 *
 * Shared by SettingsDialog and SetupWizard. Self-contained: it requests the
 * device catalog, lazily probes the selected descriptor, renders the
 * capability summary with backend-specific format controls, and on confirm
 * persists `audio_device` and hands the session to the engine.
 */

import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type {
  AppSettings,
  AudioDeviceConfig,
  DeviceBinding,
  DeviceCatalogSnapshot,
  DeviceCapabilities,
  DeviceDescriptor,
  DeviceState,
  EngineEvent,
  SettingsUpdate,
  VoiceMeeterObservation,
} from "../types";
import {
  availableFirst,
  backendLabel,
  backendNote,
  catalogTag,
  configMatchesDescriptor,
  descriptorSubtitle,
  directionSuffix,
  duplicateDisplayNames,
  formatBufferSize,
  formatControlPolicy,
  formatSampleRate,
  groupByBackend,
  parseIpcError,
  requiresExplicitSampleRate,
  summarizeCapabilities,
  unavailableMessage,
} from "../audio/deviceCatalog";
import { voiceMeeterRateMismatchMessage } from "../audio/voicemeeterPreflight";
import {
  applyRemapToGraph,
  bindingOptions,
  formatBindingChannels,
  planBindingRemap,
  type RemapRow,
} from "../audio/bindingRemap";
import { PanelSection, SwitchField } from "./controls/SettingsFields";

export interface DevicePickerProps {
  /** Confirm button copy — "[ apply device ]" in settings, "[ use device ]" on first run (§8.1). */
  confirmLabel?: string;
  /**
   * "stacked" (default, SetupWizard) keeps options, catalog, and capabilities
   * in one column. "split" puts the catalog in a middle pane and moves options,
   * capabilities, and `railFooter` into a right inspector rail. The rail folds
   * back under the catalog below the container-query breakpoint.
   */
  layout?: "stacked" | "split";
  /**
   * Applied after a remap-and-switch commits, so the canvas nodes match the
   * bindings the engine just accepted. Without this the next graph submission
   * would re-send the stale, out-of-range bindings.
   */
  onBindingsRemapped?: (bindings: Record<string, DeviceBinding>) => void;
  /** Extra switches merged into the options card, above the catalog filter. */
  railOptions?: ReactNode;
  /** Rendered at the bottom of the rail — session status in settings. */
  railFooter?: ReactNode;
  /** Called after a selection is persisted and handed to the engine. */
  onApplied?: (config: AudioDeviceConfig, capabilities: DeviceCapabilities) => void;
  /**
   * Read the current canvas graph at an apply/remap boundary. The callback is
   * deliberately invoked by the picker rather than captured during a parent
   * render, so a graph edit made while this dialog is mounted cannot be lost.
   */
  getGraphJson?: () => string;
  /** Current app-level catalog, avoiding a rescan when Settings remounts. */
  initialCatalog?: DeviceCatalogSnapshot | null;
  /** Matching current capabilities, avoiding a second live-driver probe. */
  initialCapabilities?: DeviceCapabilities | null;
  /** Freshest retained Remote snapshot for immediate V19 presentation preflight. */
  voiceMeeterObservation?: VoiceMeeterObservation | null;
}

type ProbeState = "idle" | "probing" | "ready" | "error";

const FIELD_LABEL_CLASS = "font-mono text-label tracking-normal text-[#b2b2b2] lowercase";
const SELECT_CLASS =
  "w-full bg-[#0a090d] border border-[#e5e5e5]/15 px-3 py-1.5 font-mono text-label tracking-normal text-[#f5f5f5] outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] focus:border-[#ff6600]/40 cursor-pointer";
const NOTE_CLASS = "font-mono text-label tracking-normal text-[#a0a0a5] lowercase";
const ERROR_CLASS = "font-mono text-label tracking-normal text-[#ef4444] lowercase";
const CONFIRM_BUTTON_CLASS =
  "self-start border border-[#ff6600]/30 text-[#ff6600] hover:text-[#ff8833] hover:border-[#ff6600]/50 disabled:opacity-30 disabled:cursor-not-allowed transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-label tracking-normal";
const GHOST_BUTTON_CLASS =
  "self-start border border-[#e5e5e5]/20 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/40 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-label tracking-normal";

export function DevicePicker({
  confirmLabel = "[ apply device ]",
  layout = "stacked",
  railOptions,
  railFooter,
  onApplied,
  onBindingsRemapped,
  getGraphJson,
  initialCatalog = null,
  initialCapabilities = null,
  voiceMeeterObservation = null,
}: DevicePickerProps) {
  /** null = scan requested, catalog event not received yet. */
  const [catalog, setCatalog] = useState<DeviceDescriptor[] | null>(
    initialCatalog?.descriptors ?? null,
  );
  const [scanError, setScanError] = useState<string | null>(null);
  /** Persisted device, hydrated from settings so its row can be restored. */
  const [savedConfig, setSavedConfig] = useState<AudioDeviceConfig | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [probeState, setProbeState] = useState<ProbeState>("idle");
  const [probeError, setProbeError] = useState<string | null>(null);
  const [capabilities, setCapabilities] = useState<DeviceCapabilities | null>(null);
  /** Format choice; null = Device Default (§3.5). */
  const [sampleRateHz, setSampleRateHz] = useState<number | null>(null);
  const [bufferSizeSamples, setBufferSizeSamples] = useState<number | null>(null);
  const [applying, setApplying] = useState(false);
  const [applyError, setApplyError] = useState<string | null>(null);
  const [appliedConfig, setAppliedConfig] = useState<AudioDeviceConfig | null>(null);
  /** UI-09: hide unavailable directional endpoints. Session-local; never persisted. */
  const [hideUnavailable, setHideUnavailable] = useState(true);
  /** Non-null while the user is reviewing a device switch that needs rebinding. */
  const [remapRows, setRemapRows] = useState<RemapRow[] | null>(null);
  const [remapChoice, setRemapChoice] = useState<Record<string, DeviceBinding | null>>({});
  // Keep the graph used to render the review panel stable for that review,
  // while handleConfirm obtains a fresh value for the actual native apply.
  const [remapGraphJson, setRemapGraphJson] = useState<string | undefined>();

  /** catalog_id of the in-flight probe; stale capability events are dropped. */
  const probeTargetRef = useRef<string | null>(null);
  const preselectedRef = useRef(false);
  const catalogRevisionRef = useRef<number | null>(initialCatalog?.revision ?? null);

  const rescan = useCallback(() => {
    setCatalog(null);
    setScanError(null);
    invoke("enumerate_devices").catch((error) => {
      setCatalog([]);
      setScanError(parseIpcError(error).message);
    });
  }, []);

  /* Hydrate the saved device once so its row can be marked and restored. */
  useEffect(() => {
    let cancelled = false;
    invoke<AppSettings>("get_settings")
      .then((settings) => {
        if (!cancelled) setSavedConfig(settings.audio_device ?? null);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  /* Catalog / capabilities / device-state wiring + the initial scan. */
  useEffect(() => {
    const unlistenCatalog = listen<{ revision: number; descriptors: DeviceDescriptor[] }>(
      "audio-device-catalog",
      (event) => {
        catalogRevisionRef.current = event.payload.revision;
        setCatalog(event.payload.descriptors ?? []);
        setScanError(null);
      },
    );
    const unlistenCapabilities = listen<DeviceCapabilities>(
      "audio-device-capabilities",
      (event) => {
        const caps = event.payload;
        // Stale guard: capabilities only count for the row under probe (§3.2).
        if (probeTargetRef.current !== null && caps.catalog_id === probeTargetRef.current) {
          setCapabilities(caps);
          setProbeState("ready");
          setProbeError(null);
        }
      },
    );
    const unlistenEngine = listen<EngineEvent>("engine-event", (event) => {
      if (event.payload.kind !== 7) return;
      try {
        const state = JSON.parse(event.payload.message) as DeviceState;
        if (state.error_message) {
          // V26 is a successful in-place runtime transition and recoverable
          // reconnect attempts are surfaced by App as warning toasts. Neither
          // should become a red picker validation error.
          if (state.error_code !== "V26" && state.retry_delay_ms == null) {
            // Terminal open failures (e.g. V16 single-client copy) arrive
            // here verbatim.
            setApplyError(state.error_message);
          }
          setApplying(false);
        } else if (state.status === "Running") {
          setApplyError(null);
        }
      } catch {
        /* malformed device-state payload — ignore */
      }
    });
    if (initialCatalog === null) {
      invoke("enumerate_devices").catch((error) => {
        setCatalog([]);
        setScanError(parseIpcError(error).message);
      });
    }
    return () => {
      unlistenCatalog.then((unlisten) => unlisten());
      unlistenCapabilities.then((unlisten) => unlisten());
      unlistenEngine.then((unlisten) => unlisten());
    };
  }, [initialCatalog]);

  /* Picking a row lazily probes exactly that descriptor (§3.2). */
  const selectDescriptor = useCallback((descriptor: DeviceDescriptor) => {
    if (!descriptor.duplex) return; // directional rows are disabled (V3)
    setSelectedId(descriptor.catalog_id);
    setCapabilities(null);
    setSampleRateHz(null);
    setBufferSizeSamples(null);
    setApplyError(null);
    setProbeError(null);
    setProbeState("probing");
    probeTargetRef.current = descriptor.catalog_id;
    invoke("probe_device", { descriptor }).catch((error) => {
      if (probeTargetRef.current !== descriptor.catalog_id) return;
      const info = parseIpcError(error);
      setProbeState("error");
      setProbeError(info.message);
      if (info.code === "V27") {
        // Catalog refreshed underneath us; the listener delivers the new rows.
        void invoke("enumerate_devices").catch(() => {});
      }
    });
  }, []);

  /* Restore the saved selection once settings and catalog are both known.
     Never fires over a user's own selection. */
  useEffect(() => {
    if (preselectedRef.current || catalog === null || !savedConfig || selectedId !== null) return;
    preselectedRef.current = true;
    const match = catalog.find((d) => d.duplex && configMatchesDescriptor(savedConfig, d));
    if (!match) return;
    const reusable = initialCapabilities?.catalog_id === match.catalog_id
      && initialCapabilities.capability_revision === catalogRevisionRef.current;
    if (reusable) {
      setSelectedId(match.catalog_id);
      setCapabilities(initialCapabilities);
      setSampleRateHz(savedConfig.sample_rate_hz);
      setBufferSizeSamples(savedConfig.buffer_size_samples);
      setProbeState("ready");
      setProbeError(null);
      probeTargetRef.current = match.catalog_id;
      return;
    }
    selectDescriptor(match);
  }, [catalog, savedConfig, selectedId, selectDescriptor, initialCapabilities]);

  /* A rescan can drop the selected row. */
  useEffect(() => {
    if (catalog === null || selectedId === null) return;
    if (!catalog.some((d) => d.catalog_id === selectedId)) {
      setSelectedId(null);
      setCapabilities(null);
      setProbeState("idle");
      probeTargetRef.current = null;
    }
  }, [catalog, selectedId]);

  const groups = useMemo(() => groupByBackend(catalog ?? []), [catalog]);
  // Computed over the FULL catalog so disambiguation tags stay stable
  // regardless of the UI-09 visibility filter below.
  const duplicates = useMemo(() => duplicateDisplayNames(catalog ?? []), [catalog]);
  const unavailableTotal = useMemo(
    () => (catalog ?? []).filter((d) => !d.duplex).length,
    [catalog],
  );
  /** UI-09: available-first ordering, optionally without unavailable rows.
      `total` keeps the unfiltered count for the group header. Groups left
      with nothing visible are omitted, as `groupByBackend` omits empty ones. */
  const visibleGroups = useMemo(
    () =>
      groups
        .map((group) => {
          const ordered = availableFirst(group.rows);
          return {
            backend: group.backend,
            total: group.rows.length,
            rows: hideUnavailable ? ordered.filter((d) => d.duplex) : ordered,
          };
        })
        .filter((group) => group.rows.length > 0),
    [groups, hideUnavailable],
  );
  const selectedDescriptor = useMemo(
    () => catalog?.find((d) => d.catalog_id === selectedId) ?? null,
    [catalog, selectedId],
  );
  const activeConfig = appliedConfig ?? savedConfig;

  const resolveGraphJson = useCallback(() => getGraphJson?.() ?? "", [getGraphJson]);

  const canConfirm =
    probeState === "ready" && capabilities !== null && selectedDescriptor !== null && !applying;

  /* Preflight/hand off the complete session, then persist the accepted choice.
     `remap` carries bindings the user approved in the review step; without it
     an out-of-range graph is caught here rather than bounced off V7. */
  const handleConfirm = useCallback(async (remap?: Record<string, DeviceBinding>) => {
    if (!selectedDescriptor || !capabilities || applying) return;

    // Snapshot once per invocation. Both remap planning and the eventual
    // native request must agree on the same graph, while a later invocation
    // (after the review panel) intentionally gets a newer snapshot.
    const currentGraphJson = resolveGraphJson();

    const rateMismatch = voiceMeeterRateMismatchMessage(
      sampleRateHz,
      capabilities,
      voiceMeeterObservation,
    );
    if (rateMismatch) {
      setApplyError(rateMismatch);
      return;
    }

    // The incoming device may not have the channels the graph is bound to.
    // Resolve it here, where the new layout is already known, instead of
    // letting the apply roll back and stranding the user on the canvas.
    if (!remap) {
      const rows = planBindingRemap(currentGraphJson, capabilities);
      if (rows.length > 0) {
        setRemapRows(rows);
        setRemapGraphJson(currentGraphJson);
        setRemapChoice(Object.fromEntries(rows.map((row) => [row.nodeId, row.proposed])));
        setApplyError(null);
        return;
      }
    }

    setApplying(true);
    setApplyError(null);

    const sampleRateForApply =
      sampleRateHz ??
      (requiresExplicitSampleRate(selectedDescriptor.backend)
        ? (capabilities.default_sample_rate_hz ?? capabilities.sample_rates_hz[0] ?? null)
        : null);

    const device: AudioDeviceConfig = {
      backend: selectedDescriptor.backend,
      juce_type_name: selectedDescriptor.juce_type_name,
      display_name: selectedDescriptor.display_name,
      input_endpoint_id: selectedDescriptor.input_endpoint_id,
      output_endpoint_id: selectedDescriptor.output_endpoint_id,
      container_id: selectedDescriptor.container_id,
      input_endpoint_name: selectedDescriptor.input_endpoint_name,
      output_endpoint_name: selectedDescriptor.output_endpoint_name,
      sample_rate_hz: sampleRateForApply,
      buffer_size_samples: bufferSizeSamples,
      auto_reconnect: true,
      last_layout_fingerprint: capabilities.layout_fingerprint,
    };

    const graphForApply = currentGraphJson && remap
      ? applyRemapToGraph(currentGraphJson, remap)
      : currentGraphJson;

    try {
      await invoke("apply_audio_session", {
        request: {
          device,
          capability_revision: capabilities.capability_revision,
          graph: graphForApply
            ? JSON.parse(graphForApply)
            : {
                nodes: [
                  { id: "device-input-1", type: "input", num_inputs: 0, num_outputs: 2,
                    device_binding: { mode: "stereo", channels: [0, 1] } },
                  { id: "device-output-1", type: "output", num_inputs: 2, num_outputs: 0,
                    device_binding: { mode: "stereo", channels: [0, 1] } },
                ],
                connections: [],
              },
        },
      });
      // Persist only after the correlated native result confirms the complete
      // device and graph transaction committed successfully (WIN-11). The
      // settings snapshot is read AFTER the wait — apply can take several
      // seconds while a WASAPI-exclusive cadence re-probe runs, and a
      // pre-apply snapshot could overwrite preference changes made during
      // that window.
      const current = await invoke<AppSettings>("get_settings");
      // active_preset is backend-owned and must not be echoed back.
      const next: SettingsUpdate = {
        $schema: current.$schema,
        schema_version: 2,
        audio_device: device,
        preferences: current.preferences,
        plugin_directories: current.plugin_directories,
        setup: current.setup,
        tutorial: current.tutorial,
      };
      await invoke("update_settings", { next });
      setAppliedConfig(device);
      // Only now that the engine has accepted these bindings does the canvas
      // adopt them, so a rejected apply never rewrites the user's graph.
      if (remap) {
        onBindingsRemapped?.(remap);
        setRemapRows(null);
        setRemapGraphJson(undefined);
        setRemapChoice({});
      }
      onApplied?.(device, capabilities);
    } catch (error) {
      const info = parseIpcError(error);
      setApplyError(info.message);
      if (info.code === "V27") {
        // Layout changed mid-configure: drop the stale probe and rescan so
        // the user reviews the refreshed catalog before retrying (§6 V27).
        setCapabilities(null);
        setProbeState("idle");
        probeTargetRef.current = null;
        void invoke("enumerate_devices").catch(() => {});
      }
    } finally {
      setApplying(false);
    }
  }, [selectedDescriptor, capabilities, sampleRateHz, bufferSizeSamples, applying, onApplied, onBindingsRemapped, resolveGraphJson, voiceMeeterObservation]);

  /* A different row invalidates any pending review. */
  useEffect(() => {
    setRemapRows(null);
    setRemapGraphJson(undefined);
    setRemapChoice({});
  }, [selectedId]);

  const split = layout === "split";

  /* ── Options: the caller's switches plus the catalog filter, one card ── */
  const options = (railOptions || unavailableTotal > 0) && (
    <PanelSection label="options">
      {railOptions}
      {unavailableTotal > 0 && (
        <SwitchField
          compact={split}
          id="device-picker-hide-unavailable"
          title="hide unavailable"
          description={
            hideUnavailable
              ? `${unavailableTotal} input-only or output-only endpoint${unavailableTotal === 1 ? "" : "s"} hidden. patchtray needs both directions on one device.`
              : "showing every endpoint found, including ones patchtray cannot open on its own."
          }
          checked={hideUnavailable}
          onChange={setHideUnavailable}
        />
      )}
    </PanelSection>
  );

  /* ── Catalog: the scan result, however it turned out ── */
  const catalogView = (
    <>
      {catalog === null ? (
        <p role="status" className={`border border-[#e5e5e5]/10 bg-[#0a090d]/60 p-4 ${NOTE_CLASS}`}>
          // scanning for audio devices…
        </p>
      ) : groups.length === 0 ? (
        <div className="flex flex-col gap-3 border border-[#e5e5e5]/15 bg-[#0a090d]/60 p-4">
          <p className="text-body leading-[1.4] text-[#b2b2b2]">
            no audio devices found. connect a device or install a driver, then rescan.
          </p>
          <p className={NOTE_CLASS}>
            // patchtray looks for asio, windows audio, and directsound devices
          </p>
          {scanError && (
            <p role="alert" className={ERROR_CLASS}>
              // {scanError}
            </p>
          )}
          <button type="button" onClick={rescan} className={GHOST_BUTTON_CLASS}>
            [ rescan ]
          </button>
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          {visibleGroups.length === 0 ? (
            <div className="flex flex-col gap-3 border border-[#e5e5e5]/15 bg-[#0a090d]/60 p-4">
              <p className="text-body leading-[1.4] text-[#b2b2b2]">
                every device found is unavailable — each one is input-only or output-only.
              </p>
              <p className={NOTE_CLASS}>
                // patchtray needs both input and output on one device
              </p>
              <button
                type="button"
                onClick={() => {
                  setHideUnavailable(false);
                }}
                className={GHOST_BUTTON_CLASS}
              >
                [ show unavailable ]
              </button>
            </div>
          ) : (
            <div
              key={hideUnavailable ? "usable" : "all"}
              className="flex flex-col gap-4 motion-safe:animate-[impeccable-dialog-in_120ms_cubic-bezier(0.16,1,0.3,1)]"
            >
              {visibleGroups.map((group) => (
                <section
                  key={group.backend}
                  aria-label={backendLabel(group.backend)}
                  className="flex flex-col gap-2"
                >
                  <div className="flex select-none items-center gap-2">
                    <span aria-hidden="true" className="font-mono text-label tracking-normal text-[#ff6600]">
                      ▸
                    </span>
                    <h4 className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
                      {backendLabel(group.backend)}
                    </h4>
                    <div aria-hidden="true" className="h-px flex-1 bg-[#e5e5e5]/10" />
                    <span className="font-mono text-tiny tracking-normal text-[#3a3a41]">
                      {group.rows.length === group.total
                        ? group.total
                        : `${group.rows.length}/${group.total}`}
                    </span>
                  </div>
                  <div
                    role="listbox"
                    aria-label={`${backendLabel(group.backend)} devices`}
                    className="flex flex-col gap-2"
                  >
                    {group.rows.map((descriptor) => (
                      <DeviceRow
                        key={descriptor.catalog_id}
                        descriptor={descriptor}
                        selected={descriptor.catalog_id === selectedId}
                        probing={probeState === "probing" && descriptor.catalog_id === selectedId}
                        inUse={activeConfig !== null && configMatchesDescriptor(activeConfig, descriptor)}
                        showTag={duplicates.has(descriptor.display_name)}
                        onSelect={selectDescriptor}
                      />
                    ))}
                  </div>
                </section>
              ))}
            </div>
          )}
        </div>
      )}
    </>
  );

  /* ── Inspector: what the picker knows about the selected row ── */
  const inspector = (
    <>
      {probeState === "probing" && selectedDescriptor && (
        <CapabilitySkeleton
          descriptor={selectedDescriptor}
          confirmLabel={confirmLabel}
          dense={split}
        />
      )}
      {probeState === "error" && probeError && (
        <p role="alert" className={ERROR_CLASS}>
          // {probeError}
        </p>
      )}
      {/* The rail is always present in split layout, so it explains itself
          while nothing is selected rather than sitting empty. */}
      {split && probeState === "idle" && catalog !== null && groups.length > 0 && (
        <p className={NOTE_CLASS}>// select a device to probe its capabilities.</p>
      )}

      {/* Review takes the capability panel's place: one decision at a time,
          and the device row stays highlighted in the catalog for context. */}
      {probeState === "ready" && capabilities && selectedDescriptor && remapRows && (
        <RemapPanel
          rows={remapRows}
          choice={remapChoice}
          capabilities={capabilities}
          graphJson={remapGraphJson}
          applying={applying}
          onChange={(nodeId, binding) => {
            setRemapChoice((current) => ({ ...current, [nodeId]: binding }));
          }}
          onCancel={() => {
            setRemapRows(null);
            setRemapGraphJson(undefined);
            setRemapChoice({});
          }}
          onConfirm={(bindings) => {
            void handleConfirm(bindings);
          }}
        />
      )}

      {probeState === "ready" && capabilities && selectedDescriptor && !remapRows && (
        <CapabilityPanel
          descriptor={selectedDescriptor}
          capabilities={capabilities}
          sampleRateHz={sampleRateHz}
          bufferSizeSamples={bufferSizeSamples}
          applying={applying}
          applyError={applyError}
          confirmLabel={confirmLabel}
          canConfirm={canConfirm}
          dense={split}
          onSampleRateChange={setSampleRateHz}
          onBufferSizeChange={setBufferSizeSamples}
          onConfirm={() => {
            void handleConfirm();
          }}
        />
      )}
    </>
  );

  if (!split) {
    return (
      <div className="flex flex-col gap-4 lowercase">
        {options}
        {catalogView}
        {inspector}
      </div>
    );
  }

  return (
    <div className="flex flex-col lowercase @2xl:min-h-0 @2xl:flex-1 @2xl:flex-row">
      <div className="flex min-w-0 flex-col gap-4 px-6 pb-6 @2xl:flex-1 @2xl:overflow-y-auto">
        {catalogView}
      </div>
      <aside
        aria-label="device configuration"
        className="flex shrink-0 flex-col gap-4 border-t border-[#e5e5e5]/15 bg-[#0a090d]/60 px-5 py-5 @2xl:w-[19rem] @2xl:overflow-y-auto @2xl:border-t-0 @2xl:border-l @2xl:border-[#e5e5e5]/15 @2xl:pt-0 @3xl:w-[22.5rem]"
      >
        {options}
        {inspector}
        {railFooter}
      </aside>
    </div>
  );
}

/* ─── Device-switch rebind review ──────────────────────────────────────── */

interface RemapPanelProps {
  rows: RemapRow[];
  choice: Record<string, DeviceBinding | null>;
  capabilities: DeviceCapabilities;
  graphJson?: string;
  applying: boolean;
  onChange: (nodeId: string, binding: DeviceBinding | null) => void;
  onCancel: () => void;
  onConfirm: (bindings: Record<string, DeviceBinding>) => void;
}

function optionKey(binding: DeviceBinding): string {
  return `${binding.mode}:${binding.channels.join(",")}`;
}

function RemapPanel({
  rows,
  choice,
  capabilities,
  graphJson,
  applying,
  onChange,
  onCancel,
  onConfirm,
}: RemapPanelProps) {
  // Output channels held by nodes that are NOT under review — they keep their
  // bindings, so offering those channels here would only produce a V9 rejection.
  const fixedOutputChannels = useMemo(() => {
    const held = new Set<number>();
    if (!graphJson) return held;
    const underReview = new Set(rows.map((row) => row.nodeId));
    try {
      const graph = JSON.parse(graphJson) as {
        nodes?: Array<{ id: string; type: string; device_binding?: DeviceBinding | null }>;
      };
      for (const node of graph.nodes ?? []) {
        if (node.type !== "output" || underReview.has(node.id) || !node.device_binding) continue;
        if (node.device_binding.channels.every((c) => c < capabilities.output_channel_names.length)) {
          node.device_binding.channels.forEach((c) => held.add(c));
        }
      }
    } catch {
      /* malformed graph — fall back to no reservations */
    }
    return held;
  }, [graphJson, rows, capabilities.output_channel_names.length]);

  const resolved = rows.every((row) => choice[row.nodeId]);
  const unresolved = rows.filter((row) => !choice[row.nodeId]).length;

  return (
    <PanelSection
      label="rebind required"
      meta={
        <span className="font-mono text-tiny tracking-normal text-[#ff9f43]">
          {rows.length} node{rows.length === 1 ? "" : "s"}
        </span>
      }
    >
      <p className="font-mono text-label leading-relaxed tracking-normal text-[#b2b2b2] lowercase">
        this device exposes {capabilities.input_channel_names.length} input and{" "}
        {capabilities.output_channel_names.length} output channels. the bindings below
        point past that. review them and the switch applies in one step.
      </p>

      {rows.map((row) => {
        const selected = choice[row.nodeId];
        const count = row.direction === "input"
          ? capabilities.input_channel_names.length
          : capabilities.output_channel_names.length;
        // Another reviewed output cannot be given the same channel either.
        const takenByOthers = new Set<number>(fixedOutputChannels);
        if (row.direction === "output") {
          for (const other of rows) {
            if (other.nodeId === row.nodeId || other.direction !== "output") continue;
            choice[other.nodeId]?.channels.forEach((c) => takenByOthers.add(c));
          }
        }
        const options = bindingOptions(count).filter(
          (option) =>
            row.direction === "input" || option.channels.every((c) => !takenByOthers.has(c)),
        );

        return (
          <div key={row.nodeId} className="flex flex-col gap-1.5" data-remap-node={row.nodeId}>
            <div className="flex items-baseline justify-between gap-2">
              <span className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
                {row.label}
              </span>
              <span className="font-mono text-tiny tracking-normal text-[#ef4444] lowercase line-through">
                {formatBindingChannels(row.current)}
              </span>
            </div>
            {options.length === 0 ? (
              <p role="alert" className={ERROR_CLASS}>
                // no free {row.direction} channel remains. free one above, or remove this node
                on the canvas.
              </p>
            ) : (
              <select
                aria-label={`${row.label} binding`}
                value={selected ? optionKey(selected) : ""}
                onChange={(event) => {
                  const next = options.find((option) => optionKey(option) === event.target.value);
                  onChange(row.nodeId, next ?? null);
                }}
                className={SELECT_CLASS}
              >
                {!selected && <option value="">choose a channel</option>}
                {options.map((option) => (
                  <option key={optionKey(option)} value={optionKey(option)}>
                    {formatBindingChannels(option)} · {option.mode}
                  </option>
                ))}
              </select>
            )}
          </div>
        );
      })}

      {!resolved && (
        <p className={NOTE_CLASS}>// {unresolved} binding{unresolved === 1 ? "" : "s"} still unset</p>
      )}

      {/* Stacked: "[ rebind and apply ]" does not fit beside a cancel button
          at the rail's width, and wrapped bracket labels read badly. */}
      <div className="flex flex-col gap-2 border-t border-[#e5e5e5]/10 pt-3.5">
        <button
          type="button"
          disabled={!resolved || applying}
          onClick={() => {
            const bindings: Record<string, DeviceBinding> = {};
            for (const row of rows) {
              const binding = choice[row.nodeId];
              if (binding) bindings[row.nodeId] = binding;
            }
            onConfirm(bindings);
          }}
          className={`${CONFIRM_BUTTON_CLASS} w-full text-center`}
        >
          {applying ? "[ applying… ]" : "[ rebind and apply ]"}
        </button>
        <button
          type="button"
          onClick={onCancel}
          className={`${GHOST_BUTTON_CLASS} w-full text-center`}
        >
          [ cancel ]
        </button>
      </div>
    </PanelSection>
  );
}

/* ─── Catalog row ──────────────────────────────────────────────────────── */

interface DeviceRowProps {
  descriptor: DeviceDescriptor;
  selected: boolean;
  probing: boolean;
  inUse: boolean;
  showTag: boolean;
  onSelect: (descriptor: DeviceDescriptor) => void;
}

function DeviceRow({ descriptor, selected, probing, inUse, showTag, onSelect }: DeviceRowProps) {
  const disabled = !descriptor.duplex;
  const suffix = directionSuffix(descriptor);
  return (
    <button
      type="button"
      role="option"
      aria-selected={selected}
      disabled={disabled}
      onClick={() => {
        onSelect(descriptor);
      }}
      className={`flex w-full items-center justify-between gap-3 border p-3 text-left transition-colors duration-100 rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] ${
        disabled
          ? "cursor-not-allowed border-[#e5e5e5]/10 bg-[#0a090d]/20 opacity-50"
          : selected
            ? "cursor-pointer border-[#ff6600] bg-[#0a090d]/80"
            : "cursor-pointer border-[#e5e5e5]/15 bg-[#0a090d]/30 hover:border-[#e5e5e5]/30"
      }`}
    >
      <div className="flex min-w-0 flex-col gap-0.5 text-left">
        <span
          className={`font-mono text-label tracking-normal ${
            selected ? "text-[#e5e5e5]" : "text-[#b2b2b2]"
          }`}
        >
          {descriptor.display_name}
          {suffix && <span className="text-[#a0a0a5]"> {suffix}</span>}
        </span>
        <span className="font-mono text-label tracking-normal text-[#a0a0a5]">
          {descriptorSubtitle(descriptor)}
        </span>
        {disabled && (
          <span className="font-mono text-label leading-snug tracking-normal text-[#a0a0a5]">
            // {unavailableMessage(descriptor)}
          </span>
        )}
      </div>
      <div className="ml-3 flex shrink-0 flex-col items-end gap-0.5">
        {inUse && (
          <span className="font-mono text-tiny tracking-normal text-[#00ff66]">[ in use ]</span>
        )}
        <span
          className={`font-mono text-label tracking-normal ${
            selected ? "text-[#ff6600]" : "text-[#b2b2b2]/60"
          }`}
        >
          {disabled
            ? "[ unavailable ]"
            : probing
              ? "[ probing… ]"
              : selected
                ? "[ selected ]"
                : "[ standby ]"}
        </span>
        {showTag && (
          <span className="font-mono text-tiny tracking-normal text-[#3a3a41]">
            {catalogTag(descriptor.catalog_id)}
          </span>
        )}
      </div>
    </button>
  );
}

/* ─── Capability summary + format controls + confirm ───────────────────── */

interface CapabilityPanelProps {
  descriptor: DeviceDescriptor;
  capabilities: DeviceCapabilities;
  sampleRateHz: number | null;
  bufferSizeSamples: number | null;
  applying: boolean;
  applyError: string | null;
  confirmLabel: string;
  canConfirm: boolean;
  /** Rail placement: stack the format controls instead of pairing them. */
  dense: boolean;
  onSampleRateChange: (hz: number | null) => void;
  onBufferSizeChange: (samples: number | null) => void;
  onConfirm: () => void;
}

function CapabilityPanel({
  descriptor,
  capabilities,
  sampleRateHz,
  bufferSizeSamples,
  applying,
  applyError,
  confirmLabel,
  canConfirm,
  dense,
  onSampleRateChange,
  onBufferSizeChange,
  onConfirm,
}: CapabilityPanelProps) {
  const summary = summarizeCapabilities(capabilities);
  const policy = formatControlPolicy(descriptor.backend);
  const explicitSampleRate = requiresExplicitSampleRate(descriptor.backend);
  const displayedSampleRateHz =
    explicitSampleRate && sampleRateHz === null
      ? (capabilities.default_sample_rate_hz ?? capabilities.sample_rates_hz[0] ?? null)
      : sampleRateHz;
  const note = backendNote(descriptor.backend);
  const fieldGrid = dense ? "grid grid-cols-1 gap-3" : "grid grid-cols-2 gap-3";

  return (
    <div className="motion-safe:animate-[impeccable-dialog-in_120ms_cubic-bezier(0.16,1,0.3,1)]">
      <PanelSection
        label="capabilities"
        ariaLabel={`capabilities for ${descriptor.display_name}`}
        meta={
          <span className="font-mono text-tiny tracking-normal text-[#3a3a41]">
            rev {capabilities.capability_revision}
          </span>
        }
      >
      <div className="flex flex-col gap-1.5">
        <SummaryRow label="channels" value={summary.channelCounts} />
        <SummaryRow label="inputs" value={<ChannelNames text={summary.inputNames} />} />
        <SummaryRow label="outputs" value={<ChannelNames text={summary.outputNames} />} />
        <SummaryRow label="driver control panel" value={summary.controlPanel} />
        {summary.vmProfile && <SummaryRow label="voicemeeter" value={summary.vmProfile} />}
        {summary.vmWarning && <p role="alert" className="text-label text-[#ff9f43]">{summary.vmWarning}</p>}
      </div>

      {policy === "readonly" ? (
        <div className={fieldGrid}>
          <ReadOnlyField
            label="sample rate"
            value={
              capabilities.default_sample_rate_hz !== null
                ? formatSampleRate(capabilities.default_sample_rate_hz)
                : "set by windows"
            }
          />
          <ReadOnlyField
            label="buffer size"
            value={
              capabilities.default_buffer_size_samples !== null
                ? formatBufferSize(capabilities.default_buffer_size_samples)
                : "set by windows"
            }
          />
        </div>
      ) : (
        <div className={fieldGrid}>
          <div className="flex flex-col gap-1.5">
            <label htmlFor="device-picker-sample-rate" className={FIELD_LABEL_CLASS}>
              sample rate
            </label>
            <select
              id="device-picker-sample-rate"
              value={displayedSampleRateHz ?? ""}
              onChange={(event) => {
                onSampleRateChange(event.target.value === "" ? null : Number(event.target.value));
              }}
              className={SELECT_CLASS}
            >
              {!explicitSampleRate && (
                <option value="">
                  device default
                  {capabilities.default_sample_rate_hz !== null
                    ? ` — ${formatSampleRate(capabilities.default_sample_rate_hz)}`
                    : ""}
                </option>
              )}
              {capabilities.sample_rates_hz.map((rate) => (
                <option key={rate} value={rate}>
                  {formatSampleRate(rate)}
                </option>
              ))}
            </select>
          </div>
          <div className="flex flex-col gap-1.5">
            <label htmlFor="device-picker-buffer-size" className={FIELD_LABEL_CLASS}>
              buffer size
            </label>
            <select
              id="device-picker-buffer-size"
              value={bufferSizeSamples ?? ""}
              onChange={(event) => {
                onBufferSizeChange(event.target.value === "" ? null : Number(event.target.value));
              }}
              className={SELECT_CLASS}
            >
              <option value="">
                device default
                {capabilities.default_buffer_size_samples !== null
                  ? ` — ${formatBufferSize(capabilities.default_buffer_size_samples)}`
                  : ""}
              </option>
              {capabilities.buffer_sizes_samples.map((size) => (
                <option key={size} value={size}>
                  {formatBufferSize(size)}
                </option>
              ))}
            </select>
          </div>
        </div>
      )}

      <p className={NOTE_CLASS}>// {note}</p>

      <div className="flex items-center gap-3 border-t border-[#e5e5e5]/10 pt-3.5">
        <button
          type="button"
          disabled={!canConfirm}
          onClick={onConfirm}
          className={CONFIRM_BUTTON_CLASS}
        >
          {applying ? "[ applying… ]" : confirmLabel}
        </button>
      </div>
      {applyError && (
        <p role="alert" className={ERROR_CLASS}>
          // {applyError}
        </p>
      )}
      </PanelSection>
    </div>
  );
}

/**
 * Channel-name preview, pinned to exactly two lines.
 *
 * `channelNamesPreview` caps the list at four names plus a "+n more" tail, so
 * the string still ranges from "input 1 · input 2" to roughly fifty characters
 * — one line or two depending on the device, in a rail this narrow. Pinning the
 * height keeps the panel a fixed size, which is what lets the probing skeleton
 * match it. The untruncated preview stays on the tooltip.
 */
function ChannelNames({ text }: { text: string }) {
  return (
    <span title={text} className="line-clamp-2 min-h-[2lh]">
      {text}
    </span>
  );
}

/**
 * Placeholder bar. The sample text is rendered transparent rather than removed
 * so the bar inherits the real line box — the skeleton keeps the panel's exact
 * type metrics instead of approximating them with a fixed height.
 */
function Bar({ children, className = "" }: { children: string; className?: string }) {
  return (
    <span
      aria-hidden="true"
      className={`inline-block bg-[#e5e5e5]/[0.07] text-transparent motion-safe:animate-pulse ${className}`}
    >
      {children}
    </span>
  );
}

/**
 * Probing stand-in for CapabilityPanel.
 *
 * Same section, same rows, same controls, so the rail holds its height instead
 * of collapsing to a one-line note and springing back when the probe lands.
 * Everything knowable before the probe — the field labels and the backend note,
 * which depends only on the descriptor — is rendered for real; only the values
 * the probe supplies are bars.
 */
function CapabilitySkeleton({
  descriptor,
  confirmLabel,
  dense,
}: {
  descriptor: DeviceDescriptor;
  confirmLabel: string;
  dense: boolean;
}) {
  const fieldGrid = dense ? "grid grid-cols-1 gap-3" : "grid grid-cols-2 gap-3";
  return (
    <div role="status" aria-busy="true">
      <span className="sr-only">probing {descriptor.display_name}…</span>
      <PanelSection
        label="capabilities"
        ariaLabel={`probing ${descriptor.display_name}`}
        meta={
          <span className="font-mono text-tiny tracking-normal text-[#3a3a41]">probing…</span>
        }
      >
        <div className="flex flex-col gap-1.5">
          <SummaryRow label="channels" value={<Bar>2 in · 2 out</Bar>} />
          {/* Two lines, matching ChannelNames' clamped height exactly. */}
          <SummaryRow
            label="inputs"
            value={<Bar className="min-h-[2lh]">input 1 · input 2 · input 3</Bar>}
          />
          <SummaryRow
            label="outputs"
            value={<Bar className="min-h-[2lh]">output 1 · output 2 · output 3</Bar>}
          />
          <SummaryRow label="driver control panel" value={<Bar>available</Bar>} />
        </div>

        <div className={fieldGrid}>
          {[
            { label: "sample rate", sample: "device default — 48000 hz" },
            { label: "buffer size", sample: "device default — 256 samples" },
          ].map(({ label, sample }) => (
            <div key={label} className="flex flex-col gap-1.5">
              <span className={FIELD_LABEL_CLASS}>{label}</span>
              <span
                aria-hidden="true"
                className="block w-full truncate border border-[#e5e5e5]/10 bg-[#0a090d] px-3 py-1.5 font-mono text-label tracking-normal text-transparent motion-safe:animate-pulse"
              >
                {sample}
              </span>
            </div>
          ))}
        </div>

        <p className={NOTE_CLASS}>// {backendNote(descriptor.backend)}</p>

        <div className="flex items-center gap-3 border-t border-[#e5e5e5]/10 pt-3.5">
          <button type="button" disabled className={CONFIRM_BUTTON_CLASS}>
            {confirmLabel}
          </button>
        </div>
      </PanelSection>
    </div>
  );
}

function SummaryRow({ label, value }: { label: string; value: ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-4">
      <span className="shrink-0 font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
        {label}
      </span>
      <span className="text-right font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
        {value}
      </span>
    </div>
  );
}

function ReadOnlyField({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex flex-col gap-1.5">
      <span className={FIELD_LABEL_CLASS}>{label}</span>
      <span className="border border-[#e5e5e5]/10 bg-[#0a090d] px-3 py-1.5 font-mono text-label tracking-normal text-[#b2b2b2]">
        {value}
      </span>
    </div>
  );
}
