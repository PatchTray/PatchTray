import { useEffect, useRef } from "react";

import { meterStore } from "../../stores/meterStore";

interface MeterProps {
  nodeId: string;
  paramId: number;
  orientation: "vertical" | "horizontal";
  /** Optional accessible label; defaults to "Meter". */
  label?: string;
}

const VERTICAL_W = 8;
const VERTICAL_H = 48;
const HORIZONTAL_W = 80;
const HORIZONTAL_H = 8;

const GRADIENT_VERTICAL = "#00ff66";
const GRADIENT_HORIZONTAL = "#00ff66";

/**
 * Meter widget — subscribes to `meterStore` and writes directly to a ref'd
 * div's `height`/`width` from the store callback. NO React re-render on value
 * updates (mirrors the proven `IOPanel.tsx` 60fps pattern). The engine pushes
 * meter values at ~30Hz via the `engine-event` listener.
 *
 * Tick marks at 25/50/75% are rendered as subtle static overlays.
 */
export function Meter({ nodeId, paramId, orientation, label = "Meter" }: MeterProps) {
  const key = `${nodeId}:${paramId}`;
  const fillRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const unsubscribe = meterStore.subscribe(key, (valueNorm: number, _plain: string) => {
      const el = fillRef.current;
      if (!el) return;
      if (orientation === "vertical") {
        el.style.transform = `scaleY(${valueNorm})`;
      } else {
        el.style.transform = `scaleX(${valueNorm})`;
      }
    });
    return unsubscribe;
  }, [key, orientation]);

  const isVertical = orientation === "vertical";
  const w = isVertical ? VERTICAL_W : HORIZONTAL_W;
  const h = isVertical ? VERTICAL_H : HORIZONTAL_H;
  const gradient = isVertical ? GRADIENT_VERTICAL : GRADIENT_HORIZONTAL;
  const reducedMotion = typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  return (
    <div
      role="meter"
      aria-valuenow={0}
      aria-valuemin={0}
      aria-valuemax={1}
      aria-label={label}
      className="nodrag relative shrink-0 overflow-hidden"
      style={{
        width: w,
        height: h,
        background: "rgba(0,0,0,0.45)",
        border: "1px solid rgba(255,255,255,0.06)",
      }}
    >
      {/* Fill (direct-DOM updated by meterStore) */}
      <div
        ref={fillRef}
        className="absolute"
        style={{
          background: gradient,
          left: 0,
          [isVertical ? "bottom" : "left"]: 0,
          [isVertical ? "width" : "height"]: "100%",
          [isVertical ? "height" : "width"]: "100%",
          transformOrigin: isVertical ? "bottom" : "left",
          transform: isVertical ? "scaleY(0)" : "scaleX(0)",
          transition: reducedMotion ? "none" : "transform 33ms linear",
        }}
      />
      {/* Tick marks at 25/50/75% */}
      {[0.25, 0.5, 0.75].map((t) => (
        <div
          key={t}
          aria-hidden
          className="absolute pointer-events-none"
          style={
            isVertical
              ? { bottom: `${t * 100}%`, left: 0, right: 0, height: 1, background: "rgba(255,255,255,0.08)" }
              : { left: `${t * 100}%`, top: 0, bottom: 0, width: 1, background: "rgba(255,255,255,0.08)" }
          }
        />
      ))}
    </div>
  );
}