import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type WheelEvent as ReactWheelEvent, type KeyboardEvent as ReactKeyboardEvent } from "react";

import type { ParamDescriptor } from "../../types";
import { parameterStore, useParamValue } from "../../stores/parameterStore";

interface KnobProps {
  nodeId: string;
  param: ParamDescriptor;
  onCommit: (valueNorm: number) => void;
}

// Knob SVG geometry (48px box, center 24,24, radius 20, 270° arc).
// circumference = 2π·20 ≈ 125.66; 270° arc = 0.75 × circumference ≈ 94.25.
const ARC_LEN = 94.24778;
const CIRC = 125.66371;
const TRACK_COLOR = "#1a1a1a";
const VALUE_COLOR = "#ff6600";
const MOD_COLOR = "#00ff66";
const NEEDLE_COLOR = "#ffffff";

/** Full vertical drag range (px) for the entire 0..1 sweep. */
const DRAG_RANGE_PX = 150;
const DRAG_RANGE_PX_FINE = 1500; // Shift = ÷10 sensitivity.
const WHEEL_STEP = 0.01;
const WHEEL_STEP_FINE = 0.002;
const KB_STEP = 0.01;
const KB_STEP_FINE = 0.001;

const clamp01 = (v: number) => Math.max(0, Math.min(1, v));

/** Returns true if the user has requested reduced motion. */
function usePrefersReducedMotion(): boolean {
  const [reduced, setReduced] = useState<boolean>(() => {
    if (typeof window === "undefined" || !window.matchMedia) return false;
    return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  });

  useEffect(() => {
    if (typeof window === "undefined" || !window.matchMedia) return;
    const mq = window.matchMedia("(prefers-reduced-motion: reduce)");
    const handler = (e: MediaQueryListEvent) => { setReduced(e.matches); };
    mq.addEventListener("change", handler);
    return () => mq.removeEventListener("change", handler);
  }, []);

  return reduced;
}

export function Knob({ nodeId, param, onCommit }: KnobProps) {
  const key = `${nodeId}:${param.id}`;
  const [value, storePlain] = useParamValue(nodeId, param.id);
  const reducedMotion = usePrefersReducedMotion();

  // Drag state held in refs to avoid re-renders during pointer move.
  const dragState = useRef<{ startY: number; startValue: number; fine: boolean } | null>(null);
  const [isDragging, setIsDragging] = useState(false);
  const [editing, setEditing] = useState(false);
  const [editText, setEditText] = useState("");
  const editInputRef = useRef<HTMLInputElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);

  const label = param.shortTitle || param.title;
  // Prefer store's plain string if available (for instant 30Hz updates), fallback to param descriptor.
  const plain = storePlain || param.currentValuePlain;

  // Commit a new normalized value: optimistic local update + parent invoke.
  const commit = useCallback(
    (next: number) => {
      const clamped = clamp01(next);
      parameterStore.update(key, clamped);
      onCommit(clamped);
    },
    [key, onCommit],
  );

  // --- Pointer drag (vertical) ---------------------------------------------
  const onPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      // Ctrl+click opens the text edit overlay instead of starting a drag.
      if (e.ctrlKey || e.metaKey) {
        e.preventDefault();
        setEditText(plain);
        setEditing(true);
        return;
      }
      // Don't start a drag from the text input.
      if ((e.target as HTMLElement).tagName === "INPUT") return;

      e.preventDefault();
      (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
      dragState.current = {
        startY: e.clientY,
        startValue: value,
        fine: e.shiftKey,
      };
      setIsDragging(true);
    },
    [value, plain],
  );

  const onPointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const ds = dragState.current;
      if (!ds) return;
      e.preventDefault();
      const range = ds.fine ? DRAG_RANGE_PX_FINE : DRAG_RANGE_PX;
      // Up = increase, so invert deltaY.
      const delta = ds.startY - e.clientY;
      const next = ds.startValue + delta / range;
      // Live-update the store so the arc tracks the pointer; commit periodically.
      const clamped = clamp01(next);
      parameterStore.update(key, clamped);
      onCommit(clamped);
    },
    [key, onCommit],
  );

  const onPointerUp = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const ds = dragState.current;
      if (!ds) return;
      e.preventDefault();
      try {
        (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
      } catch {
        /* pointer already released */
      }
      const finalValue = parameterStore.getSnapshot(key);
      dragState.current = null;
      setIsDragging(false);
      // Single commit at drag end (parent throttles the invoke).
      onCommit(finalValue);
    },
    [key, onCommit],
  );

  // --- Double-click: reset to default --------------------------------------
  const onDoubleClick = useCallback(() => {
    if (editing) return;
    commit(param.defaultValueNormalized);
  }, [commit, param.defaultValueNormalized, editing]);

  // --- Wheel ---------------------------------------------------------------
  const onWheel = useCallback(
    (e: ReactWheelEvent<HTMLDivElement>) => {
      e.preventDefault();
      const step = e.shiftKey ? WHEEL_STEP_FINE : WHEEL_STEP;
      const dir = e.deltaY < 0 ? 1 : -1;
      const cur = parameterStore.getSnapshot(key);
      commit(cur + dir * step);
    },
    [key, commit],
  );

  // --- Keyboard ------------------------------------------------------------
  const onKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      const fine = e.shiftKey;
      const cur = parameterStore.getSnapshot(key);
      switch (e.key) {
        case "ArrowUp":
        case "ArrowRight":
          e.preventDefault();
          commit(cur + (fine ? KB_STEP_FINE : KB_STEP));
          break;
        case "ArrowDown":
        case "ArrowLeft":
          e.preventDefault();
          commit(cur - (fine ? KB_STEP_FINE : KB_STEP));
          break;
        case "Home":
          e.preventDefault();
          commit(0);
          break;
        case "End":
          e.preventDefault();
          commit(1);
          break;
        default:
          break;
      }
    },
    [key, commit],
  );

  // --- Text edit overlay ---------------------------------------------------
  useEffect(() => {
    if (editing && editInputRef.current) {
      editInputRef.current.focus();
      editInputRef.current.select();
    }
  }, [editing]);

  const commitEdit = useCallback(() => {
    const raw = editInputRef.current?.value ?? editText;
    const parsed = parseFloat(raw);
    if (!Number.isNaN(parsed)) {
      // TODO(Phase 7): wire `getParamValueByString` from the C++ bridge so we
      // can convert a plain string ("−6 dB") to a normalized value. For MVP,
      // treat values in [0,1] as normalized, otherwise pass through as plain
      // (parent will clamp). This covers the common numeric-entry case.
      if (parsed >= 0 && parsed <= 1) {
        commit(parsed);
      } else {
        // Heuristic: assume plain numeric and re-derive a coarse normalized
        // value by linear mapping against the default. Safe fallback only.
        commit(clamp01(parsed));
      }
    }
    setEditing(false);
  }, [editText, commit]);

  const cancelEdit = useCallback(() => {
    setEditing(false);
    setEditText("");
  }, []);

  const onEditKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLInputElement>) => {
      e.stopPropagation();
      if (e.key === "Enter") {
        e.preventDefault();
        commitEdit();
      } else if (e.key === "Escape") {
        e.preventDefault();
        cancelEdit();
      }
    },
    [commitEdit, cancelEdit],
  );

  // --- SVG arc math --------------------------------------------------------
  const valueArcLen = value * ARC_LEN;
  const needleRotation = value * 270 - 135; // v=0 → -135°, v=1 → +135°.

  // Modulation range (base ± modDepth), clamped to [0,1].
  const modLow = param.isModulated ? clamp01(value - param.modDepth) : 0;
  const modHigh = param.isModulated ? clamp01(value + param.modDepth) : 0;
  const modArcStart = modLow * ARC_LEN;
  const modArcLen = (modHigh - modLow) * ARC_LEN;

  return (
    <div
      ref={containerRef}
      className="knob nodrag relative flex flex-col items-center select-none"
      style={{ width: 120 }}
    >
      <div
        role="slider"
        tabIndex={0}
        aria-valuemin={0}
        aria-valuemax={1}
        aria-valuenow={Number(value.toFixed(3))}
        aria-valuetext={plain}
        aria-label={param.title}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onDoubleClick={onDoubleClick}
        onWheel={onWheel}
        onKeyDown={onKeyDown}
        className="knob-touch cursor-ns-resize outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1"
        style={{ touchAction: "none" }}
      >
        <svg
          width="48"
          height="48"
          viewBox="0 0 48 48"
          style={{
            transition: reducedMotion ? "none" : undefined,
          }}
        >
          {/* Modulation range arc (violet, outer) */}
          {param.isModulated && (
            <circle
              cx="24"
              cy="24"
              r="21"
              fill="none"
              stroke={MOD_COLOR}
              strokeWidth="1.5"
              strokeDasharray={`${modArcLen} ${CIRC}`}
              strokeDashoffset={-modArcStart}
              transform="rotate(135 24 24)"
              strokeLinecap="butt"
              opacity="0.85"
            />
          )}

          {/* Background track */}
          <circle
            cx="24"
            cy="24"
            r="20"
            fill="none"
            stroke={TRACK_COLOR}
            strokeWidth="3.5"
            strokeDasharray={`${ARC_LEN} ${CIRC}`}
            transform="rotate(135 24 24)"
            strokeLinecap="butt"
          />

          {/* Value arc */}
          <circle
            cx="24"
            cy="24"
            r="20"
            fill="none"
            stroke={VALUE_COLOR}
            strokeWidth="3.5"
            strokeDasharray={`${valueArcLen} ${CIRC}`}
            transform="rotate(135 24 24)"
            strokeLinecap="butt"
          />

          {/* Inner fill */}
          <circle cx="24" cy="24" r="16" fill="#0f0e12" stroke="rgba(229, 229, 229, 0.1)" strokeWidth="0.5" />

          {/* Needle — transitions only when NOT dragging (external automation updates).
              During pointer drag the transition is disabled for 1:1 tracking.
              Rotation is CSS-only with view-box origin so the pivot stays at the
              knob center (24,24). Mixing SVG transform + fill-box origin made the
              hand appear detached when idle. */}
          <line
            x1="24"
            y1="24"
            x2="24"
            y2="8"
            stroke={NEEDLE_COLOR}
            strokeWidth="1.75"
            strokeLinecap="round"
            className={!isDragging && !reducedMotion ? "te-knob-needle" : undefined}
            style={{
              transform: `rotate(${needleRotation}deg)`,
              transformOrigin: "24px 24px",
              transformBox: "view-box",
            }}
          />

          {/* Center dot */}
          <circle cx="24" cy="24" r="1.5" fill="#ff6600" />
        </svg>
      </div>

      {/* Label */}
      <div className="flex items-center gap-1 mt-0.5 max-w-[120px]">
        {param.isModulated && (
          <span
            className="inline-block w-1 h-1 rounded-none"
            style={{ backgroundColor: MOD_COLOR }}
            aria-hidden
          />
        )}
        <span
          className="param-control-label font-mono text-[13px] lowercase truncate"
          style={{ color: "#b2b2b2", letterSpacing: "0.08em" }}
          title={param.title}
        >
          {label}
        </span>
      </div>

      {/* Value (or text edit overlay) */}
      {editing ? (
        <input
          ref={editInputRef}
          value={editText}
          onChange={(e) => { setEditText(e.target.value); }}
          onKeyDown={onEditKeyDown}
          onBlur={commitEdit}
          className="absolute font-mono text-[13px] text-center bg-[#0e1013] border border-[#ff6600] rounded-none px-1 py-0.5 w-24 outline-none"
          style={{ bottom: -2, left: "50%", transform: "translateX(-50%)", color: "#dfdfdf" }}
          aria-label={`${param.title} value`}
        />
      ) : (
        <span
          className="font-mono text-[13px] truncate max-w-[120px]"
          style={{ color: "#b2b2b2" }}
          title={plain}
        >
          {plain}
        </span>
      )}
    </div>
  );
}
