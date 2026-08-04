/**
 * Keyboard-shortcut settings panel for the seven graph commands.
 *
 * Pure UI: this component never persists anything. Every edit is reported
 * through `onChange(commandId, nextBindings)` — where `nextBindings` is the
 * full effective map after the edit — and the global reset only fires
 * `onResetAll()` after an inline confirmation step, so the parent can treat
 * that callback as an explicit user-intent boundary (and add its own
 * confirmation on top if it wants to).
 *
 * Keymap API dependency (src/app/graphCommands): `GraphCommandId`,
 * `GraphPlatform`, `GraphShortcutBinding`, `GRAPH_COMMAND_IDS`,
 * `GraphShortcutMap`, `formatGraphShortcutBinding(binding, platform)`, and
 * `validateGraphShortcutBinding(binding, commandId, bindings, platform)`,
 * which returns an error message or `null`. Shared validation owns policy
 * (accepted key surface, reserved keys, cross-command conflicts) and skips
 * the rebound command's own bindings; same-row duplicates are rejected here.
 *
 * Maps emitted through `onChange` never carry `platforms` metadata, keeping
 * them directly usable as persisted `GraphShortcutOverrides` entries (the
 * override contract forbids `platforms`). The `defaults` prop may be the raw
 * built-in table or a per-platform resolved view; it is filtered to the
 * current platform here before comparison/reset.
 *
 * Recording captures keydown at window capture phase so Escape cancels the
 * recording instead of closing the settings dialog, Tab cancels without
 * blocking focus movement, and browser defaults are suppressed while armed.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  GRAPH_COMMAND_IDS,
  formatGraphShortcutBinding,
  validateGraphShortcutBinding,
  type GraphCommandId,
  type GraphPlatform,
  type GraphShortcutBinding,
  type GraphShortcutMap,
} from "../app/graphCommands";

export type KeybindSettingsProps = {
  /** Effective bindings right now: built-in defaults merged with user overrides. */
  bindings: GraphShortcutMap;
  /** Built-in default bindings; drives the per-row and global reset affordances. */
  defaults: GraphShortcutMap;
  /** Platform that formatting and validation are performed against. */
  platform: GraphPlatform;
  /** Reports the edited command plus the full effective map after the edit. */
  onChange: (commandId: GraphCommandId, nextBindings: GraphShortcutMap) => void;
  /** Fired after the inline confirmation to reset every command to defaults. */
  onResetAll: () => void;
};

const MAX_BINDINGS_PER_COMMAND = 2;

const COMMAND_META: Record<GraphCommandId, { label: string; description: string }> = {
  undo: { label: "undo", description: "undo the last graph edit." },
  redo: { label: "redo", description: "redo the last undone graph edit." },
  copy: { label: "copy", description: "copy the selected nodes to the clipboard." },
  cut: { label: "cut", description: "cut the selected nodes to the clipboard." },
  paste: { label: "paste", description: "paste nodes from the clipboard into the graph." },
  duplicate: { label: "duplicate", description: "duplicate the selected nodes in place." },
  "delete-selection": { label: "delete selection", description: "delete the selected nodes and cables." },
};

/** Keys that update the staged display instead of committing a recording. */
const MODIFIER_KEYS = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph"]);

type RecordingTarget = { commandId: GraphCommandId; slot: number };

/**
 * Structural identity for one binding. `platforms` is metadata, not identity,
 * so it is excluded: a resolved default entry and an override entry for the
 * same combination must compare equal.
 */
function normalizeBinding(binding: GraphShortcutBinding): string {
  return [
    binding.code ?? "",
    binding.key ?? "",
    binding.mod ? "mod" : "",
    binding.shift ? "shift" : "",
  ].join("|");
}

/**
 * Copy of one binding without `platforms` metadata. Maps emitted through
 * `onChange` must stay valid as persisted override entries, and overrides
 * never carry `platforms`.
 */
function withoutPlatforms(binding: GraphShortcutBinding): GraphShortcutBinding {
  return binding.platforms === undefined
    ? binding
    : { code: binding.code, key: binding.key, mod: binding.mod, shift: binding.shift };
}

/** Order-sensitive list equality, mirroring how the matcher checks bindings. */
function sameBindingList(
  left: readonly GraphShortcutBinding[],
  right: readonly GraphShortcutBinding[],
): boolean {
  return (
    left.length === right.length &&
    left.every((binding, index) => normalizeBinding(binding) === normalizeBinding(right[index]))
  );
}

/**
 * Candidate binding for a captured keydown. Mirrors the keymap convention:
 * letter/digit keys match on `event.code`, named keys on `event.key`, and
 * `mod` is the platform's primary modifier. Alt and the non-primary modifier
 * cannot be expressed in a binding and are rejected by the caller first.
 */
function candidateFromEvent(event: KeyboardEvent, platform: GraphPlatform): GraphShortcutBinding {
  const candidate: GraphShortcutBinding = {};
  if (/^Key[A-Z]$/.test(event.code) || /^Digit\d$/.test(event.code)) {
    candidate.code = event.code;
  } else {
    candidate.key = event.key;
  }
  if (platform === "mac" ? event.metaKey : event.ctrlKey) candidate.mod = true;
  if (event.shiftKey) candidate.shift = true;
  return candidate;
}

/** Modifier caption shown in the armed keycap while only modifiers are held. */
function stagedModifierParts(event: KeyboardEvent, platform: GraphPlatform): string[] {
  const parts: string[] = [];
  if (platform === "mac" ? event.metaKey : event.ctrlKey) {
    parts.push(platform === "mac" ? "cmd" : "ctrl");
  }
  if (event.altKey) parts.push("alt");
  if (event.shiftKey) parts.push("shift");
  return parts;
}

const ROW_BUTTON_BASE =
  "border px-2 py-1 font-mono text-[10px] tracking-normal lowercase transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1";
const ROW_BUTTON_DIM = `${ROW_BUTTON_BASE} border-[#e5e5e5]/15 text-[#b2b2b2] hover:border-[#e5e5e5]/35 hover:text-[#f5f5f5]`;
const ROW_BUTTON_ACCENT = `${ROW_BUTTON_BASE} border-[#ff6600]/30 text-[#ff6600] hover:border-[#ff6600]/55 hover:text-[#ff8833]`;

export function KeybindSettings({
  bindings,
  defaults,
  platform,
  onChange,
  onResetAll,
}: KeybindSettingsProps) {
  const [recording, setRecording] = useState<RecordingTarget | null>(null);
  const [staged, setStaged] = useState<string[]>([]);
  const [rowError, setRowError] = useState<{ commandId: GraphCommandId; text: string } | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const [confirmResetAll, setConfirmResetAll] = useState(false);

  const recordingRef = useRef<RecordingTarget | null>(null);
  recordingRef.current = recording;
  const latestRef = useRef({ bindings, platform, onChange });
  latestRef.current = { bindings, platform, onChange };
  const confirmResetAllButtonRef = useRef<HTMLButtonElement | null>(null);
  const resetAllButtonRef = useRef<HTMLButtonElement | null>(null);
  const shortcutListRef = useRef<HTMLUListElement | null>(null);
  // Where focus lands after the reset-all confirmation strip closes: back on
  // the trigger when cancelled, on the (updated) list when confirmed.
  const [resetFocusTarget, setResetFocusTarget] = useState<"trigger" | "list" | null>(null);

  /**
   * Defaults folded to the current platform, so a mac user is not shown a
   * phantom "modified" state for windows-only built-in entries (and vice
   * versa). Works whether the parent passes the raw table or a resolved view.
   */
  const platformDefaults = useMemo(() => {
    const view = {} as Record<GraphCommandId, readonly GraphShortcutBinding[]>;
    for (const commandId of GRAPH_COMMAND_IDS) {
      view[commandId] = (defaults[commandId] ?? []).filter(
        (binding) => !binding.platforms || binding.platforms.includes(platform),
      );
    }
    return view;
  }, [defaults, platform]);

  const modified = useMemo(() => {
    const byCommand = {} as Record<GraphCommandId, boolean>;
    for (const commandId of GRAPH_COMMAND_IDS) {
      byCommand[commandId] = !sameBindingList(
        bindings[commandId] ?? [],
        platformDefaults[commandId] ?? [],
      );
    }
    return byCommand;
  }, [bindings, platformDefaults]);

  const modifiedCount = GRAPH_COMMAND_IDS.filter((commandId) => modified[commandId]).length;

  const cancelRecording = useCallback((message?: string) => {
    const target = recordingRef.current;
    setRecording(null);
    setStaged([]);
    if (target) {
      setRowError(null);
      setAnnouncement(message ?? `recording for ${COMMAND_META[target.commandId].label} cancelled.`);
    }
  }, []);

  const attemptCommit = useCallback((event: KeyboardEvent) => {
    const target = recordingRef.current;
    if (!target) return;
    const { bindings: currentBindings, platform: currentPlatform, onChange: emitChange } = latestRef.current;
    const meta = COMMAND_META[target.commandId];

    // Validation failed: keep the recorder armed so another combination can be
    // tried immediately; surface the reason inline and in the live region.
    const fail = (text: string) => {
      setRowError({ commandId: target.commandId, text });
      setStaged([]);
      setAnnouncement(text);
    };

    // Alt and the non-primary modifier can never match and cannot be
    // expressed in a binding at all, so they are rejected before validation.
    if (event.altKey) {
      fail("alt combinations are reserved — try a different combination.");
      return;
    }
    if (currentPlatform === "mac" ? event.ctrlKey : event.metaKey) {
      fail("that modifier combination is reserved — try a different combination.");
      return;
    }

    const candidate = candidateFromEvent(event, currentPlatform);
    const commandBindings = currentBindings[target.commandId] ?? [];

    const alreadyInRow = commandBindings.some(
      (binding, index) => index !== target.slot && normalizeBinding(binding) === normalizeBinding(candidate),
    );
    if (alreadyInRow) {
      fail("this command already uses that combination.");
      return;
    }

    const validationError = validateGraphShortcutBinding(
      candidate,
      target.commandId,
      currentBindings,
      currentPlatform,
    );
    if (validationError) {
      fail(validationError.toLowerCase());
      return;
    }

    const formatted = formatGraphShortcutBinding(candidate, currentPlatform).toLowerCase();
    const existing = commandBindings[target.slot];
    setRecording(null);
    setStaged([]);
    setRowError(null);

    // Re-recording the combination the slot already holds is a no-op.
    if (existing && normalizeBinding(existing) === normalizeBinding(candidate)) {
      setAnnouncement(`${meta.label} keeps ${formatted}.`);
      return;
    }

    const nextList = [...commandBindings];
    if (target.slot < nextList.length) nextList[target.slot] = candidate;
    else nextList.push(candidate);
    emitChange(target.commandId, {
      ...currentBindings,
      [target.commandId]: nextList.map(withoutPlatforms),
    } as GraphShortcutMap);
    setAnnouncement(`${meta.label} is now ${formatted}.`);
  }, []);

  // Armed recorder: window capture phase, so it runs before the dialog's
  // bubble-phase Escape handler and before any graph shortcut listener.
  useEffect(() => {
    if (!recording) return;

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Tab") {
        // Cancel, but let focus move on as usual.
        cancelRecording();
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (event.key === "Escape") {
        cancelRecording();
        return;
      }
      if (MODIFIER_KEYS.has(event.key)) {
        setStaged(stagedModifierParts(event, latestRef.current.platform));
        return;
      }
      attemptCommit(event);
    };

    // Suppress keyup defaults too (e.g. Alt menu activation in WebView2).
    const handleKeyUp = (event: KeyboardEvent) => {
      if (event.key === "Tab") return;
      event.preventDefault();
      event.stopPropagation();
    };

    const handleBlur = () => {
      cancelRecording();
    };

    window.addEventListener("keydown", handleKeyDown, true);
    window.addEventListener("keyup", handleKeyUp, true);
    window.addEventListener("blur", handleBlur);
    return () => {
      window.removeEventListener("keydown", handleKeyDown, true);
      window.removeEventListener("keyup", handleKeyUp, true);
      window.removeEventListener("blur", handleBlur);
    };
  }, [recording, cancelRecording, attemptCommit]);

  useEffect(() => {
    if (confirmResetAll) confirmResetAllButtonRef.current?.focus();
  }, [confirmResetAll]);

  useEffect(() => {
    if (!resetFocusTarget) return;
    if (resetFocusTarget === "trigger") resetAllButtonRef.current?.focus();
    else shortcutListRef.current?.focus();
    setResetFocusTarget(null);
  }, [resetFocusTarget]);

  const startRecording = (commandId: GraphCommandId, slot: number) => {
    setRecording({ commandId, slot });
    setStaged([]);
    setRowError(null);
    setConfirmResetAll(false);
    setAnnouncement(
      `recording for ${COMMAND_META[commandId].label} — press a key combination. escape cancels.`,
    );
  };

  const handleClear = (commandId: GraphCommandId) => {
    if (recordingRef.current?.commandId === commandId) cancelRecording();
    const { bindings: currentBindings, onChange: emitChange } = latestRef.current;
    if ((currentBindings[commandId] ?? []).length === 0) return;
    emitChange(commandId, { ...currentBindings, [commandId]: [] } as GraphShortcutMap);
    setAnnouncement(`${COMMAND_META[commandId].label} shortcuts cleared — the command is unbound.`);
  };

  const handleResetRow = (commandId: GraphCommandId) => {
    if (recordingRef.current?.commandId === commandId) cancelRecording();
    const { bindings: currentBindings, onChange: emitChange } = latestRef.current;
    emitChange(commandId, {
      ...currentBindings,
      [commandId]: (platformDefaults[commandId] ?? []).map(withoutPlatforms),
    } as GraphShortcutMap);
    setAnnouncement(`${COMMAND_META[commandId].label} reset to its default shortcut.`);
  };

  const handleRequestResetAll = () => {
    if (recordingRef.current) cancelRecording();
    setConfirmResetAll(true);
    setAnnouncement("reset every shortcut to its default? confirm to continue.");
  };

  const handleConfirmResetAll = () => {
    setConfirmResetAll(false);
    onResetAll();
    setAnnouncement("every shortcut was reset to its default.");
    setResetFocusTarget("list");
  };

  const stagedText = staged.length > 0 ? `${staged.join("+")}+…` : "press a key…";

  const renderRow = (commandId: GraphCommandId) => {
    const meta = COMMAND_META[commandId];
    const commandBindings = bindings[commandId] ?? [];
    const isModified = modified[commandId];
    const armedSlot = recording?.commandId === commandId ? recording.slot : null;
    const isRecordingRow = armedSlot !== null;
    const error = rowError?.commandId === commandId ? rowError.text : null;
    const keycapCount = Math.max(commandBindings.length, armedSlot !== null ? armedSlot + 1 : 0);

    const stateLine = error
      ? `// ${error}`
      : isRecordingRow
        ? "// press a key combination — escape cancels, tab moves focus away."
        : meta.description;

    return (
      <li
        key={commandId}
        data-keybind-command={commandId}
        className={`flex flex-wrap items-center gap-x-4 gap-y-2 px-3.5 py-2.5 transition-colors duration-150 ${
          isRecordingRow ? "bg-[#ff6600]/[0.04]" : "hover:bg-[#0f0e12]/60"
        }`}
      >
        <div className="min-w-0 flex-1 basis-52">
          <div className="flex items-center gap-2">
            <span className="text-xs font-semibold text-[#f5f5f5] lowercase tracking-tight">{meta.label}</span>
            {isModified && (
              <span className="border border-[#ff6600]/30 px-1 font-mono text-[9px] tracking-normal text-[#ff6600] lowercase">
                modified
              </span>
            )}
          </div>
          <p
            className={`mt-0.5 font-mono text-[10px] tracking-normal lowercase ${
              error ? "text-[#ef4444]" : isRecordingRow ? "text-[#ff6600]" : "text-[#a0a0a5]"
            }`}
          >
            {stateLine}
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {keycapCount === 0 && (
            <button
              type="button"
              onClick={() => { startRecording(commandId, 0); }}
              aria-label={`record a shortcut for ${meta.label}, currently unbound`}
              className={ROW_BUTTON_DIM}
            >
              [ unbound ]
            </button>
          )}

          {Array.from({ length: keycapCount }, (_, index) => {
            const binding: GraphShortcutBinding | undefined = commandBindings[index];
            const isArmed = armedSlot === index;
            const formatted = binding
              ? formatGraphShortcutBinding(binding, platform).toLowerCase()
              : "";
            return (
              <button
                key={index}
                type="button"
                onClick={() => {
                  if (isArmed) cancelRecording();
                  else startRecording(commandId, index);
                }}
                aria-label={
                  isArmed
                    ? `cancel recording for ${meta.label}`
                    : binding
                      ? `rebind ${meta.label} shortcut ${index + 1} of ${commandBindings.length}, currently ${formatted}`
                      : `record a shortcut for ${meta.label}, currently unbound`
                }
                className={`min-w-[4.75rem] border px-2 py-1 font-mono text-[10px] tracking-normal lowercase transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1 ${
                  isArmed
                    ? "border-[#ff6600] bg-[#ff6600]/10 text-[#ff6600] motion-safe:animate-pulse"
                    : isModified
                      ? "border-[#e5e5e5]/25 bg-[#0f0e12] text-[#f5f5f5] hover:border-[#ff6600]/50 hover:text-[#ff6600]"
                      : "border-[#e5e5e5]/15 bg-[#0f0e12] text-[#b2b2b2] hover:border-[#ff6600]/50 hover:text-[#ff6600]"
                }`}
              >
                {isArmed ? stagedText : formatted || "[ unbound ]"}
              </button>
            );
          })}

          {commandBindings.length > 0 && commandBindings.length < MAX_BINDINGS_PER_COMMAND && armedSlot === null && (
            <button
              type="button"
              onClick={() => { startRecording(commandId, commandBindings.length); }}
              aria-label={`add another shortcut for ${meta.label}`}
              className={ROW_BUTTON_DIM}
            >
              [ + ]
            </button>
          )}

          {commandBindings.length > 0 && (
            <button
              type="button"
              onClick={() => { handleClear(commandId); }}
              aria-label={`remove all shortcuts for ${meta.label}`}
              className={ROW_BUTTON_DIM}
            >
              [ clear ]
            </button>
          )}

          {isModified && (
            <button
              type="button"
              onClick={() => { handleResetRow(commandId); }}
              aria-label={`reset ${meta.label} to its default shortcut`}
              className={ROW_BUTTON_ACCENT}
            >
              [ reset ]
            </button>
          )}
        </div>
      </li>
    );
  };

  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div className="flex min-w-0 flex-col gap-1">
          <div className="flex items-center gap-2">
            <span aria-hidden="true" className="font-mono text-[10px] tracking-normal text-[#ff6600] lowercase">
              ▸
            </span>
            <h3 className="text-sm font-semibold text-[#f5f5f5] lowercase tracking-tight">keyboard shortcuts</h3>
          </div>
          <p className="pl-4 text-[11px] text-[#b2b2b2] lowercase">
            rebind the seven graph commands. click a shortcut — or focus it and press enter — then press the new combination.
          </p>
        </div>
        {!confirmResetAll && (
          <button
            ref={resetAllButtonRef}
            type="button"
            onClick={handleRequestResetAll}
            disabled={modifiedCount === 0}
            aria-label="reset all shortcuts to their defaults"
            className="shrink-0 border border-[#e5e5e5]/20 px-4 py-1.5 font-mono text-xs tracking-normal text-[#b2b2b2] lowercase transition-colors duration-150 hover:border-[#ef4444]/40 hover:text-[#ef4444] disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
          >
            [ reset all to defaults ]
          </button>
        )}
      </div>

      {confirmResetAll && (
        <div className="flex flex-wrap items-center justify-between gap-3 border border-[#ff6600]/30 bg-[#ff6600]/5 px-4 py-3">
          <p className="font-mono text-[10px] tracking-normal text-[#ff6600] lowercase">
            // reset every graph shortcut to its default? custom bindings are cleared.
          </p>
          <div className="flex gap-2">
            <button
              ref={confirmResetAllButtonRef}
              type="button"
              onClick={handleConfirmResetAll}
              className="border border-[#ff6600]/35 bg-[#ff6600]/5 px-3 py-1.5 font-mono text-xs tracking-normal text-[#ff6600] lowercase transition-colors duration-150 hover:border-[#ff6600]/60 hover:text-[#ff8833] cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
            >
              [ yes, reset all ]
            </button>
            <button
              type="button"
              onClick={() => {
                setConfirmResetAll(false);
                setAnnouncement("reset cancelled — shortcuts were kept.");
                setResetFocusTarget("trigger");
              }}
              className="border border-[#e5e5e5]/15 px-3 py-1.5 font-mono text-xs tracking-normal text-[#b2b2b2] lowercase transition-colors duration-150 hover:border-[#e5e5e5]/30 hover:text-[#f5f5f5] cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
            >
              [ cancel ]
            </button>
          </div>
        </div>
      )}

      <div className="flex flex-col gap-2">
        <div className="flex items-center justify-between">
          <span className="font-mono text-[10px] tracking-normal text-[#b2b2b2] lowercase">graph commands</span>
          {modifiedCount > 0 && (
            <span className="font-mono text-[10px] tracking-normal text-[#ff6600] lowercase">
              {modifiedCount} modified
            </span>
          )}
        </div>
        <ul
          ref={shortcutListRef}
          tabIndex={-1}
          aria-label="graph command shortcuts"
          className="divide-y divide-[#e5e5e5]/10 border border-[#e5e5e5]/10 bg-[#0a090d] outline-none"
        >
          {GRAPH_COMMAND_IDS.map((commandId) => renderRow(commandId))}
        </ul>
      </div>

      <p role="status" aria-live="polite" className="min-h-4 font-mono text-[10px] tracking-normal text-[#a0a0a5] lowercase">
        {"// "}
        {announcement || "click a shortcut to rebind it — escape cancels a recording."}
      </p>
    </div>
  );
}
