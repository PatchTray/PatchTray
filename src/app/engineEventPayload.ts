import type { EngineEvent } from "../types";

/**
 * Unwrap a Tauri event payload that may arrive either as the semantic record
 * itself or wrapped in a backend `EngineEvent` envelope whose `message` field
 * carries the JSON text. Returns `undefined` when the envelope cannot be
 * decoded so callers can treat every failure mode as "no payload".
 */
export function unwrapEngineEventPayload<T>(payload: T | EngineEvent): T | undefined {
  if (
    typeof payload === "object" &&
    payload !== null &&
    "kind" in payload &&
    "message" in payload &&
    typeof (payload as EngineEvent).message === "string"
  ) {
    try {
      return JSON.parse((payload as EngineEvent).message) as T;
    } catch {
      return undefined;
    }
  }
  return payload as T;
}
