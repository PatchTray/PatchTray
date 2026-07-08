---
name: PatchTray
description: A low-latency VST3 host with a visual routing canvas, dressed in a Teenage Engineering hardware aesthetic.
colors:
  hardware-orange: "#ff6600"
  signal-green: "#00ff66"
  carbon: "#0f0e12"
  surface-card: "#131217"
  surface-popover: "#0a090d"
  graphite: "#b2b2b2"
  steel: "#e5e5e5"
  led-off: "#27272a"
  destructive-red: "#ef4444"
  destructive-strong: "#9e2424"
  border-default: "#2e2e34"
  border-strong: "#3a3a41"
  border-input: "#232328"
  focus-ring: "#ff6600"
typography:
  display:
    fontFamily: "Geist Mono, ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.4
    letterSpacing: "0.02em"
  body:
    fontFamily: "Geist, Inter, system-ui, -apple-system, BlinkMacSystemFont, Segoe UI, Roboto, sans-serif"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.4
    letterSpacing: "0"
  label-mono:
    fontFamily: "Geist Mono, ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
    fontSize: "11px"
    fontWeight: 400
    lineHeight: 1.4
    letterSpacing: "0.04em"
  label-mono-tiny:
    fontFamily: "Geist Mono, ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
    fontSize: "9px"
    fontWeight: 500
    lineHeight: 1.4
    letterSpacing: "0.08em"
  code:
    fontFamily: "Geist Mono, ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.4
    letterSpacing: "0"
rounded:
  none: "0px"
  sm: "0px"
  md: "0px"
  lg: "0px"
  full: "0px"
spacing:
  hairline: "1px"
  hairline-soft: "1px"
  xs: "4px"
  sm: "6px"
  md: "8px"
  lg: "12px"
  xl: "16px"
  rail: "64px"
  header: "44px"
  statusbar: "24px"
components:
  button-primary:
    backgroundColor: "{colors.hardware-orange}"
    textColor: "#000000"
    rounded: "{rounded.none}"
    padding: "6px 12px"
  button-ghost:
    backgroundColor: "transparent"
    textColor: "{colors.graphite}"
    rounded: "{rounded.none}"
    padding: "6px 12px"
  button-text-flag:
    backgroundColor: "transparent"
    textColor: "{colors.hardware-orange}"
    typography: "{typography.label-mono}"
    rounded: "{rounded.none}"
    padding: "0"
  led-amber:
    backgroundColor: "{colors.hardware-orange}"
    size: "6px"
  led-green:
    backgroundColor: "{colors.signal-green}"
    size: "6px"
  led-red:
    backgroundColor: "{colors.destructive-red}"
    size: "6px"
  led-off:
    backgroundColor: "{colors.led-off}"
    size: "6px"
  meter-block-active:
    backgroundColor: "{colors.signal-green}"
    height: "4px"
  meter-block-bypass:
    backgroundColor: "{colors.hardware-orange}"
    height: "4px"
  field-input:
    backgroundColor: "{colors.surface-card}"
    textColor: "{colors.steel}"
    rounded: "{rounded.none}"
    padding: "6px 8px"
  surface-card:
    backgroundColor: "{colors.surface-card}"
    textColor: "{colors.graphite}"
    rounded: "{rounded.none}"
    padding: "8px"
  surface-popover:
    backgroundColor: "{colors.surface-popover}"
    textColor: "{colors.graphite}"
    rounded: "{rounded.none}"
    padding: "8px"
  rail-icon-button:
    backgroundColor: "transparent"
    textColor: "{colors.graphite}"
    rounded: "{rounded.none}"
    padding: "0"
    size: "32px"
  divider-hairline:
    backgroundColor: "{colors.border-default}"
    height: "1px"
---

# Design System: PatchTray

## 1. Overview

**Creative North Star: "The Teenage Engineering Field Kit"**

PatchTray is a Windows audio utility that borrows the visual grammar of Teenage Engineering's hardware — orange and green as the only two saturated colors, monospace as the language of telemetry, 1px hairlines as the only divider, and a single square corner as the only corner — and applies it to a low-latency VST3 host. The aesthetic is *tactile but welcoming*: the shell stays terse and literal, but the first hour (empty states, plugin scans, pro/free gating) is inviting enough that a streamer opening the app for the first time does not feel like they walked into a synthesizer factory without a manual.

Depth is conveyed with **tonal layering and 1px hairlines, never shadows.** Carbon is the floor; surface-card is one step up; popover and minimap are one step darker. There is no blur, no glow, no gradient. A flat colored square is an LED. A row of flat colored blocks is a meter. A short monospace word in brackets is a button. Hardware honesty is the brand.

**Key Characteristics:**

- **Two saturated colors, total.** Hardware Orange (`#ff6600`) and Signal Green (`#00ff66`) carry every state. Every other color in the system is a neutral in the carbon / graphite / steel family.
- **Monospace as the language of state.** Brackets, telemetry, status flags, parameter names, and code all use Geist Mono. Body prose uses Geist Sans. The split is functional, not decorative.
- **Zero radius, hairline borders, no shadows.** A 1px border is a divider, a card edge, or a focus ring. Surfaces separate by color, not by blur.
- **Lowercase everywhere, except when the system tells you otherwise.** Labels, buttons, and section heads are lowercase. Bracket text is lowercase. This is a hardware convention, not a stylistic choice.
- **No color-alone state signaling.** A bypassed plugin is `[ bypass ]` in orange. A muted channel is graphite with a struck-through glyph. Color + text + shape is the invariant.

## 2. Colors

The palette is intentionally narrow: one orange, one green, a few shades of carbon, and a small set of hairlines. Restrained by doctrine — orange and green are state, not decoration.

### Primary

- **Hardware Orange** (`#ff6600`): The single saturated brand color. Used for the primary action (start engine, open editor, save preset), the focus ring, the active tab indicator, the bypass state, and the input-signal cable stroke. Roughly 5–10% of any given screen.
- **Signal Green** (`#00ff66`): The single signal-state color. Used for the routed cable stroke, the active LED, the meter's signal block, and the "running" status flag. Roughly 3–5% of any given screen.

### Secondary (omitted — the system has exactly two saturated colors)

### Tertiary (omitted)

### Neutral

- **Carbon** (`#0f0e12`): The body background. The floor. Everything is built on top of it.
- **Surface Card** (`#131217`): One tonal step up. Sidebar, header, status bar, settings dialog, node card body, plugin card. Defines the chrome.
- **Surface Popover** (`#0a090d`): One tonal step down from carbon. Context menus, dropdowns, popovers, the minimap. Suppresses itself so the canvas reads.
- **Graphite** (`#b2b2b2`): The default body / label text color. Passes 4.5:1 against carbon and surface-card. Readable, never assertive.
- **Steel** (`#e5e5e5`): A higher-contrast neutral. Used for active text, emphasized labels, and the highlight on a focused input.
- **LED Off** (`#27272a`): A flat dark fill for inactive indicators. Pairs with steel for the off/on LED pair.
- **Destructive Red** (`#ef4444`): Reserved for destructive actions only — delete node, clear graph, plugin error. The "stop" / "removed" color.
- **Destructive Strong** (`#9e2424`): The deeper red used for the destructive button background. Saturated enough to be unambiguous, never used for decoration.

### Borders & Focus

- **Border Default** (`#2e2e34`): The 1px divider color. Hairlines between rows, around node cards, around the sidebar.
- **Border Strong** (`#3a3a41`): A slightly louder border for selected nodes, hovered rows, or active inputs.
- **Border Input** (`#232328`): A quieter border for unfocused input fields.
- **Focus Ring** (`#ff6600`): The keyboard focus indicator. A 1–2px outline in hardware orange. Never drop it for "cleaner" buttons.

### Named Rules

**The Two Color Rule.** The only saturated colors in PatchTray are Hardware Orange and Signal Green. Every other state must be expressed through them, through graphite / steel neutrals, or through destructive red. No yellow, no cyan, no purple, no gradient. If a designer is reaching for a third saturated color, the question is "is this state still decodable in monochrome?" If the answer is no, the state is under-documented — fix the label, not the palette.

**The Rarity Doctrine.** Hardware Orange appears on roughly 5–10% of any given screen; Signal Green on 3–5%. The orange ring, the orange primary button, the orange bypass flag, and the orange input cable together may fill the budget — not separately. Rarity is the point.

## 3. Typography

**Display Font:** Geist Mono (with `ui-monospace`, `SFMono-Regular`, `Menlo`, `Monaco`, `Consolas`, monospace fallback) — for telemetry, parameter names, status flags, bracket text, and any read-only data.
**Body Font:** Geist (with `Inter`, `system-ui`, `-apple-system`, `BlinkMacSystemFont`, `Segoe UI`, `Roboto`, sans-serif fallback) — for descriptions, dialog messages, settings copy, and prose.
**Label/Mono Font:** Geist Mono at smaller sizes — for rail labels, chip flags, section headers, and tiny status text.

**Character:** Geist Sans carries body and prose; Geist Mono carries every read-out and every state flag. The split is functional, not stylistic — body text in monospace would be a tell that the design forgot it was reading the user, not routing audio.

### Hierarchy

- **Display** (Geist Mono, 13px, weight 400, letter-spacing 0.02em): The default app font. The app's "body" is at display weight; there is no display-size heading. This is intentional — PatchTray is a tool, not a magazine.
- **Body** (Geist Sans, 13px, weight 400, line-height 1.4): Used in dialogs, settings descriptions, onboarding copy, and any prose that asks the user to read a sentence rather than parse a state.
- **Label Mono** (Geist Mono, 11px, weight 400, letter-spacing 0.04em): The rail label, the section divider label (`channels ————————`), the parameter name, the plugin name in the sidebar.
- **Label Mono Tiny** (Geist Mono, 9px, weight 500, letter-spacing 0.08em, uppercase used sparingly for hardware label plates): The minimap header, the status-bar micro-text, the corner labels on a node. Used at most twice per surface.
- **Code** (Geist Mono, 12px, weight 400): Numbers in meters, parameter readouts, license keys, file paths.

### Named Rules

**The Mono-For-State Rule.** Anything that *describes* a value (CPU load, latency, parameter readout, channel count, bypass flag) is monospace. Anything that *describes a thing* (a description sentence, a dialog message, an empty-state explanation) is sans. Never invert.

**The Lowercase Rule.** Labels, button text, and section headers are lowercase. Always. The system tells the user when a word needs to be uppercase (license keys, file paths, hardware label plates). Telemetry reads cleaner as a lowercase flag (`[ active ]`) than as a Title-Case Label.

## 4. Elevation

PatchTray has no shadow vocabulary. Surfaces are flat at rest and stay flat when hovered. Depth is conveyed by **tonal layering** — each layer of the app is a fixed step in the carbon-to-graphite ramp, and the eye reads hierarchy from color, not from shadow.

The three levels:

- **Carbon** (`#0f0e12`) — the canvas and the body background.
- **Surface Card** (`#131217`) — chrome, sidebar, header, status bar, settings dialog, node card.
- **Surface Popover** (`#0a090d`) — context menus, dropdowns, popovers, minimap; intentionally darker than the canvas so they recede.

Selection and focus are also flat: a 1px border in `border-strong` or a 1–2px outline in `focus-ring`. There is no hover elevation. There is no modal blur. There is no glassmorphism.

### Named Rules

**The Flat-By-Default Rule.** No `box-shadow`. No `drop-shadow`. No glow. If a surface needs to feel closer to the user, shift it one tonal step up. If it needs to feel further, shift it one tonal step down.

**The Hairline Rule.** A 1px border is the only divider. A 1px outline in focus-ring is the only focus indicator. A 1px border in border-strong is the only "selected" treatment. The system has three border colors, not thirty.

## 5. Components

### Buttons

- **Shape:** Square corners (`0px` radius). Always.
- **Primary:** Hardware Orange fill, black text. Used for one action per surface — start engine, save preset, open editor.
- **Ghost / Text:** Transparent fill, graphite text. The default for nav actions, secondary commands, and the actions inside a row.
- **Text flag (`[ action ]`):** Bracketed lowercase monospace text. Hardware orange for active / primary state, graphite for default, destructive red for delete. The dominant control pattern in PatchTray — used in context menus, dialog actions, and row-level toggles.
- **Hover / Focus:** Background shift to surface-card or to a slightly lighter orange; focus-ring outline in hardware orange.
- **States:** Default, hover, focus, active, disabled, loading. Disabled is graphite on `led-off`. Loading is the orange button with a square spinner in front of the label.

### LEDs (Status Indicators)

- **Style:** A flat colored square — 6×6 to 8×8px. No glow. No border-radius.
- **States:** Green for active / running, hardware orange for bypass / warning, destructive red for error, `led-off` (#27272a) for inactive. Always paired with a text flag in context (`[ active ]`, `[ bypass ]`, `[ idle ]`, `[ error ]`).
- **Use case:** Node status, engine running indicator, parameter bypass, plugin error, port activity.

### Meters

- **Style:** A row of flat colored blocks, 4px tall, with a 1px gap between blocks. No gradient. No animation on the block — only the *active count* changes as the meter sweeps.
- **Colors:** Signal green for active blocks, hardware orange for the bypass / peak segment, `led-off` for empty blocks.
- **Use case:** Input / output gain, CPU load, latency, channel levels, parameter value.

### Cards / Containers

- **Corner Style:** Square (`0px`).
- **Background:** `surface-card` for the standard container, `surface-popover` for the recessed one.
- **Border:** 1px `border-default` (default) or `border-strong` (selected / active).
- **Shadow Strategy:** None.
- **Internal Padding:** 8px default; 12px for sidebar rows; 6px for table rows; 16px for the settings dialog.

### Inputs / Fields

- **Style:** `surface-card` background, `border-input` 1px border, graphite text. Square corners.
- **Focus:** 1–2px `focus-ring` outline in hardware orange.
- **Error / Disabled:** Error text in destructive red below the field; disabled drops the background to `led-off` and the text to graphite-50.
- **Search input:** Same styling. Placeholder text is graphite at 50% — passes 4.5:1.

### Navigation

- **Rail (64px wide):** Icon-only vertical bar on the left. Icon buttons are 32×32px, transparent background, graphite icon, hardware orange on active. Tooltip slides in from the right on hover.
- **Header (44px tall):** Horizontal bar across the top. Window controls on the right. App name on the left. The active tab indicator is a 1px hardware orange line on the bottom edge of the active tab.
- **Tabs:** A flat row, no chrome. Active tab has the orange underline; inactive is graphite.
- **Sidebar (variable width):** Same surface-card background as the header. Sections separated by a 1px graphite hairline and a lowercase label.

### Context Menus / Dropdowns

- **Style:** `surface-popover` background, 1px `border-default`, no shadow, no radius. The same surface is used for the right-click menu, the dropdown picker, and the overflow menu.
- **Item row:** 28px tall, 8px horizontal padding, 6px vertical padding. Hover state shifts to `surface-card` and changes text from graphite to steel.
- **Divider:** 1px `border-default` line, 4px vertical padding above and below.
- **Header row:** Lowercase mono, hardware orange text, no hover state.
- **Danger row:** Destructive red text on hover; the background stays `surface-popover` to keep the menu consistent.

### Signature Component — Node Card

The patch-node card is PatchTray's defining surface. The card body is `surface-card` with a 1px `border-default`. The card has a small mono header (label + state flag) and a body that hosts a flat grid of control widgets (knob, toggle, segmented, dropdown, meter). The protruding audio jack ports (orange and green) sit on the left and right edges, slightly outside the card border so the cables have somewhere to land.

**Shape:** 0px corners. 1px hairline border. No shadow.

**Header:** Lowercase mono plugin name on the left, `[ bypass ]` / `[ active ]` flag on the right.

**Body:** Variable-height grid of param widgets. Knobs are SVG arcs — flat, no 3D shading — with a single dot indicator.

**Jacks:** Flat colored circles (orange for input, green for output) on the left and right edges, with a 1px stroke in the same color at 50% opacity.

## 6. Do's and Don'ts

### Do:

- **Do** use Hardware Orange for one primary action per surface, the focus ring, the bypass state, and the input cable — and nothing else.
- **Do** use Signal Green for the routed cable, the active LED, the running status flag, and the meter's signal block — and nothing else.
- **Do** pair every colored state with a text flag (`[ active ]`, `[ bypass ]`, `[ idle ]`, `[ error ]`) and a shape variant — never color alone.
- **Do** use 1px hairlines for every divider, border, and focus indicator. No 2px or 4px borders. No multi-layer borders.
- **Do** use square corners (0px) for every component. Every element inherits `--radius: 0px`. No `rounded-*` overrides.
- **Do** use lowercase for all labels, button text, section headers, and bracket flags. Use uppercase only for license keys, file paths, and hardware label plates.
- **Do** use Geist Mono for every read-out, status flag, parameter name, and bracket action. Use Geist Sans for prose, dialog messages, and any sentence the user is asked to read.
- **Do** preserve keyboard focus rings (1–2px hardware orange outline) on every interactive element. Never drop them for "cleaner" buttons.
- **Do** preserve 4.5:1 contrast for body text against its surface, and 3:1 for large text. Graphite (`#b2b2b2`) on Carbon (`#0f0e12`) passes; verify any new neutral against the surface it sits on.
- **Do** prefer tonal layering (one step up = card, one step down = popover) over shadows, blurs, or glass for depth.
- **Do** test new components in both `prefers-reduced-motion: reduce` and a 200% browser-zoom pass before shipping.
- **Do** quote PRODUCT.md anti-references by name when reviewing new surfaces — the 2026 SaaS monoculture, the vintage-rack pastiche, the DAW gray utility look, and AI-slop tells are all explicit "Don't" categories.

### Don't:

- **Don't** introduce any saturated color outside Hardware Orange, Signal Green, and Destructive Red. No yellow, no cyan, no purple, no gradient.
- **Don't** use `box-shadow`, `drop-shadow`, or any glow effect. The Flat-By-Default Rule is absolute.
- **Don't** use `rounded-*` Tailwind utilities or any non-zero border-radius. The radius is `0px` globally.
- **Don't** use background gradients of any kind. The body is a flat color. The card is a flat color. The button is a flat color. Always.
- **Don't** use uppercase tracked eyebrows (`ABOUT`, `PROCESS`, `PRICING`) as section headers. PatchTray has no marketing surface; this is a tool. Section dividers are 1px hairlines with a lowercase mono label.
- **Don't** use side-stripe `border-left` or `border-right` greater than 1px as a colored accent. The earlier SettingsDialog had four `border-l-2` accents — they are wrong. Use full borders, background tints, or leading numbers / icons.
- **Don't** use gradient text (`background-clip: text` + gradient). Use a single solid color. Emphasis via weight or size.
- **Don't** use glassmorphism (backdrop-blur, semi-transparent cards) as a default. It is not in the system.
- **Don't** animate layout properties (max-height, padding, margin, width, height) for state transitions. The detector flagged `.accordion-content`'s `transition: max-height, padding` — rewrite to use `grid-template-rows: 0fr → 1fr` or to use transform / opacity instead.
- **Don't** use the overused "AI-friendly" font shortlist (Inter, Roboto, Fraunces, Geist, Plus Jakarta Sans, Space Grotesk) as a *visible* brand face. Geist is here as the system font, not as a visible display face — the *system* is the brand, not the typeface.
- **Don't** use identical icon + heading + paragraph card grids. PatchTray's surfaces vary: the sidebar is a list, the status bar is a flag strip, the node canvas is a graph, the settings dialog is a tab stack. Match the shape to the data.
- **Don't** signal state with color alone. The "[ active ]" bracket exists precisely so a deuteranopic user, a screen reader, and a low-light user can all decode the same row.
- **Don't** use a cream / sand / paper body background. Carbon is the floor. There is no light theme.
- **Don't** skeuomorph. No fake 3D knobs, no brushed aluminum, no embossed labels, no fake LED glows. The hardware aesthetic is *flat*.
- **Don't** copy the DAW pro-utility look (default Windows gray, blue primary actions, multi-color meters, beveled edges). That is exactly the look PatchTray is escaping.
