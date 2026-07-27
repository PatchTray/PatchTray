import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";

import type { LicenseInfo } from "../types";
import { DEFAULT_APP_SETTINGS } from "../types";
import { FREE_TIER_VST3_NODE_LIMIT } from "../constants";

const TOTAL_STEPS = 5;

const FOCUSABLE_SELECTOR =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

const SCALE_OPTIONS = [
  { value: 90, label: "small", sample: "compact" },
  { value: 100, label: "default", sample: "standard" },
  { value: 125, label: "large", sample: "expanded" },
] as const;

export type SetupWizardDraft = {
  selectedDevice: string;
  uiScale: number;
  startWithWindows: boolean;
  minimizeToTray: boolean;
  hardwareAcceleration: boolean;
  licenseTier: "free" | "pro";
  licenseKey: string;
  /** True if user skipped any step or used skip-all path. */
  skippedAny: boolean;
};

export type SetupWizardProps = {
  devices: string[];
  /** Initial values from hydrated settings (defaults for cold install). */
  initialDevice: string;
  initialUiScale: number;
  initialStartWithWindows: boolean;
  initialMinimizeToTray: boolean;
  initialHardwareAcceleration: boolean;
  licenseInfo: LicenseInfo;
  /** Soft validation toast (e.g. select a driver or skip). */
  onSoftToast?: (message: string) => void;
  /** Live zoom preview while choosing scale (parent applies webview zoom). */
  onUiScalePreview?: (scale: number) => void;
  /**
   * Optional license activation. Failures must not block finish.
   * Returns true on success.
   */
  onActivateLicense?: (licenseKey: string) => Promise<boolean>;
  /**
   * Called when user finishes or skip-alls.
   * Parent persists settings + setup.completed (may be async).
   * `options.startTutorial` is true when the user chose the interactive guide
   * on the finish step; false (or omitted) means open a blank canvas.
   */
  onComplete: (draft: SetupWizardDraft, options?: { startTutorial?: boolean }) => void | Promise<void>;
};

const STEP_TITLES = [
  "audio driver",
  "ui scale",
  "window behaviour",
  "license",
  "finish",
] as const;

export function SetupWizard({
  devices,
  initialDevice,
  initialUiScale,
  initialStartWithWindows,
  initialMinimizeToTray,
  initialHardwareAcceleration,
  licenseInfo,
  onSoftToast,
  onUiScalePreview,
  onActivateLicense,
  onComplete,
}: SetupWizardProps) {
  const titleId = useId();
  const panelRef = useRef<HTMLDivElement>(null);
  const [step, setStep] = useState(1);
  const [closing, setClosing] = useState(false);
  const [activating, setActivating] = useState(false);
  const [activateError, setActivateError] = useState<string | null>(null);
  const [proActiveLocal, setProActiveLocal] = useState(licenseInfo.is_pro);

  const [draft, setDraft] = useState<SetupWizardDraft>(() => ({
    selectedDevice: initialDevice,
    uiScale: nearestScaleOption(initialUiScale),
    startWithWindows: initialStartWithWindows,
    minimizeToTray: initialMinimizeToTray,
    hardwareAcceleration: initialHardwareAcceleration,
    licenseTier: licenseInfo.is_pro ? "pro" : "free",
    licenseKey: "",
    skippedAny: false,
  }));

  useEffect(() => {
    setProActiveLocal(licenseInfo.is_pro);
  }, [licenseInfo.is_pro]);

  const patchDraft = useCallback((patch: Partial<SetupWizardDraft>) => {
    setDraft((prev) => ({ ...prev, ...patch }));
  }, []);

  const finishAndClose = useCallback(
    (finalDraft: SetupWizardDraft, options?: { startTutorial?: boolean }) => {
      if (closing) return;
      const reducedMotion =
        typeof window !== "undefined" &&
        window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      const run = () => {
        void Promise.resolve(onComplete(finalDraft, options));
      };
      if (reducedMotion) {
        run();
        return;
      }
      setClosing(true);
      window.setTimeout(run, 120);
    },
    [onComplete, closing],
  );

  const goNext = useCallback(() => {
    if (step === 1 && !draft.selectedDevice.trim() && devices.length > 0) {
      onSoftToast?.("// select a driver or skip");
      return;
    }
    if (step >= TOTAL_STEPS) {
      // goNext on the finish step is no longer the primary path — the forked
      // buttons call finishAndClose directly. Keep this as a safe fallback
      // that opens a blank canvas (no guide).
      finishAndClose(draft, { startTutorial: false });
      return;
    }
    setStep((s) => Math.min(TOTAL_STEPS, s + 1));
  }, [step, draft, devices.length, onSoftToast, finishAndClose]);

  const goBack = useCallback(() => {
    setStep((s) => Math.max(1, s - 1));
  }, []);

  const skipStep = useCallback(() => {
    const nextDraft = { ...draft, skippedAny: true };
    setDraft(nextDraft);
    if (step >= TOTAL_STEPS) {
      // Skipping on the finish step = decline the guide → blank canvas.
      finishAndClose(nextDraft, { startTutorial: false });
      return;
    }
    setStep((s) => Math.min(TOTAL_STEPS, s + 1));
  }, [draft, step, finishAndClose]);

  const skipAll = useCallback(() => {
    const nextDraft: SetupWizardDraft = {
      ...draft,
      skippedAny: true,
    };
    // skip-all = decline the guide → blank canvas.
    finishAndClose(nextDraft, { startTutorial: false });
  }, [draft, finishAndClose]);

  // Autofocus the first control — on step change only. Re-running this on every
  // draft edit would yank focus mid-step and scroll long lists (e.g. the ASIO
  // driver list) back to the top after each selection.
  useEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const t = window.setTimeout(() => {
      panel.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)[0]?.focus();
    }, 40);
    return () => {
      window.clearTimeout(t);
    };
  }, [step]);

  // Escape = skip step. Kept in a ref so the listener below has stable deps.
  const skipStepRef = useRef(skipStep);
  useEffect(() => {
    skipStepRef.current = skipStep;
  }, [skipStep]);

  // Focus trap
  useEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        skipStepRef.current();
        return;
      }
      if (e.key !== "Tab") return;

      const nodes = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
        (el) => !el.hasAttribute("disabled") && el.tabIndex !== -1,
      );
      if (nodes.length === 0) return;

      const first = nodes[0];
      const last = nodes[nodes.length - 1];
      const active = document.activeElement;

      if (e.shiftKey) {
        if (active === first || !panel.contains(active)) {
          e.preventDefault();
          last.focus();
        }
      } else if (active === last || !panel.contains(active)) {
        e.preventDefault();
        first.focus();
      }
    };

    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, []);

  const handleScaleSelect = (value: number) => {
    patchDraft({ uiScale: value });
    onUiScalePreview?.(value);
  };

  const handleActivate = async () => {
    if (!onActivateLicense || !draft.licenseKey.trim()) return;
    setActivating(true);
    setActivateError(null);
    try {
      const ok = await onActivateLicense(draft.licenseKey.trim());
      if (ok) {
        setProActiveLocal(true);
        patchDraft({ licenseTier: "pro", licenseKey: "" });
      } else {
        setActivateError("// activation failed — check key and network");
      }
    } catch {
      setActivateError("// activation failed — check key and network");
    } finally {
      setActivating(false);
    }
  };

  const stepLabel = STEP_TITLES[step - 1] ?? "setup";
  // Finish step uses forked buttons with literal labels; non-finish uses "next".
  const primaryLabel = "next";

  return (
    <div
      className={`fixed inset-0 z-[90] flex items-center justify-center bg-[#0f0e12]/70 p-6 font-sans ${
        closing ? "te-backdrop-exit" : "te-backdrop-enter"
      }`}
      role="presentation"
      aria-hidden={false}
    >
      {/* Dimmed canvas is behind; block interaction with the app shell. */}
      <div className="absolute inset-0 pointer-events-auto" aria-hidden="true" />

      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-roledescription="setup wizard"
        aria-describedby={`${titleId}-desc`}
        className={`relative z-10 flex w-full max-w-[512px] max-h-[80vh] flex-col overflow-hidden rounded-none border border-[#e5e5e5]/15 bg-[#131217] ${
          closing
            ? "te-dialog-exit"
            : "motion-safe:animate-[impeccable-dialog-in_150ms_cubic-bezier(0.16,1,0.3,1)]"
        }`}
      >
        {/* Header: progress + rail. Doubles as the window drag handle — the wizard
            backdrop covers the app title bar, so this is the only way to move the
            window while setting up. Children are pointer-events-none or carry the
            attribute themselves so the hit target always resolves to a drag region. */}
        <div
          data-tauri-drag-region
          className="flex shrink-0 cursor-default select-none items-center justify-between border-b border-[#e5e5e5]/10 px-6 py-4"
        >
          <div data-tauri-drag-region className="flex items-center gap-3">
            <PatchTrayMark className="pointer-events-none h-3.5 w-3.5 shrink-0" />
            <span
              data-tauri-drag-region
              id={titleId}
              className="font-mono text-[11px] lowercase tracking-normal text-[#b2b2b2]"
            >
              setup · {step} / {TOTAL_STEPS}
            </span>
            <div className="pointer-events-none ml-1 flex gap-1" aria-hidden="true">
              {Array.from({ length: TOTAL_STEPS }, (_, i) => {
                const n = i + 1;
                const filled = n <= step;
                return (
                  <div
                    key={n}
                    className={`h-1.5 w-6 border ${
                      filled
                        ? "border-[#ff6600] bg-[#ff6600]"
                        : "border-[#e5e5e5]/30 bg-transparent"
                    }`}
                  />
                );
              })}
            </div>
          </div>
          <span
            data-tauri-drag-region
            className="font-mono text-[10px] lowercase tracking-normal text-[#ff6600]"
          >
            [ first run ]
          </span>
        </div>

        {/* Body */}
        <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-6 py-5">
          <div className="flex flex-col gap-1.5">
            <h2 className="font-mono text-xs uppercase tracking-wider text-[#e5e5e5]">
              {String(step).padStart(2, "0")}. {stepLabel}
            </h2>
            <p
              id={`${titleId}-desc`}
              className="text-[13px] leading-[1.4] text-[#b2b2b2] lowercase"
            >
              {stepHelp(step)}
            </p>
          </div>

          <div
            key={step}
            className="motion-safe:animate-[impeccable-dialog-in_120ms_cubic-bezier(0.16,1,0.3,1)]"
          >
            {step === 1 && (
              <StepAudioDriver
                devices={devices}
                selected={draft.selectedDevice}
                onSelect={(device) => {
                  patchDraft({ selectedDevice: device });
                }}
              />
            )}
            {step === 2 && (
              <StepUiScale
                value={draft.uiScale}
                onSelect={handleScaleSelect}
              />
            )}
            {step === 3 && (
              <StepWindowBehaviour
                startWithWindows={draft.startWithWindows}
                minimizeToTray={draft.minimizeToTray}
                hardwareAcceleration={draft.hardwareAcceleration}
                onStartWithWindowsChange={(v) => {
                  patchDraft({ startWithWindows: v });
                }}
                onMinimizeToTrayChange={(v) => {
                  patchDraft({ minimizeToTray: v });
                }}
                onHardwareAccelerationChange={(v) => {
                  patchDraft({ hardwareAcceleration: v });
                }}
              />
            )}
            {step === 4 && (
              <StepLicense
                tier={draft.licenseTier}
                licenseKey={draft.licenseKey}
                proActive={proActiveLocal}
                activating={activating}
                activateError={activateError}
                onTierChange={(tier) => {
                  setActivateError(null);
                  patchDraft({ licenseTier: tier });
                }}
                onLicenseKeyChange={(key) => {
                  setActivateError(null);
                  patchDraft({ licenseKey: key });
                }}
                onActivate={() => {
                  void handleActivate();
                }}
              />
            )}
            {step === 5 && (
              <StepFinish draft={draft} proActive={proActiveLocal} />
            )}
          </div>
        </div>

        {/* Footer */}
        <div className="flex shrink-0 items-center justify-between gap-3 border-t border-[#e5e5e5]/10 px-4 sm:px-6 py-4">
          <button
            type="button"
            onClick={skipStep}
            className="font-mono text-xs lowercase tracking-normal text-[#b2b2b2] hover:text-[#e5e5e5] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 whitespace-nowrap shrink-0"
          >
            [ skip ]
          </button>
          <div className="flex flex-wrap items-center justify-end gap-x-4 gap-y-2 min-w-0">
            {step > 1 && (
              <button
                type="button"
                onClick={goBack}
                className="font-mono text-xs lowercase tracking-normal text-[#b2b2b2] hover:text-[#e5e5e5] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 whitespace-nowrap shrink-0"
              >
                [ back ]
              </button>
            )}
            {step === TOTAL_STEPS ? (
              <>
                <button
                  type="button"
                  onClick={() => {
                    finishAndClose(draft, { startTutorial: false });
                  }}
                  className="font-mono text-xs lowercase tracking-normal text-[#b2b2b2] hover:text-[#e5e5e5] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 whitespace-nowrap shrink-0"
                >
                  [ open blank canvas ]
                </button>
                <button
                  type="button"
                  onClick={() => {
                    finishAndClose(draft, { startTutorial: true });
                  }}
                  className="font-mono text-xs lowercase tracking-normal text-[#ff6600] hover:text-[#ff8833] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 whitespace-nowrap shrink-0"
                >
                  [ start interactive guide ]
                </button>
              </>
            ) : (
              <button
                type="button"
                onClick={goNext}
                className="font-mono text-xs lowercase tracking-normal text-[#ff6600] hover:text-[#ff8833] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 whitespace-nowrap shrink-0"
              >
                [ {primaryLabel} ]
              </button>
            )}
          </div>
        </div>

        {/* Hidden skip-all affordance for a11y / power users via double-skip on finish is enough;
            expose skip-all on step 1 footer meta for experienced users */}
        {step === 1 && (
          <button
            type="button"
            onClick={skipAll}
            className="sr-only"
            tabIndex={-1}
          >
            skip all setup
          </button>
        )}
      </div>
    </div>
  );
}

function stepHelp(step: number): string {
  switch (step) {
    case 1:
      return "pick the asio device used for insert routing.";
    case 2:
      return "set layout sizing for your display. you can change this anytime in settings.";
    case 3:
      return "configure startup, tray, and gpu rendering preferences.";
    case 4:
      return `free tier allows basic routing with ${FREE_TIER_VST3_NODE_LIMIT} vst3 nodes. pro unlocks unlimited nodes and presets.`;
    case 5:
      return "review your choices, then open the routing canvas.";
    default:
      return "";
  }
}

function nearestScaleOption(scale: number): number {
  const options = SCALE_OPTIONS.map((o) => o.value);
  let best = options[1] ?? 100;
  let bestDist = Number.POSITIVE_INFINITY;
  for (const v of options) {
    const d = Math.abs(v - scale);
    if (d < bestDist) {
      bestDist = d;
      best = v;
    }
  }
  return best;
}

/* ─── Mark ─────────────────────────────────────────────────────────── */

function PatchTrayMark({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 1024 1024"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      aria-hidden="true"
    >
      <g transform="translate(512, 512) scale(8.8) translate(-50, -45)">
        <circle cx="35" cy="30" r="10" fill="none" stroke="#e5e5e5" strokeWidth="4" />
        <circle cx="35" cy="30" r="3" fill="#e5e5e5" />
        <circle cx="65" cy="30" r="10" fill="none" stroke="#e5e5e5" strokeWidth="4" />
        <circle cx="65" cy="30" r="3" fill="#e5e5e5" />
        <circle cx="35" cy="60" r="10" fill="none" stroke="#e5e5e5" strokeWidth="4" />
        <circle cx="35" cy="60" r="3" fill="#e5e5e5" />
        <circle cx="65" cy="60" r="14" fill="#ff6600" />
        <circle cx="65" cy="60" r="4" fill="#0f0e12" />
        <path
          d="M 65 60 L 65 95"
          fill="none"
          stroke="#d95700"
          strokeWidth="6"
          strokeLinecap="round"
        />
      </g>
    </svg>
  );
}

/* ─── Step 1: Audio driver ─────────────────────────────────────────── */

function StepAudioDriver({
  devices,
  selected,
  onSelect,
}: {
  devices: string[];
  selected: string;
  onSelect: (device: string) => void;
}) {
  if (devices.length === 0) {
    return (
      <div className="flex flex-col gap-3 border border-[#e5e5e5]/15 bg-[#0a090d]/60 p-4">
        <p className="text-[13px] leading-[1.4] text-[#b2b2b2] lowercase">
          no asio drivers found yet. you can open settings later or skip this step.
        </p>
        <p className="font-mono text-[10px] tracking-normal text-[#a0a0a5] lowercase">
          // scanning… or none installed
        </p>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-2 max-h-56 overflow-y-auto pr-0.5" role="listbox" aria-label="asio drivers">
      {devices.map((device) => {
        const isSelected = selected === device;
        return (
          <button
            key={device}
            type="button"
            role="option"
            aria-selected={isSelected}
            onClick={() => {
              onSelect(device);
            }}
            className={`flex w-full items-center justify-between border p-3 text-left transition-colors duration-100 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] ${
              isSelected
                ? "border-[#ff6600] bg-[#0a090d]/80"
                : "border-[#e5e5e5]/15 bg-[#0a090d]/30 hover:border-[#e5e5e5]/30"
            }`}
          >
            <span
              className={`font-mono text-xs lowercase tracking-normal ${
                isSelected ? "text-[#e5e5e5]" : "text-[#b2b2b2]"
              }`}
            >
              {device.toLowerCase()}
            </span>
            <span
              className={`font-mono text-xs lowercase tracking-normal shrink-0 ml-3 ${
                isSelected ? "text-[#ff6600]" : "text-[#b2b2b2]/60"
              }`}
            >
              {isSelected ? "[ selected ]" : "[ standby ]"}
            </span>
          </button>
        );
      })}
    </div>
  );
}

/* ─── Step 2: UI scale ─────────────────────────────────────────────── */

function StepUiScale({
  value,
  onSelect,
}: {
  value: number;
  onSelect: (scale: number) => void;
}) {
  return (
    <div className="flex flex-col gap-3">
      <div className="grid grid-cols-3 gap-3">
        {SCALE_OPTIONS.map((opt) => {
          const isSelected = value === opt.value;
          const previewSize =
            opt.value === 90 ? "text-[9px]" : opt.value === 125 ? "text-[11px]" : "text-[10px]";
          return (
            <button
              key={opt.value}
              type="button"
              onClick={() => {
                onSelect(opt.value);
              }}
              className={`flex flex-col items-center justify-between gap-3 border p-4 text-center transition-colors duration-100 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] ${
                isSelected
                  ? "border-[#ff6600] bg-[#0a090d]/80"
                  : "border-[#e5e5e5]/15 bg-[#0a090d]/30 hover:border-[#e5e5e5]/30"
              }`}
            >
              <div className="flex flex-col gap-1">
                <span
                  className={`font-mono text-[11px] lowercase tracking-normal ${
                    isSelected ? "text-[#ff6600]" : "text-[#b2b2b2]"
                  }`}
                >
                  [ scale: {opt.value}% ]
                </span>
                <span className="text-xs text-[#e5e5e5] lowercase">{opt.label}</span>
              </div>
              <div
                className={`w-full border border-[#e5e5e5]/15 bg-[#0a090d]/40 p-2 font-mono text-[#b2b2b2] ${previewSize}`}
              >
                ch: driver_in
                <br />
                {opt.sample}
              </div>
              <span
                className={`font-mono text-[10px] lowercase tracking-normal ${
                  isSelected ? "text-[#ff6600]" : "text-[#b2b2b2]/60"
                }`}
              >
                {isSelected ? "[ selected ]" : "[ standby ]"}
              </span>
            </button>
          );
        })}
      </div>
      <p className="font-mono text-[10px] tracking-normal text-[#a0a0a5] lowercase">
        // you can change this anytime in settings
      </p>
    </div>
  );
}

/* ─── Step 3: Window behaviour ─────────────────────────────────────── */

function StepWindowBehaviour({
  startWithWindows,
  minimizeToTray,
  hardwareAcceleration,
  onStartWithWindowsChange,
  onMinimizeToTrayChange,
  onHardwareAccelerationChange,
}: {
  startWithWindows: boolean;
  minimizeToTray: boolean;
  hardwareAcceleration: boolean;
  onStartWithWindowsChange: (v: boolean) => void;
  onMinimizeToTrayChange: (v: boolean) => void;
  onHardwareAccelerationChange: (v: boolean) => void;
}) {
  return (
    <div className="flex flex-col border border-[#e5e5e5]/15 bg-[#0a090d]/40 divide-y divide-[#e5e5e5]/10">
      <WizardToggleRow
        id="setup-start-with-windows"
        title="start with windows"
        description="launch silently into the system tray on login"
        checked={startWithWindows}
        onChange={onStartWithWindowsChange}
      />
      <WizardToggleRow
        id="setup-minimize-to-tray"
        title="minimize to system tray"
        description="closing the main window hides it to the tray"
        checked={minimizeToTray}
        onChange={onMinimizeToTrayChange}
      />
      <WizardToggleRow
        id="setup-hardware-acceleration"
        title="hardware acceleration"
        description="use gpu rendering for the node graph and cables"
        checked={hardwareAcceleration}
        onChange={onHardwareAccelerationChange}
      />
    </div>
  );
}

function WizardToggleRow({
  id,
  title,
  description,
  checked,
  onChange,
}: {
  id: string;
  title: string;
  description: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-4 p-3.5">
      <div className="flex min-w-0 flex-col gap-0.5 text-left">
        <label
          htmlFor={id}
          className="font-mono text-xs lowercase tracking-normal text-[#e5e5e5] cursor-pointer"
        >
          {title}
        </label>
        <p className="text-[12px] leading-snug text-[#b2b2b2] lowercase">{description}</p>
      </div>
      <button
        type="button"
        id={id}
        role="switch"
        aria-checked={checked}
        aria-label={title}
        onClick={() => {
          onChange(!checked);
        }}
        className={`shrink-0 w-9 h-4 border flex items-center px-0.5 transition-colors duration-100 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 bg-[#0a090d] ${
          checked ? "border-[#ff6600] justify-end" : "border-[#e5e5e5]/30 justify-start"
        }`}
      >
        <span
          aria-hidden="true"
          className={`block w-2.5 h-2.5 ${checked ? "bg-[#ff6600]" : "bg-[#b2b2b2]/40"}`}
        />
      </button>
    </div>
  );
}

/* ─── Step 4: License ──────────────────────────────────────────────── */

function StepLicense({
  tier,
  licenseKey,
  proActive,
  activating,
  activateError,
  onTierChange,
  onLicenseKeyChange,
  onActivate,
}: {
  tier: "free" | "pro";
  licenseKey: string;
  proActive: boolean;
  activating: boolean;
  activateError: string | null;
  onTierChange: (tier: "free" | "pro") => void;
  onLicenseKeyChange: (key: string) => void;
  onActivate: () => void;
}) {
  const freeSelected = tier === "free" && !proActive;
  const proSelected = tier === "pro" || proActive;

  return (
    <div className="flex flex-col gap-3">
      <button
        type="button"
        onClick={() => {
          onTierChange("free");
        }}
        className={`flex w-full items-center justify-between border p-3.5 text-left transition-colors duration-100 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px] ${
          freeSelected
            ? "border-[#ff6600] bg-[#0a090d]/80"
            : "border-[#e5e5e5]/15 bg-[#0a090d]/30 hover:border-[#e5e5e5]/30"
        }`}
      >
        <div className="flex flex-col gap-1">
          <span className="font-mono text-xs lowercase tracking-normal text-[#e5e5e5]">
            free
          </span>
          <span className="text-[12px] text-[#b2b2b2] lowercase">
            stereo routing · {FREE_TIER_VST3_NODE_LIMIT} vst3 node slots
          </span>
        </div>
        <span
          className={`font-mono text-xs lowercase tracking-normal shrink-0 ml-3 ${
            freeSelected ? "text-[#ff6600]" : "text-[#b2b2b2]/60"
          }`}
        >
          {freeSelected ? "[ selected ]" : "[ standby ]"}
        </span>
      </button>

      <div
        className={`flex flex-col gap-3 border p-3.5 transition-colors duration-100 ${
          proSelected
            ? "border-[#ff6600] bg-[#0a090d]/80"
            : "border-[#e5e5e5]/15 bg-[#0a090d]/30"
        }`}
      >
        <button
          type="button"
          onClick={() => {
            onTierChange("pro");
          }}
          className="flex w-full items-center justify-between text-left cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
        >
          <div className="flex flex-col gap-1">
            <span className="font-mono text-xs lowercase tracking-normal text-[#e5e5e5]">
              pro
            </span>
            <span className="text-[12px] text-[#b2b2b2] lowercase">
              unlimited nodes · presets · full routing
            </span>
          </div>
          <span
            className={`font-mono text-xs lowercase tracking-normal shrink-0 ml-3 ${
              proActive
                ? "text-[#00ff66]"
                : proSelected
                  ? "text-[#ff6600]"
                  : "text-[#b2b2b2]/60"
            }`}
          >
            {proActive ? "[ pro active ]" : proSelected ? "[ selected ]" : "[ standby ]"}
          </span>
        </button>

        {proSelected && !proActive && (
          <div className="flex flex-col gap-2 border-t border-[#e5e5e5]/10 pt-3">
            <div className="flex gap-2">
              <input
                type="text"
                value={licenseKey}
                onChange={(e) => {
                  onLicenseKeyChange(e.target.value);
                }}
                placeholder="pt-xxxx-xxxx-xxxx-xxxx"
                autoComplete="off"
                spellCheck={false}
                aria-label="license key"
                className="flex-1 bg-[#0a090d] border border-[#e5e5e5]/15 px-3 py-1.5 font-mono text-xs tracking-normal text-[#e5e5e5] placeholder:text-[#a0a0a5] outline-none rounded-none transition-colors duration-100 hover:border-[#e5e5e5]/30 focus:border-[#ff6600]/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-[-2px]"
              />
              <button
                type="button"
                disabled={!licenseKey.trim() || activating}
                onClick={onActivate}
                className="border border-[#ff6600]/30 text-[#ff6600] hover:text-[#ff8833] hover:border-[#ff6600]/50 disabled:opacity-30 disabled:cursor-not-allowed transition-colors duration-100 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 lowercase px-4 py-1.5 font-mono text-xs tracking-normal"
              >
                {activating ? "[ … ]" : "[ activate ]"}
              </button>
            </div>
            {activateError && (
              <p
                role="status"
                aria-live="polite"
                className="font-mono text-[10px] tracking-normal text-[#ef4444] lowercase"
              >
                {activateError}
              </p>
            )}
            <p className="font-mono text-[10px] tracking-normal text-[#a0a0a5] lowercase">
              // failed activation does not block the canvas — fix later in settings
            </p>
          </div>
        )}
      </div>
    </div>
  );
}

/* ─── Step 5: Finish receipt ───────────────────────────────────────── */

function StepFinish({
  draft,
  proActive,
}: {
  draft: SetupWizardDraft;
  proActive: boolean;
}) {
  const rows: { label: string; value: string; accent?: "orange" | "green" }[] = useMemo(
    () => [
      {
        label: "asio device",
        value: draft.selectedDevice.trim()
          ? draft.selectedDevice.toLowerCase()
          : "(none — set later)",
      },
      {
        label: "ui scale",
        value: `${draft.uiScale}%`,
      },
      {
        label: "start with windows",
        value: draft.startWithWindows ? "on" : "off",
      },
      {
        label: "minimize to tray",
        value: draft.minimizeToTray ? "on" : "off",
      },
      {
        label: "hardware acceleration",
        value: draft.hardwareAcceleration ? "on" : "off",
      },
      {
        label: "license",
        value: proActive ? "[ pro ]" : "[ free ]",
        accent: proActive ? "orange" : undefined,
      },
    ],
    [draft, proActive],
  );

  return (
    <div className="border border-[#e5e5e5]/15 bg-[#0a090d]/50 p-4 font-mono text-[11px] leading-[1.6] text-[#b2b2b2]">
      <div className="mb-2 border-b border-[#e5e5e5]/10 pb-2 text-center text-[#e5e5e5] lowercase">
        configuration receipt
      </div>
      <div className="flex flex-col gap-1">
        {rows.map((row) => (
          <div key={row.label} className="flex justify-between gap-4">
            <span className="lowercase shrink-0">{row.label}:</span>
            <span
              className={`text-right lowercase ${
                row.accent === "orange"
                  ? "text-[#ff6600]"
                  : row.accent === "green"
                    ? "text-[#00ff66]"
                    : "text-[#e5e5e5]"
              }`}
            >
              {row.value}
            </span>
          </div>
        ))}
      </div>
      <p className="mt-3 border-t border-[#e5e5e5]/10 pt-2 font-mono text-[10px] text-[#a0a0a5] lowercase">
        // open canvas to start routing — change any of these later in settings
      </p>
    </div>
  );
}

/** Defaults helper for callers that need a full draft snapshot. */
export function defaultSetupDraft(): SetupWizardDraft {
  return {
    selectedDevice: DEFAULT_APP_SETTINGS.selected_device,
    uiScale: DEFAULT_APP_SETTINGS.preferences.ui_scale,
    startWithWindows: DEFAULT_APP_SETTINGS.preferences.start_with_windows,
    minimizeToTray: DEFAULT_APP_SETTINGS.preferences.minimize_to_system_tray,
    hardwareAcceleration: DEFAULT_APP_SETTINGS.preferences.hardware_acceleration,
    licenseTier: "free",
    licenseKey: "",
    skippedAny: false,
  };
}
