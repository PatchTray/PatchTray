import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  checkLauncherNotices,
  filterBlocksToProductionClosure,
  formatNoticeBlocks,
  generateLauncherProductionNotices,
  generateRustNotices,
  getCargoAboutArgs,
  getProductionDependencyClosure,
  getProductionMetadataArgs,
  getProductionTreeArgs,
  getRustWorkspaces,
  mergeRustNotices,
  parseCargoAboutOutput,
  parseCargoTreeOutput,
  writeNotices,
} from "./generate-licenses.mjs";

function writeFixture(root, relativePath, content) {
  const filePath = path.join(root, relativePath);
  mkdirSync(path.dirname(filePath), { recursive: true });
  writeFileSync(filePath, content);
}

test("Voice credits retain the pinned RNNoise copyright and terms in the dialog and text notices", () => {
  const curated = JSON.parse(readFileSync(new URL("../../src/data/licenses.curated.json", import.meta.url), "utf8"));
  const copying = readFileSync(new URL("../../packaging/rune/notices/upstream/rnnoise/COPYING", import.meta.url), "utf8")
    .replace(/\r\n/g, "\n").trimEnd();
  const entries = curated.filter((entry) => entry.name.includes("RNNoise"));
  assert.equal(entries.length, 1);
  const [voice] = entries;
  assert.equal(voice.license, "BSD-3-Clause");
  assert.match(voice.note, /RNNoise library and Little model weights/);
  assert.equal([voice.copyright, voice.text].join("\n\n"), copying);

  const root = mkdtempSync(path.join(os.tmpdir(), "voice-notices-"));
  try {
    const output = path.join(root, "THIRD_PARTY_NOTICES.txt");
    writeNotices(output, curated, [], "");
    const notices = readFileSync(output, "utf8");
    for (const value of [voice.name, voice.copyright, voice.license, voice.note, voice.text]) {
      assert.ok(notices.includes(value));
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("parseCargoAboutOutput accurately parses cargo-about output blocks", () => {
  const sample = `================================================================================
Apache License 2.0 (Apache-2.0)
================================================================================

Used by:
  - target-lexicon 0.12.16

                                 Apache License
                           Version 2.0, January 2004

================================================================================
MIT License (MIT)
================================================================================

Used by:
  - serde 1.0.218
  - syn 2.0.98

Permission is hereby granted, free of charge...
`;

  const blocks = parseCargoAboutOutput(sample);
  assert.equal(blocks.length, 2);

  assert.equal(blocks[0].header, "Apache License 2.0 (Apache-2.0)");
  assert.deepEqual(blocks[0].crates, ["target-lexicon 0.12.16"]);
  assert.match(blocks[0].text, /Apache License/);

  assert.equal(blocks[1].header, "MIT License (MIT)");
  assert.deepEqual(blocks[1].crates, ["serde 1.0.218", "syn 2.0.98"]);
  assert.match(blocks[1].text, /Permission is hereby granted/);
});

test("parseCargoAboutOutput preserves decorative license separators", () => {
  const sample = `${"=".repeat(80)}
MIT License (MIT)
${"=".repeat(80)}

Used by:
  - libloading 0.8.8

The libloading library
======================

Permission is hereby granted.
`;

  const blocks = parseCargoAboutOutput(sample);
  assert.equal(blocks.length, 1);
  assert.match(blocks[0].text, /======================/);
});

test("parseCargoAboutOutput fails closed on empty, whitespace, malformed, or partially parsed input", () => {
  // Empty or whitespace
  assert.throws(() => parseCargoAboutOutput(""), /contains no license blocks/);
  assert.throws(() => parseCargoAboutOutput("   \n\n  \t  "), /contains no license blocks/);
  assert.throws(() => parseCargoAboutOutput(null), /contains no license blocks/);

  const validBlock = `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - serde 1.0.228

Permission text here.
`;

  // Missing dividers
  assert.throws(() => parseCargoAboutOutput("No dividers at all"), /contains no license block dividers/);

  // Unparsed prefix before first block
  assert.throws(
    () => parseCargoAboutOutput(`random unparsed prefix text\n${validBlock}`),
    /Unparsed prefix in cargo-about output/,
  );

  // Malformed separator (79 characters instead of 80)
  const malformedSep = `===============================================================================
MIT License (MIT)
===============================================================================

Used by:
  - serde 1.0.228

Permission text.
`;
  assert.throws(() => parseCargoAboutOutput(malformedSep), /contains no license block dividers/);

  // Malformed separator or unparsed block between valid blocks
  const blockWithGap = `${validBlock}\n--------------------------------------------------------------------------------\nMalformed Separator Block\n--------------------------------------------------------------------------------\n\nUsed by:\n  - other 1.0.0\n\nOther text.\n`;
  assert.throws(
    () => parseCargoAboutOutput(blockWithGap),
    /Malformed separator or unparsed content between blocks/,
  );

  // Unparsed trailing malformed content / truncated block
  const blockWithSuffix = `${validBlock}\n================================================================================\nTruncated Block without Used by\n`;
  assert.throws(
    () => parseCargoAboutOutput(blockWithSuffix),
    /Malformed separator or unparsed content between blocks|Unparsed trailing content/,
  );

  // Block missing crates in Used by
  const blockNoCrates = `================================================================================
MIT License (MIT)
================================================================================

Used by:

Permission text.
`;
  assert.throws(
    () => parseCargoAboutOutput(blockNoCrates),
    /has no crates listed in "Used by"|contains zero valid license blocks/,
  );

  // Block with empty text
  const blockEmptyText = `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - serde 1.0.228

`;
  assert.throws(() => parseCargoAboutOutput(blockEmptyText), /has empty license text/);
});

test("parseCargoTreeOutput accurately parses, handles annotations and deduplicates entries", () => {
  const treeSample = `
patchtray-installer v1.0.0 (D:\\repo\\crates\\patchtray-installer)
patchtray-installer-core v0.1.0 (D:\\repo\\crates\\patchtray-installer-core)
serde v1.0.228
serde_derive v1.0.228 (proc-macro)
proc-macro2 v1.0.107
unicode-ident v1.0.24
quote v1.0.47
proc-macro2 v1.0.107 (*)
displaydoc v0.2.7 (proc-macro) (*)
windows-sys v0.59.0
windows-targets v0.52.6
windows_x86_64_msvc v0.52.6
`;

  const parsed = parseCargoTreeOutput(treeSample);
  assert.equal(parsed.length, 11); // proc-macro2 deduplicated
  assert.deepEqual(parsed.map((p) => p.key), [
    "patchtray-installer 1.0.0",
    "patchtray-installer-core 0.1.0",
    "serde 1.0.228",
    "serde_derive 1.0.228",
    "proc-macro2 1.0.107",
    "unicode-ident 1.0.24",
    "quote 1.0.47",
    "displaydoc 0.2.7",
    "windows-sys 0.59.0",
    "windows-targets 0.52.6",
    "windows_x86_64_msvc 0.52.6",
  ]);
});

test("parseCargoTreeOutput fails closed on empty, whitespace, and malformed tree output", () => {
  assert.throws(() => parseCargoTreeOutput(""), /cargo tree output contains no packages or is empty/);
  assert.throws(() => parseCargoTreeOutput("   \n\t  \n"), /cargo tree output contains no packages or is empty/);
  assert.throws(() => parseCargoTreeOutput(null), /cargo tree output contains no packages or is empty/);
  assert.throws(() => parseCargoTreeOutput("malformed line without version"), /Malformed cargo tree line/);
  assert.throws(() => parseCargoTreeOutput("pkg 1.0.0"), /Malformed cargo tree line/); // missing 'v' prefix
  assert.throws(() => parseCargoTreeOutput("pkg v!invalid-version"), /Malformed cargo tree line/);
});

test("getProductionDependencyClosure correctly extracts runtime dependencies and excludes harness & build dependencies", () => {
  const mockMetadata = {
    packages: [
      { id: "pkg-root", name: "patchtray-installer", version: "1.0.0" },
      { id: "pkg-core", name: "patchtray-installer-core", version: "0.1.0" },
      { id: "pkg-codegen", name: "patchtray-installer-codegen", version: "0.1.0" },
      { id: "pkg-proto-harness", name: "patchtray-installer-protocol-harness", version: "0.1.0" },
      { id: "pkg-proc-harness", name: "patchtray-installer-process-harness", version: "0.1.0" },
      { id: "pkg-serde", name: "serde", version: "1.0.228" },
      { id: "pkg-serde-json", name: "serde_json", version: "1.0.150" },
      { id: "pkg-itoa", name: "itoa", version: "1.0.18" },
      { id: "pkg-sha2", name: "sha2", version: "0.10.9" },
      { id: "pkg-base64", name: "base64", version: "0.22.1" },
    ],
    workspace_members: [
      "pkg-root",
      "pkg-core",
      "pkg-codegen",
      "pkg-proto-harness",
      "pkg-proc-harness",
    ],
    resolve: {
      nodes: [
        {
          id: "pkg-root",
          deps: [
            { name: "patchtray_installer_core", pkg: "pkg-core", dep_kinds: [{ kind: null }] },
            { name: "patchtray_installer_codegen", pkg: "pkg-codegen", dep_kinds: [{ kind: "build" }] },
          ],
        },
      ],
    },
  };

  const mockTreeOutput = `
patchtray-installer v1.0.0
patchtray-installer-core v0.1.0
serde v1.0.228
serde_json v1.0.150
itoa v1.0.18
`;

  const closure = getProductionDependencyClosure("unused", "patchtray-installer", {
    metadata: mockMetadata,
    treeOutput: mockTreeOutput,
  });

  // Must include runtime third-party dependencies
  assert.ok(closure.crateKeys.has("serde 1.0.228"));
  assert.ok(closure.crateKeys.has("serde_json 1.0.150"));
  assert.ok(closure.crateKeys.has("itoa 1.0.18"));

  // Must NOT include build-only dependencies (sha2, base64)
  assert.equal(closure.crateKeys.has("sha2 0.10.9"), false);
  assert.equal(closure.crateKeys.has("base64 0.22.1"), false);

  // Must NOT include workspace member crates in crateKeys
  assert.equal(closure.crateKeys.has("patchtray-installer 1.0.0"), false);
  assert.equal(closure.crateKeys.has("patchtray-installer-core 0.1.0"), false);
  assert.equal(closure.crateKeys.has("patchtray-installer-codegen 0.1.0"), false);
  assert.equal(closure.crateKeys.has("patchtray-installer-protocol-harness 0.1.0"), false);
});

test("getProductionDependencyClosure regression: excludes harness feature-unified crates and keeps selected proc-macros", () => {
  const mockMetadata = {
    packages: [
      { id: "pkg-root", name: "patchtray-installer", version: "1.0.0" },
      { id: "pkg-core", name: "patchtray-installer-core", version: "0.1.0" },
      { id: "pkg-time", name: "time", version: "0.3.37" },
      { id: "pkg-time-macros", name: "time-macros", version: "0.2.19" },
      { id: "pkg-serde-derive", name: "serde_derive", version: "1.0.228" },
      { id: "pkg-harness", name: "patchtray-installer-protocol-harness", version: "0.1.0" },
    ],
    workspace_members: [
      "pkg-root",
      "pkg-core",
      "pkg-harness",
    ],
    resolve: {
      nodes: [
        {
          id: "pkg-root",
          deps: [{ name: "patchtray_installer_core", pkg: "pkg-core", dep_kinds: [{ kind: null }] }],
        },
        {
          id: "pkg-core",
          deps: [
            { name: "time", pkg: "pkg-time", dep_kinds: [{ kind: null }] },
            { name: "serde_derive", pkg: "pkg-serde-derive", dep_kinds: [{ kind: null }] },
          ],
        },
        // Metadata resolve has unified time -> time-macros edge due to harness feature activation
        {
          id: "pkg-time",
          deps: [{ name: "time_macros", pkg: "pkg-time-macros", dep_kinds: [{ kind: null }] }],
        },
        { id: "pkg-time-macros", deps: [] },
        { id: "pkg-serde-derive", deps: [] },
      ],
    },
  };

  // Selected cargo tree for patchtray-installer on windows target:
  // time does NOT include time-macros, but proc-macro serde_derive IS included
  const mockTreeOutput = `
patchtray-installer v1.0.0
patchtray-installer-core v0.1.0
time v0.3.37
serde_derive v1.0.228 (proc-macro)
`;

  const closure = getProductionDependencyClosure("unused", "patchtray-installer", {
    metadata: mockMetadata,
    treeOutput: mockTreeOutput,
  });

  assert.ok(closure.crateKeys.has("time 0.3.37"));
  assert.ok(closure.crateKeys.has("serde_derive 1.0.228"));
  assert.equal(closure.crateKeys.has("time-macros 0.2.19"), false, "time-macros must be excluded from closure");
});

test("getProductionDependencyClosure fails closed on missing root, unknown package, ambiguous package, or command failure", () => {
  const validMetadata = {
    packages: [
      { id: "pkg-root", name: "patchtray-installer", version: "1.0.0" },
      { id: "pkg-dep", name: "dep-crate", version: "1.0.0" },
    ],
    workspace_members: ["pkg-root"],
    resolve: { nodes: [] },
  };

  // 1. Missing root in metadata
  assert.throws(
    () =>
      getProductionDependencyClosure("unused", "missing-root", {
        metadata: validMetadata,
        treeOutput: "missing-root v1.0.0\n",
      }),
    /Root package "missing-root" not found in cargo metadata/,
  );

  // 2. Missing root in tree output
  assert.throws(
    () =>
      getProductionDependencyClosure("unused", "patchtray-installer", {
        metadata: validMetadata,
        treeOutput: "other-root v1.0.0\n",
      }),
    /Root package "patchtray-installer" not found in cargo tree output/,
  );

  // 3. Unknown package spec in tree output (not found in metadata)
  assert.throws(
    () =>
      getProductionDependencyClosure("unused", "patchtray-installer", {
        metadata: validMetadata,
        treeOutput: "patchtray-installer v1.0.0\nunknown-crate v2.0.0\n",
      }),
    /Package from cargo tree not found in cargo metadata: "unknown-crate 2.0.0"/,
  );

  // 4. Ambiguous name-version mapping in metadata (two different package IDs with same name+version)
  const ambiguousMetadata = {
    packages: [
      { id: "pkg-root", name: "patchtray-installer", version: "1.0.0" },
      { id: "pkg-dup-1", name: "dup-crate", version: "1.0.0" },
      { id: "pkg-dup-2", name: "dup-crate", version: "1.0.0" },
    ],
    workspace_members: ["pkg-root"],
    resolve: { nodes: [] },
  };
  assert.throws(
    () =>
      getProductionDependencyClosure("unused", "patchtray-installer", {
        metadata: ambiguousMetadata,
        treeOutput: "patchtray-installer v1.0.0\ndup-crate v1.0.0\n",
      }),
    /Ambiguous package name-version mapping in cargo metadata for "dup-crate 1.0.0"/,
  );

  // 5. Tree runner failure / throw
  assert.throws(
    () =>
      getProductionDependencyClosure("unused", "patchtray-installer", {
        metadata: validMetadata,
        treeRunner: () => {
          throw new Error("Simulated cargo tree failure");
        },
      }),
    /Simulated cargo tree failure/,
  );
});

test("getProductionMetadataArgs, getProductionTreeArgs, and getCargoAboutArgs construct exact locked and target-filtered arguments", () => {
  const metaArgs = getProductionMetadataArgs("installer/launcher");
  assert.deepEqual(metaArgs, [
    "metadata",
    "--manifest-path",
    path.join("installer/launcher", "Cargo.toml"),
    "--locked",
    "--filter-platform",
    "x86_64-pc-windows-msvc",
    "--format-version",
    "1",
  ]);

  const customMetaArgs = getProductionMetadataArgs("installer/launcher", {
    targetPlatform: "aarch64-pc-windows-msvc",
  });
  assert.ok(customMetaArgs.includes("aarch64-pc-windows-msvc"));

  const treeArgs = getProductionTreeArgs("installer/launcher", "patchtray-installer");
  assert.deepEqual(treeArgs, [
    "tree",
    "--manifest-path",
    path.join("installer/launcher", "Cargo.toml"),
    "-p",
    "patchtray-installer",
    "--target",
    "x86_64-pc-windows-msvc",
    "--edges",
    "normal",
    "--prefix",
    "none",
    "--format",
    "{p}",
    "--locked",
  ]);

  const customTreeArgs = getProductionTreeArgs("installer/launcher", "custom-pkg", {
    targetPlatform: "aarch64-pc-windows-msvc",
  });
  assert.deepEqual(customTreeArgs, [
    "tree",
    "--manifest-path",
    path.join("installer/launcher", "Cargo.toml"),
    "-p",
    "custom-pkg",
    "--target",
    "aarch64-pc-windows-msvc",
    "--edges",
    "normal",
    "--prefix",
    "none",
    "--format",
    "{p}",
    "--locked",
  ]);

  const aboutArgs = getCargoAboutArgs("about.hbs", "out.txt");
  assert.deepEqual(aboutArgs, [
    "about",
    "generate",
    "about.hbs",
    "-o",
    "out.txt",
    "--target",
    "x86_64-pc-windows-msvc",
    "--locked",
  ]);

  const customAboutArgs = getCargoAboutArgs("about.hbs", "out.txt", {
    targetPlatform: "x86_64-unknown-linux-gnu",
  });
  assert.ok(customAboutArgs.includes("x86_64-unknown-linux-gnu"));
});

test("filterBlocksToProductionClosure matches exact name-version keys and isolates same-name different-version crates", () => {
  const blocks = [
    {
      header: "MIT License (MIT)",
      crates: ["serde 1.0.228", "serde 2.0.0", "sha2 0.10.9", "itoa 1.0.18"],
      text: "MIT text...",
    },
    {
      header: "Apache License 2.0 (Apache-2.0)",
      crates: ["sha2 0.10.9", "base64 0.22.1"],
      text: "Apache text...",
    },
  ];

  // Exact closure has serde 1.0.228 and itoa 1.0.18, but NOT serde 2.0.0
  const prodCrates = new Set(["serde 1.0.228", "itoa 1.0.18"]);

  const filtered = filterBlocksToProductionClosure(blocks, prodCrates);

  // Block 1 should keep serde 1.0.228 and itoa 1.0.18, drop serde 2.0.0 and sha2 0.10.9
  assert.equal(filtered.length, 1);
  assert.equal(filtered[0].header, "MIT License (MIT)");
  assert.deepEqual(filtered[0].crates, ["serde 1.0.228", "itoa 1.0.18"]);

  // Block 2 should be dropped completely because all crates were non-production
});

test("generateLauncherProductionNotices enforces exact production closure and fails on missing production crate notices", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-missing-pkg-test-"));
  try {
    writeFixture(root, "installer/launcher/Cargo.toml", '[workspace]\n');
    writeFixture(root, "installer/launcher/about.hbs", "hbs-launcher");
    writeFixture(root, "installer/src/Resources/Geist-LICENSE.txt", "Font license text\n");

    const mockMetadata = {
      packages: [
        { id: "pkg-root", name: "patchtray-installer", version: "1.0.0" },
        { id: "pkg-core", name: "patchtray-installer-core", version: "0.1.0" },
        { id: "pkg-serde", name: "serde", version: "1.0.228" },
        { id: "pkg-json", name: "serde_json", version: "1.0.150" },
      ],
      workspace_members: ["pkg-root", "pkg-core"],
      resolve: {
        nodes: [
          {
            id: "pkg-root",
            deps: [{ name: "patchtray_installer_core", pkg: "pkg-core", dep_kinds: [{ kind: null }] }],
          },
          {
            id: "pkg-core",
            deps: [
              { name: "serde", pkg: "pkg-serde", dep_kinds: [{ kind: null }] },
              { name: "serde_json", pkg: "pkg-json", dep_kinds: [{ kind: null }] },
            ],
          },
          { id: "pkg-serde", deps: [] },
          { id: "pkg-json", deps: [] },
        ],
      },
    };

    const mockTreeOutput = `
patchtray-installer v1.0.0
patchtray-installer-core v0.1.0
serde v1.0.228
serde_json v1.0.150
`;

    // Runner only produces notice for serde 1.0.228, missing serde_json 1.0.150
    const mockRunnerMissingNotice = () => `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - serde 1.0.228

MIT text
`;

    assert.throws(
      () =>
        generateLauncherProductionNotices(root, {
          metadata: mockMetadata,
          treeOutput: mockTreeOutput,
          runner: mockRunnerMissingNotice,
        }),
      /Production package "serde_json 1.0.150" is missing from generated third-party notice blocks/,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("checkLauncherNotices validates matching resources and throws on stale/missing resources", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-check-test-"));
  try {
    writeFixture(root, "installer/launcher/Cargo.toml", '[workspace]\n');
    writeFixture(root, "installer/launcher/about.hbs", "hbs-launcher");
    writeFixture(root, "installer/src/Resources/Geist-LICENSE.txt", "Font license text\n");

    const mockMetadata = {
      packages: [
        { id: "pkg-root", name: "patchtray-installer", version: "1.0.0" },
        { id: "pkg-core", name: "patchtray-installer-core", version: "0.1.0" },
        { id: "pkg-serde", name: "serde", version: "1.0.228" },
      ],
      workspace_members: ["pkg-root", "pkg-core"],
      resolve: {
        nodes: [
          {
            id: "pkg-root",
            deps: [{ name: "patchtray_installer_core", pkg: "pkg-core", dep_kinds: [{ kind: null }] }],
          },
          {
            id: "pkg-core",
            deps: [{ name: "serde", pkg: "pkg-serde", dep_kinds: [{ kind: null }] }],
          },
          {
            id: "pkg-serde",
            deps: [],
          },
        ],
      },
    };

    const mockTreeOutput = `
patchtray-installer v1.0.0
patchtray-installer-core v0.1.0
serde v1.0.228
`;

    const mockRunner = () => `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - serde 1.0.228

MIT License text body
`;

    // 1. Missing resource file throws
    assert.throws(
      () =>
        checkLauncherNotices(root, {
          metadata: mockMetadata,
          treeOutput: mockTreeOutput,
          runner: mockRunner,
        }),
      /Launcher notice resource not found/,
    );

    // 2. Stale resource file throws
    writeFixture(
      root,
      "installer/launcher/resources/THIRD_PARTY_NOTICES.txt",
      "Stale outdated notice text\n",
    );
    assert.throws(
      () =>
        checkLauncherNotices(root, {
          metadata: mockMetadata,
          treeOutput: mockTreeOutput,
          runner: mockRunner,
        }),
      /is stale or differs from generated production notices/,
    );

    // 3. Matching resource succeeds
    const expectedNotices = generateLauncherProductionNotices(root, {
      metadata: mockMetadata,
      treeOutput: mockTreeOutput,
      runner: mockRunner,
    });
    writeFixture(
      root,
      "installer/launcher/resources/THIRD_PARTY_NOTICES.txt",
      expectedNotices,
    );

    const result = checkLauncherNotices(root, {
      metadata: mockMetadata,
      treeOutput: mockTreeOutput,
      runner: mockRunner,
    });
    assert.equal(result.ok, true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("mergeRustNotices merges two workspaces, deduplicates identical crates, and orders deterministically", () => {
  const outputTauri = `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - serde 1.0.218
  - syn 2.0.98

Permission is hereby granted, free of charge...
`;

  const outputLauncher = `================================================================================
Apache License 2.0 (Apache-2.0)
================================================================================

Used by:
  - windows-sys 0.59.0

Apache License 2.0 terms...

================================================================================
MIT License (MIT)
================================================================================

Used by:
  - serde 1.0.218
  - winapi 0.3.9

Permission is hereby granted, free of charge...
`;

  const merged = mergeRustNotices([outputTauri, outputLauncher]);

  // Order must be deterministic: Apache License 2.0 before MIT License
  const apachePos = merged.indexOf("Apache License 2.0 (Apache-2.0)");
  const mitPos = merged.indexOf("MIT License (MIT)");
  assert.ok(apachePos !== -1 && mitPos !== -1);
  assert.ok(apachePos < mitPos, "Apache license block appears before MIT license block");

  // MIT block must merge crate lists and deduplicate serde 1.0.218
  const parsed = parseCargoAboutOutput(merged);
  const mitBlock = parsed.find((b) => b.header === "MIT License (MIT)");
  assert.ok(mitBlock, "MIT block present in merged result");
  assert.deepEqual(mitBlock.crates, ["serde 1.0.218", "syn 2.0.98", "winapi 0.3.9"]);

  // Invocation order invariance test (same output regardless of input array order)
  const mergedReversed = mergeRustNotices([outputLauncher, outputTauri]);
  assert.equal(merged, mergedReversed, "merge output is invariant to workspace order");
});

test("mergeRustNotices preserves distinct entries when identical license header has different text", () => {
  const output1 = `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - crate-a 1.0.0

Copyright (c) 2024 Author A
Permission is hereby granted...
`;

  const output2 = `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - crate-b 1.0.0

Copyright (c) 2025 Author B
Permission is hereby granted...
`;

  const merged = mergeRustNotices([output1, output2]);
  const parsed = parseCargoAboutOutput(merged);
  assert.equal(parsed.length, 2, "keeps two distinct MIT blocks with differing texts");
});

test("getRustWorkspaces discovers workspaces and handles transitional checkouts", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-ws-test-"));
  try {
    // 1. Neither workspace exists
    assert.deepEqual(getRustWorkspaces(root), []);

    // 2. Only src-tauri exists
    writeFixture(root, "src-tauri/Cargo.toml", '[package]\nname = "patchtray"\n');
    writeFixture(root, "src-tauri/about.hbs", "{{#each licenses}}{{/each}}");
    const ws1 = getRustWorkspaces(root);
    assert.equal(ws1.length, 1);
    assert.equal(ws1[0].name, "src-tauri");

    // 3. Both src-tauri and installer/launcher exist
    writeFixture(root, "installer/launcher/Cargo.toml", '[workspace]\n');
    writeFixture(root, "installer/launcher/about.hbs", "{{#each licenses}}{{/each}}");
    const ws2 = getRustWorkspaces(root);
    assert.equal(ws2.length, 2);
    assert.equal(ws2[0].name, "src-tauri");
    assert.equal(ws2[1].name, "installer/launcher");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("generateRustNotices invokes runner for both workspaces and merges results", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-gen-test-"));
  try {
    writeFixture(root, "src-tauri/Cargo.toml", '[package]\nname = "patchtray"\n');
    writeFixture(root, "src-tauri/about.hbs", "hbs-tauri");
    writeFixture(root, "installer/launcher/Cargo.toml", '[workspace]\n');
    writeFixture(root, "installer/launcher/about.hbs", "hbs-launcher");

    const mockLauncherMetadata = {
      packages: [
        { id: "pkg-root", name: "patchtray-installer", version: "1.0.0" },
        { id: "pkg-launcher-crate", name: "launcher-crate", version: "1.0.0" },
      ],
      workspace_members: ["pkg-root"],
      resolve: {
        nodes: [
          {
            id: "pkg-root",
            deps: [{ name: "launcher_crate", pkg: "pkg-launcher-crate", dep_kinds: [{ kind: null }] }],
          },
          { id: "pkg-launcher-crate", deps: [] },
        ],
      },
    };

    const mockLauncherTreeOutput = `
patchtray-installer v1.0.0
launcher-crate v1.0.0
`;

    const calls = [];
    const mockRunner = (dir, hbsPath) => {
      calls.push({ dir, hbsPath });
      const wsName = path.basename(dir);
      return `================================================================================
MIT License (MIT)
================================================================================

Used by:
  - ${wsName}-crate 1.0.0

MIT License Body
`;
    };

    const notices = generateRustNotices(root, {
      runner: mockRunner,
      requireTools: true,
      metadata: mockLauncherMetadata,
      treeOutput: mockLauncherTreeOutput,
    });
    assert.equal(calls.length, 2);

    const parsed = parseCargoAboutOutput(notices);
    assert.equal(parsed.length, 1);
    assert.deepEqual(parsed[0].crates, ["launcher-crate 1.0.0", "src-tauri-crate 1.0.0"]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("generateRustNotices throws when cargo-about is missing and requireTools is true", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-missing-tool-"));
  try {
    writeFixture(root, "src-tauri/Cargo.toml", '[package]\nname = "patchtray"\n');

    const missingRunner = () => {
      const err = new Error("Command failed: cargo about");
      err.code = "ENOENT";
      throw err;
    };

    assert.throws(
      () => generateRustNotices(root, { runner: missingRunner, requireTools: true, throwOnError: true }),
      /cargo-about is not installed/,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("generateRustNotices preserves existing notices when cargo-about is missing and requireTools is false", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "patchtray-license-preserve-"));
  try {
    writeFixture(root, "src-tauri/Cargo.toml", '[package]\nname = "patchtray"\n');
    writeFixture(
      root,
      "src/data/licenses.generated.ts",
      'export const RUST_NOTICES_TEXT = "PRESERVED_NOTICES_FOR_LOCAL_DEV";\n',
    );

    const missingRunner = () => {
      const err = new Error("no such command");
      err.status = 101;
      err.stderr = "error: no such command: `about`";
      throw err;
    };

    const preserved = generateRustNotices(root, { runner: missingRunner, requireTools: false });
    assert.equal(preserved, "PRESERVED_NOTICES_FOR_LOCAL_DEV");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
