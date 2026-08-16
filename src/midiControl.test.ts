import { strict as assert } from "node:assert";
import { test } from "node:test";

import type { MidiControlBinding, ParamDescriptor } from "./types";
import {
  collectMidiControlConflicts,
  describeMidiControlPickupWait,
  isDiscreteMidiControlParam,
  midiControlSourcesOverlap,
  parseMidiControlRangeDraft,
  replaceMidiControlBindingAtomic,
} from "./midiControl";

const baseParam: ParamDescriptor = {
  id: 1,
  title: "Mode",
  shortTitle: "Mode",
  units: "",
  defaultValueNormalized: 0,
  currentValueNormalized: 0,
  stepCount: 0,
  unitId: 0,
  unitName: "",
  flags: 1,
  widgetType: "Segmented",
  taper: "Linear",
  discreteOptions: ["A", "B"],
  currentValuePlain: "A",
  isModulated: false,
  modDepth: 0,
  isCurated: true,
  isHydrated: true,
};

function binding(
  id: string,
  channel: number | null,
  target: MidiControlBinding["target"],
): MidiControlBinding {
  return {
    id,
    enabled: true,
    source: { device_identifier: "exact-device-id", protocol: "midi1", device_name: "Controller" },
    match: { channel, message: { kind: "cc", number: 74 } },
    transform: { mode: "absolute", pickup: true, invert: false, min: 0, max: 1, sensitivity: 1 },
    target,
  };
}

test("any-channel overlap and two-sided conflicts replace atomically", () => {
  const sourceConflict = binding("source", 1, { type: "node_param", node_id: "a", param_id: 1 });
  const targetConflict = {
    ...binding("target", 2, { type: "node_action", node_id: "b", action: "mute" }),
    source: { device_identifier: "other-exact-id", protocol: "midi1" as const, device_name: "Other" },
  };
  const proposed = binding("new", null, { type: "node_action", node_id: "b", action: "mute" });

  assert.equal(midiControlSourcesOverlap(sourceConflict, proposed), true);
  const conflicts = collectMidiControlConflicts([sourceConflict, targetConflict], proposed);
  assert.deepEqual(conflicts.map(({ binding: row, reasons }) => [row.id, reasons]), [
    ["source", ["source"]],
    ["target", ["target"]],
  ]);
  assert.deepEqual(replaceMidiControlBindingAtomic([sourceConflict, targetConflict], proposed), [proposed]);
});

test("normalized range drafts allow ordinary editing and reject invalid commits", () => {
  assert.equal(parseMidiControlRangeDraft(".25", "min", 1), 0.25);
  assert.equal(parseMidiControlRangeDraft("0.75", "max", 0.25), 0.75);
  assert.equal(parseMidiControlRangeDraft("", "min", 1), undefined);
  assert.equal(parseMidiControlRangeDraft("500", "max", 0), undefined);
  assert.equal(parseMidiControlRangeDraft("1", "min", 1), undefined);
  assert.equal(parseMidiControlRangeDraft("0", "max", 0), undefined);
});

test("lying-discrete display widgets retain the native step-count target contract", () => {
  assert.equal(isDiscreteMidiControlParam(baseParam), false);
  assert.equal(isDiscreteMidiControlParam({ ...baseParam, stepCount: 1, widgetType: "Knob" }), true);
});

test("pickup wait guidance uses direction and falls back to normalized target", () => {
  assert.equal(
    describeMidiControlPickupWait(
      { binding_id: "grace", pickup_wait_count: 1, controller_norm: 0.8, target_norm: 0.2 },
      "20 ms",
    ),
    "waiting for pickup — turn down toward 20 ms",
  );
  assert.equal(
    describeMidiControlPickupWait(
      { binding_id: "grace", pickup_wait_count: 1, controller_norm: 0.1, target_norm: 0.625 },
    ),
    "waiting for pickup — turn up toward 0.63 normalized",
  );
  assert.equal(describeMidiControlPickupWait({ pickup_wait_count: 0, target_norm: 0.5 }), undefined);
});
