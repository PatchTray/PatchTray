import { useCallback, type KeyboardEvent as ReactKeyboardEvent } from "react";

import type { ParamDescriptor } from "../../types";
import { useParamValue } from "../../stores/parameterStore";

interface SegmentedProps {
  nodeId: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

const ACTIVE_BG = "#4cc2ff";
const ACTIVE_FG = "#0e1013";
const INACTIVE_FG = "#b8bcc4";
const DIVIDER = "#2d303a";

/**
 * Single-row equal-width segmented control. Maps `param.discreteOptions` onto a
 * normalized 0..1 range by `index / stepCount`. Active segment is cyan-filled.
 */
export function Segmented({ nodeId, param, onCommit }: SegmentedProps) {
  const [value] = useParamValue(nodeId, param.id);
  const options = param.discreteOptions;
  const stepCount = param.stepCount > 0 ? param.stepCount : Math.max(options.length - 1, 1);
  const activeIndex = Math.round(value * stepCount);

  const select = useCallback(
    (index: number) => {
      onCommit(index / stepCount);
    },
    [onCommit, stepCount],
  );

  const onKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "ArrowRight" || e.key === "ArrowDown") {
        e.preventDefault();
        select(Math.min(options.length - 1, activeIndex + 1));
      } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
        e.preventDefault();
        select(Math.max(0, activeIndex - 1));
      } else if (e.key === "Home") {
        e.preventDefault();
        select(0);
      } else if (e.key === "End") {
        e.preventDefault();
        select(options.length - 1);
      }
    },
    [select, activeIndex, options.length],
  );

  const label = param.shortTitle || param.title;

  return (
    <div className="nodrag flex flex-col items-center gap-0.5 select-none" style={{ width: "100%" }}>
      <div
        role="radiogroup"
        aria-label={param.title}
        aria-activedescendant={`seg-${nodeId}-${param.id}-${activeIndex}`}
        tabIndex={0}
        onKeyDown={onKeyDown}
        className="flex w-full rounded overflow-hidden outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#4cc2ff]"
        style={{ border: `1px solid ${DIVIDER}` }}
      >
        {options.map((opt, i) => {
          const isActive = i === activeIndex;
          return (
            <button
              key={i}
              id={`seg-${nodeId}-${param.id}-${i}`}
              role="radio"
              aria-checked={isActive}
              tabIndex={-1}
              onClick={() => select(i)}
              className="flex-1 py-1 px-1 text-center cursor-pointer transition-colors"
              style={{
                background: isActive ? ACTIVE_BG : "transparent",
                color: isActive ? ACTIVE_FG : INACTIVE_FG,
                borderRight: i < options.length - 1 ? `1px solid ${DIVIDER}` : "none",
                fontFamily: "var(--font-mono)",
                fontSize: "9px",
                letterSpacing: "0.04em",
                textTransform: "uppercase",
                whiteSpace: "nowrap",
                overflow: "hidden",
                textOverflow: "ellipsis",
              }}
              title={opt}
            >
              {opt}
            </button>
          );
        })}
      </div>
      <span
        className="font-mono text-[9px] uppercase truncate w-full text-center"
        style={{ color: "#8a8f99", letterSpacing: "0.08em" }}
        title={param.title}
      >
        {label}
      </span>
    </div>
  );
}