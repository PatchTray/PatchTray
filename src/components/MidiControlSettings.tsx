import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import type { Edge, Node } from "@xyflow/react";

import type {
  EngineEvent,
  MidiControlActivityEvent,
  MidiControlBinding,
  MidiControlBindingRecord,
  MidiControlDeviceState,
  MidiControlIssue,
  MidiInputCatalog,
  PatchNodeData,
} from "../types";
import {
  collectMidiControlConflicts,
  collectMidiControlTargets,
  defaultContinuousTransform,
  defaultDiscreteTransform,
  describeMidiControlPickupWait,
  isMidiControlBinding,
  issuesForBinding,
  MIDI_CONTROL_BINDING_LIMIT,
  midiControlTargetKey,
  parseMidiControlRangeDraft,
  replaceMidiControlBindingAtomic,
  type MidiControlTargetOption,
} from "../midiControl";
import { usePluginParamCatalogRevision } from "../stores/pluginParamCatalogStore";
import { parameterStore } from "../stores/parameterStore";
import { InlineSwitchField, SwitchControl } from "./controls/SettingsFields";

/* Field chrome shared with the other settings surfaces (DevicePicker, the
   preferences panel): hairline steel border, carbon fill, orange focus ring. */
const FIELD_LABEL_CLASS = "font-mono text-label tracking-normal text-[#b2b2b2] lowercase";
const NOTE_CLASS = "font-mono text-label tracking-normal text-[#a0a0a5] lowercase";
const FIELD_BASE_CLASS =
  "w-full rounded-none border border-[#e5e5e5]/15 bg-[#0f0e12] px-2.5 py-1.5 font-mono text-label tracking-normal text-[#f5f5f5] outline-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] focus:border-[#ff6600]/40";
const SELECT_CLASS = `${FIELD_BASE_CLASS} cursor-pointer`;
const INPUT_CLASS = FIELD_BASE_CLASS;
const GHOST_BUTTON_CLASS =
  "border border-[#e5e5e5]/20 px-3 py-1.5 font-mono text-label tracking-normal lowercase text-[#b2b2b2] transition-colors duration-150 hover:border-[#e5e5e5]/40 hover:text-[#f5f5f5] disabled:cursor-not-allowed disabled:opacity-30 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2";
const ACCENT_BUTTON_CLASS =
  "border border-[#ff6600]/40 px-3 py-1.5 font-mono text-label tracking-normal lowercase text-[#ff6600] transition-colors duration-150 hover:border-[#ff6600] hover:text-[#ff8833] cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2";

const BADGE_TONE = {
  error: "border-[#ef4444]/40 text-[#ef6666]",
  warning: "border-[#ff6600]/40 text-[#ff9f43]",
  neutral: "border-[#e5e5e5]/20 text-[#b2b2b2]",
} as const;

/** Availability marker for a mapping row (`device offline`, `error`, …). */
function Badge({ tone = "neutral", title, children }: {
  tone?: keyof typeof BADGE_TONE;
  title?: string;
  children: ReactNode;
}) {
  return (
    <span
      title={title}
      className={`shrink-0 border px-1.5 py-0.5 font-mono text-tiny leading-none tracking-normal lowercase ${BADGE_TONE[tone]}`}
    >
      {children}
    </span>
  );
}

/** Rule-and-label header, matching `PanelSection` in the other settings tabs. */
function GroupHeader({ label, meta }: { label: string; meta?: ReactNode }) {
  return (
    <div className="flex select-none items-center gap-2">
      <span aria-hidden="true" className="font-mono text-label tracking-normal text-[#ff6600]">▸</span>
      <h3 className="min-w-0 truncate font-mono text-label tracking-normal text-[#b2b2b2] lowercase">{label}</h3>
      <div aria-hidden="true" className="h-px flex-1 bg-[#e5e5e5]/10" />
      {meta}
    </div>
  );
}

type MidiControlSettingsProps = {
  nodes: readonly Node<PatchNodeData>[];
  edges: readonly Edge[];
  bindings: readonly MidiControlBindingRecord[];
  issues: readonly MidiControlIssue[];
  rootIssue?: MidiControlIssue;
  midiCatalog: MidiInputCatalog;
  deviceStates: readonly MidiControlDeviceState[];
  focusBindingId?: string;
  onBindingsChange: (bindings: MidiControlBindingRecord[]) => void | Promise<unknown>;
  onLearn: (origin: HTMLElement | null) => void;
  onRelearn: (binding: MidiControlBinding, targetLabel: string, origin: HTMLElement | null) => void;
  onConfirm: (message: string) => Promise<boolean>;
};

type PickupWaitStatus = {
  activity: MidiControlActivityEvent;
  observedAt: number;
};

const PICKUP_WAIT_TTL_MS = 2_000;

function describeSource(binding: MidiControlBinding): string {
  const number = binding.match.message.number;
  const channel = binding.match.channel === null ? "any ch" : `ch ${binding.match.channel}`;
  return `${binding.source.device_name || "unnamed device"} · ${binding.match.message.kind.replaceAll("_", " ")}${number == null ? "" : ` ${number}`} · ${channel}`;
}

function issueText(issues: readonly MidiControlIssue[]): string {
  return issues.map((issue) => issue.message ? `${issue.code}: ${issue.message}` : issue.code).join(" · ");
}

function activityPayload(payload: MidiControlActivityEvent | EngineEvent): MidiControlActivityEvent | undefined {
  if (typeof payload === "object" && payload !== null && "message" in payload && typeof payload.message === "string") {
    try {
      return JSON.parse(payload.message) as MidiControlActivityEvent;
    } catch {
      return undefined;
    }
  }
  return payload as MidiControlActivityEvent;
}

export function MidiControlSettings({
  nodes,
  edges,
  bindings,
  issues,
  rootIssue,
  midiCatalog,
  deviceStates,
  focusBindingId,
  onBindingsChange,
  onLearn,
  onRelearn,
  onConfirm,
}: MidiControlSettingsProps) {
  const [filter, setFilter] = useState("");
  const [announcement, setAnnouncement] = useState("");
  const [pickupWaits, setPickupWaits] = useState<ReadonlyMap<string, PickupWaitStatus>>(
    () => new Map(),
  );
  const pickupWaitExpiryRef = useRef<number | undefined>(undefined);
  const learnButtonRef = useRef<HTMLButtonElement>(null);
  const catalogRevision = usePluginParamCatalogRevision();
  const targetOptions = useMemo(() => collectMidiControlTargets(nodes), [catalogRevision, nodes]);
  const targetByKey = useMemo(() => new Map(targetOptions.map((option) => [option.key, option])), [targetOptions]);
  const nodeLabels = useMemo(() => new Map(nodes.map((node) => [node.id, node.data.label])), [nodes]);
  const routedTargetsBySource = useMemo(() => {
    const adjacency = new Map<string, string[]>();
    for (const edge of edges) {
      if ((edge.data as { kind?: string } | undefined)?.kind !== "midi") continue;
      const next = adjacency.get(edge.source) ?? [];
      next.push(edge.target);
      adjacency.set(edge.source, next);
    }
    const routed = new Map<string, Set<string>>();
    for (const node of nodes) {
      if (node.data.type !== "midi_input" || !node.data.midi_binding?.identifier) continue;
      const reachable = routed.get(node.data.midi_binding.identifier) ?? new Set<string>();
      const pending = [node.id];
      const visited = new Set<string>();
      while (pending.length > 0) {
        const current = pending.pop()!;
        if (!visited.add(current)) continue;
        for (const target of adjacency.get(current) ?? []) {
          reachable.add(target);
          pending.push(target);
        }
      }
      routed.set(node.data.midi_binding.identifier, reachable);
    }
    return routed;
  }, [edges, nodes]);

  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    void listen<MidiControlActivityEvent | EngineEvent>("midi-control-activity", ({ payload: raw }) => {
      if (disposed) return;
      const activity = activityPayload(raw);
      const bindingId = activity?.binding_id;
      if (!activity || !bindingId || activity.pickup_wait_count === undefined) return;
      setPickupWaits((current) => {
        if (activity.pickup_wait_count! > 0) {
          const next = new Map(current);
          next.set(bindingId, { activity, observedAt: Date.now() });
          return next;
        }
        if (!current.has(bindingId)) return current;
        const next = new Map(current);
        next.delete(bindingId);
        return next;
      });
    }).then((unlisten) => {
      if (disposed) unlisten();
      else stop = unlisten;
    });
    return () => {
      disposed = true;
      stop?.();
    };
  }, []);

  useEffect(() => {
    if (pickupWaitExpiryRef.current !== undefined) {
      window.clearTimeout(pickupWaitExpiryRef.current);
      pickupWaitExpiryRef.current = undefined;
    }
    if (pickupWaits.size === 0) return;
    let nextExpiry = Number.POSITIVE_INFINITY;
    for (const status of pickupWaits.values()) {
      nextExpiry = Math.min(nextExpiry, status.observedAt + PICKUP_WAIT_TTL_MS);
    }
    pickupWaitExpiryRef.current = window.setTimeout(() => {
      const now = Date.now();
      setPickupWaits((current) => {
        let next: Map<string, PickupWaitStatus> | undefined;
        for (const [bindingId, status] of current) {
          if (now - status.observedAt < PICKUP_WAIT_TTL_MS) continue;
          next ??= new Map(current);
          next.delete(bindingId);
        }
        return next ?? current;
      });
    }, Math.max(1, nextExpiry - Date.now()));
    return () => {
      if (pickupWaitExpiryRef.current !== undefined) {
        window.clearTimeout(pickupWaitExpiryRef.current);
        pickupWaitExpiryRef.current = undefined;
      }
    };
  }, [pickupWaits]);

  useEffect(() => {
    setPickupWaits((current) => current.size === 0 ? current : new Map());
  }, [bindings]);

  useEffect(() => {
    if (!focusBindingId) return;
    const frame = window.requestAnimationFrame(() => {
      document.querySelector<HTMLElement>(`[data-midi-control-binding-id="${CSS.escape(focusBindingId)}"]`)?.focus();
    });
    return () => window.cancelAnimationFrame(frame);
  }, [focusBindingId]);

  const commitBindings = async (next: MidiControlBindingRecord[]): Promise<boolean> => {
    try {
      await onBindingsChange(next);
      return true;
    } catch {
      return false;
    }
  };

  const applyReplacement = async (proposed: MidiControlBinding, editingId: string) => {
    const conflicts = collectMidiControlConflicts(bindings, proposed, editingId);
    if (conflicts.length > 0) {
      const displaced = conflicts.map(({ binding, reasons }) => {
        const option = targetByKey.get(midiControlTargetKey(binding.target));
        const target = option ? `${option.nodeLabel} → ${option.targetName}` : midiControlTargetKey(binding.target);
        return `• ${target} — ${describeSource(binding)} (${reasons.join(" + ")})`;
      });
      const confirmed = await onConfirm(
        `this change will replace ${conflicts.length} existing mapping${conflicts.length === 1 ? "" : "s"}:\n\n${displaced.join("\n")}`,
      );
      if (!confirmed) return;
    }
    await commitBindings(replaceMidiControlBindingAtomic(bindings, proposed, editingId));
  };

  const validBindings = bindings.flatMap((record, index) =>
    isMidiControlBinding(record) ? [{ binding: record, index }] : [],
  );
  const invalidBindings = bindings.flatMap((record, index) =>
    isMidiControlBinding(record) ? [] : [{ record, index }],
  );
  const enabledCount = validBindings.reduce((count, { binding }) => count + (binding.enabled ? 1 : 0), 0);
  const normalizedFilter = filter.trim().toLowerCase();
  const grouped = new Map<string, Array<{ binding: MidiControlBinding; index: number }>>();
  for (const row of validBindings) {
    const option = targetByKey.get(midiControlTargetKey(row.binding.target));
    const haystack = `${option?.nodeLabel ?? nodeLabels.get(row.binding.target.node_id) ?? row.binding.target.node_id} ${option?.targetName ?? midiControlTargetKey(row.binding.target)} ${row.binding.source.device_name ?? ""}`.toLowerCase();
    if (normalizedFilter && !haystack.includes(normalizedFilter)) continue;
    const group = option?.nodeLabel ?? nodeLabels.get(row.binding.target.node_id) ?? "unavailable target";
    const rows = grouped.get(group) ?? [];
    rows.push(row);
    grouped.set(group, rows);
  }

  const deviceStateById = new Map(deviceStates.map((state) => [state.device_identifier, state]));
  const deviceRows = new Map<string, {
    identifier: string;
    name: string;
    status: string;
    error?: string;
    reasons: Set<string>;
  }>();
  for (const input of midiCatalog.inputs.slice(0, 256)) {
    const native = deviceStateById.get(input.identifier);
    deviceRows.set(input.identifier, {
      identifier: input.identifier,
      name: input.name,
      status: native?.state ?? (input.available ? "available" : "closed"),
      error: native?.error_code,
      reasons: new Set(native?.reasons ?? []),
    });
  }
  for (const node of nodes) {
    if (node.data.type !== "midi_input" || !node.data.midi_binding?.identifier) continue;
    const identifier = node.data.midi_binding.identifier;
    const row = deviceRows.get(identifier) ?? {
      identifier,
      name: node.data.midi_binding.name,
      status: "missing",
      error: node.data.midiErrorCode,
      reasons: new Set<string>(),
    };
    row.reasons.add("graph route");
    if (node.data.midiStatus && node.data.midiStatus !== "missing") row.status = node.data.midiStatus;
    deviceRows.set(identifier, row);
  }
  for (const { binding } of validBindings) {
    const identifier = binding.source.device_identifier;
    const row = deviceRows.get(identifier) ?? {
      identifier,
      name: binding.source.device_name || "missing MIDI device",
      status: "missing",
      reasons: new Set<string>(),
    };
    if (binding.enabled) row.reasons.add("enabled binding");
    deviceRows.set(identifier, row);
  }

  return (
    <div className="flex max-w-4xl flex-col gap-6" data-midi-control-settings>
      <header className="flex flex-col gap-1">
        <div className="flex items-center gap-2">
          <span aria-hidden="true" className="font-mono text-label tracking-normal text-[#ff6600] lowercase">▸</span>
          <h2 className="text-body font-semibold tracking-tight text-[#f5f5f5] lowercase">midi control</h2>
        </div>
        <p className="pl-4 text-label text-[#b2b2b2] lowercase">map hardware controls to curated plug-in parameters and node actions.</p>
      </header>

      <p className="border-l-2 border-[#ff6600]/60 bg-[#ff6600]/5 px-3 py-2 font-mono text-label tracking-normal text-[#ff9f43] lowercase">
        // controls the active preset — mappings are saved with this preset.
      </p>

      {rootIssue && (
        <p role="alert" className="border-l-2 border-[#ef4444] bg-[#ef4444]/5 px-3 py-2 font-mono text-label tracking-normal text-[#ef6666]">
          {rootIssue.code}: {rootIssue.message ?? "invalid MIDI mapping root"}
        </p>
      )}

      <section aria-labelledby="midi-devices-title" className="flex flex-col gap-2">
        <div className="flex select-none items-center gap-2">
          <span aria-hidden="true" className="font-mono text-label tracking-normal text-[#ff6600]">▸</span>
          <h3 id="midi-devices-title" className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">device status</h3>
          <div aria-hidden="true" className="h-px flex-1 bg-[#e5e5e5]/10" />
          <span className={NOTE_CLASS}>{deviceRows.size} input{deviceRows.size === 1 ? "" : "s"}</span>
        </div>
        <div className="border border-[#e5e5e5]/10 bg-[#0a090d]">
          {deviceRows.size === 0 ? (
            <p className="px-3 py-4 font-mono text-label text-[#8f8f94] lowercase">no midi inputs detected</p>
          ) : (
            <ul className="divide-y divide-[#e5e5e5]/10">
              {Array.from(deviceRows.values()).map((device) => {
                const tone = device.status === "connected"
                  ? "active"
                  : device.status === "error" || device.status === "missing"
                    ? "error"
                    : "warning";
                return (
                  <li key={device.identifier} className="flex items-center gap-3 px-3 py-2 font-mono text-label tracking-normal">
                    <span aria-hidden="true" className="semantic-status-mark" data-status-tone={tone} />
                    <span className="min-w-0 flex-1 truncate text-[#f5f5f5]" title={device.identifier}>{device.name}</span>
                    <span className="hidden shrink-0 text-[#77777f] lowercase sm:inline">
                      {Array.from(device.reasons).map((reason) => reason.replaceAll("_", " ")).join(" · ") || "catalog"}
                    </span>
                    <span className="semantic-status-text shrink-0 lowercase" data-status-tone={tone}>
                      [ {device.status}{device.error ? ` · ${device.error}` : ""} ]
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </section>

      <section aria-label="mappings" className="flex flex-col gap-3">
        <div className="flex select-none items-center gap-2">
          <span aria-hidden="true" className="font-mono text-label tracking-normal text-[#ff6600]">▸</span>
          <h3 className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">mappings</h3>
          <div aria-hidden="true" className="h-px flex-1 bg-[#e5e5e5]/10" />
          <span className={NOTE_CLASS}>
            {bindings.length} / {MIDI_CONTROL_BINDING_LIMIT}
            {enabledCount !== bindings.length ? ` · ${enabledCount} enabled` : ""}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {bindings.length > 0 && (
            <div className="relative min-w-[200px] flex-1">
              <label htmlFor="midi-control-filter" className="sr-only">filter mappings</label>
              <input
                id="midi-control-filter"
                value={filter}
                onChange={(event) => setFilter(event.target.value)}
                placeholder="filter by node, target, or source"
                className={`${INPUT_CLASS} pr-8`}
              />
              {filter !== "" && (
                <button
                  type="button"
                  aria-label="clear filter"
                  onClick={() => setFilter("")}
                  className="absolute inset-y-0 right-0 px-2 font-mono text-label text-[#b2b2b2] transition-colors duration-150 hover:text-[#f5f5f5] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px]"
                >
                  ×
                </button>
              )}
            </div>
          )}
          <button
            ref={learnButtonRef}
            type="button"
            onClick={(event) => onLearn(event.currentTarget)}
            className={`${ACCENT_BUTTON_CLASS} ${bindings.length === 0 ? "ml-auto" : ""}`}
          >
            [ learn ]
          </button>
          <button
            type="button"
            disabled={bindings.length === 0}
            onClick={async () => {
              if (!await onConfirm("clear every MIDI mapping in the active preset?")) return;
              if (await commitBindings([])) setAnnouncement("all MIDI mappings cleared");
            }}
            className={`${GHOST_BUTTON_CLASS} hover:border-[#ef4444]/50 hover:text-[#ef6666]`}
          >
            [ clear all ]
          </button>
        </div>

      {bindings.length === 0 ? (
        <div className="flex flex-col items-center gap-3 border border-dashed border-[#e5e5e5]/15 bg-[#0a090d] px-5 py-10 text-center">
          <p className="text-label font-semibold text-[#f5f5f5] lowercase">no midi mappings for this preset</p>
          <p className="max-w-sm font-mono text-label leading-[1.5] text-[#8f8f94] lowercase">
            press [ learn ], pick a target, then move a hardware control and confirm the candidate.
          </p>
          <button type="button" onClick={(event) => onLearn(event.currentTarget)} className={ACCENT_BUTTON_CLASS}>[ learn ]</button>
        </div>
      ) : grouped.size === 0 && validBindings.length > 0 ? (
        <div className="flex flex-col items-center gap-3 border border-dashed border-[#e5e5e5]/15 bg-[#0a090d] px-5 py-8 text-center">
          <p className="font-mono text-label text-[#8f8f94] lowercase">no mappings match “{filter.trim()}”</p>
          <button type="button" onClick={() => setFilter("")} className={GHOST_BUTTON_CLASS}>[ clear filter ]</button>
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          {Array.from(grouped.entries()).map(([group, rows]) => (
            <section key={group} aria-label={group} className="flex flex-col gap-2">
              <GroupHeader
                label={group}
                meta={<span className={NOTE_CLASS}>{rows.length} mapping{rows.length === 1 ? "" : "s"}</span>}
              />
              <div className="divide-y divide-[#e5e5e5]/10 border border-[#e5e5e5]/10 bg-[#0a090d]">
                {rows.map(({ binding, index }) => (
                  <MappingRow
                    key={binding.id}
                    binding={binding}
                    index={index}
                    options={targetOptions}
                    issues={issuesForBinding(issues, binding, index)}
                    deviceAvailable={midiCatalog.inputs.some((input) => input.identifier === binding.source.device_identifier && input.available)}
                    deviceState={deviceStateById.get(binding.source.device_identifier)}
                    targetOption={targetByKey.get(midiControlTargetKey(binding.target))}
                    pickupWait={pickupWaits.get(binding.id)?.activity}
                    sourceAlsoRouted={routedTargetsBySource.get(binding.source.device_identifier)?.has(binding.target.node_id) ?? false}
                    onChange={(next) => { void applyReplacement(next, binding.id); }}
                    onDirectChange={(next) => {
                      void commitBindings(bindings.map((record) =>
                        isMidiControlBinding(record) && record.id === binding.id ? next : record,
                      ));
                    }}
                    onRelearn={(origin) => onRelearn(
                      binding,
                      `${targetByKey.get(midiControlTargetKey(binding.target))?.nodeLabel ?? binding.target.node_id} → ${targetByKey.get(midiControlTargetKey(binding.target))?.targetName ?? "unavailable target"}`,
                      origin,
                    )}
                    onClear={() => {
                      void commitBindings(bindings.filter((_, candidateIndex) => candidateIndex !== index)).then((applied) => {
                        if (!applied) return;
                        const option = targetByKey.get(midiControlTargetKey(binding.target));
                        setAnnouncement(`mapping cleared for ${option?.targetName ?? "unavailable target"}`);
                      });
                    }}
                  />
                ))}
              </div>
            </section>
          ))}
        </div>
      )}

        {/* Always rendered: a malformed record is never filterable, so it must
            stay reachable even when the text filter hides every valid row. */}
        {invalidBindings.length > 0 && (
          <section aria-label="invalid mappings" className="flex flex-col gap-2">
            <div className="flex select-none items-center gap-2">
              <span aria-hidden="true" className="font-mono text-label tracking-normal text-[#ef4444]">▸</span>
              <h3 className="font-mono text-label tracking-normal text-[#ef6666] lowercase">invalid mappings</h3>
              <div aria-hidden="true" className="h-px flex-1 bg-[#ef4444]/20" />
            </div>
            <div className="divide-y divide-[#e5e5e5]/10 border border-[#ef4444]/25 bg-[#0a090d]">
              {invalidBindings.map(({ index }) => (
                <div key={index} className="flex items-center gap-3 px-3 py-3 font-mono text-label tracking-normal">
                  <Badge tone="error">error</Badge>
                  <span className="min-w-0 flex-1 text-[#ef6666]">{issueText(issuesForBinding(issues, bindings[index], index)) || "BIND_INVALID_RECORD"}</span>
                  <button
                    type="button"
                    onClick={() => {
                      void commitBindings(bindings.filter((_, candidateIndex) => candidateIndex !== index)).then((applied) => {
                        if (applied) setAnnouncement("invalid MIDI mapping cleared");
                      });
                    }}
                    className="shrink-0 lowercase text-[#b2b2b2] transition-colors duration-150 hover:text-[#ef6666] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
                  >[ clear ]</button>
                </div>
              ))}
            </div>
          </section>
        )}
      </section>

      <span className="sr-only" aria-live="polite">{announcement}</span>
    </div>
  );
}

function DeferredNumberInput({
  label,
  value,
  min,
  max,
  step,
  parse,
  onCommit,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  parse: (draft: string) => number | undefined;
  onCommit: (value: number) => void;
}) {
  const [draft, setDraft] = useState(String(value));

  useEffect(() => setDraft(String(value)), [value]);

  const commit = () => {
    const parsed = parse(draft);
    if (parsed === undefined) {
      setDraft(String(value));
      return;
    }
    setDraft(String(parsed));
    if (parsed !== value) onCommit(parsed);
  };

  return (
    <label className="flex flex-col gap-1.5">
      <span className={FIELD_LABEL_CLASS}>{label}</span>
      <input
        type="number"
        min={min}
        max={max}
        step={step}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") event.currentTarget.blur();
          if (event.key === "Escape") {
            event.preventDefault();
            setDraft(String(value));
          }
        }}
        className={INPUT_CLASS}
      />
    </label>
  );
}

function MappingRow({
  binding,
  options,
  issues,
  deviceAvailable,
  deviceState,
  targetOption,
  pickupWait,
  sourceAlsoRouted,
  onChange,
  onDirectChange,
  onRelearn,
  onClear,
}: {
  binding: MidiControlBinding;
  index: number;
  options: readonly MidiControlTargetOption[];
  issues: readonly MidiControlIssue[];
  deviceAvailable: boolean;
  deviceState?: MidiControlDeviceState;
  targetOption?: MidiControlTargetOption;
  pickupWait?: MidiControlActivityEvent;
  sourceAlsoRouted: boolean;
  onChange: (binding: MidiControlBinding) => void;
  onDirectChange: (binding: MidiControlBinding) => void;
  onRelearn: (origin: HTMLElement | null) => void;
  onClear: () => void;
}) {
  const continuous = targetOption?.continuous ?? ("mode" in binding.transform);
  const transform = binding.transform;
  const deviceOffline = !deviceAvailable || deviceState?.state === "missing" ||
    deviceState?.state === "disconnected" || deviceState?.state === "reconnecting";
  const deviceError = deviceState?.state === "error" || Boolean(deviceState?.error_code);
  const plainMinimum = targetOption?.param?.plainMinimum?.trim();
  const plainMaximum = targetOption?.param?.plainMaximum?.trim();
  const plainRange = plainMinimum && plainMaximum
    ? `${plainMinimum} → ${plainMaximum}`
    : undefined;
  const targetPlain = binding.target.type === "node_param"
    ? parameterStore.getPlainSnapshot(`${binding.target.node_id}:${binding.target.param_id}`) ||
      targetOption?.param?.currentValuePlain
    : undefined;
  const pickupWaitText = describeMidiControlPickupWait(pickupWait, targetPlain);
  const enabledSwitchId = `midi-binding-${binding.id}-enabled`;
  const inert = !binding.enabled;
  const statusTone = deviceError || !targetOption || issues.length > 0
    ? "error"
    : deviceOffline
      ? "warning"
      : binding.enabled
        ? "active"
        : "idle";
  return (
    <article
      tabIndex={-1}
      data-midi-control-binding-id={binding.id}
      className="flex flex-col gap-3 px-3 py-3 outline-none focus:ring-2 focus:ring-inset focus:ring-[#ff6600]"
    >
      {/* Identity line: what it drives, what drives it, and whether it is live. */}
      <div className="flex items-start gap-3">
        <span aria-hidden="true" className="semantic-status-mark mt-[3px]" data-status-tone={statusTone} />
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className={`truncate text-label font-semibold tracking-tight lowercase ${targetOption ? "text-[#f5f5f5]" : "text-[#ef6666]"}`}>
            {targetOption ? `${targetOption.nodeLabel} → ${targetOption.targetName}` : "target unavailable"}
          </span>
          <span className="truncate font-mono text-label tracking-normal text-[#8f8f94] lowercase" title={describeSource(binding)}>
            {describeSource(binding)}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {deviceOffline && <Badge tone="error">device offline</Badge>}
          {deviceError && (
            <Badge tone="error" title={deviceState?.error_code}>
              error{deviceState?.error_code ? ` · ${deviceState.error_code}` : ""}
            </Badge>
          )}
          {!targetOption && <Badge tone="error">target unavailable</Badge>}
          {issues.length > 0 && <Badge tone="error" title={issueText(issues)}>error</Badge>}
          <label htmlFor={enabledSwitchId} className="cursor-pointer font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
            {binding.enabled ? "enabled" : "disabled"}
          </label>
          <SwitchControl
            id={enabledSwitchId}
            checked={binding.enabled}
            onChange={(enabled) => onDirectChange({ ...binding, enabled })}
            label={`${targetOption ? `${targetOption.nodeLabel} → ${targetOption.targetName}` : "unavailable target"} mapping enabled`}
          />
        </div>
      </div>

      {sourceAlsoRouted && (
        <p className="border-l-2 border-[#ff6600]/50 pl-2 font-mono text-tiny leading-[1.5] text-[#ff9f43] lowercase">
          this source is also routed to the target plug-in; its own midi mapping may react too.
        </p>
      )}
      {pickupWaitText && (
        <p role="status" aria-live="polite" className="border-l-2 border-[#ff6600]/50 pl-2 font-mono text-tiny leading-[1.5] text-[#ff9f43]">
          {pickupWaitText}
        </p>
      )}

      {/* A disabled mapping keeps every control editable — it is dimmed, not
          locked, so a preset can be tuned before it is switched back on. */}
      <div className={`flex flex-col gap-3 transition-opacity duration-150 ${inert ? "opacity-55" : ""}`}>
        <div className="grid gap-3 md:grid-cols-2">
          <label className="flex flex-col gap-1.5">
            <span className={FIELD_LABEL_CLASS}>target</span>
            <select
              value={midiControlTargetKey(binding.target)}
              onChange={(event) => {
                const option = options.find(({ key }) => key === event.target.value);
                if (!option) return;
                onChange({
                  ...binding,
                  target: option.target,
                  transform: option.continuous ? defaultContinuousTransform() : defaultDiscreteTransform(),
                });
              }}
              className={SELECT_CLASS}
            >
              {!targetOption && <option value={midiControlTargetKey(binding.target)}>unavailable target</option>}
              {options.map((option) => <option key={option.key} value={option.key}>{option.nodeLabel} → {option.targetName}</option>)}
            </select>
          </label>
          <label className="flex flex-col gap-1.5">
            <span className={FIELD_LABEL_CLASS}>channel</span>
            <select
              value={binding.match.channel ?? "any"}
              onChange={(event) => onChange({
                ...binding,
                match: { ...binding.match, channel: event.target.value === "any" ? null : Number(event.target.value) },
              })}
              className={SELECT_CLASS}
            >
              <option value="any">any</option>
              {Array.from({ length: 16 }, (_, channel) => <option key={channel + 1} value={channel + 1}>{channel + 1}</option>)}
            </select>
          </label>
        </div>

        {continuous && "mode" in transform ? (
          <div className="flex flex-col gap-3">
            <div className="grid gap-3 sm:grid-cols-3">
              <label className="flex flex-col gap-1.5">
                <span className={FIELD_LABEL_CLASS}>mode</span>
                <select
                  value={transform.mode}
                  onChange={(event) => onDirectChange({ ...binding, transform: { ...transform, mode: event.target.value as typeof transform.mode } })}
                  className={SELECT_CLASS}
                >
                  <option value="absolute">absolute</option>
                  {binding.match.message.kind === "cc" && <option value="relative_twos_complement">relative two's complement</option>}
                  {binding.match.message.kind === "cc" && <option value="relative_binary_offset">relative binary offset</option>}
                </select>
              </label>
              <DeferredNumberInput
                label="min (normalized)"
                value={transform.min}
                min={0}
                max={transform.max}
                step={0.01}
                parse={(draft) => parseMidiControlRangeDraft(draft, "min", transform.max)}
                onCommit={(min) => onDirectChange({ ...binding, transform: { ...transform, min } })}
              />
              <DeferredNumberInput
                label="max (normalized)"
                value={transform.max}
                min={transform.min}
                max={1}
                step={0.01}
                parse={(draft) => parseMidiControlRangeDraft(draft, "max", transform.min)}
                onCommit={(max) => onDirectChange({ ...binding, transform: { ...transform, max } })}
              />
              {transform.mode !== "absolute" && (
                <DeferredNumberInput
                  label="sensitivity"
                  value={transform.sensitivity}
                  min={0.01}
                  max={4}
                  step={0.01}
                  parse={(draft) => {
                    if (draft.trim() === "") return undefined;
                    const sensitivity = Number(draft);
                    return Number.isFinite(sensitivity) && sensitivity >= 0.01 && sensitivity <= 4
                      ? sensitivity
                      : undefined;
                  }}
                  onCommit={(sensitivity) => onDirectChange({ ...binding, transform: { ...transform, sensitivity } })}
                />
              )}
            </div>

            <div className="grid gap-2 sm:grid-cols-2">
              <InlineSwitchField
                id={`midi-binding-${binding.id}-pickup`}
                label="pickup"
                checked={transform.pickup}
                disabled={transform.mode !== "absolute"}
                disabledNote="absolute mode only"
                help="prevents value jumps: the parameter stays put until the hardware control passes its current value. turn off for immediate response."
                onChange={(pickup) => onDirectChange({ ...binding, transform: { ...transform, pickup } })}
              />
              <InlineSwitchField
                id={`midi-binding-${binding.id}-invert`}
                label="invert"
                checked={transform.invert}
                help="reverses the direction of travel — the control's minimum drives the parameter's maximum."
                onChange={(invert) => onDirectChange({ ...binding, transform: { ...transform, invert } })}
              />
            </div>

            <p className={NOTE_CLASS}>
              // range is normalized: 0 = plug-in minimum, 1 = plug-in maximum
              {plainRange ? ` · plug-in reports ${plainRange}` : ""}
            </p>
          </div>
        ) : "behavior" in transform ? (
          <label className="flex max-w-xs flex-col gap-1.5">
            <span className={FIELD_LABEL_CLASS}>behavior</span>
            <select
              value={transform.behavior}
              onChange={(event) => onDirectChange({ ...binding, transform: { behavior: event.target.value as typeof transform.behavior } })}
              className={SELECT_CLASS}
            >
              <option value="toggle">toggle</option>
              <option value="momentary" disabled={binding.match.message.kind === "program_change"}>momentary</option>
              <option value="on_only">on only</option>
              <option value="off_only">off only</option>
            </select>
          </label>
        ) : null}
      </div>

      <div className="flex gap-4 border-t border-[#e5e5e5]/10 pt-2.5 font-mono text-label tracking-normal lowercase">
        <button
          type="button"
          onClick={(event) => onRelearn(event.currentTarget)}
          className="text-[#ff9f43] transition-colors duration-150 hover:text-[#ff6600] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
        >[ relearn ]</button>
        <button
          type="button"
          onClick={onClear}
          className="text-[#b2b2b2] transition-colors duration-150 hover:text-[#ef6666] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
        >[ clear ]</button>
      </div>
    </article>
  );
}
