import type { ReactNode } from "react";

import type { MidiControlTarget, ParamDescriptor } from "../types";
import { isMidiControlParamEligible, midiControlTargetKey } from "../midiControl";
import { useMidiLearnUi } from "../stores/midiLearnUiStore";

type MidiLearnTargetProps = {
  target: MidiControlTarget;
  label: string;
  eligible?: boolean;
  children: ReactNode;
  className?: string;
};

export function MidiLearnTarget({
  target,
  label,
  eligible = true,
  children,
  className = "",
}: MidiLearnTargetProps) {
  const learn = useMidiLearnUi();
  const active = learn.phase !== "idle";
  const selected = active && learn.target && midiControlTargetKey(learn.target) === midiControlTargetKey(target);
  const canChoose = eligible && learn.phase === "selecting_target";

  return (
    <div
      className={`midi-learn-target ${className}`}
      data-midi-learn-eligible={active && eligible ? "true" : undefined}
      data-midi-learn-selected={selected ? "true" : undefined}
      tabIndex={canChoose ? 0 : undefined}
      role={canChoose ? "button" : undefined}
      aria-label={canChoose ? `learn MIDI for ${label}` : undefined}
      aria-describedby={active ? "midi-learn-instruction" : undefined}
      onClickCapture={(event) => {
        if (!canChoose) return;
        event.preventDefault();
        event.stopPropagation();
        learn.selectTarget?.(target, label);
      }}
      onKeyDownCapture={(event) => {
        if (!canChoose || (event.key !== "Enter" && event.key !== " ")) return;
        event.preventDefault();
        event.stopPropagation();
        learn.selectTarget?.(target, label);
      }}
    >
      {children}
    </div>
  );
}

export function MidiLearnParamTarget({
  nodeId,
  nodeLabel,
  param,
  children,
}: {
  nodeId: string;
  nodeLabel: string;
  param: ParamDescriptor;
  children: ReactNode;
}) {
  return (
    <MidiLearnTarget
      target={{ type: "node_param", node_id: nodeId, param_id: param.id }}
      label={`${nodeLabel} → ${param.title}`}
      eligible={isMidiControlParamEligible(param)}
    >
      {children}
    </MidiLearnTarget>
  );
}
