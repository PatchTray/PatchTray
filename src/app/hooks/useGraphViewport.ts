import { useEffect, useRef, type RefObject } from "react";
import type { Edge, Node, ReactFlowInstance } from "@xyflow/react";
import type { PatchNodeData } from "../../types";
import { getStep } from "../../tutorial/steps";
import type { TutorialStatus } from "../../tutorial/signals";
import { getGraphNodes, useGraphStructureRevision } from "../../stores/graphStore";

type UseGraphViewportOptions = {
  flowContainerRef: RefObject<HTMLElement | null>;
  reactFlowInstance: ReactFlowInstance<Node<PatchNodeData>, Edge> | null;
  windowRevealed: boolean;
  presetLoadedEpoch: number;
  tutorialStatus: TutorialStatus;
  tutorialStep: number;
};

/** Coordinates initial, restored-preset, and tutorial-owned graph framing. */
export function useGraphViewport({
  flowContainerRef,
  reactFlowInstance,
  windowRevealed,
  presetLoadedEpoch,
  tutorialStatus,
  tutorialStep,
}: UseGraphViewportOptions) {
  const userMovedCamera = useRef(false);
  const tutorialOwnsCamera = useRef(false);
  const structureRevision = useGraphStructureRevision();

  useEffect(() => {
    tutorialOwnsCamera.current = tutorialStatus === "active";
  }, [tutorialStatus]);

  useEffect(() => {
    const container = flowContainerRef.current;
    if (!windowRevealed || !reactFlowInstance || !container) return;

    let frameId = 0;
    const refit = () => {
      cancelAnimationFrame(frameId);
      frameId = requestAnimationFrame(() => {
        if (userMovedCamera.current || tutorialOwnsCamera.current) return;
        const { width, height } = container.getBoundingClientRect();
        if (width < 1 || height < 1) return;
        const flowNodes = reactFlowInstance.getNodes();
        if (flowNodes.length === 0) return;
        if (flowNodes.some((node) => !node.measured?.width || !node.measured?.height)) return;
        void reactFlowInstance.fitView({ padding: 0.2, maxZoom: 1, duration: 0 });
      });
    };

    refit();
    const observer = new ResizeObserver(refit);
    observer.observe(container);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frameId);
    };
  }, [flowContainerRef, reactFlowInstance, windowRevealed]);

  useEffect(() => {
    if (presetLoadedEpoch === 0 || !windowRevealed || !reactFlowInstance) return;

    let frameId = 0;
    let attempts = 0;
    const fitWhenMeasured = () => {
      if (tutorialOwnsCamera.current) return;
      const rect = flowContainerRef.current?.getBoundingClientRect();
      const flowNodes = reactFlowInstance.getNodes();
      const paneReady = Boolean(rect && rect.width >= 1 && rect.height >= 1);
      const nodesReady = flowNodes.length > 0
        && flowNodes.every((node) => node.measured?.width && node.measured?.height);

      if (paneReady && nodesReady) {
        void reactFlowInstance.fitView({ padding: 0.2, maxZoom: 1, duration: 200 });
        return;
      }
      attempts += 1;
      if (attempts >= 60) return;
      frameId = requestAnimationFrame(fitWhenMeasured);
    };
    frameId = requestAnimationFrame(fitWhenMeasured);
    return () => { cancelAnimationFrame(frameId); };
  }, [flowContainerRef, presetLoadedEpoch, reactFlowInstance, windowRevealed]);

  useEffect(() => {
    if (tutorialStatus !== "active" || !reactFlowInstance) return;
    const frame = getStep(tutorialStep)?.frame;
    if (!frame) return;
    const frameNodes = frame === "io"
      ? getGraphNodes()
          .filter((node) => node.data.type === "input" || node.data.type === "output")
          .map((node) => ({ id: node.id }))
      : undefined;

    const frameId = requestAnimationFrame(() => {
      void reactFlowInstance.fitView({
        nodes: frameNodes,
        padding: 0.25,
        maxZoom: 1.2,
        duration: 240,
      });
    });
    return () => { cancelAnimationFrame(frameId); };
  }, [reactFlowInstance, structureRevision, tutorialStatus, tutorialStep]);

  return userMovedCamera;
}
