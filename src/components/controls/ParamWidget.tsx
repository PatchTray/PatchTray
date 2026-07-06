import type { ParamDescriptor } from "../../types";
import { Knob } from "./Knob";
import { Toggle } from "./Toggle";
import { Segmented } from "./Segmented";
import { Dropdown } from "./Dropdown";
import { Meter } from "./Meter";

interface ParamWidgetProps {
  nodeId: string;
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
export function ParamWidget({ nodeId, param, onCommit }: ParamWidgetProps) {
  switch (param.widgetType) {
    case "Knob":
      return <Knob nodeId={nodeId} param={param} onCommit={onCommit} />;
    case "Toggle":
      return <Toggle nodeId={nodeId} param={param} onCommit={onCommit} />;
    case "Segmented":
      return <Segmented nodeId={nodeId} param={param} onCommit={onCommit} />;
    case "Dropdown":
      return <Dropdown nodeId={nodeId} param={param} onCommit={onCommit} />;
    case "Meter":
      // Meters are read-only; orientation defaults to vertical for grid slots.
      return <Meter nodeId={nodeId} paramId={param.id} orientation="vertical" label={param.title} />;
    case "Hidden":
    case "Bypass":
    case "Preset":
      return null;
    default:
      return null;
  }
}