const SKELETON_PENDING_PREFIX = "plugin-params:skeleton-pending:";
const SKELETON_PAINT_PREFIX = "plugin-params:skeleton-paint:";
const SKELETON_MEASURE_PREFIX = "plugin-params:time-to-skeleton:";

function enabled(): boolean {
  return import.meta.env?.DEV === true && typeof performance !== "undefined";
}

/** Begin the optimistic insert-to-first-skeleton-paint measurement. */
export function markPluginParamSkeletonPending(nodeId: string): void {
  if (!enabled() || !nodeId) return;
  const pending = `${SKELETON_PENDING_PREFIX}${nodeId}`;
  const paint = `${SKELETON_PAINT_PREFIX}${nodeId}`;
  const measure = `${SKELETON_MEASURE_PREFIX}${nodeId}`;
  performance.clearMarks(pending);
  performance.clearMarks(paint);
  performance.clearMeasures(measure);
  performance.mark(pending);
}

/** Complete the measurement after React has committed the six stable cells. */
export function markPluginParamSkeletonPaint(nodeId: string): void {
  if (!enabled() || !nodeId) return;
  const pending = `${SKELETON_PENDING_PREFIX}${nodeId}`;
  if (performance.getEntriesByName(pending, "mark").length === 0) return;
  const paint = `${SKELETON_PAINT_PREFIX}${nodeId}`;
  const measure = `${SKELETON_MEASURE_PREFIX}${nodeId}`;
  performance.mark(paint);
  performance.measure(measure, pending, paint);
  performance.clearMarks(pending);
  performance.clearMarks(paint);
}

/** Record synchronous frontend protocol work without changing event payloads. */
export function measurePluginParamWork<T>(
  phase: "snapshot-parse" | "snapshot-apply" | "delta-parse" | "delta-apply",
  work: () => T,
): T {
  if (!enabled()) return work();
  const started = performance.now();
  try {
    return work();
  } finally {
    performance.measure(`plugin-params:${phase}`, {
      start: started,
      duration: performance.now() - started,
    });
  }
}
