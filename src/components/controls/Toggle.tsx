import { useCallback, type KeyboardEvent as ReactKeyboardEvent } from "react";

import type { ParamDescriptor } from "../../types";
import { useParamValue } from "../../stores/parameterStore";

interface ToggleProps {
  nodeId: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

const ON_COLOR = "#4cc2ff";
const ON_FILL = "rgba(76,194,255,0.15)";
const OFF_BORDER = "#3b3f4d";

const clamp01 = (v: number) => Math.max(0, Math.min(1, v));

/**
 * On/off toggle. Reads its value from the parameter store so external updates
 * (e.g. host automation) reflect immediately. Commits 1.0 for ON, 0.0 for OFF.
 */
export function Toggle({ nodeId, param, onCommit }: ToggleProps) {
  const [value] = useParamValue(nodeId, param.id);
  const isOn = value >= 0.5;

  const toggle = useCallback(() => {
    onCommit(isOn ? 0 : 1);
  }, [isOn, onCommit]);

  const onKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === " " || e.key === "Enter") {
        e.preventDefault();
        toggle();
      }
    },
    [toggle],
  );

  const label = param.shortTitle || param.title;

  return (
    <div className="nodrag flex flex-col items-center gap-0.5 select-none" style={{ width: 56 }}>
      <div
        role="switch"
        tabIndex={0}
        aria-checked={isOn}
        aria-label={param.title}
        aria-valuetext={isOn ? "On" : "Off"}
        onClick={toggle}
        onKeyDown={onKeyDown}
        className="cursor-pointer rounded-full outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#4cc2ff] transition-colors"
        style={{
          width: 56,
          height: 24,
          border: `1px solid ${isOn ? ON_COLOR : OFF_BORDER}`,
          background: isOn ? ON_FILL : "transparent",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <span
          className="font-mono text-[9px] font-semibold uppercase"
          style={{
            color: isOn ? ON_COLOR : "#8a8f99",
            letterSpacing: "0.08em",
          }}
        >
          {isOn ? "ON" : "OFF"}
        </span>
      </div>
      <span
        className="font-mono text-[9px] uppercase truncate max-w-[64px]"
        style={{ color: "#8a8f99", letterSpacing: "0.08em" }}
        title={param.title}
      >
        {label}
      </span>
      <span className="font-mono text-[9px] truncate max-w-[64px]" style={{ color: "#b8bcc4" }} title={param.currentValuePlain}>
        {param.currentValuePlain}
      </span>
    </div>
  );
}

// Re-exported for callers that want the clamp helper (e.g. parent wiring).
export { clamp01 };