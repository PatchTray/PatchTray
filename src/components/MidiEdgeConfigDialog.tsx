import { useEffect, useState } from "react";

import type { MidiChannelFilter } from "../types";
import { normalizeMidiFilter } from "../utils/graphUtils";

export function MidiEdgeConfigDialog({
  filter,
  onClose,
  onSave,
}: {
  filter?: MidiChannelFilter;
  onClose: () => void;
  onSave: (filter?: MidiChannelFilter) => void;
}) {
  const [channels, setChannels] = useState<number[]>(filter?.channels ?? []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  const allChannels = channels.length === 0;

  return (
    <div className="fixed inset-0 z-[210] flex items-center justify-center bg-black/70" onMouseDown={onClose}>
      <section
        role="dialog"
        aria-modal="true"
        aria-labelledby="midi-edge-config-title"
        data-midi-edge-config
        className="w-[360px] max-w-[calc(100vw-2rem)] border border-[#e5e5e5]/25 bg-[#0a090d] font-mono text-[11px] text-[#f5f5f5]"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <header className="border-b border-[#e5e5e5]/15 px-4 py-3">
          <h2 id="midi-edge-config-title" className="tracking-[0.08em]">midi route channels</h2>
          <p className="mt-1 text-[10px] text-[#b2b2b2]">allow-list uses displayed MIDI channels 1–16</p>
        </header>
        <div className="px-4 py-3">
          <label className="mb-3 flex items-center gap-2 border-b border-[#e5e5e5]/10 pb-3">
            <input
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
