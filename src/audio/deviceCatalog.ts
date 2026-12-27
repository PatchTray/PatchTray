/**
 * General Device I/O — Phase 1 presentation helpers
 * (docs/general-device-io-plan.md §3.1, §3.2, §3.5, §6).
 *
 * Display-only: backend labels and ordering, descriptor identity/subtitle
 * display, capability summary formatting, and V-code message passthrough.
 * No session logic lives here. VoiceMeeter's fixed Insert maps are kept here
 * because they are presentation metadata, never routing identity.
 */

import type {
  AudioDeviceConfig,
  DeviceBackend,
  DeviceCapabilities,
  DeviceDescriptor,
} from "../types";

/* ─── Exact spec copy (§6) ─────────────────────────────────────────────── */

/** V1 — start/apply with no configured device. */
export const V1_MESSAGE =
  "Select a full-duplex audio device before starting audio.";

/** V3 — descriptor is capture-only or render-only; visible but disabled. */
export const V3_MESSAGE =
  "PatchTray requires both input and output. This endpoint is capture-only or render-only.";

/** Both ends of one virtual cable; visible but disabled. */
export const VIRTUAL_CABLE_LOOP_MESSAGE =
  "Input and output are both ends of one virtual cable, which would howl.";

/** Why a row that is not full-duplex cannot be chosen. */
export function unavailableMessage(descriptor: DeviceDescriptor): string {
  return descriptor.unavailable_reason === "virtual_cable_loop"
    ? VIRTUAL_CABLE_LOOP_MESSAGE
    : V3_MESSAGE;
}

/** V21 — Remote edition and the Insert driver's fixed width disagree. */
export function voiceMeeterLayoutMismatchMessage(
  edition: string,
  inputs: number,
  outputs: number,
): string {
  return `VoiceMeeter reported ${edition}, but Insert exposed ${inputs} inputs / ${outputs} outputs. Strip labels are disabled; verify channels by number.`;
}

/* ─── Backend labels and ordering (§3.1) ───────────────────────────────── */

/** Picker group order: ASIO first, DirectSound last (legacy). */
export const BACKEND_ORDER: readonly DeviceBackend[] = [
  "asio",
  "wasapi_shared",
  "wasapi_exclusive",
  "wasapi_low_latency",
  "direct_sound",
];

const BACKEND_LABELS: Record<DeviceBackend, string> = {
  asio: "ASIO",
  wasapi_shared: "Windows Audio (Shared)",
  wasapi_exclusive: "Windows Audio (Exclusive)",
  wasapi_low_latency: "Windows Audio (Low Latency)",
  direct_sound: "DirectSound",
};

export function backendLabel(backend: DeviceBackend): string {
  return BACKEND_LABELS[backend];
}

export interface BackendGroup {
  backend: DeviceBackend;
  rows: DeviceDescriptor[];
}

/** Group a catalog into the §3.1 display order; empty groups are omitted. */
export function groupByBackend(descriptors: DeviceDescriptor[]): BackendGroup[] {
  return BACKEND_ORDER.map((backend) => ({
    backend,
    rows: descriptors.filter((d) => d.backend === backend),
  })).filter((group) => group.rows.length > 0);
}

/**
 * Within-group display order (UI-09): full-duplex (selectable) rows float
 * above unavailable directional endpoints. Stable within each class —
 * catalog order is otherwise preserved verbatim.
 */
export function availableFirst(descriptors: DeviceDescriptor[]): DeviceDescriptor[] {
  const available = descriptors.filter((d) => d.duplex);
  if (available.length === descriptors.length) return descriptors;
  return [...available, ...descriptors.filter((d) => !d.duplex)];
}

/* ─── Descriptor identity display ──────────────────────────────────────── */

/** §3.1 visible direction suffix — presentation only, never identity. */
export function directionSuffix(descriptor: DeviceDescriptor): string {
  if (descriptor.unavailable_reason === "capture_only") return "(input)";
  if (descriptor.unavailable_reason === "render_only") return "(output)";
  return "";
}

/**
 * Secondary row line: identity-relevant provenance in presentation terms.
 * ASIO identity is the driver instance itself; split rows show their
 * endpoint pair by name. Raw endpoint IDs never appear in the picker.
 */
export function descriptorSubtitle(descriptor: DeviceDescriptor): string {
  if (descriptor.unavailable_reason === "capture_only") {
    return `input endpoint · ${descriptor.input_endpoint_name ?? descriptor.display_name}`;
  }
  if (descriptor.unavailable_reason === "render_only") {
    return `output endpoint · ${descriptor.output_endpoint_name ?? descriptor.display_name}`;
  }
  if (descriptor.backend === "asio") {
    return "asio driver · one app at a time";
  }
  const input = descriptor.input_endpoint_name;
  const output = descriptor.output_endpoint_name;
  if (input && output) {
    return input === output ? input : `in: ${input} · out: ${output}`;
  }
  return "windows endpoint pair";
}

/** Display names shared by more than one catalog row need a disambiguation tag. */
export function duplicateDisplayNames(descriptors: DeviceDescriptor[]): Set<string> {
  const counts = new Map<string, number>();
  for (const d of descriptors) {
    counts.set(d.display_name, (counts.get(d.display_name) ?? 0) + 1);
  }
  const duplicates = new Set<string>();
  for (const [name, count] of counts) {
    if (count > 1) duplicates.add(name);
  }
  return duplicates;
}

/**
 * Short comparison tag derived from the catalog id (e.g. `#a3f9c2`).
 * Presentation only — catalog ids are hashes for comparison, not durable
 * hardware identifiers (§5.1).
 */
export function catalogTag(catalogId: string): string {
  return `#${catalogId.slice(0, 6).toLowerCase()}`;
}

/**
 * Does a persisted/probed config still resolve to this catalog row?
 * Mirrors the Rust identity rule: endpoint/container IDs for split
 * backends, the exact driver name for ASIO — never display names (§3.1).
 */
export function configMatchesDescriptor(
  config: AudioDeviceConfig,
  descriptor: DeviceDescriptor,
): boolean {
  if (config.backend !== descriptor.backend) return false;
  if (config.juce_type_name !== descriptor.juce_type_name) return false;
  if (config.backend === "asio") {
    return config.display_name === descriptor.display_name;
  }
  return (
    config.input_endpoint_id === descriptor.input_endpoint_id &&
    config.output_endpoint_id === descriptor.output_endpoint_id &&
    config.container_id === descriptor.container_id
  );
}

/* ─── Capability summary formatting (§3.2) ─────────────────────────────── */

export function formatSampleRate(hz: number): string {
  return `${hz} hz`;
}

export function formatBufferSize(samples: number): string {
  return `${samples} samples`;
}

/** Compact driver-reported channel name preview; counts stay authoritative. */
export function channelNamesPreview(names: string[], max = 4): string {
  if (names.length === 0) return "none reported";
  const shown = names.slice(0, max).join(" · ");
  return names.length > max ? `${shown} · +${names.length - max} more` : shown;
}

export interface CapabilitySummary {
  channelCounts: string;
  inputNames: string;
  outputNames: string;
  sampleRates: string;
  bufferSizes: string;
  defaultFormat: string;
  controlPanel: string;
  vmProfile: string | null;
  vmWarning: string | null;
}

export function summarizeCapabilities(caps: DeviceCapabilities): CapabilitySummary {
  const rate = caps.default_sample_rate_hz;
  const buffer = caps.default_buffer_size_samples;
  return {
    channelCounts: `${caps.input_channel_names.length} in · ${caps.output_channel_names.length} out`,
    inputNames: channelNamesPreview(caps.input_channel_names),
    outputNames: channelNamesPreview(caps.output_channel_names),
    sampleRates: caps.sample_rates_hz.map(formatSampleRate).join(" · ") || "none reported",
    bufferSizes: caps.buffer_sizes_samples.map(formatBufferSize).join(" · ") || "none reported",
    defaultFormat:
      rate !== null || buffer !== null
        ? `${rate !== null ? formatSampleRate(rate) : "driver rate"} · ${
            buffer !== null ? formatBufferSize(buffer) : "driver buffer"
          }`
        : "driver default",
    controlPanel: caps.has_control_panel ? "available" : "not available",
    vmProfile: vmProfileLabel(caps.vm_profile),
    vmWarning: caps.vm_layout_warning ?? null,
  };
}

export function vmProfileLabel(profile: DeviceCapabilities["vm_profile"]): string | null {
  switch (profile) {
    case "banana_insert":
      return "voicemeeter banana insert";
    case "potato_insert":
      return "voicemeeter potato insert";
    default:
      return null;
  }
}

/* ─── VoiceMeeter Insert fixed channel maps (§3.6) ─────────────────────── */

export type VoiceMeeterRemoteType = 1 | 2 | 3;

export interface VoiceMeeterChannelMap {
  profile: DeviceCapabilities["vm_profile"];
  inputNames: string[];
  outputNames: string[];
  warning: string | null;
}

function stereoPair(label: string, firstChannel: number): [string, string] {
  return [
    `${label} L (ch ${firstChannel})`,
    `${label} R (ch ${firstChannel + 1})`,
  ];
}

function virtualBus(label: string, firstChannel: number): string[] {
  return [0, 2, 4, 6].flatMap((offset) =>
    stereoPair(`${label} ${offset + 1}/${offset + 2}`, firstChannel + offset),
  );
}

/** Banana Insert's pinned 22-index map. Array index is the absolute channel. */
export const VOICEMEETER_BANANA_INSERT_CHANNELS: readonly string[] = [
  ...stereoPair("HW1", 1),
  ...stereoPair("HW2", 3),
  ...stereoPair("HW3", 5),
  ...virtualBus("VAIO", 7),
  ...virtualBus("AUX", 15),
];

/** Potato Insert's pinned 34-index map. Array index is the absolute channel. */
export const VOICEMEETER_POTATO_INSERT_CHANNELS: readonly string[] = [
  ...stereoPair("HW1", 1),
  ...stereoPair("HW2", 3),
  ...stereoPair("HW3", 5),
  ...stereoPair("HW4", 7),
  ...stereoPair("HW5", 9),
  ...virtualBus("VAIO", 11),
  ...virtualBus("AUX", 19),
  ...virtualBus("VAIO3", 27),
];

function genericChannelNames(direction: "input" | "output", count: number): string[] {
  return Array.from({ length: count }, (_, index) =>
    `${direction === "input" ? "Input" : "Output"} ${index + 1} (ch ${index + 1})`,
  );
}

/**
 * Select labels from the Remote-reported edition, then verify both directions
 * against the edition's fixed Insert width. Basic and mismatches deliberately
 * fall back to numbered labels: a plausible but wrong strip name is worse than
 * no strip name for a persisted absolute binding.
 */
export function resolveVoiceMeeterChannelMap(
  remoteType: VoiceMeeterRemoteType | null,
  inputCount: number,
  outputCount: number,
): VoiceMeeterChannelMap {
  const selected = remoteType === 1
    ? { edition: "Standard", profile: null, names: [] as readonly string[] }
    : remoteType === 2
    ? { edition: "Banana", profile: "banana_insert" as const, names: VOICEMEETER_BANANA_INSERT_CHANNELS }
    : remoteType === 3
      ? { edition: "Potato", profile: "potato_insert" as const, names: VOICEMEETER_POTATO_INSERT_CHANNELS }
      : null;

  if (!selected) {
    return {
      profile: null,
      inputNames: genericChannelNames("input", inputCount),
      outputNames: genericChannelNames("output", outputCount),
      warning: null,
    };
  }

  if (inputCount !== selected.names.length || outputCount !== selected.names.length) {
    return {
      profile: null,
      inputNames: genericChannelNames("input", inputCount),
      outputNames: genericChannelNames("output", outputCount),
      warning: voiceMeeterLayoutMismatchMessage(selected.edition, inputCount, outputCount),
    };
  }

  return {
    profile: selected.profile,
    inputNames: [...selected.names],
    outputNames: [...selected.names],
    warning: null,
  };
}

/* ─── Format negotiation display (§3.5) ────────────────────────────────── */

/**
 * Phase 1 format controls per backend: advertised dropdowns with a
 * "device default" (null) choice, or a read-only display for WASAPI shared
 * (no user override in phase 1).
 */
export type FormatControlPolicy = "dropdowns" | "readonly";

export function formatControlPolicy(backend: DeviceBackend): FormatControlPolicy {
  return backend === "wasapi_shared" ? "readonly" : "dropdowns";
}

/** Exclusive WASAPI modes reject the null/0 "device default" rate. */
export function requiresExplicitSampleRate(backend: DeviceBackend): boolean {
  return backend === "wasapi_exclusive" || backend === "wasapi_low_latency";
}

/** Contextual backend note shown alongside the capability summary. */
export function backendNote(backend: DeviceBackend): string {
  switch (backend) {
    case "asio":
      return "asio drivers are commonly single-client. if VoiceMeeter A1 or another app owns this same driver, release it there before opening it in PatchTray.";
    case "wasapi_shared":
      return "same-container input/output endpoints run at one shared format. windows sets it; PatchTray applies no sample-rate conversion.";
    case "wasapi_exclusive":
    case "wasapi_low_latency":
      return "same-container input/output endpoints open separately at one shared format. PatchTray applies no sample-rate conversion.";
    case "direct_sound":
      return "legacy / high latency — prefer asio or windows audio. paired endpoints must share one container and PatchTray applies no sample-rate conversion.";
  }
}

/* ─── V-code message passthrough ───────────────────────────────────────── */

export interface IpcErrorInfo {
  /** V-code when the backend sent a structured error (e.g. "V27"). */
  code: string | null;
  /** Exact spec copy — surface verbatim. */
  message: string;
  /** Stable plug-in probe context, present only for hosting preflight errors. */
  node_id?: string;
  path?: string;
  fingerprint?: string;
  probe_status?: string;
  stage?: string;
  retryable?: boolean;
  /** True only when backend persistence made this path unavailable to future loads. */
  quarantined?: boolean;
}

/**
 * Lane D contract: command errors arrive as `Err(String)` carrying JSON
 * `{"code":"Vxx","message":"..."}`. The message is exact spec copy; never
 * rewrite it. Non-JSON failures fall back to the raw string.
 */
export function parseIpcError(error: unknown): IpcErrorInfo {
  const raw =
    typeof error === "string"
      ? error
      : error instanceof Error
        ? error.message
        : String(error);
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (parsed && typeof parsed.message === "string") {
      return {
        code: typeof parsed.code === "string" ? parsed.code : null,
        message: parsed.message,
        ...(typeof parsed.node_id === "string" ? { node_id: parsed.node_id } : {}),
        ...(typeof parsed.path === "string" ? { path: parsed.path } : {}),
        ...(typeof parsed.fingerprint === "string" ? { fingerprint: parsed.fingerprint } : {}),
        ...(typeof parsed.probe_status === "string" ? { probe_status: parsed.probe_status } : {}),
        ...(typeof parsed.stage === "string" ? { stage: parsed.stage } : {}),
        ...(typeof parsed.retryable === "boolean" ? { retryable: parsed.retryable } : {}),
        ...(typeof parsed.quarantined === "boolean" ? { quarantined: parsed.quarantined } : {}),
      };
    }
  } catch {
    // Not a structured error — fall through to the raw string.
  }
  return { code: null, message: raw };
}
