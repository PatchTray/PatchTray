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
  onRenamePreset: () => void;
  onDeletePreset: () => void;
  onToggleTheme: () => void;
  onOpenSettings: () => void;
  onMinimizeToTray: () => void;
  onMinimize: () => void;
  onToggleMaximize: () => void;
  onClose: () => void;
};

export function Header({
  isProActive,
  presets,
  selectedPreset,
  onPresetChange,
  onLoadPreset,
  onSavePreset,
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
          <span className="font-sans text-xs font-semibold tracking-tight text-[#f5f5f5] lowercase">patchtray</span>
          <span className={`font-mono text-[9px] tracking-normal lowercase border px-1.5 py-0.5 ${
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
            className="h-7 bg-[#0f0e12] font-sans text-xs tracking-tight lowercase text-[#f5f5f5] border border-[#e5e5e5]/15 px-2 py-1 outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer hover:border-[#e5e5e5]/30 transition-colors"
          >
            <option value="">no preset</option>
            {presets.map((preset) => <option key={preset} value={preset}>{preset.toLowerCase()}</option>)}
          </select>

          <button
            onClick={onLoadPreset}
            disabled={!selectedPreset}
            className="h-7 px-2 font-mono text-[10px] tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/30 disabled:opacity-30 disabled:cursor-not-allowed transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Load Preset"
          >
            [ load ]
          </button>

          <button
            onClick={onSavePreset}
            data-tour="save-preset"
            className="h-7 px-2 font-mono text-[10px] tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/30 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Save Preset"
          >
            [ save ]
          </button>

          <button
            onClick={onRenamePreset}
            disabled={!selectedPreset}
            className="h-7 px-2 font-mono text-[10px] tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/30 disabled:opacity-30 disabled:cursor-not-allowed transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Rename Preset"
          >
            [ rename ]
          </button>

          <button
            onClick={onDeletePreset}
            disabled={!selectedPreset}
            className="h-7 px-2 font-mono text-[10px] tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#ef4444] hover:border-[#ef4444]/30 disabled:opacity-30 disabled:cursor-not-allowed transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Delete Preset"
          >
            [ del ]
          </button>
        </div>
      </div>

      <div className="flex items-center gap-3">
        <button
          onClick={onOpenSettings}
          className="h-7 px-2.5 font-mono text-[10px] tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#ff6600] hover:border-[#ff6600]/30 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="ASIO Settings"
        >
          [ settings ]
        </button>

        <button
          onClick={onMinimizeToTray}
          className="h-7 px-2.5 font-mono text-[10px] tracking-normal lowercase border border-[#e5e5e5]/15 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/30 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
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
}
