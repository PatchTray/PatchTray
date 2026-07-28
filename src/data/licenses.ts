import curated from "./licenses.curated.json";

export type LicenseEntry = {
  name: string;
  copyright: string;
  license: string; // short badge label, e.g. "mit license"
  note?: string; // optional extra attribution line
  text?: string; // full license body; omit for proprietary entries
};

/**
 * Packages whose license bodies are byte-identical (modulo copyright lines and
 * whitespace) share one group: every package's copyright notice is preserved in
 * `packages`, and the shared permission text appears once in `text`.
 */
export type LicenseGroup = {
  license: string; // shared badge label, e.g. "isc license"
  text: string; // representative full license body (verbatim from one member)
  packages: Array<{ name: string; copyright: string }>;
};

/**
 * Curated entries for components no tool can detect (C++ SDKs, commercial
 * libraries). npm packages and Rust crates are generated into
 * licenses.generated.ts by `npm run generate:licenses`.
 */
export const THIRD_PARTY_LICENSES: LicenseEntry[] = curated;
