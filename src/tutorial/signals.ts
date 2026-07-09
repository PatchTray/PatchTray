export type TutorialStatus = "idle" | "offering" | "active" | "completed" | "skipped";

export type TutorialSignal =
  | { type: "START" } // start step 1
  | { type: "OFFER" } // status-bar offer mode
  | { type: "PORT_SAVED"; nodeRole: "input" | "output"; channelCount: number }
  | { type: "PLUGIN_ADDED"; nodeId: string }
  | { type: "ROUTE_READY"; pluginId: string } // only dispatch when edge-delta armed (bridge responsibility)
  | { type: "PRESET_SAVED" }
  | { type: "FREE_SOFT_COMPLETE" }
  | { type: "SKIP_STEP" }
  | { type: "EXIT" }
  | { type: "REPLAY" }
  | { type: "SET_TARGET_RECT"; rect: DOMRect | { x: number; y: number; width: number; height: number } | null }
  | { type: "SET_TARGET_MISSING"; missing: boolean }
  | { type: "COMPLETE" }; // internal/final if needed
