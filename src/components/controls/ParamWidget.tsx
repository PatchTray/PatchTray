import type { ReactNode } from "react";
import type { ParamDescriptor } from "../../types";
import { Knob } from "./Knob";
import { Toggle } from "./Toggle";
import { Segmented } from "./Segmented";
import { Dropdown } from "./Dropdown";
import { Meter } from "./Meter";
import { MidiLearnParamTarget } from "../MidiLearnTarget";

interface ParamWidgetProps {
  nodeId: string;
  nodeLabel?: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

/**
 * Factory dispatching a `ParamDescriptor` to the correct widget component based
 * on `param.widgetType`.
 *
 * `Hidden`, `Bypass`, and `Preset` widget types are handled outside the
 * parameter grid (bypass is the existing BYPASS button; preset is the header
 * dropdown; hidden params are not shown at all), so this factory returns `null`
 * for them.
 */
export function ParamWidget({ nodeId, nodeLabel, param, onCommit }: ParamWidgetProps) {
  let widget: ReactNode;
  switch (param.widgetType) {
    case "Knob":
      widget = <Knob nodeId={nodeId} param={param} onCommit={onCommit} />;
      break;
    case "Toggle":
      widget = <Toggle nodeId={nodeId} param={param} onCommit={onCommit} />;
      break;
    case "Segmented":
      widget = <Segmented nodeId={nodeId} param={param} onCommit={onCommit} />;
      break;
    case "Dropdown":
      widget = <Dropdown nodeId={nodeId} param={param} onCommit={onCommit} />;
      break;
    case "Meter":
      // Meters are read-only; orientation defaults to vertical for grid slots.
      widget = <Meter nodeId={nodeId} paramId={param.id} orientation="vertical" label={param.title} />;
      break;
    case "Hidden":
    case "Bypass":
    case "Preset":
      return null;
    default:
      return null;
  }
  return (
    <MidiLearnParamTarget
      nodeId={nodeId}
      nodeLabel={nodeLabel ?? nodeId}
      param={param}
    >
      {widget}
    </MidiLearnParamTarget>
  );
}
