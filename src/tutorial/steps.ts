export interface Step {
  stepNumber: number;
  title: string;
  body: string;
  bodyFree?: string;
  selector: string;
  /**
   * Canvas nodes the viewport must frame when this step becomes active.
   * Pan and zoom are locked while the guide runs, so a target parked off-screen
   * is unreachable — the step has to bring the camera to it.
   *
   * "io"  — the asio input + output pair
   * "all" — every node, including plugins placed during the guide
   */
  frame?: "io" | "all";
}

export const TOTAL_STEPS = 5;

const steps: Record<number, Step> = {
  1: {
    stepNumber: 1,
    title: "step 01/05 · configure input",
    body: "right-click the 'asio input' node, select 'configure channels', and check at least one physical input.",
    selector: '[data-id="asio-input"]',
    // Frame both io nodes up front so step 02 needs no second camera move.
    frame: "io",
  },
  2: {
    stepNumber: 2,
    title: "step 02/05 · configure output",
    body: "right-click the 'asio output' node, select 'configure channels', and map your monitoring outputs.",
    selector: '[data-id="asio-output"]',
    // Idempotent after step 01's fit — re-frames only if a node moved.
    frame: "io",
  },
  3: {
    stepNumber: 3,
    title: "step 03/05 · instantiate plugin",
    body: "drag a plugin from the library onto the grid (or click it to place).",
    selector: '[data-tour="plugin-library"]',
  },
  4: {
    stepNumber: 4,
    title: "step 04/05 · route signal path",
    body: "connect 'asio input' out → plugin in, then plugin out → 'asio output' in.",
    selector: '[data-tour="canvas-drop"]',
    // Both io nodes and the new plugin must be reachable to drag the cables.
    frame: "all",
  },
  5: {
    stepNumber: 5,
    title: "step 05/05 · save configuration",
    body: "click [ save ] and name this routing layout.",
    /** Free tier: one preset slot (overwrite later; pro unlocks unlimited). */
    bodyFree:
      "click [ save ] and name this routing layout. // free includes 1 preset — upgrade for unlimited.",
    selector: '[data-tour="save-preset"]',
  },
};

export function getStep(n: number): Step | undefined {
  return steps[n];
}
