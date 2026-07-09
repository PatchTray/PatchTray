export const IO_INPUT_ID = "asio-input";
export const IO_OUTPUT_ID = "asio-output";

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

export function queryNodeById(id: string): Element | null {
  if (typeof document === "undefined") return null;
  return (
    document.querySelector(`.react-flow__node[data-id="${id}"]`) ||
    document.querySelector(`[data-id="${id}"]`)
  );
}
