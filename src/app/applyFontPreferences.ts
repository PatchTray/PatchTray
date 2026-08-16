import type { FontSizeSetting } from "../types";

/**
 * Partial font preferences accepted by {@link applyFontPreferences}. Shaped
 * to accept `AppPreferences` or a sparse subset of it (e.g. a
 * `settings-updated` payload's `preferences`).
 */
export interface FontPreferencesPatch {
  font_family_ui?: string;
  font_family_mono?: string;
  font_size?: FontSizeSetting;
}

const SANS_FALLBACK = `system-ui, -apple-system, "Segoe UI", Roboto, sans-serif`;
const MONO_FALLBACK = `ui-monospace, SFMono-Regular, Menlo, Consolas, monospace`;

/**
 * Apply font preferences to the shared document root. The CSS token contract
 * lives in src/index.css: `--font-sans` / `--font-mono` feed the Tailwind v4
 * `@theme` font tokens, and `[data-font-size="small" | "large"]` attribute
 * selectors override the text size tokens. All three Tauri windows load the
 * same bundle, so this runs at bootstrap (main.tsx) and on every
 * `settings-updated` event — never inside App.tsx's component tree.
 */
export function applyFontPreferences(prefs: FontPreferencesPatch | undefined): void {
  const root = document.documentElement;
  const ui = (prefs?.font_family_ui ?? "").trim();
  const mono = (prefs?.font_family_mono ?? "").trim();
  if (ui) root.style.setProperty("--font-sans", `"${ui}", ${SANS_FALLBACK}`);
  else root.style.removeProperty("--font-sans");
  if (mono) root.style.setProperty("--font-mono", `"${mono}", ${MONO_FALLBACK}`);
  else root.style.removeProperty("--font-mono");
  const size = prefs?.font_size ?? "default";
  root.setAttribute("data-font-size", size === "small" || size === "large" ? size : "default");
}
