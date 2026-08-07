import { useCallback, type KeyboardEvent as ReactKeyboardEvent } from "react";

import type { ParamDescriptor } from "../../types";
import { useParamValue } from "../../stores/parameterStore";

interface ToggleProps {
  nodeId: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

const ON_COLOR = "#ff6600";
const ON_FILL = "rgba(255,102,0,0.35)";
const OFF_BORDER = "rgba(229,229,229,0.25)";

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
    <div className="nodrag flex flex-col items-center gap-0.5 select-none" style={{ width: 120 }}>
      <div
        role="switch"
        tabIndex={0}
        aria-checked={isOn}
        aria-label={param.title}
        aria-valuetext={isOn ? "on" : "off"}
        onClick={toggle}
        onKeyDown={onKeyDown}
        className="cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] transition-colors"
        style={{
          width: 56,
          height: 24,
          border: `1px solid ${isOn ? ON_COLOR : OFF_BORDER}`,
          background: isOn ? ON_FILL : "transparent",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          transition: "background-color 0.15s ease, border-color 0.15s ease",
        }}
      >
        <span
          className="font-mono text-[13px] font-semibold lowercase"
          style={{
            color: isOn ? ON_COLOR : "#b2b2b2",
            letterSpacing: "0.08em",
          }}
        >
          {isOn ? "on" : "off"}
        </span>
      </div>
      <span
        className="param-control-label font-mono text-[13px] lowercase truncate max-w-[120px]"
        style={{ color: "#b2b2b2", letterSpacing: "0.08em" }}
        title={param.title}
      >
        {label}
      </span>
      <span className="font-mono text-[13px] truncate max-w-[120px]" style={{ color: "#b2b2b2" }} title={param.currentValuePlain}>
        {param.currentValuePlain}
      </span>
    </div>
  );
}

// Re-exported for callers that want the clamp helper (e.g. parent wiring).
export { clamp01 };
