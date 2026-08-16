import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type {
  MidiControlBinding,
  MidiControlBindingRecord,
  MidiControlTarget,
  EngineEvent,
  MidiLearnCandidate,
  MidiLearnSessionEvent,
} from "../../types";
import {
  candidateKindSupportsTarget,
  collectMidiControlConflicts,
  defaultContinuousTransform,
  defaultDiscreteTransform,
  isMidiControlBinding,
  MIDI_CONTROL_BINDING_LIMIT,
  midiControlTargetKey,
  replaceMidiControlBindingAtomic,
  type MidiControlTargetOption,
} from "../../midiControl";
import {
  resetMidiLearnUiSnapshot,
  setMidiLearnUiSnapshot,
  type MidiLearnUiPhase,
} from "../../stores/midiLearnUiStore";
import { unwrapEngineEventPayload } from "../engineEventPayload";

type LearnState = {
  phase: MidiLearnUiPhase;
  target?: MidiControlTarget;
  targetLabel?: string;
  editingId?: string;
  token?: string | number;
  candidate?: MidiLearnCandidate;
  announcement?: string;
  error?: string;
  sourceSelection?: {
    options: ReadonlyArray<{ identifier: string; name: string }>;
    selected: string[];
    max: number;
    alreadyRequired: string[];
    maxAdditional: number;
  };
};

const IDLE: LearnState = { phase: "idle" };

type UseMidiLearnSessionOptions = {
  bindings: readonly MidiControlBindingRecord[];
  targetOptions: readonly MidiControlTargetOption[];
  selectedPreset: string;
  applyBindings: (bindings: MidiControlBindingRecord[]) => void | Promise<unknown>;
  confirmConflicts: (message: string) => Promise<boolean>;
  openMidiSettings: (focusBindingId?: string) => void;
  availableSources: ReadonlyArray<{ identifier: string; name: string }>;
  routedSourceIdentifiers: readonly string[];
  isBackgrounded: boolean;
};

function tokenFromStartResult(result: unknown): string | number | undefined {
  if (typeof result === "string" || typeof result === "number") return result;
  if (typeof result !== "object" || result === null) return undefined;
  const token = (result as { token?: unknown }).token;
  return typeof token === "string" || typeof token === "number" ? token : undefined;
}

function createBindingId(): string {
  const uuid = globalThis.crypto?.randomUUID?.();
  if (uuid) return `mb-${uuid}`;
  return `mb-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function sourceSelectionFor(
  options: ReadonlyArray<{ identifier: string; name: string }>,
  routedSourceIdentifiers: readonly string[],
  bindings: readonly MidiControlBindingRecord[],
) {
  const alreadyRequired = new Set(routedSourceIdentifiers);
  for (const record of bindings) {
    if (isMidiControlBinding(record) && record.enabled) alreadyRequired.add(record.source.device_identifier);
  }
  const maxAdditional = Math.max(0, 32 - alreadyRequired.size);
  const requiredOptions = options.filter((source) => alreadyRequired.has(source.identifier));
  const additionalOptions = options.filter((source) => !alreadyRequired.has(source.identifier));
  const selected = [
    ...requiredOptions.map((source) => source.identifier),
    ...additionalOptions.slice(0, maxAdditional).map((source) => source.identifier),
  ];
  return {
    options,
    selected,
    max: requiredOptions.length + maxAdditional,
    alreadyRequired: Array.from(alreadyRequired),
    maxAdditional,
  };
}

function sourceSummary(binding: MidiControlBinding): string {
  const number = binding.match.message.number;
  const channel = binding.match.channel === null ? "any ch" : `ch ${binding.match.channel}`;
  return `${binding.source.device_name || "missing device"} · ${binding.match.message.kind.replaceAll("_", " ")}${number == null ? "" : ` ${number}`} · ${channel}`;
}

export function useMidiLearnSession({
  bindings,
  targetOptions,
  selectedPreset,
  applyBindings,
  confirmConflicts,
  openMidiSettings,
  availableSources,
  routedSourceIdentifiers,
  isBackgrounded,
}: UseMidiLearnSessionOptions) {
  const [state, setState] = useState<LearnState>(IDLE);
  const stateRef = useRef(state);
  const bindingsRef = useRef(bindings);
  const presetRef = useRef(selectedPreset);
  const originFocusRef = useRef<HTMLElement | null>(null);
  stateRef.current = state;
  bindingsRef.current = bindings;
  // Read through refs inside the native-listener effect below. Both of these
  // are derived arrays whose identity changes far more often than their
  // contents; depending on them directly would resubscribe the Tauri
  // listeners on every caller rerender.
  const availableSourcesRef = useRef(availableSources);
  const routedSourceIdentifiersRef = useRef(routedSourceIdentifiers);
  availableSourcesRef.current = availableSources;
  routedSourceIdentifiersRef.current = routedSourceIdentifiers;

  const stopNative = useCallback((token?: string | number) => {
    if (token === undefined) return;
    void invoke("cancel_midi_learn", { token }).catch(() => {});
  }, []);

  const finish = useCallback((reopen: boolean, announcement: string, focusBindingId?: string) => {
    const token = stateRef.current.token;
    stateRef.current = IDLE;
    setState(IDLE);
    stopNative(token);
    if (reopen) {
      openMidiSettings(focusBindingId);
    } else {
      window.requestAnimationFrame(() => originFocusRef.current?.focus());
    }
    // Keep the exit message available to assistive technology for one frame.
    setMidiLearnUiSnapshot({ phase: "idle", announcement });
  }, [openMidiSettings, stopNative]);

  const cancel = useCallback((reopen = true) => {
    if (stateRef.current.phase === "idle") return;
    finish(reopen, "MIDI learn cancelled");
  }, [finish]);

  const beginCapture = useCallback(async (
    target: MidiControlTarget,
    targetLabel: string,
    editingId?: string,
    sourceIdentifiers?: string[],
  ) => {
    const captureState: LearnState = { phase: "capturing_source", target, targetLabel, editingId };
    stateRef.current = captureState;
    setState(captureState);
    try {
      const result = await invoke("start_midi_learn", {
        ...(sourceIdentifiers ? { sourceIdentifiers } : {}),
      });
      const token = tokenFromStartResult(result);
      if (stateRef.current.target && midiControlTargetKey(stateRef.current.target) === midiControlTargetKey(target)) {
        setState((current) => ({ ...current, token }));
      } else {
        stopNative(token);
      }
    } catch (error) {
      const capacity = String(error).toLowerCase().includes("capacity") || String(error).includes("32");
      const failedState: LearnState = {
        phase: "capturing_source",
        target,
        targetLabel,
        editingId,
        error: String(error),
        announcement: "MIDI capture could not start",
        ...(capacity ? {
          sourceSelection: {
            ...sourceSelectionFor(availableSources, routedSourceIdentifiers, bindingsRef.current),
          },
        } : {}),
      };
      stateRef.current = failedState;
      setState(failedState);
    }
  }, [availableSources, routedSourceIdentifiers, stopNative]);

  const selectTarget = useCallback((target: MidiControlTarget, label: string) => {
    if (stateRef.current.phase !== "selecting_target") return;
    void beginCapture(target, label);
  }, [beginCapture]);

  const startSelectingTarget = useCallback((origin?: HTMLElement | null) => {
    if (stateRef.current.phase !== "idle") cancel(false);
    originFocusRef.current = origin ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    const selectingState: LearnState = {
      phase: "selecting_target",
      announcement: "MIDI learn started. Pick an outlined control.",
    };
    stateRef.current = selectingState;
    setState(selectingState);
    window.requestAnimationFrame(() => {
      document.querySelector<HTMLElement>('[data-midi-learn-eligible="true"]')?.focus();
    });
  }, [cancel]);

  const startRelearn = useCallback((binding: MidiControlBinding, targetLabel: string, origin?: HTMLElement | null) => {
    if (stateRef.current.phase !== "idle") cancel(false);
    originFocusRef.current = origin ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    void beginCapture(binding.target, targetLabel, binding.id);
  }, [beginCapture, cancel]);

  const retry = useCallback(() => {
    const current = stateRef.current;
    if (!current.target || current.token === undefined) return;
    void invoke("retry_midi_learn", { token: current.token }).then(() => {
      setState({
        phase: "capturing_source",
        target: current.target,
        targetLabel: current.targetLabel,
        editingId: current.editingId,
        token: current.token,
        announcement: "Listening for a new MIDI control",
      });
    }).catch((error) => {
      setState((prior) => ({ ...prior, error: String(error) }));
    });
  }, []);

  const useCandidate = useCallback(async () => {
    const current = stateRef.current;
    if (!current.target || !current.candidate?.settled) return;
    const previousRecord = bindingsRef.current.find((record) =>
      isMidiControlBinding(record) && record.id === current.editingId,
    );
    const previous = isMidiControlBinding(previousRecord) ? previousRecord : undefined;
    const option = targetOptions.find(({ target }) =>
      midiControlTargetKey(target) === midiControlTargetKey(current.target!),
    );
    const previousTargetMatches = previous &&
      midiControlTargetKey(previous.target) === midiControlTargetKey(current.target);
    const fallbackContinuous = previousTargetMatches
      ? "mode" in previous.transform ? true : "behavior" in previous.transform ? false : undefined
      : undefined;
    const continuous = option?.continuous ?? fallbackContinuous;
    if (continuous === undefined) {
      setState((prior) => ({ ...prior, error: "BIND_UNKNOWN_NODE: target unavailable" }));
      return;
    }
    if (!candidateKindSupportsTarget(current.candidate.message.kind, continuous)) {
      setState((prior) => ({
        ...prior,
        error: "BIND_SOURCE_MISMATCH: move a compatible MIDI control and retry",
        announcement: "That MIDI message is not compatible with this target",
      }));
      return;
    }

    const proposed: MidiControlBinding = {
      id: previous && isMidiControlBinding(previous) ? previous.id : createBindingId(),
      enabled: previous && isMidiControlBinding(previous) ? previous.enabled : true,
      source: {
        device_identifier: current.candidate.device_identifier,
        protocol: current.candidate.protocol,
        device_name: current.candidate.device_name,
      },
      match: {
        channel: current.candidate.channel,
        message: { ...current.candidate.message },
      },
      transform: previous && isMidiControlBinding(previous)
        ? previous.transform
        : continuous ? defaultContinuousTransform() : defaultDiscreteTransform(),
      target: current.target,
    };
    const conflicts = collectMidiControlConflicts(bindingsRef.current, proposed, current.editingId);
    if (conflicts.length > 0) {
      const lines = conflicts.map(({ binding, reasons }) => {
        const target = targetOptions.find(({ key }) => key === midiControlTargetKey(binding.target));
        return `• ${target ? `${target.nodeLabel} → ${target.targetName}` : midiControlTargetKey(binding.target)} — ${sourceSummary(binding)} (${reasons.join(" + ")})`;
      });
      const confirmed = await confirmConflicts(
        `this mapping will replace ${conflicts.length} existing mapping${conflicts.length === 1 ? "" : "s"}:\n\n${lines.join("\n")}`,
      );
      if (!confirmed) return;
    }
    const next = replaceMidiControlBindingAtomic(bindingsRef.current, proposed, current.editingId);
    if (next.length > MIDI_CONTROL_BINDING_LIMIT) {
      setState((prior) => ({ ...prior, error: "BIND_LIMIT_REACHED: clear a mapping first" }));
      return;
    }
    try {
      await applyBindings(next);
    } catch (error) {
      setState((prior) => ({
        ...prior,
        error: `MIDI mapping could not be applied: ${String(error)}`,
        announcement: "MIDI mapping was not applied",
      }));
      return;
    }
    finish(true, `mapping learned for ${current.targetLabel ?? option?.targetName ?? "unavailable target"}`, proposed.id);
  }, [applyBindings, confirmConflicts, finish, targetOptions]);

  useEffect(() => {
    let disposed = false;
    let stopSession: (() => void) | undefined;
    let stopCandidate: (() => void) | undefined;
    void listen<MidiLearnSessionEvent | EngineEvent>("midi-learn-session", ({ payload: rawPayload }) => {
      if (disposed) return;
      const payload = unwrapEngineEventPayload<MidiLearnSessionEvent>(rawPayload);
      if (!payload) return;
      const current = stateRef.current;
      if (current.phase === "idle") {
        if (payload.state === "capturing_source") stopNative(payload.token);
        return;
      }
      if (current.token !== undefined && payload.token !== current.token) return;
      if (payload.state === "capturing_source") {
        setState((prior) => ({ ...prior, token: payload.token, error: undefined, sourceSelection: undefined }));
        return;
      }
      if (payload.state === "cancelled") finish(true, "MIDI learn cancelled");
      else if (payload.state === "expired") finish(true, "MIDI learn expired");
      else if (payload.state === "error") {
        const code = payload.error_code ?? payload.code ?? "";
        const capacity = code === "BIND_LIMIT_REACHED" || code.toLowerCase().includes("capacity") || (payload.message ?? "").includes("32");
        setState((prior) => ({
          ...prior,
          token: payload.token,
          error: payload.message ?? code ?? "MIDI learn failed",
          ...(capacity ? {
            sourceSelection: {
              ...sourceSelectionFor(
                availableSourcesRef.current,
                routedSourceIdentifiersRef.current,
                bindingsRef.current,
              ),
            },
          } : {}),
        }));
      }
    }).then((stop) => {
      // The effect can be torn down before `listen` resolves; without this the
      // handle is assigned after cleanup ran and the listener is never removed.
      if (disposed) stop();
      else stopSession = stop;
    });
    void listen<MidiLearnCandidate | EngineEvent>("midi-learn-candidate", ({ payload: rawPayload }) => {
      if (disposed) return;
      const payload = unwrapEngineEventPayload<MidiLearnCandidate>(rawPayload);
      if (!payload) return;
      const current = stateRef.current;
      if (current.phase === "idle" || (current.token !== undefined && payload.token !== current.token)) return;
      setState((prior) => ({
        ...prior,
        phase: payload.settled ? "confirming" : "capturing_source",
        token: payload.token,
        candidate: payload,
        error: undefined,
        announcement: payload.settled
          ? `MIDI candidate ready: ${payload.device_name}`
          : `MIDI candidate detected: ${payload.device_name}`,
      }));
    }).then((stop) => {
      if (disposed) stop();
      else stopCandidate = stop;
    });
    return () => {
      disposed = true;
      stopSession?.();
      stopCandidate?.();
    };
    // Deliberately excludes availableSources/routedSourceIdentifiers: they are
    // read through refs above so that a caller rerender (every pointer move of
    // a node drag) cannot tear down and re-register these native listeners.
  }, [finish, stopNative]);

  useEffect(() => {
    if (presetRef.current !== selectedPreset) {
      presetRef.current = selectedPreset;
      cancel(false);
    }
  }, [cancel, selectedPreset]);

  useEffect(() => {
    const onBlur = () => cancel(false);
    const onVisibility = () => {
      if (document.visibilityState !== "visible") cancel(false);
    };
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [cancel]);

  useEffect(() => {
    if (isBackgrounded) cancel(false);
  }, [cancel, isBackgrounded]);

  const hint = useCallback(() => {
    setState((current) => ({ ...current, announcement: "Not an eligible control while MIDI learn is active" }));
  }, []);

  const toggleSource = useCallback((identifier: string) => {
    setState((current) => {
      const selection = current.sourceSelection;
      if (!selection) return current;
      const selectedAdditional = selection.selected.filter((candidate) =>
        !selection.alreadyRequired.includes(candidate),
      ).length;
      const selected = selection.selected.includes(identifier)
        ? selection.selected.filter((candidate) => candidate !== identifier)
        : selection.alreadyRequired.includes(identifier) || selectedAdditional < selection.maxAdditional
          ? [...selection.selected, identifier]
          : selection.selected;
      return { ...current, sourceSelection: { ...selection, selected } };
    });
  }, []);

  const startSelectedSources = useCallback(() => {
    const current = stateRef.current;
    if (!current.target || !current.sourceSelection || current.sourceSelection.selected.length === 0) return;
    void beginCapture(
      current.target,
      current.targetLabel ?? "selected target",
      current.editingId,
      current.sourceSelection.selected,
    );
  }, [beginCapture]);

  useEffect(() => {
    setMidiLearnUiSnapshot({
      phase: state.phase,
      target: state.target,
      targetLabel: state.targetLabel,
      candidate: state.candidate,
      announcement: state.announcement,
      error: state.error,
      sourceSelection: state.sourceSelection,
      selectTarget,
      useCandidate: () => { void useCandidate(); },
      retry,
      cancel: () => cancel(true),
      hint,
      toggleSource,
      startSelectedSources,
    });
    return () => resetMidiLearnUiSnapshot();
  }, [cancel, hint, retry, selectTarget, startSelectedSources, state, toggleSource, useCandidate]);

  // Memoized so consumers can treat this as a stable prop. An object literal
  // here changes identity on every caller rerender, which defeats memoization
  // everywhere it is passed down.
  return useMemo(() => ({
    state,
    active: state.phase !== "idle",
    startSelectingTarget,
    startRelearn,
    cancel,
  }), [cancel, startRelearn, startSelectingTarget, state]);
}
