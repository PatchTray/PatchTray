import { FolderOpen, Minimize2, Minus, Moon, Save, Settings, Square, Sun, Trash2, X } from "lucide-react";

import appIcon from "../../src-tauri/icons/32x32.png";

type HeaderProps = {
  theme: "dark" | "light";
  isProActive: boolean;
  presets: string[];
  selectedPreset: string;
  onPresetChange: (name: string) => void;
  onLoadPreset: () => void;
  onSavePreset: () => void;
  onDeletePreset: () => void;
  onToggleTheme: () => void;
  onOpenSettings: () => void;
  onMinimizeToTray: () => void;
  onMinimize: () => void;
  onToggleMaximize: () => void;
  onClose: () => void;
};

export function Header({
  theme,
  isProActive,
  presets,
  selectedPreset,
  onPresetChange,
  onLoadPreset,
  onSavePreset,
  onDeletePreset,
  onToggleTheme,
  onOpenSettings,
  onMinimizeToTray,
  onMinimize,
  onToggleMaximize,
  onClose,
}: HeaderProps) {
  return (
    <header
      data-tauri-drag-region
      className="h-14 bg-card border-b border-border flex items-center justify-between px-4 z-20 shadow-sm transition-colors duration-200 select-none shrink-0"
    >
      <div className="flex items-center gap-4">
        <div className="flex items-center gap-2">
          <img src={appIcon} className="h-8 w-8 object-contain rounded-lg" alt="PatchTray Logo" />
          <div className="flex items-center gap-1.5">
            <span className="font-bold tracking-tight text-lg text-foreground leading-none">PatchTray</span>
            <span className={`text-[10px] font-semibold border px-1.5 py-0.5 rounded-full uppercase tracking-wider leading-none translate-y-[1px] ${
              isProActive
                ? "bg-amber-500/10 text-amber-500 border-amber-500/20"
                : "bg-neutral-500/10 text-neutral-500 border-neutral-500/20"
            }`}
            >
              {isProActive ? "Pro" : "Free"}
            </span>
          </div>
        </div>

        <div className="h-6 w-px bg-border" />

        <div className="flex items-center gap-2">
          <select
            value={selectedPreset}
            onChange={(e) => onPresetChange(e.target.value)}
            className="h-9 bg-secondary text-secondary-foreground text-sm font-medium border border-border px-3 py-1.5 rounded-md outline-none cursor-pointer hover:bg-accent/80 transition"
          >
            <option value="">No Preset</option>
            {presets.map((preset) => <option key={preset} value={preset}>{preset}</option>)}
          </select>

          <button
            onClick={onLoadPreset}
            disabled={!selectedPreset}
            className="h-9 w-9 flex items-center justify-center rounded-md border border-border bg-secondary hover:bg-accent text-muted-foreground hover:text-foreground disabled:opacity-40 disabled:cursor-not-allowed transition-colors cursor-pointer"
            title="Load Preset"
          >
            <FolderOpen className="h-4 w-4" />
          </button>

          <button
            onClick={onSavePreset}
            className="h-9 w-9 flex items-center justify-center rounded-md border border-border bg-secondary hover:bg-accent text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
            title="Save Preset"
          >
            <Save className="h-4 w-4" />
          </button>

          <button
            onClick={onDeletePreset}
            disabled={!selectedPreset}
            className="h-9 w-9 flex items-center justify-center rounded-md border border-border bg-secondary hover:bg-accent hover:text-rose-500 text-muted-foreground disabled:opacity-40 disabled:cursor-not-allowed transition-colors cursor-pointer"
            title="Delete Preset"
          >
            <Trash2 className="h-4 w-4" />
          </button>
        </div>
      </div>

      <div className="flex items-center gap-3">
        <button
          onClick={onToggleTheme}
          className="h-9 w-9 flex items-center justify-center hover:bg-secondary rounded-md transition border border-border text-muted-foreground hover:text-foreground cursor-pointer"
          title="Toggle Light/Dark Theme"
        >
          {theme === "dark" ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
        </button>

        <button
          onClick={onOpenSettings}
          className="h-9 w-9 flex items-center justify-center hover:bg-secondary rounded-md transition border border-border text-muted-foreground hover:text-foreground cursor-pointer"
          title="ASIO Settings"
        >
          <Settings className="h-4 w-4" />
        </button>

        <button
          onClick={onMinimizeToTray}
          className="h-9 px-3 flex items-center gap-1.5 hover:bg-secondary text-muted-foreground hover:text-foreground text-sm font-medium border border-border rounded-md transition cursor-pointer"
          title="Minimize to Tray"
        >
          <Minimize2 className="h-4 w-4" />
          <span>To Tray</span>
        </button>

        <div className="h-6 w-px bg-border" />

        <div className="flex items-center gap-0.5">
          <button
            onClick={onMinimize}
            className="h-8 w-8 flex items-center justify-center hover:bg-secondary rounded text-muted-foreground hover:text-foreground transition duration-150 cursor-pointer"
            title="Minimize"
          >
            <Minus className="h-3.5 w-3.5" />
          </button>
          <button
            onClick={onToggleMaximize}
            className="h-8 w-8 flex items-center justify-center hover:bg-secondary rounded text-muted-foreground hover:text-foreground transition duration-150 cursor-pointer"
            title="Maximize / Restore"
          >
            <Square className="h-3.5 w-3.5" />
          </button>
          <button
            onClick={onClose}
            className="h-8 w-8 flex items-center justify-center hover:bg-red-600 hover:text-white rounded text-muted-foreground transition duration-150 cursor-pointer"
            title="Close"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </header>
  );
}
