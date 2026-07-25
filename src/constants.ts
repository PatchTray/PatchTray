export const inputChannels = 8;
export const outputChannels = 8;
export const FREE_TIER_VST3_NODE_LIMIT = 4;

export const channelNames = [
  "VM-Insert #1 L (Strip 1 Left)",
  "VM-Insert #1 R (Strip 1 Right)",
  "VM-Insert #2 L (Strip 2 Left)",
  "VM-Insert #2 R (Strip 2 Right)",
  "VM-Insert #3 L (Strip 3 Left)",
  "VM-Insert #3 R (Strip 3 Right)",
  "VM-Insert #4 L (Strip 4 Left)",
  "VM-Insert #4 R (Strip 4 Right)",
];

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
};
