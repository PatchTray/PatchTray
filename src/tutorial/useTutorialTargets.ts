import { useEffect, useRef } from "react";
import { useTutorial } from "./TutorialProvider";
import { getStep } from "./steps";

type Rect = { x: number; y: number; width: number; height: number };

function rectsEqual(a: Rect | null, b: Rect | null): boolean {
  if (a === null && b === null) return true;
  if (!a || !b) return false;
  return a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
}

/**
 * Measure the active step target every animation frame while the tutorial is
 * active. React Flow node drag updates CSS transforms without DOM childList
 * mutations, so event-only remeasure leaves the viewfinder stranded.
 *
 * Equality guards (local refs + reducer) keep idle frames cheap: no dispatch
 * when the rounded rect is unchanged.
 */
export function useTutorialTargets() {
  const { state, dispatch } = useTutorial();
  const { step, status } = state;

  const lastRectRef = useRef<Rect | null>(null);
  const lastMissingRef = useRef(false);

  useEffect(() => {
    lastRectRef.current = null;
    lastMissingRef.current = false;

    if (status !== "active" || step === 0) {
      dispatch({ type: "SET_TARGET_RECT", rect: null });
      dispatch({ type: "SET_TARGET_MISSING", missing: false });
      return;
    }

    const stepInfo = getStep(step);
    if (!stepInfo) {
      dispatch({ type: "SET_TARGET_RECT", rect: null });
      dispatch({ type: "SET_TARGET_MISSING", missing: false });
      return;
    }

    let rafId = 0;
    let alive = true;
    let missStreak = 0;
    const maxMissStreak = 15;

    const publishRect = (next: Rect | null) => {
      if (rectsEqual(lastRectRef.current, next)) return;
      lastRectRef.current = next;
      dispatch({ type: "SET_TARGET_RECT", rect: next });
    };

    const publishMissing = (missing: boolean) => {
      if (lastMissingRef.current === missing) return;
      lastMissingRef.current = missing;
      dispatch({ type: "SET_TARGET_MISSING", missing });
    };

    const measure = () => {
      const element = document.querySelector(stepInfo.selector);
      if (!element) {
        missStreak += 1;
        if (missStreak >= maxMissStreak) {
          publishRect(null);
          publishMissing(true);
        }
        return;
      }

      const rect = element.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) {
        missStreak += 1;
        if (missStreak >= maxMissStreak) {
          publishRect(null);
          publishMissing(true);
        }
        return;
      }

      missStreak = 0;
      publishRect({
        x: Math.round(rect.x - 4),
        y: Math.round(rect.y - 4),
        width: Math.round(rect.width + 8),
        height: Math.round(rect.height + 8),
      });
      publishMissing(false);
    };

    const tick = () => {
      if (!alive) return;
      measure();
      rafId = requestAnimationFrame(tick);
    };

    rafId = requestAnimationFrame(tick);

    return () => {
      alive = false;
      cancelAnimationFrame(rafId);
    };
  }, [step, status, dispatch]);

  return {
    rect: state.targetRect,
    missing: state.targetMissing,
  };
}
