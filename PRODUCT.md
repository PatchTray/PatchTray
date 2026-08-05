# Product

## Register

product

## Users

Windows creators and audio users who want to apply VST3 processing to live inputs. They may connect PatchTray directly to a compatible duplex ASIO, Windows Audio, or DirectSound device, or use VoiceMeeter Patch Inserts for a larger multichannel routing surface. They open PatchTray for one of three reasons: setting up a new chain before going live, fixing a routing problem mid-stream, or iterating on their sound in a recording session. They think in inputs and outputs, not in rack units. They do not want to learn a tool — they want their chain to work. They have varying levels of audio literacy: hobbyists who just want their mic to sound good, and ex-broadcaster engineers who expect the canvas to behave like a hardware patch bay.

## Product Purpose

PatchTray is a visual VST3 host for live audio that lives in the system tray and exposes its processing chain as a visual node graph. It routes audio from a compatible duplex device through VST3 plugin instances and back to selected device channels. VoiceMeeter Patch Inserts expand that model across a multichannel insert surface without making VoiceMeeter a requirement. Success means: a streamer can rebuild a five-plugin chain in under two minutes, fix a single broken cable without restarting anything, and trust the tool enough to leave it running across a four-hour stream.

## Brand Personality

**Tactile but welcoming.** The aesthetic is hardware-flat, literal, and low-decoration — Teenage Engineering and Dieter Rams, not skeuomorphic rack gear. But the first hour has to be inviting: a new user opening the app for the first time should not feel like they walked into a synthesizer factory without a manual. The shell stays terse; the empty states, toasts, and on-ramp soften the entry. Voice is plain, lowercase, monospace-flavored, and never cute. The product never winks.

Three words: **literal, tactile, generous.**

## Anti-references

PatchTray must never look like:

- **The 2026 SaaS dashboard.** Cream / sand / paper backgrounds, gradient text, glassmorphism cards, hero-metric blocks, identical icon+heading+text card grids, tiny uppercase tracked eyebrows on every section, numbered `01 / 02 / 03` section markers as default scaffolding. If a section of PatchTray could be lifted into a Stripe / Linear / Notion / Figma homepage without anyone noticing, it is wrong.
- **The "vintage rack" pastiche.** Faux 3D knobs, brushed aluminum, fake LED glows, embossed labels, wood-grain side panels. The hardware aesthetic is *flat* — TE-style, not 1990s-rack-style. Plugin editors in PatchTray's graph are their own surface; PatchTray does not visually imitate them.
- **The DAW "pro utility" gray.** Default gray panels, blue primary actions, default Windows chrome, multi-color meters, beveled edges, badge-heavy toolbars. PatchTray has a color system: orange and green are reserved for state, never decoration. Gray panels with multi-color accent stripes are the Reaper / Pro Tools / generic-VST-host default and are explicitly the look we are escaping.
- **AI slop tells.** Auto-generated card grids, gradient accent borders, side-stripe `border-l-2` accents, identical eyebrow + heading + paragraph blocks repeated, opinion-free neutral palettes. The detector's findings are the live backstop.

## Design Principles

1. **The canvas is the product.** The routing graph, not the chrome, is what the user came for. Header, sidebar, status bar, and settings exist to keep the canvas clear and the user unblocked. Every other surface earns its real estate against the cost of canvas pixels.

2. **Show the system, not the metaphor.** A node is a node, a cable is a cable, a meter is segmented blocks of solid color, an LED is a flat colored square. No fake bezels, no fake glow, no fake hardware. The TE commitment is that the UI is honest about being software — software that *feels* like hardware because it is precise, flat, and labeled.

3. **State is text, color, and shape together.** A bypassed plugin is `[ bypass ]` in orange. An active route is green cable + animated dash. A muted channel is gray + crossed-out. Color alone never signals state. This is a WCAG requirement and a brand requirement at once.

4. **Tactile precision, not tactile decoration.** Sharp corners, 1px hairline rules, segmented meters, monospace telemetry, lowercase labels. Tactile because every spacing decision is intentional and every affordance is honest — not tactile because of fake 3D or shadow stacks.

5. **First hour is the gateway, not a gate.** The TE aesthetic is for daily use, not first impressions. Empty states teach, plugin scans have progress that is *visible*, the pro / free gate explains itself instead of blocking silently, and tooltips exist where labels alone are not enough. Once the user is fluent, the shell stays terse.

## Accessibility & Inclusion

Target: **WCAG 2.2 AA** with audio-engineer-specific accommodations.

- **Body text ≥ 4.5:1 against its surface; large text (≥18px or bold ≥14px) ≥ 3:1.** This is non-negotiable; the existing te-graphite `#b2b2b2` on te-carbon `#0f0e12` passes — preserve it.
- **State is never color alone.** Every state flag pairs a color (orange / green / red / graphite) with a text label and/or a shape. The existing bracket-text pattern (`[ active ]`, `[ bypass ]`, `[ idle ]`) is the canonical implementation; future surfaces must follow it.
- **Focus rings visible everywhere.** The TE orange ring is already the system; do not drop it for "cleaner" buttons.
- **Keyboard navigation for the canvas.** Add / remove / connect / disconnect / bypass / open editor must all be reachable without a mouse. Tab order through the sidebar, header, and node inspector must be predictable.
- **Screen reader labels on every LED, meter, and state flag.** An aria-label that says `cpu: 12%` is more useful than an unlabeled orange dot.
- **prefers-reduced-motion** disables the cable dash animation, meter sweep, accordion transitions, and any other motion that is decorative. State-change motion stays.
- **Color blindness**: orange + green is the system, which is the most common deuteranopia collision. State must remain decodable without distinguishing those two — exactly why text flags exist.
- **Progressive audio loss**: many users in this audience have partial hearing loss or tinnitus. Telemetry must remain readable as text; meters as numbers and as a separate text readout, not only as a colored bar.
