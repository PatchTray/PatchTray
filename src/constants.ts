export const FREE_TIER_VST3_NODE_LIMIT = 4;
export const FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION = 1;
export const FREE_TIER_PRESET_LIMIT = 1;
export const FREE_TIER_IO_UPSELL_MESSAGE =
  "free tier includes 1 device input node and 1 device output node. unlock pro to add additional i/o nodes";

export const FREE_TIER_PRESET_UPSELL_MESSAGE =
  "free tier includes 1 preset slot. unlock pro to save variants alongside the preset you already have";

// Opened in the user's default browser from the license settings tab. Points at
// the marketing site rather than the store checkout so the storefront can move
// without shipping a new build.
export const PATCHTRAY_PRICING_URL = "https://patchtray.io/pricing";

export const eventLabels: Record<number, string> = {
  1: "STATUS",
  2: "ACK",
  3: "TELEMETRY",
  4: "WINDOW",
  5: "ERROR",
  6: "DEVICES",
  7: "DEVICE",
  8: "PLUGIN",
  9: "LATENCY",
  19: "MIDI_CATALOG",
  20: "MIDI_SOURCE",
  21: "MIDI_ACTIVITY",
  22: "PLUGIN_CAPABILITIES",
};
