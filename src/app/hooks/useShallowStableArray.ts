import { useRef } from "react";

/**
 * Keeps the previous array reference while its elements are unchanged.
 *
 * A node drag replaces the `nodes` array on every pointer move, so anything
 * derived from it with `useMemo` also changes identity ~60 times a second even
 * when the derived contents are identical. Collapsing that back to a stable
 * reference lets downstream memos and effects skip work they do not need.
 *
 * Compares by element identity, so it suits arrays of stable references (node
 * `data` objects, id strings) rather than freshly built object literals.
 */
export function useShallowStableArray<T>(value: readonly T[]): readonly T[] {
  const ref = useRef(value);
  const previous = ref.current;
  if (
    previous !== value &&
    (previous.length !== value.length || previous.some((item, index) => item !== value[index]))
  ) {
    ref.current = value;
  }
  return ref.current;
}
