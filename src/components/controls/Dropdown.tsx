import { useCallback, useEffect, useRef, useState } from "react";
type ButtonKeyEvent = import("react").KeyboardEvent<HTMLButtonElement>;
import { ChevronDown } from "lucide-react";

import type { ParamDescriptor } from "../../types";
import { useParamValue } from "../../stores/parameterStore";

interface DropdownProps {
  nodeId: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

const MAX_VISIBLE = 8;
const ACCENT = "#4cc2ff";
const DIVIDER = "#2d303a";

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
        onClick={() => setOpen((o) => !o)}
        onKeyDown={onKeyDown}
        className="flex items-center justify-between w-full rounded px-2 py-1 cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#4cc2ff] transition-colors"
        style={{
          border: `1px solid ${DIVIDER}`,
          background: "#1a1c22",
          maxWidth: 120,
        }}
      >
        <span
          className="font-mono text-[9px] truncate"
          style={{ color: "#dfdfdf", textTransform: "uppercase", letterSpacing: "0.04em" }}
        >
          {currentLabel}
        </span>
        <ChevronDown
          className="w-3 h-3 shrink-0 ml-1 transition-transform"
          style={{ color: "#8a8f99", transform: open ? "rotate(180deg)" : undefined }}
        />
      </button>

      {open && (
        <div
          ref={listRef}
          role="listbox"
          className="absolute z-50 w-full rounded shadow-lg overflow-auto"
          style={{
            top: "100%",
            left: 0,
            border: `1px solid ${DIVIDER}`,
            background: "#181a1f",
            maxHeight: MAX_VISIBLE * 20 + 4,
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
                onClick={() => select(i)}
                className="px-2 py-1 cursor-pointer transition-colors hover:bg-[#252831]"
                style={{
                  background: isActive ? `rgba(76,194,255,0.15)` : "transparent",
                  color: isActive ? ACCENT : "#b8bcc4",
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
              </div>
            );
          })}
        </div>
      )}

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