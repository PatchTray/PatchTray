import { memo } from "react";
import { Minus, Square, X } from "lucide-react";

import appIcon from "../../src-tauri/icons/32x32.png";

type HeaderProps = {
  theme: "dark" | "light";
  isProActive: boolean;
  presets: string[];
  selectedPreset: string;
  onPresetChange: (name: string) => void;
  onLoadPreset: () => void;
  onSavePreset: () => void;
  /** Opens the save menu anchored under the caret. */
  onOpenSaveMenu: (anchor: { x: number; y: number }) => void;
  saveMenuOpen: boolean;
  onRenamePreset: () => void;
  onDeletePreset: () => void;
  onToggleTheme: () => void;
  onOpenSettings: () => void;
  onMinimizeToTray: () => void;
  onMinimize: () => void;
  onToggleMaximize: () => void;
  onClose: () => void;
};

/** Memoized to stay out of node-drag rerenders; see the note on `Sidebar`. */
export const Header = memo(function Header({
  isProActive,
  presets,
  selectedPreset,
  onPresetChange,
  onLoadPreset,
  onSavePreset,
  onOpenSaveMenu,
  saveMenuOpen,
  onRenamePreset,
  onDeletePreset,
  onOpenSettings,
  onMinimizeToTray,
  onMinimize,
  onToggleMaximize,
  onClose,
}: HeaderProps) {
  return (
    <header
      data-tauri-drag-region
      className="h-11 bg-[#0a090d] border-b border-[#e5e5e5]/10 flex items-center justify-between px-4 z-20 select-none shrink-0"
    >
      <div className="flex items-center gap-4">
        <div className="flex items-center gap-2">
          <img src={appIcon} className="h-5 w-5 object-contain" alt="" />
          <span className="font-sans text-label font-semibold tracking-tight text-[#f5f5f5] lowercase">patchtray</span>
          <span className={`font-mono text-tiny tracking-normal lowercase border px-1.5 py-0.5 ${
            isProActive
              ? "text-[#ff6600] border-[#ff6600]/30"
              : "text-[#b2b2b2]/60 border-[#b2b2b2]/20"
          }`}>
            {isProActive ? "pro" : "free"}
          </span>
        </div>

        <span className="text-[#e5e5e5]/20">│</span>

        <div className="flex items-center gap-2">
          <select
            value={selectedPreset}
            onChange={(e) => { onPresetChange(e.target.value); }}
            className="h-7 bg-[#0f0e12] font-sans text-label tracking-tight lowercase text-[#f5f5f5] border border-[#e5e5e5]/15 px-2 py-1 outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer hover:border-[#e5e5e5]/30 transition-colors"
          >
            <option value="">no preset</option>
            {presets.map((preset) => <option key={preset} value={preset}>{preset.toLowerCase()}</option>)}
          </select>

          <button
            onClick={onLoadPreset}
            disabled={!selectedPreset}
            className="h-7 px-2 font-mono text-label tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/30 disabled:opacity-30 disabled:cursor-not-allowed transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Load Preset"
          >
            [ load ]
          </button>

          {/* Split control: the body saves in place, the caret opens the
              save menu. One border around both so it reads as one control. */}
          <div className="flex h-7 items-stretch border border-[#e5e5e5]/15 transition-colors hover:border-[#e5e5e5]/30">
            <button
              onClick={onSavePreset}
              data-tour="save-preset"
              className="px-2 font-mono text-label tracking-normal lowercase text-[#b2b2b2] hover:text-[#f5f5f5] transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] focus-visible:ring-inset"
              title="Save Preset"
            >
              [ save ]
            </button>
            <span aria-hidden="true" className="w-px bg-[#e5e5e5]/15" />
            <button
              // ContextMenu dismisses itself on a document `pointerdown`,
              // which lands before `click` — so toggling on click would close
              // and instantly reopen. Toggle on pointerdown and stop the event
              // before it reaches that listener; `detail === 0` then catches
              // keyboard activation, which never fires a pointer event.
              onPointerDown={(event) => {
                event.stopPropagation();
                const rect = event.currentTarget.getBoundingClientRect();
                onOpenSaveMenu({ x: rect.right, y: rect.bottom + 4 });
              }}
              onClick={(event) => {
                if (event.detail !== 0) return;
                const rect = event.currentTarget.getBoundingClientRect();
                onOpenSaveMenu({ x: rect.right, y: rect.bottom + 4 });
              }}
              aria-haspopup="menu"
              aria-expanded={saveMenuOpen}
              aria-label="more save options"
              className={`px-1.5 font-mono text-tiny tracking-normal transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] focus-visible:ring-inset ${
                saveMenuOpen ? "text-[#ff6600]" : "text-[#b2b2b2] hover:text-[#f5f5f5]"
              }`}
              title="More save options"
            >
              ▾
            </button>
          </div>

          <button
            onClick={onRenamePreset}
            disabled={!selectedPreset}
            className="h-7 px-2 font-mono text-label tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/30 disabled:opacity-30 disabled:cursor-not-allowed transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Rename Preset"
          >
            [ rename ]
          </button>

          <button
            onClick={onDeletePreset}
            disabled={!selectedPreset}
            className="h-7 px-2 font-mono text-label tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#ef4444] hover:border-[#ef4444]/30 disabled:opacity-30 disabled:cursor-not-allowed transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Delete Preset"
          >
            [ del ]
          </button>
        </div>
      </div>

      <div className="flex items-center gap-3">
        <button
          onClick={onOpenSettings}
          className="h-7 px-2.5 font-mono text-label tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#ff6600] hover:border-[#ff6600]/30 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="ASIO Settings"
        >
          [ settings ]
        </button>

        <button
          onClick={onMinimizeToTray}
          className="h-7 px-2.5 font-mono text-label tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/30 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Minimize to Tray"
        >
          [ to tray ]
        </button>

        <span className="text-[#e5e5e5]/20">│</span>

        <div className="flex items-center gap-0.5">
          <button
            onClick={onMinimize}
            className="h-7 w-7 flex items-center justify-center text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#e5e5e5]/10 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Minimize"
          >
            <Minus className="h-3.5 w-3.5" />
          </button>
          <button
            onClick={onToggleMaximize}
            className="h-7 w-7 flex items-center justify-center text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#e5e5e5]/10 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Maximize / Restore"
          >
            <Square className="h-3 w-3" />
          </button>
          <button
            onClick={onClose}
            className="h-7 w-7 flex items-center justify-center text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#ef4444] transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Close"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </header>
  );
});
