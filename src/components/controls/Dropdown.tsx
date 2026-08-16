import { useCallback, useEffect, useRef, useState } from "react";
type ButtonKeyEvent = import("react").KeyboardEvent<HTMLButtonElement>;

import type { ParamDescriptor } from "../../types";
import { useParamValue } from "../../stores/parameterStore";

interface DropdownProps {
  nodeId: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

const MAX_VISIBLE = 8;
const ACCENT = "#ff6600";
const DIVIDER = "rgba(229,229,229,0.15)";

/**
 * Compact dropdown for discrete parameters. Shows current value + chevron,
 * opens a scrollable list below (max 8 items visible). Selecting an item
 * commits `index / stepCount` as the normalized value.
 */
export function Dropdown({ nodeId, param, onCommit }: DropdownProps) {
  const [value] = useParamValue(nodeId, param.id);
  const options = param.discreteOptions;
  const stepCount = param.stepCount > 0 ? param.stepCount : Math.max(options.length - 1, 1);
  const activeIndex = Math.round(value * stepCount);
  const currentLabel = options[activeIndex] ?? param.currentValuePlain;

  const [open, setOpen] = useState(false);
  const [activeDescendant, setActiveDescendant] = useState<string | undefined>(
    `dd-${nodeId}-${param.id}-${activeIndex}`,
  );
  const containerRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const select = useCallback(
    (index: number) => {
      onCommit(index / stepCount);
      setOpen(false);
    },
    [onCommit, stepCount],
  );

  // Close on outside click.
  useEffect(() => {
    if (!open) return;
    const handler = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, [open]);

  // Scroll active option into view when opening.
  useEffect(() => {
    if (!open || !listRef.current) return;
    const el = listRef.current.querySelector(`[data-idx="${activeIndex}"]`) as HTMLElement | null;
    if (el) el.scrollIntoView({ block: "nearest" });
  }, [open, activeIndex]);

  const onKeyDown = useCallback(
    (e: ButtonKeyEvent) => {
      if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown") {
        e.preventDefault();
        setOpen(true);
      } else if (e.key === "Escape") {
        e.preventDefault();
        setOpen(false);
      } else if (open && (e.key === "ArrowDown" || e.key === "ArrowRight")) {
        e.preventDefault();
        const next = Math.min(options.length - 1, activeIndex + 1);
        setActiveDescendant(`dd-${nodeId}-${param.id}-${next}`);
        select(next);
      } else if (open && (e.key === "ArrowUp" || e.key === "ArrowLeft")) {
        e.preventDefault();
        const prev = Math.max(0, activeIndex - 1);
        setActiveDescendant(`dd-${nodeId}-${param.id}-${prev}`);
        select(prev);
      }
    },
    [open, options.length, activeIndex, select, nodeId, param.id],
  );

  const label = param.shortTitle || param.title;

  return (
    <div
      ref={containerRef}
      className="nodrag relative flex flex-col items-center gap-0.5 select-none"
      style={{ width: "100%" }}
    >
      <button
        role="combobox"
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-activedescendant={activeDescendant}
        aria-label={param.title}
        tabIndex={0}
        onClick={() => { setOpen((o) => !o); }}
        onKeyDown={onKeyDown}
        className="flex items-center justify-between w-full rounded-none px-2 py-1 cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] transition-colors"
        style={{
          border: `1px solid ${DIVIDER}`,
          background: "#0a090d",
          maxWidth: 144,
        }}
      >
        <span
          className="font-mono text-body truncate"
          style={{ color: "#f5f5f5", textTransform: "lowercase", letterSpacing: "0.08em" }}
        >
          {currentLabel}
        </span>
        <span
          className="font-mono text-body shrink-0 ml-1 inline-block transition-transform duration-150 ease-[cubic-bezier(0.16,1,0.3,1)]"
          style={{ color: "#b2b2b2", transform: open ? "rotate(180deg)" : "rotate(0deg)" }}
        >
          ⮟
        </span>
      </button>

      {open && (
        <div
          ref={listRef}
          role="listbox"
          className="te-popover-enter absolute z-50 w-full overflow-auto"
          style={{
            top: "100%",
            left: 0,
            border: `1px solid ${DIVIDER}`,
            background: "#0a090d",
            maxHeight: MAX_VISIBLE * 28 + 4,
          }}
        >
          {options.map((opt, i) => {
            const isActive = i === activeIndex;
            return (
              <div
                key={i}
                id={`dd-${nodeId}-${param.id}-${i}`}
                role="option"
                aria-selected={isActive}
                data-idx={i}
                onClick={() => { select(i); }}
                className="px-2 py-1 cursor-pointer transition-colors hover:bg-[#1a1a1a]"
                style={{
                  background: isActive ? `rgba(255,102,0,0.15)` : "transparent",
                  color: isActive ? ACCENT : "#b2b2b2",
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
              </div>
            );
          })}
        </div>
      )}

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
