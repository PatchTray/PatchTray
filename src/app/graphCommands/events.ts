/**
 * Browser event surface of the graph command layer.
 *
 * The only DOM coupling the graph command layer has: commands that need the
 * UI to react (rather than mutating graph state) dispatch a window event and
 * let the owning component listen. This module is dependency-free.
 */

/**
 * Dispatched by the "rename-selection" graph command so the plugin-node UI can
 * start an inline label edit on the uniquely selected plugin node. The detail
 * carries the node ID; listeners should type the event as
 * `CustomEvent<GraphRenameSelectedEventDetail>`.
 *
 * ```ts
 * window.addEventListener(GRAPH_RENAME_SELECTED_EVENT, (event) => {
 *   const { nodeId } = (event as CustomEvent<GraphRenameSelectedEventDetail>).detail;
 *   // begin rename for `nodeId`
 * });
 * ```
 */
export const GRAPH_RENAME_SELECTED_EVENT = "patchtray:graph:rename-selected";

/** Payload carried by `GRAPH_RENAME_SELECTED_EVENT` dispatches. */
export interface GraphRenameSelectedEventDetail {
  /** Plugin node whose label should enter rename mode. */
  nodeId: string;
}
