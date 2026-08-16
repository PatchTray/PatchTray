import { useCallback, type KeyboardEvent as ReactKeyboardEvent } from "react";

import type { ParamDescriptor } from "../../types";
import { useParamValue } from "../../stores/parameterStore";

interface SegmentedProps {
  nodeId: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

const ACTIVE_BG = "#ff6600";
const ACTIVE_FG = "#000000";
const INACTIVE_FG = "#b2b2b2";
const DIVIDER = "rgba(229,229,229,0.15)";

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
  const segmentWidth = 100 / options.length;

  return (
    <div className="nodrag flex flex-col items-center gap-0.5 select-none" style={{ width: "100%" }}>
      <div
        role="radiogroup"
        aria-label={param.title}
        aria-activedescendant={`seg-${nodeId}-${param.id}-${activeIndex}`}
        tabIndex={0}
        onKeyDown={onKeyDown}
        className="relative flex w-full outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] overflow-hidden"
        style={{ border: `1px solid ${DIVIDER}` }}
      >
        {/* Sliding indicator — transform-based, no layout animation.
            Width is segmentWidth% of the parent; translateX percentages are
            relative to the element's OWN width, so 100% = exactly one segment. */}
        <div
          aria-hidden="true"
          className="te-seg-indicator absolute top-0 bottom-0 pointer-events-none"
          style={{
            width: `${segmentWidth}%`,
            transform: `translateX(${activeIndex * 100}%)`,
            background: ACTIVE_BG,
          }}
        />
        {options.map((opt, i) => {
          const isActive = i === activeIndex;
          return (
            <button
              key={i}
              id={`seg-${nodeId}-${param.id}-${i}`}
              role="radio"
              aria-checked={isActive}
              tabIndex={-1}
              onClick={() => { select(i); }}
              className="relative flex-1 py-1 px-1 text-center cursor-pointer transition-colors"
              style={{
                background: "transparent",
                color: isActive ? ACTIVE_FG : INACTIVE_FG,
                borderRight: i < options.length - 1 ? `1px solid ${DIVIDER}` : "none",
                fontFamily: "var(--font-mono)",
                fontSize: "var(--text-body)",
                letterSpacing: "0.08em",
                textTransform: "lowercase",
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
        className="param-control-label font-mono text-body lowercase truncate w-full text-center"
        style={{ color: "#b2b2b2", letterSpacing: "0.08em" }}
        title={param.title}
      >
        {label}
      </span>
    </div>
  );
}
