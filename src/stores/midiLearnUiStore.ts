import { useSyncExternalStore } from "react";

import type { MidiControlTarget, MidiLearnCandidate } from "../types";

export type MidiLearnUiPhase = "idle" | "selecting_target" | "capturing_source" | "confirming";

export type MidiLearnUiSnapshot = {
  phase: MidiLearnUiPhase;
  target?: MidiControlTarget;
  targetLabel?: string;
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
  selectTarget?: (target: MidiControlTarget, label: string) => void;
  useCandidate?: () => void;
  retry?: () => void;
  cancel?: () => void;
  hint?: () => void;
  toggleSource?: (identifier: string) => void;
  startSelectedSources?: () => void;
};

const IDLE: MidiLearnUiSnapshot = Object.freeze({ phase: "idle" });
let snapshot: MidiLearnUiSnapshot = IDLE;
const listeners = new Set<() => void>();

export function setMidiLearnUiSnapshot(next: MidiLearnUiSnapshot): void {
  snapshot = next;
  for (const listener of listeners) listener();
}

export function resetMidiLearnUiSnapshot(): void {
  setMidiLearnUiSnapshot(IDLE);
}

function getMidiLearnUiSnapshot(): MidiLearnUiSnapshot {
  return snapshot;
}

export function useMidiLearnUi(): MidiLearnUiSnapshot {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    getMidiLearnUiSnapshot,
  );
}
