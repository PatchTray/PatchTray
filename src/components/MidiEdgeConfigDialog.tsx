import { useEffect, useRef, useState } from "react";

import type { MidiChannelFilter } from "../types";
import { normalizeMidiFilter } from "../utils/graphUtils";

const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

export function MidiEdgeConfigDialog({
  filter,
  onClose,
  onSave,
  returnFocusTo,
}: {
  filter?: MidiChannelFilter;
  onClose: () => void;
  onSave: (filter?: MidiChannelFilter) => void;
  /** Persistent control that owned focus before the edge context menu opened. */
  returnFocusTo?: HTMLElement | null;
}) {
  const [channels, setChannels] = useState<number[]>(filter?.channels ?? []);
  const panelRef = useRef<HTMLElement>(null);
  const initialFocusRef = useRef<HTMLInputElement>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  useEffect(() => {
    previousFocusRef.current = returnFocusTo ??
      (document.activeElement instanceof HTMLElement ? document.activeElement : null);

    const timer = window.setTimeout(() => {
      initialFocusRef.current?.focus();
    }, 40);

    const onKeyDown = (event: KeyboardEvent) => {
      const panel = panelRef.current;
      if (!panel) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeRef.current();
        return;
      }
      if (event.key !== "Tab") return;

      const nodes = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
        (element) => !element.hasAttribute("disabled") && element.tabIndex !== -1,
      );
      if (nodes.length === 0) {
        event.preventDefault();
        panel.focus();
        return;
      }

      const first = nodes[0];
      const last = nodes[nodes.length - 1];
      const active = document.activeElement;
      if (event.shiftKey) {
        if (active === first || !panel.contains(active)) {
          event.preventDefault();
          last.focus();
        }
      } else if (active === last || !panel.contains(active)) {
        event.preventDefault();
        first.focus();
      }
    };

    // Capture phase gives the modal first ownership of Escape and Tab.
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("keydown", onKeyDown, true);
      const previousFocus = previousFocusRef.current;
      if (previousFocus && document.contains(previousFocus)) {
        previousFocus.focus();
      }
    };
    // The dialog is a fresh mount for each configured edge. Keep this effect
    // stable even when App supplies new callback identities during rerenders.
  }, []);

  const allChannels = channels.length === 0;

  return (
    <div
      className="fixed inset-0 z-[210] flex items-center justify-center bg-black/70"
      onMouseDown={onClose}
      onKeyDown={(event) => event.stopPropagation()}
    >
      <section
        ref={panelRef}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-labelledby="midi-edge-config-title"
        aria-describedby="midi-edge-config-description"
        data-midi-edge-config
        className="w-[360px] max-w-[calc(100vw-2rem)] border border-[#e5e5e5]/25 bg-[#0a090d] font-mono text-[11px] text-[#f5f5f5] outline-none"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <header className="border-b border-[#e5e5e5]/15 px-4 py-3">
          <h2 id="midi-edge-config-title" className="tracking-[0.08em]">midi route channels</h2>
          <p id="midi-edge-config-description" className="mt-1 text-[10px] text-[#b2b2b2]">allow-list uses displayed MIDI channels 1–16</p>
        </header>
        <div className="px-4 py-3">
          <label className="mb-3 flex items-center gap-2 border-b border-[#e5e5e5]/10 pb-3">
            <input
              ref={initialFocusRef}
              type="checkbox"
              checked={allChannels}
              onChange={() => setChannels([])}
            />
            all channels
          </label>
          <div className="grid grid-cols-4 gap-2" aria-label="MIDI channel allow-list">
            {Array.from({ length: 16 }, (_, index) => index + 1).map((channel) => (
              <label key={channel} className="flex items-center gap-2 border border-[#e5e5e5]/10 px-2 py-1.5">
                <input
                  type="checkbox"
                  checked={!allChannels && channels.includes(channel)}
                  onChange={(event) => setChannels((current) => {
                    const base = current.length === 0 ? [] : current;
                    return event.target.checked
                      ? [...base, channel].sort((left, right) => left - right)
                      : base.filter((candidate) => candidate !== channel);
                  })}
                />
                {channel}
              </label>
            ))}
          </div>
        </div>
        <footer className="flex justify-end gap-2 border-t border-[#e5e5e5]/15 px-4 py-3">
          <button type="button" onClick={onClose} className="border border-[#e5e5e5]/20 px-3 py-1.5 text-[#b2b2b2] hover:text-white">cancel</button>
          <button
            type="button"
            onClick={() => onSave(normalizeMidiFilter({ channels }))}
            className="border border-[#ff6600]/60 bg-[#ff6600]/10 px-3 py-1.5 text-[#ff9f43]"
          >
            apply
          </button>
        </footer>
      </section>
    </div>
  );
}
