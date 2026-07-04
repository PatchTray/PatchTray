import { useState, useMemo } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Settings, Shield, Sliders, SlidersHorizontal, X, Plug, Plus, Trash2, Search } from "lucide-react";

import type { DeviceState, LicenseInfo, PluginLibraryItem } from "../types";

type SettingsTab = "audio" | "preferences" | "plugins" | "license";

type SettingsDialogProps = {
  activeTab: SettingsTab;
  onActiveTabChange: (tab: SettingsTab) => void;
  isProActive: boolean;
  devices: string[];
  selectedDevice: string;
  onSelectedDeviceChange: (device: string) => void;
  deviceState: DeviceState;
  startWithWindows: boolean;
  onStartWithWindowsChange: (checked: boolean) => void;
  minimizeToTray: boolean;
  onMinimizeToTrayChange: (checked: boolean) => void;
  hardwareAcceleration: boolean;
  onHardwareAccelerationChange: (checked: boolean) => void;
  uiScale: number;
  onUiScaleChange: (scale: number) => void;
  licenseInfo: LicenseInfo;
  licenseKey: string;
  onLicenseKeyChange: (licenseKey: string) => void;
  mockPro: boolean;
  onMockProChange: (checked: boolean) => void;
  onActivateLicense: () => void;
  onDeactivateLicense: () => void;
  onClose: () => void;
  libraryPlugins: PluginLibraryItem[];
  pluginDirs: string[];
  onAddPluginDir: (dir: string) => void;
  onRemovePluginDir: (dir: string) => void;
  disabledPlugins: string[];
  onTogglePluginDisabled: (path: string) => void;
};

export function SettingsDialog({
  activeTab,
  onActiveTabChange,
  isProActive,
  devices,
  selectedDevice,
  onSelectedDeviceChange,
  deviceState,
  startWithWindows,
  onStartWithWindowsChange,
  minimizeToTray,
  onMinimizeToTrayChange,
  hardwareAcceleration,
  onHardwareAccelerationChange,
  uiScale,
  onUiScaleChange,
  licenseInfo,
  licenseKey,
  onLicenseKeyChange,
  mockPro,
  onMockProChange,
  onActivateLicense,
  onDeactivateLicense,
  onClose,
  libraryPlugins,
  pluginDirs,
  onAddPluginDir,
  onRemovePluginDir,
  disabledPlugins,
  onTogglePluginDisabled,
}: SettingsDialogProps) {
  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/85 backdrop-blur-sm p-6">
      <div className="w-full max-w-3xl h-[520px] flex flex-col rounded-2xl border border-neutral-800 bg-neutral-950 shadow-2xl overflow-hidden animate-in fade-in zoom-in-95 duration-150">
        <div className="h-12 border-b border-neutral-900 bg-neutral-900/30 flex items-center justify-between px-4 select-none">
          <div className="flex items-center gap-2">
            <Settings className="h-4 w-4 text-blue-500" />
            <span className="text-xs font-bold uppercase tracking-wider text-neutral-200">Settings</span>
          </div>
          <button
            onClick={onClose}
            className="p-1 hover:bg-neutral-900 rounded text-neutral-400 hover:text-neutral-100 transition duration-150 cursor-pointer"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex flex-1 min-h-0">
          <aside className="w-56 bg-neutral-900/10 border-r border-neutral-900 p-3 flex flex-col gap-1 select-none">
            <button
              onClick={() => onActiveTabChange("audio")}
              className={`flex items-center gap-2.5 px-3 py-2 text-xs font-semibold rounded-md transition text-left cursor-pointer ${activeTab === "audio" ? "bg-neutral-900 text-blue-400 border border-neutral-850" : "text-neutral-400 hover:text-neutral-200 hover:bg-neutral-900/40"}`}
            >
              <Sliders className="h-4 w-4" />
              <span>Audio Device (ASIO)</span>
            </button>

            <button
              onClick={() => onActiveTabChange("preferences")}
              className={`flex items-center gap-2.5 px-3 py-2 text-xs font-semibold rounded-md transition text-left cursor-pointer ${activeTab === "preferences" ? "bg-neutral-900 text-blue-400 border border-neutral-850" : "text-neutral-400 hover:text-neutral-200 hover:bg-neutral-900/40"}`}
            >
              <SlidersHorizontal className="h-4 w-4" />
              <span>Preferences</span>
            </button>

            <button
              onClick={() => onActiveTabChange("plugins")}
              className={`flex items-center gap-2.5 px-3 py-2 text-xs font-semibold rounded-md transition text-left cursor-pointer ${activeTab === "plugins" ? "bg-neutral-900 text-blue-400 border border-neutral-850" : "text-neutral-400 hover:text-neutral-200 hover:bg-neutral-900/40"}`}
            >
              <Plug className="h-4 w-4" />
              <span>Plugins</span>
            </button>

            <button
              onClick={() => onActiveTabChange("license")}
              className={`flex items-center justify-between px-3 py-2 text-xs font-semibold rounded-md transition text-left cursor-pointer ${activeTab === "license" ? "bg-neutral-900 text-blue-400 border border-neutral-850" : "text-neutral-400 hover:text-neutral-200 hover:bg-neutral-900/40"}`}
            >
              <div className="flex items-center gap-2.5">
                <Shield className="h-4 w-4" />
                <span>License &amp; Pro Tiers</span>
              </div>
              <span className={`text-[9px] px-1.5 py-0.5 rounded-full font-bold uppercase tracking-wide ${isProActive ? "bg-amber-500/10 text-amber-400 border border-amber-500/20" : "bg-neutral-850 text-neutral-500 border border-neutral-800"}`}>
                {isProActive ? "Pro" : "Free"}
              </span>
            </button>
          </aside>

          <main className="flex-1 overflow-y-auto p-6 bg-neutral-950 text-neutral-100">
            {activeTab === "audio" && (
              <AudioSettings
                devices={devices}
                selectedDevice={selectedDevice}
                onSelectedDeviceChange={onSelectedDeviceChange}
                deviceState={deviceState}
              />
            )}

            {activeTab === "preferences" && (
              <PreferencesSettings
                startWithWindows={startWithWindows}
                onStartWithWindowsChange={onStartWithWindowsChange}
                minimizeToTray={minimizeToTray}
                onMinimizeToTrayChange={onMinimizeToTrayChange}
                hardwareAcceleration={hardwareAcceleration}
                onHardwareAccelerationChange={onHardwareAccelerationChange}
                uiScale={uiScale}
                onUiScaleChange={onUiScaleChange}
              />
            )}

            {activeTab === "plugins" && (
              <PluginsSettings
                libraryPlugins={libraryPlugins}
                pluginDirs={pluginDirs}
                onAddPluginDir={onAddPluginDir}
                onRemovePluginDir={onRemovePluginDir}
                disabledPlugins={disabledPlugins}
                onTogglePluginDisabled={onTogglePluginDisabled}
              />
            )}

            {activeTab === "license" && (
              <LicenseSettings
                isProActive={isProActive}
                licenseInfo={licenseInfo}
                licenseKey={licenseKey}
                onLicenseKeyChange={onLicenseKeyChange}
                mockPro={mockPro}
                onMockProChange={onMockProChange}
                onActivateLicense={onActivateLicense}
                onDeactivateLicense={onDeactivateLicense}
              />
            )}
          </main>
        </div>
      </div>
    </div>
  );
}

type AudioSettingsProps = {
  devices: string[];
  selectedDevice: string;
  onSelectedDeviceChange: (device: string) => void;
  deviceState: DeviceState;
};

function AudioSettings({
  devices,
  selectedDevice,
  onSelectedDeviceChange,
  deviceState,
}: AudioSettingsProps) {
  return (
    <div className="flex flex-col gap-5">
      <div>
        <h3 className="text-sm font-bold text-neutral-200">Audio Device Settings</h3>
        <p className="text-[11px] text-neutral-500 mt-0.5">Configure driver inputs and outputs.</p>
      </div>

      <div className="grid grid-cols-12 gap-3">
        <div className="flex flex-col gap-1.5 col-span-6">
          <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">ASIO Driver</label>
          <select
            value={selectedDevice}
            onChange={(e) => onSelectedDeviceChange(e.target.value)}
            className="w-full bg-neutral-900 text-xs border border-neutral-850 rounded-md pl-3 pr-8 py-2 outline-none text-neutral-350 cursor-pointer"
          >
            {devices.length ? devices.map((device) => <option key={device} value={device}>{device}</option>) : <option value="">No devices</option>}
          </select>
        </div>

        <div className="flex flex-col gap-1.5 col-span-3">
          <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">Sample Rate</label>
          <select
            disabled
            className="w-full bg-neutral-900 text-xs border border-neutral-900 rounded-md pl-3 pr-8 py-2 outline-none text-neutral-500 cursor-not-allowed"
          >
            <option>{deviceState.sample_rate ? `${deviceState.sample_rate} Hz` : "Driver default"}</option>
          </select>
        </div>

        <div className="flex flex-col gap-1.5 col-span-3">
          <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">Buffer Size</label>
          <select
            disabled
            className="w-full bg-neutral-900 text-xs border border-neutral-900 rounded-md pl-3 pr-8 py-2 outline-none text-neutral-500 cursor-not-allowed"
          >
            <option>{deviceState.buffer_size ? `${deviceState.buffer_size} samples` : "Driver default"}</option>
          </select>
        </div>
      </div>

      <div className="text-[10px] text-neutral-500 italic -mt-2">
        Note: Sample rate and buffer size are managed by your hardware's ASIO driver panel.
      </div>
    </div>
  );
}

type PreferencesSettingsProps = {
  startWithWindows: boolean;
  onStartWithWindowsChange: (checked: boolean) => void;
  minimizeToTray: boolean;
  onMinimizeToTrayChange: (checked: boolean) => void;
  hardwareAcceleration: boolean;
  onHardwareAccelerationChange: (checked: boolean) => void;
  uiScale: number;
  onUiScaleChange: (scale: number) => void;
};

function PreferencesSettings({
  startWithWindows,
  onStartWithWindowsChange,
  minimizeToTray,
  onMinimizeToTrayChange,
  hardwareAcceleration,
  onHardwareAccelerationChange,
  uiScale,
  onUiScaleChange,
}: PreferencesSettingsProps) {
  return (
    <div className="flex flex-col gap-5">
      <div>
        <h3 className="text-sm font-bold text-neutral-200">Application Preferences</h3>
        <p className="text-[11px] text-neutral-500 mt-0.5">Adjust UI options, scaling, and execution behavior.</p>
      </div>

      <div className="border border-neutral-900 rounded-lg p-4 bg-neutral-900/10 flex flex-col gap-3.5">
        <ToggleRow
          title="Start with Windows"
          description="Launch PatchTray minimized in the system tray when logging in."
          checked={startWithWindows}
          onChange={onStartWithWindowsChange}
        />

        <div className="h-px bg-neutral-900" />

        <ToggleRow
          title="Minimize to System Tray"
          description="Closing the app window hides it to the system tray, keeping processing alive."
          checked={minimizeToTray}
          onChange={onMinimizeToTrayChange}
        />

        <div className="h-px bg-neutral-900" />

        <ToggleRow
          title="Hardware Acceleration"
          description="Use GPU rendering for modern flow diagrams and custom node animations."
          checked={hardwareAcceleration}
          onChange={onHardwareAccelerationChange}
          trackClassName="bg-neutral-855"
        />
      </div>

      <div className="border border-neutral-900 rounded-lg p-4 bg-neutral-900/10 flex flex-col gap-2">
        <div className="flex justify-between items-center text-xs">
          <span className="font-semibold text-neutral-300">User Interface Scale</span>
          <span className="font-mono text-neutral-400">{uiScale}%</span>
        </div>
        <input
          type="range"
          min="75"
          max="150"
          value={uiScale}
          onChange={(e) => onUiScaleChange(Number(e.target.value))}
          className="w-full accent-blue-500 cursor-pointer bg-neutral-800 h-1 rounded-lg"
        />
        <p className="text-[9px] text-neutral-500 mt-1">Adjust scaling level of control frames, panels, and graph sizes.</p>
      </div>
    </div>
  );
}

type LicenseSettingsProps = {
  isProActive: boolean;
  licenseInfo: LicenseInfo;
  licenseKey: string;
  onLicenseKeyChange: (licenseKey: string) => void;
  mockPro: boolean;
  onMockProChange: (checked: boolean) => void;
  onActivateLicense: () => void;
  onDeactivateLicense: () => void;
};

function LicenseSettings({
  isProActive,
  licenseInfo,
  licenseKey,
  onLicenseKeyChange,
  mockPro,
  onMockProChange,
  onActivateLicense,
  onDeactivateLicense,
}: LicenseSettingsProps) {
  return (
    <div className="flex flex-col gap-5">
      <div className="flex justify-between items-start">
        <div>
          <h3 className="text-sm font-bold text-neutral-200">License Management</h3>
          <p className="text-[11px] text-neutral-500 mt-0.5">Unlock professional features by activating your license key.</p>
        </div>
        <span className={`text-[10px] px-2 py-0.5 rounded-full font-bold uppercase tracking-wider ${isProActive ? "bg-amber-500/10 text-amber-400 border border-amber-500/20" : "bg-neutral-900 text-neutral-500 border border-neutral-850"}`}>
          {isProActive ? "Pro Active" : "Free Tier"}
        </span>
      </div>

      <div className="border border-neutral-900 rounded-lg p-4 bg-neutral-900/10 flex flex-col gap-3.5">
        {isProActive && !mockPro ? (
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-2 text-xs">
              <LicenseField label="Customer" value={licenseInfo.customer_name ?? "-"} />
              <LicenseField label="Email" value={licenseInfo.customer_email ?? "-"} />
              <LicenseField label="Edition" value={licenseInfo.edition} />
              <LicenseField label="Product" value={licenseInfo.product_name ?? "PatchTray Pro"} />
            </div>
            <button
              onClick={onDeactivateLicense}
              className="w-full bg-red-955/30 border border-red-900/50 hover:bg-red-900/20 text-xs font-semibold py-2 px-3 rounded text-red-300 transition duration-150 cursor-pointer"
            >
              Deactivate License
            </button>
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">License Key (LemonSqueezy)</label>
            <div className="flex gap-2">
              <input
                type="text"
                value={licenseKey}
                onChange={(e) => onLicenseKeyChange(e.target.value)}
                disabled={mockPro}
                placeholder={mockPro ? "Licensed Mock Pro" : "PT-XXXX-XXXX-XXXX-XXXX"}
                className="flex-1 bg-neutral-900 border border-neutral-850 rounded px-3 py-1.5 text-xs text-neutral-300 placeholder:text-neutral-600 outline-none focus:border-neutral-700 disabled:opacity-50"
              />
              <button
                disabled={!licenseKey || mockPro}
                onClick={onActivateLicense}
                className="bg-blue-600 hover:bg-blue-500 text-white font-semibold text-xs px-4 py-1.5 rounded transition shadow-sm disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer"
              >
                Activate
              </button>
            </div>
          </div>
        )}

        <div className="h-px bg-neutral-900 my-1" />

        <ToggleRow
          title="Mock Pro Status"
          description="Simulate Pro features for UI preview & development."
          checked={mockPro}
          onChange={onMockProChange}
          titleClassName="text-neutral-305"
          checkedTrackClassName="peer-checked:bg-amber-600"
        />
      </div>
    </div>
  );
}

type ToggleRowProps = {
  title: string;
  description: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  titleClassName?: string;
  trackClassName?: string;
  checkedTrackClassName?: string;
};

function ToggleRow({
  title,
  description,
  checked,
  onChange,
  titleClassName = "text-neutral-300",
  trackClassName = "bg-neutral-850",
  checkedTrackClassName = "peer-checked:bg-blue-600",
}: ToggleRowProps) {
  return (
    <div className="flex items-center justify-between">
      <div>
        <h4 className={`text-xs font-semibold ${titleClassName}`}>{title}</h4>
        <p className="text-[10px] text-neutral-500 mt-0.5">{description}</p>
      </div>
      <label className="relative inline-flex items-center cursor-pointer select-none">
        <input
          type="checkbox"
          checked={checked}
          onChange={(e) => onChange(e.target.checked)}
          className="sr-only peer"
        />
        <div className={`w-8 h-4 ${trackClassName} rounded-full peer peer-checked:after:translate-x-full after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-neutral-400 after:rounded-full after:h-3 after:w-3 after:transition-all ${checkedTrackClassName} peer-checked:after:bg-white`} />
      </label>
    </div>
  );
}

type LicenseFieldProps = {
  label: string;
  value: string;
};

function LicenseField({ label, value }: LicenseFieldProps) {
  return (
    <div>
      <span className="text-neutral-500">{label}</span>
      <div className="text-neutral-200 font-medium">{value}</div>
    </div>
  );
}

type PluginsSettingsProps = {
  libraryPlugins: PluginLibraryItem[];
  pluginDirs: string[];
  onAddPluginDir: (dir: string) => void;
  onRemovePluginDir: (dir: string) => void;
  disabledPlugins: string[];
  onTogglePluginDisabled: (path: string) => void;
};

function PluginsSettings({
  libraryPlugins,
  pluginDirs,
  onAddPluginDir,
  onRemovePluginDir,
  disabledPlugins,
  onTogglePluginDisabled,
}: PluginsSettingsProps) {
  const [newDir, setNewDir] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [selectedDeveloper, setSelectedDeveloper] = useState("all");

  const handleBrowse = async () => {
    const selected = await invoke<string | null>("pick_folder");
    if (selected) {
      setNewDir(selected);
    }
  };

  const handleAddDir = () => {
    const trimmed = newDir.trim();
    if (trimmed) {
      onAddPluginDir(trimmed);
      setNewDir("");
    }
  };

  // Get unique developers
  const developers = useMemo(() => {
    const devs = new Set<string>();
    libraryPlugins.forEach((p) => {
      if (p.developer) devs.add(p.developer);
    });
    return Array.from(devs).sort();
  }, [libraryPlugins]);

  // Filter plugins
  const displayedPlugins = useMemo(() => {
    return libraryPlugins.filter((p) => {
      const matchesSearch =
        p.name.toLowerCase().includes(searchQuery.toLowerCase()) ||
        p.path.toLowerCase().includes(searchQuery.toLowerCase());
      const matchesDev = selectedDeveloper === "all" || p.developer === selectedDeveloper;
      return matchesSearch && matchesDev;
    });
  }, [libraryPlugins, searchQuery, selectedDeveloper]);

  return (
    <div className="flex flex-col gap-6">
      <div>
        <h3 className="text-sm font-bold text-neutral-200">Plugins Management</h3>
        <p className="text-[11px] text-neutral-500 mt-0.5">
          Manage scanned VST3 plugin directories and enable/disable individual plugins.
        </p>
      </div>

      {/* Directory Management */}
      <div className="flex flex-col gap-3.5 border border-neutral-900 rounded-lg p-4 bg-neutral-900/10">
        <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">
          Scan Directories
        </label>
        
        {/* List of directories */}
        <div className="flex flex-col gap-1.5 max-h-[100px] overflow-y-auto pr-1">
          {pluginDirs.length === 0 ? (
            <div className="text-xs text-neutral-600 italic">No custom directories configured.</div>
          ) : (
            pluginDirs.map((dir) => (
              <div key={dir} className="flex items-center justify-between bg-neutral-900/50 px-2.5 py-1.5 rounded border border-neutral-850 gap-2">
                <span className="text-xs text-neutral-300 font-mono truncate">{dir}</span>
                <button
                  type="button"
                  onClick={() => onRemovePluginDir(dir)}
                  className="text-neutral-550 hover:text-rose-400 transition cursor-pointer p-0.5"
                  title="Remove directory"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>
            ))
          )}
        </div>

        {/* Add directory form */}
        <div className="flex gap-2">
          <input
            type="text"
            value={newDir}
            onChange={(e) => setNewDir(e.target.value)}
            placeholder="C:\Program Files\Common Files\VST3"
            className="flex-1 bg-neutral-900 border border-neutral-850 rounded px-3 py-1.5 text-xs text-neutral-300 placeholder:text-neutral-650 outline-none focus:border-neutral-700"
          />
          <button
            type="button"
            onClick={handleBrowse}
            className="bg-neutral-900 hover:bg-neutral-800 text-neutral-300 border border-neutral-850 hover:border-neutral-700 font-semibold text-xs px-3.5 py-1.5 rounded transition duration-150 shadow-sm cursor-pointer shrink-0"
          >
            Browse...
          </button>
          <button
            type="button"
            onClick={handleAddDir}
            disabled={!newDir.trim()}
            className="bg-blue-600 hover:bg-blue-500 text-white font-semibold text-xs px-4 py-1.5 rounded transition shadow-sm disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer flex items-center gap-1 shrink-0"
          >
            <Plus className="h-3.5 w-3.5" />
            <span>Add</span>
          </button>
        </div>
      </div>

      {/* Plugin Listing & Filters */}
      <div className="flex flex-col gap-3">
        <div className="flex items-center justify-between">
          <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">
            Scanned Plugins ({displayedPlugins.length})
          </label>
        </div>

        {/* Filters */}
        <div className="flex gap-2">
          <div className="relative flex-1">
            <Search className="absolute left-2.5 top-2 h-3.5 w-3.5 text-neutral-500" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Search plugins..."
              className="w-full bg-neutral-900 border border-neutral-850 rounded-md pl-8 pr-3 py-1.5 text-xs text-neutral-300 placeholder:text-neutral-650 outline-none focus:border-neutral-700"
            />
          </div>
          <select
            value={selectedDeveloper}
            onChange={(e) => setSelectedDeveloper(e.target.value)}
            className="bg-neutral-900 border border-neutral-850 rounded-md px-3 py-1.5 text-xs text-neutral-300 outline-none focus:border-neutral-700 max-w-[150px] cursor-pointer"
          >
            <option value="all">All Developers</option>
            {developers.map((dev) => (
              <option key={dev} value={dev}>
                {dev}
              </option>
            ))}
          </select>
        </div>

        {/* Plugin Table/List */}
        <div className="border border-neutral-900 rounded-lg bg-neutral-900/10 overflow-hidden flex flex-col max-h-[160px] min-h-[100px] overflow-y-auto">
          {displayedPlugins.length === 0 ? (
            <div className="text-xs text-neutral-600 italic p-4 text-center">No plugins match current filters.</div>
          ) : (
            <div className="divide-y divide-neutral-900">
              {displayedPlugins.map((plugin) => {
                const isDisabled = disabledPlugins.includes(plugin.path);
                return (
                  <div
                    key={plugin.path}
                    className={`flex items-center justify-between p-2.5 transition duration-155 ${
                      isDisabled ? "opacity-40 bg-neutral-900/5" : "hover:bg-neutral-900/20"
                    }`}
                  >
                    <div className="flex-1 min-w-0 pr-4 text-left">
                      <div className="text-xs font-semibold text-neutral-250 truncate">{plugin.name}</div>
                      <div className="text-[10px] text-neutral-500 truncate">
                        {plugin.developer} • {plugin.category} • <span className="font-mono text-[9px]">{plugin.path}</span>
                      </div>
                    </div>
                    <div>
                      <label className="relative inline-flex items-center cursor-pointer select-none">
                        <input
                          type="checkbox"
                          checked={!isDisabled}
                          onChange={() => onTogglePluginDisabled(plugin.path)}
                          className="sr-only peer"
                        />
                        <div className="w-8 h-4 bg-neutral-850 rounded-full peer peer-checked:after:translate-x-full after:content-[''] after:absolute after:top-[2px] after:left-[2px] after:bg-neutral-400 after:rounded-full after:h-3 after:w-3 after:transition-all peer-checked:bg-blue-600 peer-checked:after:bg-white" />
                      </label>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
