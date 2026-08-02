export const TOUR = {
  configureChannels: "configure-channels",
  portConfigDialog: "port-config-dialog",
  pluginLibrary: "plugin-library",
  canvasDrop: "canvas-drop",
  savePreset: "save-preset",
  tutorialStatus: "tutorial-status",
} as const;

export function queryTour(attr: string): Element | null {
  if (typeof document === "undefined") return null;
  return document.querySelector(`[data-tour="${attr}"]`);
}

export function queryNodeByKind(kind: "input" | "output"): Element | null {
  if (typeof document === "undefined") return null;
  return document.querySelector(`[data-node-kind="${kind}"]`);
}
