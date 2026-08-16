import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";

import type {
  AudioDeviceConfig,
  DeviceBinding,
  DeviceCatalogSnapshot,
  DeviceCapabilities,
  DeviceState,
  DeviceAffinity,
  FontSizeSetting,
  LicenseInfo,
  LicenseRecoveryRequestResult,
  MidiControlBinding,
  MidiControlBindingRecord,
  MidiControlDeviceState,
  MidiControlIssue,
  MidiInputCatalog,
  PluginLibraryItem,
  VoiceMeeterObservation,
} from "../types";
import {
  FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION,
  FREE_TIER_PRESET_LIMIT,
  FREE_TIER_VST3_NODE_LIMIT,
  PATCHTRAY_PRICING_URL,
} from "../constants";
import { isHeldMutedSession } from "../audio/deviceSessionPresentation";
import { pluginPathIsDisabled } from "../app/pluginQuarantine";
import {
  detectGraphPlatform,
  type GraphCommandId,
  type GraphPlatform,
  type GraphShortcutMap,
} from "../app/graphCommands";
import { DevicePicker } from "./DevicePicker";
import { KeybindSettings } from "./KeybindSettings";
import { MidiControlSettings } from "./MidiControlSettings";
import { HelpTip, PanelSection, SwitchField } from "./controls/SettingsFields";
import type { UpdateUiState } from "./UpdateUi";
import { getGraphSnapshot, useGraphRevision, useGraphStructureRevision } from "../stores/graphStore";
import { serializeGraph } from "../utils/graphUtils";
import appIcon from "../../src-tauri/icons/32x32.png";

// The generated notices contain roughly 440 KiB of license text. Keep that
// data out of the initial WebView2 parse/heap and load it only when requested.
const LicensesDialog = lazy(async () => {
  const module = await import("./LicensesDialog");
  return { default: module.LicensesDialog };
});

export type SettingsTab = "audio" | "preferences" | "keyboard" | "midi" | "plugins" | "license" | "about";

type SettingsDialogProps = {
  activeTab: SettingsTab;
  onActiveTabChange: (tab: SettingsTab) => void;
  isProActive: boolean;
  /** Device affinity is part of the serialized graph sent at apply time. */
  currentDeviceAffinity?: DeviceAffinity;
  deviceCatalog?: DeviceCatalogSnapshot | null;
  deviceCapabilities?: DeviceCapabilities | null;
  onDeviceApplied?: (config: AudioDeviceConfig, capabilities: DeviceCapabilities) => void;
  onBindingsRemapped?: (bindings: Record<string, DeviceBinding>) => void;
  deviceState: DeviceState;
  voiceMeeterObservation?: VoiceMeeterObservation | null;
  matchDeviceSampleRateOnStartup: boolean;
  onMatchDeviceSampleRateOnStartupChange: (checked: boolean) => void;
  startWithWindows: boolean;
  onStartWithWindowsChange: (checked: boolean) => void;
  minimizeToTray: boolean;
  onMinimizeToTrayChange: (checked: boolean) => void;
  hardwareAcceleration: boolean;
  onHardwareAccelerationChange: (checked: boolean) => void;
  uiScale: number;
  onUiScaleChange: (scale: number) => void;
  /** Installed system font family names (from `list_system_fonts`). */
  systemFonts: string[];
  uiFontFamily: string;
  monoFontFamily: string;
  fontSize: FontSizeSetting;
  onUiFontFamilyChange: (family: string) => void;
  onMonoFontFamilyChange: (family: string) => void;
  onFontSizeChange: (size: FontSizeSetting) => void;
  onResetFontSettings: () => void;
  licenseInfo: LicenseInfo;
  licenseKey: string;
  onLicenseKeyChange: (licenseKey: string) => void;
  onActivateLicense: () => Promise<boolean>;
  onDeactivateLicense: () => void;
  onRefreshLicense: () => Promise<boolean>;
  onRequestLicenseRecovery: (email: string) => Promise<LicenseRecoveryRequestResult>;
  onConfirmLicenseRecovery: (email: string, code: string) => Promise<boolean>;
  onClose: () => void;
  libraryPlugins: PluginLibraryItem[];
  pluginDirs: string[];
  onAddPluginDir: (dir: string) => void;
  onRemovePluginDir: (dir: string) => void;
  disabledPlugins: string[];
  onTogglePluginDisabled: (path: string) => void | Promise<void>;
  currentVersion: string;
  updateState: UpdateUiState;
  onCheckForUpdates: () => void;
  onInstallUpdate: () => void;
  onReplayGuide?: () => void;
  /**
   * Graph keyboard-shortcut settings (the "keyboard" tab). All five must be
   * provided for the tab to become editable; until then it shows a note.
   * `graphShortcutBindings` is the effective table from
   * `resolveGraphShortcutBindings(overrides, platform)`, and
   * `onGraphShortcutsChange` receives the edited command plus the full
   * effective map after the edit (emitted entries never carry `platforms`).
   */
  graphShortcutBindings?: GraphShortcutMap;
  graphShortcutDefaults?: GraphShortcutMap;
  graphShortcutPlatform?: GraphPlatform;
  onGraphShortcutsChange?: (commandId: GraphCommandId, nextBindings: GraphShortcutMap) => void;
  onGraphShortcutsResetAll?: () => void;
  midiControlBindings: readonly MidiControlBindingRecord[];
  midiControlIssues: readonly MidiControlIssue[];
  midiControlRootIssue?: MidiControlIssue;
  midiInputCatalog: MidiInputCatalog;
  midiControlDeviceStates: readonly MidiControlDeviceState[];
  midiControlFocusBindingId?: string;
  onMidiControlBindingsChange: (bindings: MidiControlBindingRecord[]) => void | Promise<unknown>;
  onMidiControlLearn: (origin: HTMLElement | null) => void;
  onMidiControlRelearn: (binding: MidiControlBinding, targetLabel: string, origin: HTMLElement | null) => void;
  onMidiControlConfirm: (message: string) => Promise<boolean>;
};

const TABS: { id: SettingsTab; label: string }[] = [
  { id: "audio", label: "audio device" },
  { id: "preferences", label: "preferences" },
  { id: "keyboard", label: "keyboard" },
  { id: "midi", label: "midi control" },
  { id: "plugins", label: "plugins" },
  { id: "license", label: "license & pro tiers" },
  { id: "about", label: "about" },
];

export function SettingsDialog({
  activeTab,
  onActiveTabChange,
  isProActive,
  deviceState,
  voiceMeeterObservation,
  matchDeviceSampleRateOnStartup,
  onMatchDeviceSampleRateOnStartupChange,
  startWithWindows,
  onStartWithWindowsChange,
  minimizeToTray,
  onMinimizeToTrayChange,
  hardwareAcceleration,
  onHardwareAccelerationChange,
  uiScale,
  onUiScaleChange,
  systemFonts,
  uiFontFamily,
  monoFontFamily,
  fontSize,
  onUiFontFamilyChange,
  onMonoFontFamilyChange,
  onFontSizeChange,
  onResetFontSettings,
  licenseInfo,
  licenseKey,
  onLicenseKeyChange,
  onActivateLicense,
  onDeactivateLicense,
  onRefreshLicense,
  onRequestLicenseRecovery,
  onConfirmLicenseRecovery,
  onClose,
  libraryPlugins,
  pluginDirs,
  onAddPluginDir,
  onRemovePluginDir,
  disabledPlugins,
  onTogglePluginDisabled,
  currentVersion,
  updateState,
  onCheckForUpdates,
  onInstallUpdate,
  onReplayGuide,
  currentDeviceAffinity,
  deviceCatalog,
  deviceCapabilities,
  onDeviceApplied,
  onBindingsRemapped,
  graphShortcutBindings,
  graphShortcutDefaults,
  graphShortcutPlatform,
  onGraphShortcutsChange,
  onGraphShortcutsResetAll,
  midiControlBindings,
  midiControlIssues,
  midiControlRootIssue,
  midiInputCatalog,
  midiControlDeviceStates,
  midiControlFocusBindingId,
  onMidiControlBindingsChange,
  onMidiControlLearn,
  onMidiControlRelearn,
  onMidiControlConfirm,
}: SettingsDialogProps) {
  // Semantic MIDI-control rendering should not wake for position-only drag
  // frames. Position-bearing serialization and VoiceMeeter warnings use the
  // full revision so an open dialog still sees the latest graph layout.
  const graphStructureRevision = useGraphStructureRevision();
  const graphRevision = useGraphRevision();
  const semanticGraph = useMemo(() => getGraphSnapshot(), [graphStructureRevision]);
  const positionGraph = useMemo(() => getGraphSnapshot(), [graphRevision]);
  const semanticNodes = semanticGraph.nodes;
  const semanticEdges = semanticGraph.edges;
  const sessionGraphJson = useMemo(
    () => serializeGraph(
      positionGraph.nodes,
      positionGraph.edges,
      currentDeviceAffinity,
      midiControlBindings,
    ),
    [currentDeviceAffinity, midiControlBindings, positionGraph],
  );
  const getCurrentGraphJson = useCallback(() => {
    const snapshot = getGraphSnapshot();
    return serializeGraph(snapshot.nodes, snapshot.edges, currentDeviceAffinity, midiControlBindings);
  }, [currentDeviceAffinity, midiControlBindings]);
  // Only used when the caller does not inject an explicit platform.
  const detectedGraphPlatform = useMemo(() => detectGraphPlatform(), []);
  const tabRefs = useRef<Record<SettingsTab, HTMLButtonElement | null>>({
    audio: null,
    preferences: null,
    keyboard: null,
    midi: null,
    plugins: null,
    license: null,
    about: null,
  });

  useEffect(() => {
    tabRefs.current[activeTab]?.focus();
    // We only want to focus on initial mount and tab changes, not after user-driven focus moves.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleTabKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>, currentIndex: number) => {
    const last = TABS.length - 1;
    let nextIndex: number | null = null;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") {
      nextIndex = currentIndex === last ? 0 : currentIndex + 1;
    } else if (event.key === "ArrowUp" || event.key === "ArrowLeft") {
      nextIndex = currentIndex === 0 ? last : currentIndex - 1;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = last;
    }
    if (nextIndex !== null) {
      event.preventDefault();
      onActiveTabChange(TABS[nextIndex].id);
      tabRefs.current[TABS[nextIndex].id]?.focus();
    }
  };

  return (
    <div
      className="fixed inset-0 z-[130] flex items-center justify-center bg-black/80 p-6 font-sans"
      role="presentation"
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-dialog-title"
        className="w-full max-w-[68rem] min-h-[480px] max-h-[calc(100%-4rem)] flex flex-col border border-[#e5e5e5]/15 bg-[#0f0e12] overflow-hidden motion-safe:animate-[impeccable-dialog-in_150ms_cubic-bezier(0.16,1,0.3,1)]"
      >
        <div className="h-11 shrink-0 border-b border-[#e5e5e5]/10 bg-[#0a090d] flex items-center justify-between px-4 select-none">
          <div className="flex items-center gap-2">
            <span
              id="settings-dialog-title"
              className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase"
            >
              system
            </span>
            <span className="font-mono text-label tracking-normal text-[#3a3a41]">——————</span>
            <span className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
              settings
            </span>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="close settings"
            className="font-mono text-label tracking-normal text-[#b2b2b2] hover:text-[#f5f5f5] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1 transition-colors duration-150 cursor-pointer rounded-none"
          >
            [ × ]
          </button>
        </div>

        <div className="flex flex-1 min-h-0">
          <aside className="w-56 border-r border-[#e5e5e5]/15 bg-[#0a090d] p-2 flex flex-col gap-0.5 select-none overflow-y-auto">
            <div
              role="tablist"
              aria-orientation="vertical"
              aria-label="settings sections"
              className="flex flex-col gap-0.5"
            >
              {TABS.map((tab, index) => {
                const isActive = activeTab === tab.id;
                return (
                  <button
                    key={tab.id}
                    ref={(node) => {
                      tabRefs.current[tab.id] = node;
                    }}
                    type="button"
                    role="tab"
                    id={`settings-tab-${tab.id}`}
                    aria-selected={isActive}
                    aria-controls={`settings-panel-${tab.id}`}
                    tabIndex={isActive ? 0 : -1}
                    onClick={() => { onActiveTabChange(tab.id); }}
                    onKeyDown={(event) => handleTabKeyDown(event, index)}
                    className={`group flex items-center gap-2 px-3 py-2 text-label font-medium text-left transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] ${
                      isActive
                        ? "bg-[#0f0e12] text-[#ff6600]"
                        : "text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#0f0e12]/60"
                    }`}
                  >
                    <span
                      aria-hidden="true"
                      className={`font-mono w-2 text-center text-label ${
                        isActive ? "text-[#ff6600]" : "text-transparent group-hover:text-[#3a3a41]"
                      }`}
                    >
                      ›
                    </span>
                    <span className="tracking-tight lowercase flex-1">{tab.label}</span>
                    {tab.id === "license" && (
                      <span
                        className={`font-mono text-tiny tracking-normal lowercase border px-1.5 py-0.5 ${
                          isProActive
                            ? "text-[#ff6600] border-[#ff6600]/30"
                            : "text-[#b2b2b2]/60 border-[#b2b2b2]/20"
                        }`}
                      >
                        {isProActive ? "pro" : "free"}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </aside>

          {/* @container so the audio panel can fold its inspector rail back
              under the catalog when the dialog is too narrow to split. */}
          <main
            className={`@container flex-1 min-h-0 bg-[#0f0e12] text-[#f5f5f5] lowercase tracking-tight ${
              activeTab === "audio" ? "overflow-hidden" : "overflow-y-auto p-6"
            }`}
          >
            {activeTab === "audio" && (
              <div
                role="tabpanel"
                id="settings-panel-audio"
                aria-labelledby="settings-tab-audio"
                className="flex h-full flex-col overflow-y-auto @2xl:min-h-0 @2xl:overflow-hidden"
              >
                <AudioSettings
                  deviceState={deviceState}
                  voiceMeeterObservation={voiceMeeterObservation}
                  sessionGraphJson={sessionGraphJson}
                  getGraphJson={getCurrentGraphJson}
                  deviceCatalog={deviceCatalog}
                  deviceCapabilities={deviceCapabilities}
                  onDeviceApplied={onDeviceApplied}
                  onBindingsRemapped={onBindingsRemapped}
                  matchDeviceSampleRateOnStartup={matchDeviceSampleRateOnStartup}
                  onMatchDeviceSampleRateOnStartupChange={onMatchDeviceSampleRateOnStartupChange}
                />
              </div>
            )}

            {activeTab === "preferences" && (
              <div
                role="tabpanel"
                id="settings-panel-preferences"
                aria-labelledby="settings-tab-preferences"
                className="max-w-3xl"
              >
                <PreferencesSettings
                  startWithWindows={startWithWindows}
                  onStartWithWindowsChange={onStartWithWindowsChange}
                  minimizeToTray={minimizeToTray}
                  onMinimizeToTrayChange={onMinimizeToTrayChange}
                  hardwareAcceleration={hardwareAcceleration}
                  onHardwareAccelerationChange={onHardwareAccelerationChange}
                  uiScale={uiScale}
                  onUiScaleChange={onUiScaleChange}
                  systemFonts={systemFonts}
                  uiFontFamily={uiFontFamily}
                  monoFontFamily={monoFontFamily}
                  fontSize={fontSize}
                  onUiFontFamilyChange={onUiFontFamilyChange}
                  onMonoFontFamilyChange={onMonoFontFamilyChange}
                  onFontSizeChange={onFontSizeChange}
                  onResetFontSettings={onResetFontSettings}
                  onReplayGuide={onReplayGuide}
                />
              </div>
            )}

            {activeTab === "keyboard" && (
              <div
                role="tabpanel"
                id="settings-panel-keyboard"
                aria-labelledby="settings-tab-keyboard"
                className="max-w-3xl"
              >
                {graphShortcutBindings && graphShortcutDefaults && onGraphShortcutsChange && onGraphShortcutsResetAll ? (
                  <KeybindSettings
                    bindings={graphShortcutBindings}
                    defaults={graphShortcutDefaults}
                    platform={graphShortcutPlatform ?? detectedGraphPlatform}
                    onChange={onGraphShortcutsChange}
                    onResetAll={onGraphShortcutsResetAll}
                  />
                ) : (
                  <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
                    // keyboard shortcut editing is not available in this build.
                  </p>
                )}
              </div>
            )}

            {activeTab === "midi" && (
              <div
                role="tabpanel"
                id="settings-panel-midi"
                aria-labelledby="settings-tab-midi"
              >
                <MidiControlSettings
                  nodes={semanticNodes}
                  edges={semanticEdges}
                  bindings={midiControlBindings}
                  issues={midiControlIssues}
                  rootIssue={midiControlRootIssue}
                  midiCatalog={midiInputCatalog}
                  deviceStates={midiControlDeviceStates}
                  focusBindingId={midiControlFocusBindingId}
                  onBindingsChange={onMidiControlBindingsChange}
                  onLearn={onMidiControlLearn}
                  onRelearn={onMidiControlRelearn}
                  onConfirm={onMidiControlConfirm}
                />
              </div>
            )}

            {activeTab === "plugins" && (
              <div
                role="tabpanel"
                id="settings-panel-plugins"
                aria-labelledby="settings-tab-plugins"
                className="max-w-3xl"
              >
                <PluginsSettings
                  libraryPlugins={libraryPlugins}
                  pluginDirs={pluginDirs}
                  onAddPluginDir={onAddPluginDir}
                  onRemovePluginDir={onRemovePluginDir}
                  disabledPlugins={disabledPlugins}
                  onTogglePluginDisabled={onTogglePluginDisabled}
                />
              </div>
            )}

            {activeTab === "license" && (
              <div
                role="tabpanel"
                id="settings-panel-license"
                aria-labelledby="settings-tab-license"
                className="max-w-3xl"
              >
                <LicenseSettings
                  isProActive={isProActive}
                  licenseInfo={licenseInfo}
                  licenseKey={licenseKey}
                  onLicenseKeyChange={onLicenseKeyChange}
                  onActivateLicense={onActivateLicense}
                  onDeactivateLicense={onDeactivateLicense}
                  onRefreshLicense={onRefreshLicense}
                  onRequestLicenseRecovery={onRequestLicenseRecovery}
                  onConfirmLicenseRecovery={onConfirmLicenseRecovery}
                />
              </div>
            )}

            {activeTab === "about" && (
              <div
                role="tabpanel"
                id="settings-panel-about"
                aria-labelledby="settings-tab-about"
                className="max-w-3xl"
              >
                <AboutSettings
                  currentVersion={currentVersion}
                  updateState={updateState}
                  onCheckForUpdates={onCheckForUpdates}
                  onInstallUpdate={onInstallUpdate}
                />
              </div>
            )}
          </main>
        </div>
      </div>
    </div>
  );
}

type UpdatesSettingsProps = {
  currentVersion: string;
  state: UpdateUiState;
  onCheck: () => void;
  onInstall: () => void;
};

function UpdatesSettings({ currentVersion, state, onCheck, onInstall }: UpdatesSettingsProps) {
  const isInstalling = ["downloading", "verifying", "preparing", "installing"].includes(state.phase);
  const isChecking = state.phase === "checking";

  return (
    <div className="flex flex-col gap-6">
      <SectionHeader
        title="application updates"
        description="check for new patchtray releases and install them when you are ready."
      />

      <SectionCard>
        <div className="flex items-center justify-between gap-4">
          <div className="flex flex-col gap-0.5">
            <span className="text-label font-semibold text-[#f5f5f5] lowercase tracking-tight">
              installed version
            </span>
            <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
              patchtray {currentVersion || "version unavailable"}
            </span>
          </div>
          <button
            type="button"
            onClick={onCheck}
            disabled={isChecking || isInstalling}
            aria-label={isChecking ? "checking for updates" : "check for updates"}
            className="shrink-0 border border-[#e5e5e5]/20 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/40 disabled:opacity-40 disabled:cursor-wait transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-label tracking-normal"
          >
            [ {isChecking ? "checking…" : "check for updates"} ]
          </button>
        </div>

        {state.phase === "up_to_date" && (
          <p role="status" className="font-mono text-label tracking-normal text-[#00ff66] lowercase">
            // patchtray is up to date
          </p>
        )}

        {state.phase === "error" && state.operation === "check" && (
          <p role="alert" className="font-mono text-label tracking-normal text-[#ef6666] lowercase">
            // update check failed: {state.error ?? "unknown error"}
          </p>
        )}
      </SectionCard>

      {state.phase === "available" && state.version && (
        <section
          aria-label={`patchtray ${state.version} update available`}
          className="border border-[#ff6600]/30 bg-[#0a090d] p-4 flex flex-col gap-3.5"
        >
          <div className="flex items-start justify-between gap-4">
            <div className="flex flex-col gap-1">
              <span className="font-mono text-label tracking-normal text-[#ff6600] lowercase">
                update available
              </span>
              <span className="text-body font-semibold text-[#f5f5f5] lowercase tracking-tight">
                patchtray {state.version}
              </span>
            </div>
            <button
              type="button"
              onClick={onInstall}
              className="shrink-0 border border-[#ff6600]/35 bg-[#ff6600]/5 text-[#ff6600] hover:text-[#f5f5f5] hover:border-[#ff6600]/60 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-label tracking-normal"
            >
              [ install update ]
            </button>
          </div>
          {state.notes && (
            <p className="max-h-28 overflow-y-auto border-l border-[#ff6600]/40 pl-3 font-mono text-label leading-relaxed tracking-normal text-[#b2b2b2]">
              {state.notes}
            </p>
          )}
          <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
            // patchtray will shut down safely, then open the installer
          </p>
        </section>
      )}

      {isInstalling && (
        <p role="status" className="font-mono text-label tracking-normal text-[#ff6600] lowercase">
          // update installation is in progress
        </p>
      )}
    </div>
  );
}

type AboutSettingsProps = {
  currentVersion: string;
  updateState: UpdateUiState;
  onCheckForUpdates: () => void;
  onInstallUpdate: () => void;
};

function AboutSettings({
  currentVersion,
  updateState,
  onCheckForUpdates,
  onInstallUpdate,
}: AboutSettingsProps) {
  const [licensesOpen, setLicensesOpen] = useState(false);

  return (
    <div className="flex flex-col gap-6">
      <SectionHeader
        title="about patchtray"
        description="a visual vst3 host for live audio."
      />

      <SectionCard>
        <div className="flex items-center gap-3">
          <img src={appIcon} className="h-8 w-8 object-contain" alt="" />
          <span className="flex-1 text-body font-semibold text-[#f5f5f5] lowercase tracking-tight">
            patchtray
          </span>
          <span className="font-mono text-tiny tracking-normal lowercase border px-1.5 py-0.5 text-[#ff6600] border-[#ff6600]/30">
            v{currentVersion}
          </span>
        </div>
        <Hairline />
        <div className="flex flex-col gap-1.5">
          <VersionRow label="patchtray" value={currentVersion} />
          <VersionRow label="juce" value="8.0.14" />
          <VersionRow label="tauri" value="2" />
          <VersionRow label="react" value="19" />
          <VersionRow label="steinberg vst3 sdk" value="bundled" />
        </div>
        <p className="normal-case select-text text-label text-[#a0a0a5]">
          © 2026 CyR1en (Ethan Bacurio). All rights reserved.
        </p>
      </SectionCard>

      <UpdatesSettings
        currentVersion={currentVersion}
        state={updateState}
        onCheck={onCheckForUpdates}
        onInstall={onInstallUpdate}
      />

      <SectionHeader
        title="legal & notices"
        description="trademark attributions and open-source licenses."
      />

      <SectionCard>
        <p className="normal-case select-text text-label leading-relaxed text-[#b2b2b2]">
          VST is a registered trademark of Steinberg Media Technologies GmbH.
        </p>
        <button
          type="button"
          onClick={() => { setLicensesOpen(true); }}
          className="self-start border border-[#e5e5e5]/20 text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/40 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-label tracking-normal"
        >
          [ third-party licenses ]
        </button>
      </SectionCard>

      {licensesOpen && (
        <Suspense fallback={null}>
          <LicensesDialog open onClose={() => { setLicensesOpen(false); }} />
        </Suspense>
      )}
    </div>
  );
}

function VersionRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between gap-4">
      <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
        {label}
      </span>
      <span className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
        {value}
      </span>
    </div>
  );
}

function SectionHeader({ title, description }: { title: string; description: string }) {
  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center gap-2">
        <span className="font-mono text-label tracking-normal text-[#ff6600] lowercase">▸</span>
        <h3 className="text-body font-semibold text-[#f5f5f5] lowercase tracking-tight">{title}</h3>
      </div>
      <p className="text-label text-[#b2b2b2] lowercase pl-4">{description}</p>
    </div>
  );
}

function FieldLabel({ htmlFor, children }: { htmlFor?: string; children: ReactNode }) {
  return (
    <label
      htmlFor={htmlFor}
      className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase"
    >
      {children}
    </label>
  );
}

function SectionCard({ children }: { children: ReactNode }) {
  return (
    <div className="border border-[#e5e5e5]/10 bg-[#0a090d] p-4 flex flex-col gap-3.5">
      {children}
    </div>
  );
}

function Hairline() {
  return <div aria-hidden="true" className="h-px bg-[#e5e5e5]/10" />;
}

const FONT_SIZE_STEPS = ["small", "default", "large"] as const;

/**
 * Options for a font-family picker: "system default" (empty string) first,
 * then every installed family. If the applied family is not in the backend
 * list — e.g. the list is empty in sandboxed builds, or the preference
 * outlives a font uninstall — it is appended so the select still shows what
 * is currently applied.
 */
function fontPickerOptions(systemFonts: string[], current: string): string[] {
  const options = [""];
  for (const family of systemFonts) {
    if (!options.includes(family)) options.push(family);
  }
  if (current && !options.includes(current)) options.push(current);
  return options;
}

type FontFamilyPickerProps = {
  id: string;
  value: string;
  systemFonts: string[];
  onChange: (family: string) => void;
};

/**
 * Styled native select for font family names. Native so a long font list
 * scrolls (and type-searches) for free; restyled flat, dark, zero-radius
 * with a custom chevron so it reads as part of the settings chrome.
 */
function FontFamilyPicker({ id, value, systemFonts, onChange }: FontFamilyPickerProps) {
  return (
    <div className="relative w-full max-w-[17rem]">
      <select
        id={id}
        value={value}
        onChange={(event) => { onChange(event.target.value); }}
        className="w-full appearance-none bg-[#0a090d] border border-[#e5e5e5]/15 px-3 py-1.5 pr-8 font-mono text-label tracking-normal text-[#f5f5f5] lowercase outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] cursor-pointer"
      >
        {fontPickerOptions(systemFonts, value).map((family) => (
          <option key={family} value={family}>
            {family === "" ? "system default" : family}
          </option>
        ))}
      </select>
      <span
        aria-hidden="true"
        className="pointer-events-none absolute right-2.5 top-1/2 -translate-y-1/2 font-mono text-label leading-none text-[#b2b2b2]"
      >
        ⮟
      </span>
    </div>
  );
}

type FontSizeSegmentedControlProps = {
  value: FontSizeSetting;
  onChange: (size: FontSizeSetting) => void;
};

/**
 * Three-step segmented scale for the app-wide text tokens. Matches the
 * design system's segmented spec: flat, connected, zero radius, orange fill
 * on the active step, orange focus ring on the rest.
 */
function FontSizeSegmentedControl({ value, onChange }: FontSizeSegmentedControlProps) {
  return (
    <div
      role="group"
      aria-label="font size"
      className="inline-flex border border-[#e5e5e5]/15 bg-[#0a090d]"
    >
      {FONT_SIZE_STEPS.map((size, index) => {
        const active = size === value;
        return (
          <button
            key={size}
            type="button"
            aria-pressed={active}
            onClick={() => { onChange(size); }}
            className={`font-mono text-label tracking-normal lowercase px-3 py-1.5 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] ${
              index > 0 ? "border-l border-[#e5e5e5]/15" : ""
            } ${
              active
                ? "bg-[#ff6600] text-[#0a090d] focus-visible:outline-[#0a090d]"
                : "text-[#b2b2b2] hover:text-[#f5f5f5] focus-visible:outline-[#ff6600]"
            }`}
          >
            {size}
          </button>
        );
      })}
    </div>
  );
}

type AudioSettingsProps = {
  deviceState: DeviceState;
  voiceMeeterObservation?: VoiceMeeterObservation | null;
  sessionGraphJson: string;
  getGraphJson?: () => string;
  deviceCatalog?: DeviceCatalogSnapshot | null;
  deviceCapabilities?: DeviceCapabilities | null;
  onDeviceApplied?: (config: AudioDeviceConfig, capabilities: DeviceCapabilities) => void;
  onBindingsRemapped?: (bindings: Record<string, DeviceBinding>) => void;
  matchDeviceSampleRateOnStartup: boolean;
  onMatchDeviceSampleRateOnStartupChange: (checked: boolean) => void;
};

function voiceMeeterInsertWarnings(graphJson: string, observation?: VoiceMeeterObservation | null): string[] {
  if (!observation || observation.status !== "connected") return [];
  try {
    const graph = JSON.parse(graphJson) as {
      nodes?: Array<{ id: string; type: string; label?: string; device_binding?: { channels?: number[] } }>;
      connections?: Array<{ target: string }>;
    };
    const connectedTargets = new Set((graph.connections ?? []).map((connection) => connection.target));
    const returned = new Set<number>();
    const warnings: string[] = [];
    for (const node of graph.nodes ?? []) {
      if (node.type !== "output" || !connectedTargets.has(node.id)) continue;
      const channels = node.device_binding?.channels ?? [];
      channels.forEach((channel) => returned.add(channel));
      const disabled = channels.filter((channel) => !observation.patch_insert[channel]);
      if (disabled.length) {
        warnings.push(`PatchTray routes “${node.label ?? node.id}” to ${disabled.map((c) => c + 1).join("+")}, but VoiceMeeter PATCH INSERT is OFF. This chain is processing nothing.`);
      }
    }
    const orphaned = observation.patch_insert
      .map((enabled, channel) => enabled && !returned.has(channel) ? channel + 1 : null)
      .filter((channel): channel is number => channel !== null);
    if (orphaned.length) {
      warnings.unshift(`VoiceMeeter PATCH INSERT is ON for ${orphaned.join("+")}, but PatchTray has no routed return. That strip is silent.`);
    }
    return warnings;
  } catch {
    return [];
  }
}

function AudioSettings({
  deviceState,
  voiceMeeterObservation,
  sessionGraphJson,
  getGraphJson,
  deviceCatalog,
  deviceCapabilities,
  onDeviceApplied,
  onBindingsRemapped,
  matchDeviceSampleRateOnStartup,
  onMatchDeviceSampleRateOnStartupChange,
}: AudioSettingsProps) {
  const running = deviceState.status === "Running";
  // An interrupted session still owns its exact device identity and bindings.
  // Keep this card mounted so the VoiceMeeter engine state, the V17/V18
  // warnings, and [ copy diagnostics ] stay reachable while audio is muted —
  // that is precisely when a user needs them.
  const interrupted = isHeldMutedSession(deviceState);
  const vmWarnings = voiceMeeterInsertWarnings(sessionGraphJson, voiceMeeterObservation);
  const diagnostics = JSON.stringify({ device: deviceState, voicemeeter: voiceMeeterObservation ?? "unavailable" }, null, 2);
  return (
    <div className="flex flex-col @2xl:h-full @2xl:min-h-0">
      <div className="shrink-0 px-6 pt-6 pb-5">
        <SectionHeader
          title="audio device settings"
          description="choose one complete input/output device session. capabilities are probed when you select a row."
        />
      </div>

      <DevicePicker
        layout="split"
        confirmLabel="[ apply device ]"
        getGraphJson={getGraphJson}
        initialCatalog={deviceCatalog}
        initialCapabilities={deviceCapabilities}
        voiceMeeterObservation={voiceMeeterObservation}
        onApplied={onDeviceApplied}
        onBindingsRemapped={onBindingsRemapped}
        railOptions={
          <SwitchField
            compact
            id="audio-match-device-rate-on-startup"
            title="match device sample rate on startup"
            description="on the next launch, use the device's current sample rate instead of requiring its last saved rate. enabled by default."
            checked={matchDeviceSampleRateOnStartup}
            onChange={onMatchDeviceSampleRateOnStartupChange}
          />
        }
        railFooter={
          (running || interrupted) && (
            <PanelSection label="session">
              <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
                // {running ? "currently open" : "muted, holding"}: {deviceState.driver_name || "unknown device"}
                {deviceState.sample_rate ? ` · ${deviceState.sample_rate} hz` : ""}
                {deviceState.buffer_size ? ` · ${deviceState.buffer_size} samples` : ""}
                {running
                  ? ` · ${(deviceState.input_latency ?? 0) + (deviceState.output_latency ?? 0)} samples hardware latency`
                  : ""}
              </p>
              {interrupted && deviceState.error_message &&
                <p role="alert" data-device-error-code={deviceState.error_code} className="text-label text-[#ff9f43]">
                  {deviceState.error_message.toLowerCase()}
                </p>}
              {deviceState.retry_delay_ms != null && <p className="text-label text-[#ff9f43]">reconnecting in {deviceState.retry_delay_ms} ms</p>}
              {voiceMeeterObservation && <p data-vm-status={voiceMeeterObservation.status} className="font-mono text-label text-[#a0a0a5]">
                VoiceMeeter: {voiceMeeterObservation.status}
                {voiceMeeterObservation.a1_device_name ? ` · A1 ${voiceMeeterObservation.a1_device_name}` : ""}
                {voiceMeeterObservation.option_sample_rate_hz ? ` · ${voiceMeeterObservation.option_sample_rate_hz} hz` : " · engine stopped"}
              </p>}
              {vmWarnings.map((warning) => <p key={warning} role="alert" className="text-label text-[#ff9f43]">{warning}</p>)}
              {!voiceMeeterObservation && deviceState.driver_name.toLowerCase().includes("voicemeeter") &&
                <p role="alert" className="text-label text-[#ff9f43]">PatchTray cannot read VoiceMeeter PATCH INSERT switches. Any enabled strip without a returned output pair will be silent.</p>}
              <button type="button" className="self-start font-mono text-tiny text-[#ff6600]" onClick={() => void navigator.clipboard.writeText(diagnostics)}>
                [ copy diagnostics ]
              </button>
            </PanelSection>
          )
        }
      />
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
  /**
   * Font customization contract (rendered by the font UI section; the
   * designer destructures these). Values/state live in App and are threaded
   * through SettingsDialog unchanged.
   */
  systemFonts: string[];
  uiFontFamily: string;
  monoFontFamily: string;
  fontSize: FontSizeSetting;
  onUiFontFamilyChange: (family: string) => void;
  onMonoFontFamilyChange: (family: string) => void;
  onFontSizeChange: (size: FontSizeSetting) => void;
  onResetFontSettings: () => void;
  onReplayGuide?: () => void;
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
  systemFonts,
  uiFontFamily,
  monoFontFamily,
  fontSize,
  onUiFontFamilyChange,
  onMonoFontFamilyChange,
  onFontSizeChange,
  onResetFontSettings,
  onReplayGuide,
}: PreferencesSettingsProps) {
  return (
    <div className="flex flex-col gap-6">
      <SectionHeader
        title="application preferences"
        description="adjust ui options, scaling, and execution behavior. settings persist across launches."
      />

      <SectionCard>
        <SwitchField
          id="pref-start-with-windows"
          title="start with windows"
          description="launch patchtray minimized in the system tray when logging in."
          checked={startWithWindows}
          onChange={onStartWithWindowsChange}
        />
        <Hairline />
        <SwitchField
          id="pref-minimize-to-tray"
          title="minimize to system tray"
          description="closing the app window hides it to the system tray, keeping processing alive."
          checked={minimizeToTray}
          onChange={onMinimizeToTrayChange}
        />
        <Hairline />
        <SwitchField
          id="pref-hardware-acceleration"
          title="animated signal flow"
          description="animate live routing cables. turn this off to reduce renderer and gpu activity."
          checked={hardwareAcceleration}
          onChange={onHardwareAccelerationChange}
        />
      </SectionCard>

      <div className="flex flex-col gap-2 border border-[#e5e5e5]/10 bg-[#0a090d] p-4">
        <div className="flex items-center justify-between">
          <FieldLabel htmlFor="pref-ui-scale">user interface scale</FieldLabel>
          <span className="font-mono text-label tracking-normal text-[#f5f5f5]">
            {uiScale}%
          </span>
        </div>
        <input
          id="pref-ui-scale"
          type="range"
          min={75}
          max={150}
          step={5}
          value={uiScale}
          onChange={(event) => { onUiScaleChange(Number(event.target.value)); }}
          aria-label={`user interface scale, ${uiScale} percent`}
          className="w-full h-1 bg-[#0a090d] border border-[#e5e5e5]/10 outline-none cursor-pointer appearance-none rounded-none accent-[#ff6600] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
        />
        <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
          // scale the canvas, control frames, and panel density between 75% and 150%.
        </p>
      </div>

      <SectionHeader
        title="font"
        description="choose the typefaces and text scale used across the interface."
      />

      <SectionCard>
        <div className="flex items-center justify-between gap-4">
          <div className="flex items-center gap-1.5">
            <FieldLabel htmlFor="pref-ui-font">ui font</FieldLabel>
            <HelpTip
              label="ui font"
              text="the sans family for prose, sentences, and interface text."
            />
          </div>
          <FontFamilyPicker
            id="pref-ui-font"
            value={uiFontFamily}
            systemFonts={systemFonts}
            onChange={onUiFontFamilyChange}
          />
        </div>
        <Hairline />
        <div className="flex items-center justify-between gap-4">
          <div className="flex items-center gap-1.5">
            <FieldLabel htmlFor="pref-mono-font">mono font</FieldLabel>
            <HelpTip
              label="mono font"
              text="the monospace family for labels, values, and numeric readouts."
            />
          </div>
          <FontFamilyPicker
            id="pref-mono-font"
            value={monoFontFamily}
            systemFonts={systemFonts}
            onChange={onMonoFontFamilyChange}
          />
        </div>
        <Hairline />
        <div className="flex items-center justify-between gap-4">
          <div className="flex items-center gap-1.5">
            <FieldLabel>font size</FieldLabel>
            <HelpTip
              label="font size"
              text="scales every text token across the interface in three steps."
            />
          </div>
          <FontSizeSegmentedControl value={fontSize} onChange={onFontSizeChange} />
        </div>
        <Hairline />
        <button
          type="button"
          onClick={onResetFontSettings}
          aria-label="reset font settings to system defaults"
          className="self-start border border-[#e5e5e5]/15 px-4 py-1.5 font-mono text-label tracking-normal text-[#b2b2b2] lowercase transition-colors duration-150 hover:border-[#e5e5e5]/30 hover:text-[#f5f5f5] cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
        >
          [ reset to default ]
        </button>
      </SectionCard>

      {onReplayGuide && (
        <div className="flex flex-col gap-2 border border-[#e5e5e5]/10 bg-[#0a090d] p-4">
          <div className="flex items-center justify-between">
            <FieldLabel>interactive guide</FieldLabel>
          </div>
          <button
            type="button"
            onClick={onReplayGuide}
            className="self-start border border-[#ff6600]/30 text-[#ff6600] hover:text-[#ff8833] hover:border-[#ff6600]/50 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-label tracking-normal"
          >
            [ replay guide ]
          </button>
          <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
            // restart the interactive canvas guide from step 1
          </p>
        </div>
      )}
    </div>
  );
}

type LicenseSettingsProps = {
  isProActive: boolean;
  licenseInfo: LicenseInfo;
  licenseKey: string;
  onLicenseKeyChange: (licenseKey: string) => void;
  onActivateLicense: () => Promise<boolean>;
  onDeactivateLicense: () => void;
  onRefreshLicense: () => Promise<boolean>;
  onRequestLicenseRecovery: (email: string) => Promise<LicenseRecoveryRequestResult>;
  onConfirmLicenseRecovery: (email: string, code: string) => Promise<boolean>;
};

function LicenseSettings({
  isProActive,
  licenseInfo,
  licenseKey,
  onLicenseKeyChange,
  onActivateLicense,
  onDeactivateLicense,
  onRefreshLicense,
  onRequestLicenseRecovery,
  onConfirmLicenseRecovery,
}: LicenseSettingsProps) {
  const [activating, setActivating] = useState(false);
  const [activationFailed, setActivationFailed] = useState(false);
  const [renewalChecking, setRenewalChecking] = useState(false);
  const [renewalNotFound, setRenewalNotFound] = useState(false);
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const [recoveryStep, setRecoveryStep] = useState<"email" | "code">("email");
  const [recoveryEmail, setRecoveryEmail] = useState("");
  const [recoveryCode, setRecoveryCode] = useState("");
  const [recoveryBusy, setRecoveryBusy] = useState(false);
  const [recoveryMessage, setRecoveryMessage] = useState("");
  const [recoveryError, setRecoveryError] = useState("");
  const [purchaseOpening, setPurchaseOpening] = useState(false);
  const [purchaseOpenFailed, setPurchaseOpenFailed] = useState(false);

  const handleOpenPurchasePage = async () => {
    if (purchaseOpening) return;
    setPurchaseOpening(true);
    setPurchaseOpenFailed(false);
    try {
      await openUrl(PATCHTRAY_PRICING_URL);
    } catch {
      setPurchaseOpenFailed(true);
    } finally {
      setPurchaseOpening(false);
    }
  };

  const handleActivate = async () => {
    if (activating) return;
    setActivating(true);
    setActivationFailed(false);
    try {
      setActivationFailed(!(await onActivateLicense()));
    } catch {
      setActivationFailed(true);
    } finally {
      setActivating(false);
    }
  };

  const handleDeactivate = () => {
    setActivationFailed(false);
    onDeactivateLicense();
  };

  const handleRefresh = async () => {
    if (renewalChecking) return;
    setRenewalChecking(true);
    setRenewalNotFound(false);
    try {
      setRenewalNotFound(!(await onRefreshLicense()));
    } finally {
      setRenewalChecking(false);
    }
  };

  const closeRecovery = () => {
    if (recoveryBusy) return;
    setRecoveryOpen(false);
    setRecoveryStep("email");
    setRecoveryCode("");
    setRecoveryMessage("");
    setRecoveryError("");
  };

  const handleRecoveryRequest = async () => {
    const email = recoveryEmail.trim();
    if (!email || recoveryBusy) return;
    setRecoveryBusy(true);
    setRecoveryError("");
    try {
      const result = await onRequestLicenseRecovery(email);
      const minutes = Math.max(1, Math.ceil(result.expires_in_seconds / 60));
      setRecoveryMessage(`${result.message} the code expires in ${minutes} minutes.`);
      setRecoveryStep("code");
    } catch {
      setRecoveryError("recovery request failed. check your network connection and try again.");
    } finally {
      setRecoveryBusy(false);
    }
  };

  const handleRecoveryConfirm = async () => {
    const code = recoveryCode.replace(/[^a-z0-9]/gi, "").toUpperCase();
    if (code.length !== 10 || recoveryBusy) return;
    setRecoveryBusy(true);
    setRecoveryError("");
    try {
      if (await onConfirmLicenseRecovery(recoveryEmail.trim(), code)) {
        setRecoveryOpen(false);
        setRecoveryStep("email");
        setRecoveryCode("");
        setRecoveryMessage("");
      } else {
        setRecoveryError("recovery did not activate patchtray pro. request a new code and try again.");
      }
    } catch {
      setRecoveryError("that recovery code is invalid or expired. request a new code and try again.");
    } finally {
      setRecoveryBusy(false);
    }
  };

  const isAdminManaged = licenseInfo.management_mode === "admin";

  return (
    <div className="flex flex-col gap-6">
      <div className="flex items-start justify-between gap-4">
        <SectionHeader
          title="license management"
          description={`activate a license key to unlock the pro edition. the free tier is limited to ${FREE_TIER_VST3_NODE_LIMIT} vst3 nodes and ${FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION} device input/output node per direction.`}
        />
        <span
          aria-label={isProActive ? "pro edition active" : "free edition"}
          className={`font-mono text-tiny tracking-normal lowercase border px-1.5 py-0.5 shrink-0 ${
            isProActive
              ? "text-[#ff6600] border-[#ff6600]/30"
              : "text-[#b2b2b2]/60 border-[#b2b2b2]/20"
          }`}
        >
          {isProActive ? "pro active" : "free tier"}
        </span>
      </div>

      {!isProActive && !isAdminManaged && (
        <div className="flex flex-col gap-3.5 border border-[#ff6600]/25 bg-[#0a090d] p-4">
          <h4 className="text-body font-semibold lowercase tracking-tight text-[#f5f5f5]">
            patchtray pro
          </h4>
          <Hairline />
          <div className="grid grid-cols-[auto_7rem_7rem] justify-start items-baseline gap-x-8 gap-y-1.5">
            <span aria-hidden="true" />
            <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
              free
            </span>
            <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
              pro
            </span>
            <TierLimitRow
              label="vst3 nodes"
              free={String(FREE_TIER_VST3_NODE_LIMIT)}
              pro="unlimited"
            />
            <TierLimitRow
              label="device i/o nodes"
              free={`${FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION} per direction`}
              pro="unlimited"
            />
            <TierLimitRow
              label="presets"
              free={String(FREE_TIER_PRESET_LIMIT)}
              pro="unlimited"
            />
          </div>
          <button
            type="button"
            disabled={purchaseOpening}
            onClick={() => { void handleOpenPurchasePage(); }}
            aria-label="buy patchtray pro, opens patchtray.io in your browser"
            className="w-full border border-[#ff6600]/40 bg-[#ff6600]/10 px-3 py-2 font-mono text-label tracking-normal text-[#ff6600] lowercase transition-colors duration-150 hover:border-[#ff6600]/60 hover:bg-[#ff6600]/15 hover:text-[#ff8833] disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px]"
          >
            {purchaseOpening
              ? "[ opening browser… ]"
              : licenseInfo.status
                ? "[ renew patchtray pro ↗ ]"
                : "[ buy patchtray pro ↗ ]"}
          </button>
          {purchaseOpenFailed ? (
            <p role="alert" className="font-mono text-label tracking-normal text-[#ef4444] lowercase">
              // could not open your browser. visit{" "}
              <span className="select-text normal-case text-[#f5f5f5]">{PATCHTRAY_PRICING_URL}</span>{" "}
              manually.
            </p>
          ) : (
            <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
              // opens patchtray.io in your browser. your key arrives by email — paste it below to
              activate this device.
            </p>
          )}
        </div>
      )}

      <SectionCard>
        {isProActive ? (
          <div className="flex flex-col gap-3.5">
            <div className="grid grid-cols-2 gap-x-6 gap-y-3">
              <LicenseField label="customer" value={licenseInfo.customer_name ?? "—"} />
              <LicenseField label="email" value={licenseInfo.customer_email ?? "—"} />
              <LicenseField label="edition" value={licenseInfo.edition} />
              <LicenseField
                label="product"
                value={licenseInfo.product_name ?? "patchtray pro"}
              />
              <LicenseField label="provider" value={licenseInfo.provider ?? "patchtray"} />
              <LicenseField
                label="management"
                value={isAdminManaged ? "admin managed" : "customer managed"}
              />
              <LicenseField label="status" value={licenseInfo.status ?? "active"} />
              <LicenseField
                label="devices"
                value={licenseInfo.max_activations ? `up to ${licenseInfo.max_activations}` : "—"}
              />
              <LicenseField
                label="offline until"
                value={formatLicenseDate(licenseInfo.valid_until)}
              />
            </div>
            <button
              type="button"
              onClick={handleDeactivate}
              className="w-full border border-[#ef4444]/30 hover:bg-[#ef4444]/10 px-3 py-1.5 font-mono text-label tracking-normal text-[#ef4444] transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ef4444] focus-visible:outline-offset-[-2px] lowercase"
            >
              [ deactivate license ]
            </button>
          </div>
        ) : isAdminManaged ? (
          <div className="flex flex-col gap-3.5">
            <p
              role="status"
              className="border border-[#f59e0b]/25 bg-[#f59e0b]/5 px-3 py-2 font-mono text-label tracking-normal text-[#f59e0b] lowercase"
            >
              // this admin-managed license is {licenseInfo.status?.replaceAll("_", " ") ?? "inactive"}.
              renewal can only be completed by a patchtray administrator. the protected key remains on this device.
            </p>
            <div className="grid grid-cols-2 gap-x-6 gap-y-3">
              <LicenseField label="email" value={licenseInfo.customer_email ?? "—"} />
              <LicenseField label="management" value="admin managed" />
              <LicenseField label="edition" value={licenseInfo.edition} />
              <LicenseField label="status" value={licenseInfo.status ?? "inactive"} />
            </div>
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {licenseInfo.status && (
              <p
                role="status"
                className="border border-[#f59e0b]/25 bg-[#f59e0b]/5 px-3 py-2 font-mono text-label tracking-normal text-[#f59e0b] lowercase"
              >
                // stored license status: {licenseInfo.status.replaceAll("_", " ")}. reconnect and activate again to refresh access.
              </p>
            )}
            <FieldLabel htmlFor="settings-license-key">patchtray license key</FieldLabel>
            <div className="flex gap-2">
              <input
                id="settings-license-key"
                type="text"
                value={licenseKey}
                onChange={(event) => {
                  setActivationFailed(false);
                  onLicenseKeyChange(event.target.value);
                }}
                placeholder="pt-xxxx-xxxx-xxxx-xxxx"
                aria-describedby="settings-license-key-help"
                autoComplete="off"
                spellCheck={false}
                className="flex-1 bg-[#0a090d] border border-[#e5e5e5]/15 px-3 py-1.5 font-mono text-label tracking-normal text-[#f5f5f5] placeholder:text-[#a0a0a5] outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] disabled:opacity-50 disabled:cursor-not-allowed"
              />
              <button
                type="button"
                disabled={!licenseKey.trim() || activating}
                onClick={() => { void handleActivate(); }}
                aria-label="activate license"
                className="border border-[#ff6600]/30 text-[#ff6600] hover:text-[#ff8833] hover:border-[#ff6600]/50 disabled:opacity-30 disabled:cursor-not-allowed transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-label tracking-normal"
              >
                {activating ? "[ activating… ]" : "[ activate ]"}
              </button>
            </div>
            <p
              id="settings-license-key-help"
              className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase"
            >
              // paste the license key from your patchtray purchase email.
            </p>
            {activationFailed && !isProActive && (
              <p
                role="status"
                aria-live="polite"
                className="font-mono text-label tracking-normal text-[#ef4444] lowercase"
              >
                // activation failed. confirm the key and your network connection, then try again.
              </p>
            )}
          </div>
        )}

      </SectionCard>

      <div className="flex flex-col gap-3 border border-[#e5e5e5]/10 bg-[#0a090d] p-4">
        {isAdminManaged ? (
          <div className="flex items-center justify-between gap-4">
            <div className="min-w-0">
              <p className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
                administrator-managed renewal
              </p>
              <p className="mt-1 font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
                // this license has no self-service recovery. after an administrator renews it, check again to refresh this device.
              </p>
              {renewalNotFound && (
                <p role="status" className="mt-1 font-mono text-label tracking-normal text-[#f59e0b] lowercase">
                  // no active renewal was found yet. contact your patchtray administrator if you expected access.
                </p>
              )}
            </div>
            <button
              type="button"
              disabled={renewalChecking}
              onClick={() => { void handleRefresh(); }}
              aria-label="check license renewal"
              className="shrink-0 border border-[#ff6600]/30 px-3 py-1.5 font-mono text-label tracking-normal text-[#ff6600] lowercase transition-colors duration-150 hover:border-[#ff6600]/50 hover:text-[#ff8833] disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
            >
              {renewalChecking ? "[ checking… ]" : "[ check renewal ]"}
            </button>
          </div>
        ) : !recoveryOpen ? (
          <div className="flex items-center justify-between gap-4">
            <div className="min-w-0">
              <p className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
                {isProActive ? "replace a lost or exposed key" : "lost your license key?"}
              </p>
              <p className="mt-1 font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
                // verify your purchase email to issue a replacement and activate this device.
              </p>
            </div>
            <button
              type="button"
              onClick={() => {
                setRecoveryOpen(true);
                setRecoveryError("");
              }}
              aria-label={isProActive ? "rotate or recover license" : "recover lost license"}
              className="shrink-0 border border-[#ff6600]/30 px-3 py-1.5 font-mono text-label tracking-normal text-[#ff6600] lowercase transition-colors duration-150 hover:border-[#ff6600]/50 hover:text-[#ff8833] cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
            >
              {isProActive ? "[ rotate or recover license ]" : "[ lost your key? ]"}
            </button>
          </div>
        ) : recoveryStep === "email" ? (
          <form
            className="flex flex-col gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              void handleRecoveryRequest();
            }}
          >
            <FieldLabel htmlFor="settings-recovery-email">purchase email</FieldLabel>
            <input
              id="settings-recovery-email"
              type="email"
              value={recoveryEmail}
              onChange={(event) => {
                setRecoveryEmail(event.target.value);
                setRecoveryError("");
              }}
              autoComplete="email"
              required
              disabled={recoveryBusy}
              className="w-full bg-[#0f0e12] border border-[#e5e5e5]/15 px-3 py-1.5 font-mono text-label tracking-normal text-[#f5f5f5] placeholder:text-[#a0a0a5] outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] disabled:opacity-50"
              placeholder="you@example.com"
            />
            <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
              // for privacy, patchtray returns the same response whether or not the address is found.
            </p>
            {recoveryError && (
              <p role="alert" className="font-mono text-label tracking-normal text-[#ef4444] lowercase">
                // {recoveryError}
              </p>
            )}
            <div className="flex gap-2">
              <button
                type="submit"
                disabled={!recoveryEmail.trim() || recoveryBusy}
                aria-label="send recovery code"
                className="border border-[#ff6600]/30 px-4 py-1.5 font-mono text-label tracking-normal text-[#ff6600] lowercase transition-colors duration-150 hover:border-[#ff6600]/50 hover:text-[#ff8833] disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                {recoveryBusy ? "[ sending… ]" : "[ send recovery code ]"}
              </button>
              <button
                type="button"
                disabled={recoveryBusy}
                onClick={closeRecovery}
                aria-label="cancel license recovery"
                className="border border-[#e5e5e5]/15 px-4 py-1.5 font-mono text-label tracking-normal text-[#b2b2b2] lowercase transition-colors duration-150 hover:border-[#e5e5e5]/30 hover:text-[#f5f5f5] disabled:opacity-30 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                [ cancel ]
              </button>
            </div>
          </form>
        ) : (
          <form
            className="flex flex-col gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              void handleRecoveryConfirm();
            }}
          >
            <p role="status" aria-live="polite" className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
              // {recoveryMessage}
            </p>
            <FieldLabel htmlFor="settings-recovery-code">recovery code</FieldLabel>
            <input
              id="settings-recovery-code"
              type="text"
              value={recoveryCode}
              onChange={(event) => {
                const normalized = event.target.value.replace(/[^a-z0-9-]/gi, "").toUpperCase();
                setRecoveryCode(normalized.slice(0, 11));
                setRecoveryError("");
              }}
              autoComplete="one-time-code"
              inputMode="text"
              spellCheck={false}
              disabled={recoveryBusy}
              placeholder="XXXXX-XXXXX"
              className="w-full bg-[#0f0e12] border border-[#e5e5e5]/15 px-3 py-1.5 font-mono text-label tracking-widest text-[#f5f5f5] placeholder:text-[#a0a0a5] outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] disabled:opacity-50"
            />
            <p className="border border-[#f59e0b]/25 bg-[#f59e0b]/5 px-3 py-2 font-mono text-label tracking-normal text-[#f59e0b] lowercase">
              // confirming replaces the current license key, signs out all other devices, and activates this device.
            </p>
            {recoveryError && (
              <p role="alert" className="font-mono text-label tracking-normal text-[#ef4444] lowercase">
                // {recoveryError}
              </p>
            )}
            <div className="flex flex-wrap gap-2">
              <button
                type="submit"
                disabled={recoveryCode.replace(/[^a-z0-9]/gi, "").length !== 10 || recoveryBusy}
                aria-label="confirm license recovery"
                className="border border-[#ff6600]/30 px-4 py-1.5 font-mono text-label tracking-normal text-[#ff6600] lowercase transition-colors duration-150 hover:border-[#ff6600]/50 hover:text-[#ff8833] disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                {recoveryBusy ? "[ replacing… ]" : "[ replace key & activate this device ]"}
              </button>
              <button
                type="button"
                disabled={recoveryBusy}
                onClick={() => {
                  setRecoveryStep("email");
                  setRecoveryCode("");
                  setRecoveryMessage("");
                  setRecoveryError("");
                }}
                aria-label="restart license recovery"
                className="border border-[#e5e5e5]/15 px-4 py-1.5 font-mono text-label tracking-normal text-[#b2b2b2] lowercase transition-colors duration-150 hover:border-[#e5e5e5]/30 hover:text-[#f5f5f5] disabled:opacity-30 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                [ use another email ]
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}

type LicenseFieldProps = {
  label: string;
  value: string;
};

function formatLicenseDate(unixSeconds?: number | null): string {
  if (!unixSeconds) return "—";
  return new Date(unixSeconds * 1000).toLocaleDateString();
}

/**
 * One row of the free-vs-pro limit table. Renders as a fragment so its three
 * cells land in the parent grid's columns.
 */
function TierLimitRow({ label, free, pro }: { label: string; free: string; pro: string }) {
  return (
    <>
      <span className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
        {label}
      </span>
      <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
        {free}
      </span>
      <span className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase">
        {pro}
      </span>
    </>
  );
}

function LicenseField({ label, value }: LicenseFieldProps) {
  return (
    <div className="flex flex-col gap-0.5">
      <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
        {label}
      </span>
      <span className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase truncate">
        {value}
      </span>
    </div>
  );
}

type PluginsSettingsProps = {
  libraryPlugins: PluginLibraryItem[];
  pluginDirs: string[];
  onAddPluginDir: (dir: string) => void;
  onRemovePluginDir: (dir: string) => void;
  disabledPlugins: string[];
  onTogglePluginDisabled: (path: string) => void | Promise<void>;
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
    libraryPlugins.forEach((plugin) => {
      if (plugin.developer) devs.add(plugin.developer);
    });
    return Array.from(devs).sort((a, b) => a.localeCompare(b));
  }, [libraryPlugins]);

  const displayedPlugins = useMemo(() => {
    const query = searchQuery.toLowerCase();
    return libraryPlugins.filter((plugin) => {
      const matchesSearch =
        plugin.name.toLowerCase().includes(query) ||
        plugin.path.toLowerCase().includes(query);
      const matchesDev =
        selectedDeveloper === "all" || plugin.developer === selectedDeveloper;
      return matchesSearch && matchesDev;
    });
  }, [libraryPlugins, searchQuery, selectedDeveloper]);

  const hasPlugins = libraryPlugins.length > 0;
  const isFiltering = searchQuery.trim() !== "" || selectedDeveloper !== "all";

  return (
    <div className="flex flex-col gap-6">
      <SectionHeader
        title="plugins management"
        description="scan vst3 plugin directories and allow or quarantine plugins for future loads. quarantining does not eject a live instance."
      />

      <SectionCard>
        <div className="flex items-center justify-between">
          <FieldLabel>scan directories</FieldLabel>
          <span
            aria-label={`${pluginDirs.length} scan director${
              pluginDirs.length === 1 ? "y" : "ies"
            } configured`}
            className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase"
          >
            {pluginDirs.length} configured
          </span>
        </div>

        <ul
          aria-label="configured scan directories"
          className="flex flex-col gap-1.5 max-h-[100px] overflow-y-auto pr-1"
        >
          {pluginDirs.length === 0 ? (
            <li className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
              // no custom directories configured. add one below or scan the system default.
            </li>
          ) : (
            pluginDirs.map((dir) => (
              <li
                key={dir}
                className="flex items-center justify-between bg-[#0a090d] border border-[#e5e5e5]/10 px-2.5 py-1.5 gap-2"
              >
                <span className="text-label text-[#f5f5f5] font-mono tracking-normal truncate">
                  {dir.toLowerCase()}
                </span>
                <button
                  type="button"
                  onClick={() => { onRemovePluginDir(dir); }}
                  aria-label={`remove ${dir}`}
                  className="text-[#b2b2b2] hover:text-[#ef4444] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ef4444] focus-visible:outline-offset-1 transition-colors duration-150 cursor-pointer text-label font-mono tracking-normal rounded-none lowercase"
                >
                  [ × ]
                </button>
              </li>
            ))
          )}
        </ul>

        <div className="flex gap-2">
          <input
            type="text"
            value={newDir}
            onChange={(event) => { setNewDir(event.target.value); }}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                handleAddDir();
              }
            }}
            placeholder="c:\program files\common files\vst3"
            aria-label="plugin directory path"
            className="flex-1 bg-[#0a090d] border border-[#e5e5e5]/15 px-3 py-1.5 font-mono text-label tracking-normal text-[#f5f5f5] placeholder:text-[#a0a0a5] outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px]"
          />
          <button
            type="button"
            onClick={handleBrowse}
            className="bg-[#0a090d] hover:bg-[#0f0e12] text-[#f5f5f5] border border-[#e5e5e5]/15 hover:border-[#e5e5e5]/30 px-3.5 py-1.5 font-mono text-label tracking-normal transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] shrink-0 lowercase"
          >
            [ browse… ]
          </button>
          <button
            type="button"
            onClick={handleAddDir}
            disabled={!newDir.trim()}
            aria-label="add directory"
            className="border border-[#ff6600]/30 text-[#ff6600] hover:text-[#ff8833] hover:border-[#ff6600]/50 disabled:opacity-30 disabled:cursor-not-allowed transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 shrink-0 lowercase px-4 py-1.5 font-mono text-label tracking-normal"
          >
            [ add ]
          </button>
        </div>
      </SectionCard>

      <div className="flex flex-col gap-3">
        <div className="flex items-center justify-between">
          <FieldLabel>scanned plugins ({displayedPlugins.length})</FieldLabel>
          {!hasPlugins && (
            <span
              role="status"
              className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase"
            >
              // empty
            </span>
          )}
        </div>

        <div className="flex gap-2">
          <input
            type="search"
            value={searchQuery}
            onChange={(event) => { setSearchQuery(event.target.value); }}
            placeholder="search plugins…"
            aria-label="search plugins"
            className="flex-1 bg-[#0a090d] border border-[#e5e5e5]/15 px-3 py-1.5 font-sans text-label tracking-tight text-[#f5f5f5] placeholder:text-[#a0a0a5] outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] lowercase"
          />
          <select
            value={selectedDeveloper}
            onChange={(event) => { setSelectedDeveloper(event.target.value); }}
            aria-label="filter by developer"
            className="bg-[#0a090d] border border-[#e5e5e5]/15 px-3 py-1.5 max-w-[160px] font-sans text-label tracking-tight text-[#f5f5f5] outline-none rounded-none transition-colors duration-150 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] cursor-pointer lowercase"
          >
            <option value="all">all developers</option>
            {developers.map((dev) => (
              <option key={dev} value={dev}>
                {dev.toLowerCase()}
              </option>
            ))}
          </select>
        </div>

        <div
          aria-label="scanned plugins list"
          aria-live="polite"
          className="border border-[#e5e5e5]/10 bg-[#0a090d] flex flex-col max-h-[200px] min-h-[100px] overflow-y-auto"
        >
          {!hasPlugins ? (
            <div className="p-4 flex flex-col gap-1 items-center justify-center text-center">
              <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
                // no plugins found.
              </span>
              <span className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
                add a vst3 directory above and press [ add ].
              </span>
            </div>
          ) : displayedPlugins.length === 0 ? (
            <div className="p-4 flex flex-col gap-1 items-center justify-center text-center">
              <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
                // no plugins match current filters.
              </span>
              <button
                type="button"
                onClick={() => {
                  setSearchQuery("");
                  setSelectedDeveloper("all");
                }}
                className="font-mono text-label tracking-normal text-[#ff6600] hover:text-[#ff8833] transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase"
              >
                [ clear filters ]
              </button>
            </div>
          ) : (
            <ul className="divide-y divide-[#e5e5e5]/10">
              {displayedPlugins.map((plugin) => {
                const isDisabled = pluginPathIsDisabled(plugin.path, disabledPlugins);
                return (
                  <li
                    key={plugin.path}
                    className={`flex items-center justify-between p-2.5 gap-3 transition-colors duration-150 ${
                      isDisabled
                        ? "opacity-40"
                        : "hover:bg-[#0a090d]/60"
                    }`}
                  >
                    <div className="flex-1 min-w-0 text-left">
                      <div className="text-label font-semibold text-[#f5f5f5] truncate lowercase">
                        {plugin.name.toLowerCase()}
                      </div>
                      <div className="text-label text-[#b2b2b2] truncate lowercase">
                        {plugin.developer.toLowerCase()} · {plugin.category.toLowerCase()} ·{" "}
                        <span className="font-mono text-tiny tracking-normal">
                          {plugin.path.toLowerCase()}
                        </span>
                      </div>
                    </div>
                    <button
                      type="button"
                      role="switch"
                      aria-checked={!isDisabled}
                      aria-label={`${isDisabled ? "allow future loads of" : "quarantine future loads of"} ${plugin.name}`}
                      onClick={() => { void onTogglePluginDisabled(plugin.path); }}
                      className={`shrink-0 w-9 h-4 border flex items-center px-0.5 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 bg-[#0a090d] ${
                        !isDisabled
                          ? "border-[#ff6600] justify-end"
                          : "border-[#e5e5e5]/30 justify-start"
                      }`}
                    >
                      <span
                        aria-hidden="true"
                        className={`block w-2.5 h-2.5 transition-transform duration-150 ${
                          !isDisabled ? "bg-[#ff6600]" : "bg-[#b2b2b2]/40"
                        }`}
                      />
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          {hasPlugins && displayedPlugins.length > 0 && isFiltering && (
            <div className="border-t border-[#e5e5e5]/10 px-2.5 py-1.5 flex items-center justify-between">
              <span className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
                // showing {displayedPlugins.length} of {libraryPlugins.length}
              </span>
              <button
                type="button"
                onClick={() => {
                  setSearchQuery("");
                  setSelectedDeveloper("all");
                }}
                className="font-mono text-label tracking-normal text-[#b2b2b2] hover:text-[#ff6600] transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1 lowercase"
              >
                [ clear ]
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
