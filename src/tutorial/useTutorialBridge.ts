import { useCallback, useEffect, useMemo, useRef, type Dispatch } from "react";
import type { Edge, Node } from "@xyflow/react";
import { isEditableContextTarget } from "../app/graphModel";
import { useTutorial, type TutorialMachineState } from "./TutorialProvider";
import type { TutorialSignal } from "./signals";
import type { TutorialState } from "../types";
import { getGraphSnapshot, useGraphStructureRevision } from "../stores/graphStore";

export interface FlowInteraction {
  /** Mouse button(s) that pan the canvas — [2] = right button (left-drag is the marquee). */
  panOnDrag: boolean | number[];
  /** Left-drag on empty pane draws the marquee selection box. */
  selectionOnDrag: boolean;
  zoomOnScroll: boolean;
  zoomOnPinch: boolean;
  zoomOnDoubleClick: boolean;
}

export interface UseTutorialBridgeOptions {
  /** Persisted tutorial state from settings (read-only here; bridge writes via persistTutorial). */
  tutorialSettings: TutorialState;
  /** Persist a partial or full tutorial patch through the parent settings pipeline. */
  persistTutorial: (patch: Partial<TutorialState>) => void;
  /** Modal/menu open flags — used for Esc priority (dialog-first). */
  portConfigOpen: boolean;
  settingsOpen: boolean;
  contextMenuOpen: boolean;
  setupWizardOpen: boolean;
}

/** Minimal PatchNodeData shape needed for route detection (avoids importing the full type). */
type PatchNodeDataBridge = {
  type?: "input" | "output" | "plugin" | "midi_input";
  [key: string]: unknown;
};

/** Stable signature for an edge list — used to detect edge mutations while armed. */
export function edgeSignature(edges: Edge[]): string {
  return edges
    .map((e) => `${e.source}→${e.target}`)
    .sort()
    .join("|");
}

/**
 * Find a plugin node P with a route from any device input to any device output.
 * Returns the plugin node id, or null if no single plugin satisfies both.
 */
export function findInsertPlugin(
  nodes: Node<PatchNodeDataBridge>[],
  edges: Edge[],
): string | null {
  const pluginIds = new Set(nodes
    .filter((n) => n.data?.type === "plugin")
    .map((n) => n.id));
  if (pluginIds.size === 0) return null;
  const inputIds = new Set(nodes.filter((n) => n.data?.type === "input").map((n) => n.id));
  const outputIds = new Set(nodes.filter((n) => n.data?.type === "output").map((n) => n.id));

  for (const id of pluginIds) {
    const hasInput = edges.some((edge) => inputIds.has(edge.source) && edge.target === id);
    const hasOutput = edges.some((edge) => edge.source === id && outputIds.has(edge.target));
    if (hasInput && hasOutput) return id;
  }
  return null;
}

const DEFAULT_FLOW_INTERACTION: FlowInteraction = {
  panOnDrag: [2],
  selectionOnDrag: true,
  zoomOnScroll: true,
  zoomOnPinch: true,
  zoomOnDoubleClick: true,
};

const LOCKED_FLOW_INTERACTION: FlowInteraction = {
  panOnDrag: false,
  selectionOnDrag: false,
  zoomOnScroll: false,
  zoomOnPinch: false,
  zoomOnDoubleClick: false,
};

export function useTutorialBridge(opts: UseTutorialBridgeOptions) {
  const {
    tutorialSettings,
    persistTutorial,
    portConfigOpen,
    settingsOpen,
    contextMenuOpen,
    setupWizardOpen,
  } = opts;

  const { state, dispatch } = useTutorial();
  const { status, step } = state;
  const structureRevision = useGraphStructureRevision();

  // ─── Persistence on status transitions ───────────────────────────────
  // Avoid double-write on mount: only persist when the machine status/step
  // actually transitions, not on first render.
  const lastPersistedStatus = useRef<TutorialMachineState["status"] | null>(null);
  const lastPersistedStep = useRef<number | null>(null);

  useEffect(() => {
    if (status === "active") {
      // START / REPLAY → reset completion flags, current_step 1
      if (lastPersistedStatus.current !== "active") {
        persistTutorial({
          completed: false,
          skipped: false,
          current_step: 1,
          completed_at: null,
        });
      } else if (lastPersistedStep.current !== step && step >= 1 && step <= 5) {
        // Optional write while active: keep current_step in sync.
        persistTutorial({ current_step: step });
      }
    } else if (status === "skipped") {
      if (lastPersistedStatus.current !== "skipped") {
        persistTutorial({
          skipped: true,
          completed: false,
          current_step: 0,
        });
      }
    } else if (status === "completed") {
      if (lastPersistedStatus.current !== "completed") {
        persistTutorial({
          completed: true,
          completed_at: new Date().toISOString(),
          skipped: false,
          current_step: 0,
        });
      }
    }
    lastPersistedStatus.current = status;
    lastPersistedStep.current = step;
  }, [status, step, persistTutorial]);

  // ─── RouteReady (edge-delta armed) ────────────────────────────────────
  // Snapshot the edge signature when entering step 4. Only evaluate the
  // route predicate when edges change AFTER that snapshot. This prevents
  // auto-advancing on pre-existing graphs that already satisfy the route.
  const stepEnterEdgesRef = useRef<string | null>(null);

  useEffect(() => {
    if (status === "active" && step === 4) {
      // Arm: snapshot edge signature when first entering step 4.
      if (stepEnterEdgesRef.current === null) {
        stepEnterEdgesRef.current = edgeSignature(getGraphSnapshot().edges);
      }
    } else {
      // Disarm whenever we leave step 4.
      stepEnterEdgesRef.current = null;
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [status, step]);

  useEffect(() => {
    if (status !== "active" || step !== 4) return;
    if (stepEnterEdgesRef.current === null) return;
    const { nodes, edges } = getGraphSnapshot();
    const sig = edgeSignature(edges);
    if (sig === stepEnterEdgesRef.current) return; // no mutation yet
    // Edges mutated while armed — evaluate the route predicate.
    const pluginId = findInsertPlugin(nodes, edges);
    if (pluginId) {
      dispatch({ type: "ROUTE_READY", pluginId });
      // Re-arm to the new signature so a second route change won't re-fire.
      stepEnterEdgesRef.current = sig;
    }
  }, [dispatch, status, step, structureRevision]);

  // ─── Esc policy (dialog-first, then exit tutorial) ───────────────────
  useEffect(() => {
    if (status !== "active") return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (isEditableContextTarget(e.target)) return;
      // Dialog-first: if any modal/menu is open, let it handle Esc.
      if (portConfigOpen || settingsOpen || contextMenuOpen || setupWizardOpen) return;
      // Also defer to any AppDialog (role=dialog) currently in the DOM.
      if (document.querySelector('[role="dialog"]')) return;
      e.preventDefault();
      dispatch({ type: "EXIT" });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [status, portConfigOpen, settingsOpen, contextMenuOpen, setupWizardOpen, dispatch]);

  // ─── Pan/zoom lock while tutorial active (steps 1–5) ─────────────────
  const flowInteraction = useMemo<FlowInteraction>(() => {
    if (status === "active" && step >= 1 && step <= 5) {
      return LOCKED_FLOW_INTERACTION;
    }
    return DEFAULT_FLOW_INTERACTION;
  }, [status, step]);

  // ─── Offer on hydrate (no auto-start) ────────────────────────────────
  // Parent signals setup-completed + tutorial not yet completed/skipped by
  // calling offerIfEligible() once after hydration. We never auto-START.
  const offeredRef = useRef(false);
  const offerIfEligible = useCallback(() => {
    if (offeredRef.current) return;
    if (tutorialSettings.completed || tutorialSettings.skipped) return;
    offeredRef.current = true;
    dispatch({ type: "OFFER" });
  }, [tutorialSettings.completed, tutorialSettings.skipped, dispatch]);

  // ─── Signal helpers ──────────────────────────────────────────────────
  const notifyPortSaved = useCallback(
    (nodeRole: "input" | "output", channelCount: number) => {
      dispatch({ type: "PORT_SAVED", nodeRole, channelCount });
    },
    [dispatch],
  );

  const notifyPluginAdded = useCallback(
    (nodeId: string) => {
      dispatch({ type: "PLUGIN_ADDED", nodeId });
    },
    [dispatch],
  );

  const notifyPresetSaved = useCallback(() => {
    dispatch({ type: "PRESET_SAVED" });
  }, [dispatch]);

  const startGuide = useCallback(() => {
    dispatch({ type: "START" });
  }, [dispatch]);

  const exitGuide = useCallback(() => {
    dispatch({ type: "EXIT" });
  }, [dispatch]);

  const replayGuide = useCallback(() => {
    dispatch({ type: "REPLAY" });
  }, [dispatch]);

  return useMemo(
    () => ({
      dispatch: dispatch as Dispatch<TutorialSignal>,
      state,
      flowInteraction,
      notifyPortSaved,
      notifyPluginAdded,
      notifyPresetSaved,
      startGuide,
      exitGuide,
      replayGuide,
      offerIfEligible,
    }),
    [
      dispatch,
      state,
      flowInteraction,
      notifyPortSaved,
      notifyPluginAdded,
      notifyPresetSaved,
      startGuide,
      exitGuide,
      replayGuide,
      offerIfEligible,
    ],
  );
}
