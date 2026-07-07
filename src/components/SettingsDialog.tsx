import { useState, useMemo } from "react";
import { invoke } from "@tauri-apps/api/core";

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
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/85 backdrop-blur-sm p-6 font-mono">
      <div
        className="w-full max-w-3xl flex flex-col rounded-none border border-[#e5e5e5]/15 bg-[#0f0e12] overflow-hidden animate-in fade-in zoom-in-95 duration-150"
        style={{ height: 520, maxHeight: "calc(100% - 4rem)" }}
      >
        <div className="h-12 border-b border-[#e5e5e5]/10 bg-[#0a090d] flex items-center justify-between px-4 select-none">
          <div className="flex items-center gap-2">
            <span className="text-[11px] tracking-[0.08em] text-[#f5f5f5] lowercase">settings ————————</span>
          </div>
          <button
            onClick={onClose}
            className="text-[11px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#f5f5f5] transition duration-150 cursor-pointer"
          >
            [ × ]
          </button>
        </div>

        <div className="flex flex-1 min-h-0">
          <aside className="w-56 bg-[#0a090d]/10 border-r border-[#e5e5e5]/15 p-3 flex flex-col gap-1 select-none overflow-y-auto">
            <button
              onClick={() => onActiveTabChange("audio")}
              className={`flex items-center px-3 py-2 text-xs font-semibold transition text-left cursor-pointer rounded-none border-l-2 ${
                activeTab === "audio"
                  ? "border-[#ff6600] text-[#ff6600] bg-[#0a090d]"
                  : "border-transparent text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#0a090d]/40"
              }`}
            >
              <span className="mr-1.5 w-2 text-center">{activeTab === "audio" ? "⮞" : " "}</span>
              <span className="tracking-[0.08em] lowercase">audio device (asio)</span>
            </button>

            <button
              onClick={() => onActiveTabChange("preferences")}
              className={`flex items-center px-3 py-2 text-xs font-semibold transition text-left cursor-pointer rounded-none border-l-2 ${
                activeTab === "preferences"
                  ? "border-[#ff6600] text-[#ff6600] bg-[#0a090d]"
                  : "border-transparent text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#0a090d]/40"
              }`}
            >
              <span className="mr-1.5 w-2 text-center">{activeTab === "preferences" ? "⮞" : " "}</span>
              <span className="tracking-[0.08em] lowercase">preferences</span>
            </button>

            <button
              onClick={() => onActiveTabChange("plugins")}
              className={`flex items-center px-3 py-2 text-xs font-semibold transition text-left cursor-pointer rounded-none border-l-2 ${
                activeTab === "plugins"
                  ? "border-[#ff6600] text-[#ff6600] bg-[#0a090d]"
                  : "border-transparent text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#0a090d]/40"
              }`}
            >
              <span className="mr-1.5 w-2 text-center">{activeTab === "plugins" ? "⮞" : " "}</span>
              <span className="tracking-[0.08em] lowercase">plugins</span>
            </button>

            <button
              onClick={() => onActiveTabChange("license")}
              className={`flex items-center justify-between px-3 py-2 text-xs font-semibold transition text-left cursor-pointer rounded-none border-l-2 ${
                activeTab === "license"
                  ? "border-[#ff6600] text-[#ff6600] bg-[#0a090d]"
                  : "border-transparent text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#0a090d]/40"
              }`}
            >
              <div className="flex items-center">
                <span className="mr-1.5 w-2 text-center">{activeTab === "license" ? "⮞" : " "}</span>
                <span className="tracking-[0.08em] lowercase">license &amp; pro tiers</span>
              </div>
              <span
                className={`text-[9px] px-1.5 py-0.5 rounded-none font-bold uppercase tracking-wide border ${
                  isProActive
                    ? "text-[#ff6600] border-[#ff6600]/30 bg-[#ff6600]/5"
                    : "text-[#b2b2b2]/60 border-[#b2b2b2]/20"
                }`}
              >
                {isProActive ? "pro" : "free"}
              </span>
            </button>
          </aside>

          <main className="flex-1 overflow-y-auto p-6 bg-[#0f0e12] text-[#f5f5f5]">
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
    <div className="flex flex-col gap-5 font-mono lowercase tracking-[0.08em]">
      <div>
        <h3 className="text-sm font-bold text-[#f5f5f5]">audio device settings</h3>
        <p className="text-[11px] text-[#b2b2b2] mt-0.5">configure driver inputs and outputs.</p>
      </div>

      <div className="grid grid-cols-12 gap-3">
        <div className="flex flex-col gap-1.5 col-span-6">
          <label className="text-[10px] font-bold text-[#b2b2b2] uppercase tracking-wider">asio driver</label>
          <select
            value={selectedDevice}
            onChange={(e) => onSelectedDeviceChange(e.target.value)}
            className="w-full bg-[#0a090d] text-xs border border-[#e5e5e5]/15 rounded-none pl-3 pr-8 py-2 outline-none text-[#f5f5f5] cursor-pointer tracking-[0.08em] lowercase"
          >
            {devices.length ? (
              devices.map((device) => (
                <option key={device} value={device}>
                  {device.toLowerCase()}
                </option>
              ))
            ) : (
              <option value="">no devices</option>
            )}
          </select>
        </div>

        <div className="flex flex-col gap-1.5 col-span-3">
          <label className="text-[10px] font-bold text-[#b2b2b2] uppercase tracking-wider">sample rate</label>
          <select
            disabled
            className="w-full bg-[#0a090d] text-xs border border-[#e5e5e5]/15 rounded-none pl-3 pr-8 py-2 outline-none text-[#b2b2b2]/40 cursor-not-allowed tracking-[0.08em] lowercase"
          >
            <option>{deviceState.sample_rate ? `${deviceState.sample_rate} hz` : "driver default"}</option>
          </select>
        </div>

        <div className="flex flex-col gap-1.5 col-span-3">
          <label className="text-[10px] font-bold text-[#b2b2b2] uppercase tracking-wider">buffer size</label>
          <select
            disabled
            className="w-full bg-[#0a090d] text-xs border border-[#e5e5e5]/15 rounded-none pl-3 pr-8 py-2 outline-none text-[#b2b2b2]/40 cursor-not-allowed tracking-[0.08em] lowercase"
          >
            <option>{deviceState.buffer_size ? `${deviceState.buffer_size} samples` : "driver default"}</option>
          </select>
        </div>
      </div>

      <div className="text-[10px] text-[#b2b2b2]">
        note: sample rate and buffer size are managed by your hardware's asio driver panel.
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
    <div className="flex flex-col gap-5 font-mono lowercase tracking-[0.08em]">
      <div>
        <h3 className="text-sm font-bold text-[#f5f5f5]">application preferences</h3>
        <p className="text-[11px] text-[#b2b2b2] mt-0.5">adjust ui options, scaling, and execution behavior.</p>
      </div>

      <div className="border border-[#e5e5e5]/10 bg-[#0a090d] rounded-none p-4 flex flex-col gap-3.5">
        <ToggleRow
          title="start with windows"
          description="launch patchtray minimized in the system tray when logging in."
          checked={startWithWindows}
          onChange={onStartWithWindowsChange}
        />

        <div className="h-px bg-[#e5e5e5]/10" />

        <ToggleRow
          title="minimize to system tray"
          description="closing the app window hides it to the system tray, keeping processing alive."
          checked={minimizeToTray}
          onChange={onMinimizeToTrayChange}
        />

        <div className="h-px bg-[#e5e5e5]/10" />

        <ToggleRow
          title="hardware acceleration"
          description="use gpu rendering for modern flow diagrams and custom node animations."
          checked={hardwareAcceleration}
          onChange={onHardwareAccelerationChange}
        />
      </div>

      <div className="border border-[#e5e5e5]/10 bg-[#0a090d] rounded-none p-4 flex flex-col gap-2">
        <div className="flex justify-between items-center text-xs">
          <span className="font-semibold text-[#f5f5f5]">user interface scale</span>
          <span className="font-mono text-[#b2b2b2]">{uiScale}%</span>
        </div>
        <input
          type="range"
          min="75"
          max="150"
          value={uiScale}
          onChange={(e) => onUiScaleChange(Number(e.target.value))}
          className="w-full accent-[#ff6600] cursor-pointer bg-[#0a090d] h-1 rounded-none border-none outline-none"
        />
        <p className="text-[9px] text-[#b2b2b2] mt-1">adjust scaling level of control frames, panels, and graph sizes.</p>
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
    <div className="flex flex-col gap-5 font-mono lowercase tracking-[0.08em]">
      <div className="flex justify-between items-start">
        <div>
          <h3 className="text-sm font-bold text-[#f5f5f5]">license management</h3>
          <p className="text-[11px] text-[#b2b2b2] mt-0.5">unlock professional features by activating your license key.</p>
        </div>
        <span
          className={`text-[10px] px-2 py-0.5 rounded-none font-bold uppercase tracking-wider border ${
            isProActive
              ? "text-[#ff6600] border-[#ff6600]/30 bg-[#ff6600]/5"
              : "text-[#b2b2b2]/60 border-[#b2b2b2]/20"
          }`}
        >
          {isProActive ? "pro active" : "free tier"}
        </span>
      </div>

      <div className="border border-[#e5e5e5]/10 bg-[#0a090d] rounded-none p-4 flex flex-col gap-3.5">
        {isProActive && !mockPro ? (
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-2 text-xs">
              <LicenseField label="customer" value={licenseInfo.customer_name ?? "-"} />
              <LicenseField label="email" value={licenseInfo.customer_email ?? "-"} />
              <LicenseField label="edition" value={licenseInfo.edition} />
              <LicenseField label="product" value={licenseInfo.product_name ?? "patchtray pro"} />
            </div>
            <button
              onClick={onDeactivateLicense}
              className="w-full border border-[#ef4444]/30 hover:bg-[#ef4444]/10 text-xs font-semibold py-2 px-3 rounded-none text-[#ef4444] transition duration-150 cursor-pointer tracking-[0.08em] lowercase"
            >
              [ deactivate license ]
            </button>
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            <label className="text-[10px] font-bold text-[#b2b2b2] uppercase tracking-wider">license key (lemonsqueezy)</label>
            <div className="flex gap-2">
              <input
                type="text"
                value={licenseKey}
                onChange={(e) => onLicenseKeyChange(e.target.value)}
                disabled={mockPro}
                placeholder={mockPro ? "licensed mock pro" : "pt-xxxx-xxxx-xxxx-xxxx"}
                className="flex-1 bg-[#0a090d] border border-[#e5e5e5]/15 rounded-none px-3 py-1.5 text-xs text-[#f5f5f5] placeholder:text-[#b2b2b2]/40 outline-none focus:border-[#ff6600]/40 disabled:opacity-50 tracking-[0.08em] lowercase"
              />
              <button
                disabled={!licenseKey || mockPro}
                onClick={onActivateLicense}
                className="bg-[#ff6600] hover:bg-[#ff8833] text-black font-semibold text-xs px-4 py-1.5 rounded-none transition disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer tracking-[0.08em] lowercase"
              >
                [ activate ]
              </button>
            </div>
          </div>
        )}

        <div className="h-px bg-[#e5e5e5]/10 my-1" />

        <ToggleRow
          title="mock pro status"
          description="simulate pro features for ui preview & development."
          checked={mockPro}
          onChange={onMockProChange}
          titleClassName="text-[#f5f5f5]"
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
};

function ToggleRow({
  title,
  description,
  checked,
  onChange,
  titleClassName = "text-[#f5f5f5]",
}: ToggleRowProps) {
  return (
    <div className="flex items-center justify-between font-mono lowercase tracking-[0.08em]">
      <div className="text-left">
        <h4 className={`text-xs font-semibold ${titleClassName}`}>{title}</h4>
        <p className="text-[10px] text-[#b2b2b2] mt-0.5">{description}</p>
      </div>
      <button
        type="button"
        onClick={() => onChange(!checked)}
        className={`w-4 h-4 border flex items-center justify-center cursor-pointer shrink-0 transition-colors ${
          checked
            ? "bg-[#ff6600] border-[#ff6600]"
            : "border-[#e5e5e5]/30 bg-[#0a090d]"
        }`}
      >
        {checked && <span className="text-white text-[10px] font-bold">×</span>}
      </button>
    </div>
  );
}

type LicenseFieldProps = {
  label: string;
  value: string;
};

function LicenseField({ label, value }: LicenseFieldProps) {
  return (
    <div className="font-mono lowercase tracking-[0.08em]">
      <span className="text-[#b2b2b2]">{label}</span>
      <div className="text-[#f5f5f5] font-medium">{value}</div>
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

  const developers = useMemo(() => {
    const devs = new Set<string>();
    libraryPlugins.forEach((p) => {
      if (p.developer) devs.add(p.developer);
    });
    return Array.from(devs).sort();
  }, [libraryPlugins]);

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
    <div className="flex flex-col gap-6 font-mono lowercase tracking-[0.08em]">
      <div>
        <h3 className="text-sm font-bold text-[#f5f5f5]">plugins management</h3>
        <p className="text-[11px] text-[#b2b2b2] mt-0.5">
          manage scanned vst3 plugin directories and enable/disable individual plugins.
        </p>
      </div>

      <div className="flex flex-col gap-3.5 border border-[#e5e5e5]/10 bg-[#0a090d] rounded-none p-4">
        <label className="text-[10px] font-bold text-[#b2b2b2] uppercase tracking-wider">
          scan directories
        </label>

        <div className="flex flex-col gap-1.5 max-h-[100px] overflow-y-auto pr-1">
          {pluginDirs.length === 0 ? (
            <div className="text-xs text-[#b2b2b2]/40">no custom directories configured.</div>
          ) : (
            pluginDirs.map((dir) => (
              <div
                key={dir}
                className="flex items-center justify-between bg-[#0a090d] px-2.5 py-1.5 rounded-none border border-[#e5e5e5]/10 gap-2"
              >
                <span className="text-xs text-[#f5f5f5] font-mono truncate">{dir}</span>
                <button
                  type="button"
                  onClick={() => onRemovePluginDir(dir)}
                  className="text-[#b2b2b2] hover:text-[#ef4444] transition cursor-pointer text-xs font-mono tracking-[0.08em] lowercase"
                  title="remove directory"
                >
                  [ × ]
                </button>
              </div>
            ))
          )}
        </div>

        <div className="flex gap-2">
          <input
            type="text"
            value={newDir}
            onChange={(e) => setNewDir(e.target.value)}
            placeholder="c:\program files\common files\vst3"
            className="flex-1 bg-[#0a090d] border border-[#e5e5e5]/15 rounded-none px-3 py-1.5 text-xs text-[#f5f5f5] placeholder:text-[#b2b2b2]/40 outline-none focus:border-[#ff6600]/40 tracking-[0.08em] lowercase"
          />
          <button
            type="button"
            onClick={handleBrowse}
            className="bg-[#0a090d] hover:bg-[#0f0e12] text-[#f5f5f5] border border-[#e5e5e5]/15 hover:border-[#ff6600]/40 font-semibold text-xs px-3.5 py-1.5 rounded-none transition duration-150 cursor-pointer shrink-0 tracking-[0.08em] lowercase"
          >
            [ browse... ]
          </button>
          <button
            type="button"
            onClick={handleAddDir}
            disabled={!newDir.trim()}
            className="bg-[#ff6600] hover:bg-[#ff8833] text-black font-semibold text-xs px-4 py-1.5 rounded-none transition disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer flex items-center gap-1 shrink-0 tracking-[0.08em] lowercase"
          >
            <span>[ add ]</span>
          </button>
        </div>
      </div>

      <div className="flex flex-col gap-3">
        <div className="flex items-center justify-between">
          <label className="text-[10px] font-bold text-[#b2b2b2] uppercase tracking-wider">
            scanned plugins ({displayedPlugins.length})
          </label>
        </div>

        <div className="flex gap-2">
          <div className="relative flex-1">
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="search plugins..."
              className="w-full bg-[#0a090d] border border-[#e5e5e5]/15 rounded-none px-3 py-1.5 text-xs text-[#f5f5f5] placeholder:text-[#b2b2b2]/40 outline-none focus:border-[#ff6600]/40 tracking-[0.08em] lowercase"
            />
          </div>
          <select
            value={selectedDeveloper}
            onChange={(e) => setSelectedDeveloper(e.target.value)}
            className="bg-[#0a090d] border border-[#e5e5e5]/15 rounded-none px-3 py-1.5 text-xs text-[#f5f5f5] outline-none focus:border-[#ff6600]/40 max-w-[150px] cursor-pointer tracking-[0.08em] lowercase"
          >
            <option value="all">all developers</option>
            {developers.map((dev) => (
              <option key={dev} value={dev}>
                {dev.toLowerCase()}
              </option>
            ))}
          </select>
        </div>

        <div className="border border-[#e5e5e5]/10 bg-[#0a090d] rounded-none overflow-hidden flex flex-col max-h-[160px] min-h-[100px] overflow-y-auto">
          {displayedPlugins.length === 0 ? (
            <div className="text-xs text-[#b2b2b2]/40 p-4 text-center">no plugins match current filters.</div>
          ) : (
            <div className="divide-y divide-[#e5e5e5]/10">
              {displayedPlugins.map((plugin) => {
                const isDisabled = disabledPlugins.includes(plugin.path);
                return (
                  <div
                    key={plugin.path}
                    className={`flex items-center justify-between p-2.5 transition duration-155 ${
                      isDisabled ? "opacity-40 bg-[#0a090d]/5" : "hover:bg-[#0a090d]/40"
                    }`}
                  >
                    <div className="flex-1 min-w-0 pr-4 text-left">
                      <div className="text-xs font-semibold text-[#f5f5f5] truncate">{plugin.name.toLowerCase()}</div>
                      <div className="text-[10px] text-[#b2b2b2] truncate">
                        {plugin.developer.toLowerCase()} • {plugin.category.toLowerCase()} •{" "}
                        <span className="font-mono text-[9px]">{plugin.path.toLowerCase()}</span>
                      </div>
                    </div>
                    <div>
                      <button
                        type="button"
                        onClick={() => onTogglePluginDisabled(plugin.path)}
                        className={`w-4 h-4 border flex items-center justify-center cursor-pointer shrink-0 transition-colors ${
                          !isDisabled
                            ? "bg-[#ff6600] border-[#ff6600]"
                            : "border-[#e5e5e5]/30 bg-[#0a090d]"
                        }`}
                      >
                        {!isDisabled && <span className="text-white text-[10px] font-bold">×</span>}
                      </button>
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
