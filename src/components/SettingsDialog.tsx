import { Settings, Shield, Sliders, SlidersHorizontal, X } from "lucide-react";

import { channelNames } from "../constants";
import type { DeviceState, LicenseInfo } from "../types";

type SettingsTab = "audio" | "preferences" | "license";

type SettingsDialogProps = {
  activeTab: SettingsTab;
  onActiveTabChange: (tab: SettingsTab) => void;
  isProActive: boolean;
  devices: string[];
  selectedDevice: string;
  onSelectedDeviceChange: (device: string) => void;
  deviceState: DeviceState;
  activeChannels: number[];
  onToggleChannel: (index: number) => void;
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
};

export function SettingsDialog({
  activeTab,
  onActiveTabChange,
  isProActive,
  devices,
  selectedDevice,
  onSelectedDeviceChange,
  deviceState,
  activeChannels,
  onToggleChannel,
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
                activeChannels={activeChannels}
                onToggleChannel={onToggleChannel}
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
  activeChannels: number[];
  onToggleChannel: (index: number) => void;
};

function AudioSettings({
  devices,
  selectedDevice,
  onSelectedDeviceChange,
  deviceState,
  activeChannels,
  onToggleChannel,
}: AudioSettingsProps) {
  return (
    <div className="flex flex-col gap-5">
      <div>
        <h3 className="text-sm font-bold text-neutral-200">Audio Device Settings</h3>
        <p className="text-[11px] text-neutral-500 mt-0.5">Configure driver inputs/outputs and map virtual Voicemeeter channels.</p>
      </div>

      <div className="grid grid-cols-3 gap-3">
        <div className="flex flex-col gap-1.5">
          <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">ASIO Driver</label>
          <select
            value={selectedDevice}
            onChange={(e) => onSelectedDeviceChange(e.target.value)}
            className="w-full bg-neutral-900 text-xs border border-neutral-850 rounded-md px-3 py-2 outline-none text-neutral-300 cursor-pointer"
          >
            {devices.length ? devices.map((device) => <option key={device} value={device}>{device}</option>) : <option value="">No devices</option>}
          </select>
        </div>

        <div className="flex flex-col gap-1.5">
          <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">Sample Rate</label>
          <select
            disabled
            className="w-full bg-neutral-900 text-xs border border-neutral-900 rounded-md px-3 py-2 outline-none text-neutral-500 cursor-not-allowed"
          >
            <option>{deviceState.sample_rate ? `${deviceState.sample_rate} Hz` : "Driver default"}</option>
          </select>
        </div>

        <div className="flex flex-col gap-1.5">
          <label className="text-[10px] font-bold text-neutral-500 uppercase tracking-wider">Buffer Size</label>
          <select
            disabled
            className="w-full bg-neutral-900 text-xs border border-neutral-900 rounded-md px-3 py-2 outline-none text-neutral-500 cursor-not-allowed"
          >
            <option>{deviceState.buffer_size ? `${deviceState.buffer_size} samples` : "Driver default"}</option>
          </select>
        </div>
      </div>

      <div className="text-[10px] text-neutral-500 italic -mt-2">
        Note: Sample rate and buffer size are managed by your hardware's ASIO driver panel.
      </div>

      <div className="border border-neutral-900 rounded-lg bg-neutral-900/10 overflow-hidden">
        <div className="bg-neutral-900/40 px-4 py-2 border-b border-neutral-900 flex items-center justify-between">
          <span className="text-[10px] font-bold uppercase tracking-wider text-neutral-400">Channel insert Routing Map</span>
          <span className="text-[9px] text-neutral-500 font-medium">Bypass inactive channels on hardware</span>
        </div>
        <div className="p-2 flex flex-col gap-1 max-h-[160px] overflow-y-auto">
          {channelNames.map((name, index) => {
            const isActive = activeChannels.includes(index);
            return (
              <div key={index} className="flex items-center justify-between p-1.5 hover:bg-neutral-900/30 rounded transition">
                <div className="flex items-center gap-2.5">
                  <input
                    type="checkbox"
                    id={`settings-ch-${index}`}
                    checked={isActive}
                    onChange={() => onToggleChannel(index)}
                    className="h-3.5 w-3.5 rounded border-neutral-800 bg-neutral-950 text-blue-500 focus:ring-blue-500 accent-blue-500 cursor-pointer"
                  />
                  <label htmlFor={`settings-ch-${index}`} className={`text-xs font-semibold cursor-pointer ${isActive ? "text-neutral-300" : "text-neutral-500"}`}>
                    {name}
                  </label>
                </div>
                <span className={`text-[9px] px-1.5 py-0.5 rounded ${isActive ? "bg-blue-500/10 text-blue-400 border border-blue-500/10" : "bg-neutral-900 text-neutral-500"}`}>
                  {isActive ? "Route to Graph" : "Hardware Bypass"}
                </span>
              </div>
            );
          })}
        </div>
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
