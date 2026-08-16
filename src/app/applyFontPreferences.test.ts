import assert from "node:assert/strict";
import test from "node:test";

import { applyFontPreferences } from "./applyFontPreferences";

test("font preferences set and clear the shared root tokens", () => {
  const properties = new Map<string, string>();
  const attributes = new Map<string, string>();
  const previousDocument = Object.getOwnPropertyDescriptor(globalThis, "document");
  Object.defineProperty(globalThis, "document", {
    configurable: true,
    value: {
      documentElement: {
        style: {
          setProperty: (name: string, value: string) => properties.set(name, value),
          removeProperty: (name: string) => properties.delete(name),
        },
        setAttribute: (name: string, value: string) => attributes.set(name, value),
      },
    },
  });

  try {
    applyFontPreferences({
      font_family_ui: "Geist",
      font_family_mono: "Consolas",
      font_size: "large",
    });
    assert.match(properties.get("--font-sans") ?? "", /^"Geist",/);
    assert.match(properties.get("--font-mono") ?? "", /^"Consolas",/);
    assert.equal(attributes.get("data-font-size"), "large");

    applyFontPreferences(undefined);
    assert.equal(properties.has("--font-sans"), false);
    assert.equal(properties.has("--font-mono"), false);
    assert.equal(attributes.get("data-font-size"), "default");
  } finally {
    if (previousDocument) Object.defineProperty(globalThis, "document", previousDocument);
    else Reflect.deleteProperty(globalThis, "document");
  }
});
