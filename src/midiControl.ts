import type { Node } from "@xyflow/react";

import type {
  MidiControlBinding,
  MidiControlBindingRecord,
  MidiControlActivityEvent,
  MidiControlContinuousTransform,
  MidiControlDiscreteTransform,
  MidiControlIssue,
  MidiControlMessageKind,
  MidiControlTarget,
  ParamDescriptor,
  PatchNodeData,
} from "./types";
import { MAX_PARAM_PAGES, PARAM_GRID_SLOTS } from "./types";
import { getPluginParamCatalogParams } from "./stores/pluginParamCatalogStore";
import {
  filterEligibleNodeParams,
  getParamPageGrid,
  normalizeParamPages,
  prioritizeCommonNodeParams,
  resolveTotalParamPages,
} from "./utils/graphUtils";

export const MIDI_CONTROL_BINDING_LIMIT = 128;
const VST3_PARAM_CAN_AUTOMATE = 1 << 0;

export type MidiControlTargetOption = {
  key: string;
  target: MidiControlTarget;
  nodeLabel: string;
  targetName: string;
  continuous: boolean;
  param?: ParamDescriptor;
};

export function midiControlTargetKey(target: MidiControlTarget): string {
  return target.type === "node_param"
    ? `param:${target.node_id}:${target.param_id}`
    : `action:${target.node_id}:${target.action}`;
}

export function isMidiControlParamEligible(param: ParamDescriptor): boolean {
  return (param.flags & VST3_PARAM_CAN_AUTOMATE) !== 0 &&
    param.widgetType !== "Meter" &&
    param.widgetType !== "Hidden" &&
    param.widgetType !== "Bypass" &&
    param.widgetType !== "Preset";
}

export function isDiscreteMidiControlParam(param: ParamDescriptor): boolean {
  // Native target resolution uses the VST3 step count as the control
  // contract. Hydration may render a "lying discrete" stepCount-0 parameter
  // as Segmented/Dropdown for display only; it must remain continuous here or
  // the compiled transform is rejected as BIND_PARAM_NOT_ELIGIBLE.
  return param.stepCount > 0;
}

/**
 * All assigned eligible parameters across every curated page. A null page is
 * the same auto-populated slice used by the node and semantic inspector.
 */
export function collectMidiControlTargets(
  nodes: readonly Node<PatchNodeData>[],
): MidiControlTargetOption[] {
  const options: MidiControlTargetOption[] = [];
  for (const node of nodes) {
    if (node.data.type !== "plugin") continue;
    const nodeLabel = node.data.label;
    const catalog = getPluginParamCatalogParams(node.id);
    const ordered = prioritizeCommonNodeParams(filterEligibleNodeParams(catalog));
    const pages = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
    const totalPages = resolveTotalParamPages(ordered.length, node.data.pageCount);
    const assigned = new Set<number>();
    for (let page = 0; page < Math.min(totalPages, MAX_PARAM_PAGES); page += 1) {
      const configured = getParamPageGrid(pages, page);
      if (configured) {
        for (const id of configured) if (id >= 0) assigned.add(id);
      } else {
        for (const param of ordered.slice(page * PARAM_GRID_SLOTS, (page + 1) * PARAM_GRID_SLOTS)) {
          assigned.add(param.id);
        }
      }
    }
    for (const param of catalog) {
      if (!assigned.has(param.id) || !isMidiControlParamEligible(param)) continue;
      const target: MidiControlTarget = { type: "node_param", node_id: node.id, param_id: param.id };
      options.push({
        key: midiControlTargetKey(target),
        target,
        nodeLabel,
        targetName: param.title,
        continuous: !isDiscreteMidiControlParam(param),
        param,
      });
    }
    for (const action of ["bypass", "mute"] as const) {
      const target: MidiControlTarget = { type: "node_action", node_id: node.id, action };
      options.push({
        key: midiControlTargetKey(target),
        target,
        nodeLabel,
        targetName: action,
        continuous: false,
      });
    }
  }
  return options;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function isMidiControlBinding(record: MidiControlBindingRecord): record is MidiControlBinding {
  if (!isObject(record) || typeof record.id !== "string" || typeof record.enabled !== "boolean") return false;
  const source = record.source;
  const match = record.match;
  const target = record.target;
  const transform = record.transform;
  if (!isObject(source) || typeof source.device_identifier !== "string" || source.protocol !== "midi1") return false;
  if (!isObject(match) || !(match.channel === null || Number.isInteger(match.channel)) || !isObject(match.message)) return false;
  if (!isObject(target) || typeof target.node_id !== "string" || !isObject(transform)) return false;
  const kind = match.message.kind;
  if (!["cc", "note", "pitch_bend", "channel_pressure", "program_change"].includes(String(kind))) return false;
  if (target.type === "node_param") return Number.isInteger(target.param_id);
  return target.type === "node_action" && (target.action === "bypass" || target.action === "mute");
}

export function defaultContinuousTransform(): MidiControlContinuousTransform {
  return { mode: "absolute", pickup: true, invert: false, min: 0, max: 1, sensitivity: 1 };
}

export function defaultDiscreteTransform(): MidiControlDiscreteTransform {
  return { behavior: "toggle" };
}

/** Concise soft-takeover guidance for one native pickup-wait diagnostic. */
export function describeMidiControlPickupWait(
  activity: MidiControlActivityEvent | undefined,
  targetPlain?: string,
): string | undefined {
  if (!activity || (activity.pickup_wait_count ?? 0) <= 0 || !Number.isFinite(activity.target_norm)) {
    return undefined;
  }
  const target = Math.max(0, Math.min(1, activity.target_norm!));
  const controller = activity.controller_norm;
  const destination = targetPlain?.trim() || `${target.toFixed(2)} normalized`;
  if (!Number.isFinite(controller) || Math.abs(controller! - target) < Number.EPSILON) {
    return `waiting for pickup — target ${destination}`;
  }
  return `waiting for pickup — turn ${controller! > target ? "down" : "up"} toward ${destination}`;
}

/** Parses a committed normalized endpoint while preserving transient input text in the UI. */
export function parseMidiControlRangeDraft(
  draft: string,
  endpoint: "min" | "max",
  opposite: number,
): number | undefined {
  if (draft.trim() === "") return undefined;
  const value = Number(draft);
  if (!Number.isFinite(value) || value < 0 || value > 1) return undefined;
  if (endpoint === "min" ? value >= opposite : value <= opposite) return undefined;
  return value;
}

function messageNumber(binding: MidiControlBinding): number | undefined {
  return binding.match.message.number;
}

export function midiControlSourcesOverlap(
  left: MidiControlBinding,
  right: MidiControlBinding,
): boolean {
  return left.source.protocol === right.source.protocol &&
    left.source.device_identifier === right.source.device_identifier &&
    left.match.message.kind === right.match.message.kind &&
    messageNumber(left) === messageNumber(right) &&
    (
      left.match.channel === null ||
      right.match.channel === null ||
      left.match.channel === right.match.channel
    );
}

export type MidiControlConflict = {
  binding: MidiControlBinding;
  reasons: Array<"source" | "target">;
};

export function collectMidiControlConflicts(
  records: readonly MidiControlBindingRecord[],
  proposed: MidiControlBinding,
  editingId?: string,
): MidiControlConflict[] {
  const conflicts: MidiControlConflict[] = [];
  for (const record of records) {
    if (!isMidiControlBinding(record) || record.id === editingId) continue;
    const reasons: MidiControlConflict["reasons"] = [];
    if (midiControlSourcesOverlap(record, proposed)) reasons.push("source");
    if (midiControlTargetKey(record.target) === midiControlTargetKey(proposed.target)) reasons.push("target");
    if (reasons.length > 0) conflicts.push({ binding: record, reasons });
  }
  return conflicts;
}

/** Removes every conflict and replaces/inserts the proposed row in one array write. */
export function replaceMidiControlBindingAtomic(
  records: readonly MidiControlBindingRecord[],
  proposed: MidiControlBinding,
  editingId?: string,
): MidiControlBindingRecord[] {
  const displaced = new Set(
    collectMidiControlConflicts(records, proposed, editingId).map(({ binding }) => binding.id),
  );
  if (editingId) displaced.add(editingId);
  const anchor = editingId ? records.findIndex((record) => isObject(record) && record.id === editingId) : -1;
  const next = records.filter((record) => !isObject(record) || typeof record.id !== "string" || !displaced.has(record.id));
  next.splice(anchor >= 0 ? Math.min(anchor, next.length) : next.length, 0, proposed);
  return next;
}

export function candidateKindSupportsTarget(kind: MidiControlMessageKind, continuous: boolean): boolean {
  return continuous
    ? kind === "cc" || kind === "pitch_bend" || kind === "channel_pressure"
    : kind === "cc" || kind === "note" || kind === "program_change";
}

export function issuesForBinding(issues: readonly MidiControlIssue[], binding: MidiControlBindingRecord, index: number) {
  const id = isObject(binding) && typeof binding.id === "string" ? binding.id : undefined;
  return issues.filter((issue) =>
    (id !== undefined && issue.binding_id === id) || issue.binding_index === index,
  );
}
