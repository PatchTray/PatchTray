/**
 * Shared chrome for the settings surfaces (SettingsDialog, DevicePicker,
 * SetupWizard). One switch and one section frame so every panel — including
 * the audio-device inspector rail — reads as the same control set.
 */

import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

const TIP_WIDTH = 260;

/**
 * Question-mark cue that reveals help text on hover, focus, or click.
 *
 * Portalled and fixed-positioned: the settings rail is an `overflow-y-auto`
 * scroll container, which clips absolutely-positioned children on both axes.
 */
function HelpTip({ label, text }: { label: string; text: string }) {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [tip, setTip] = useState<{ top: number; left: number; above: boolean } | null>(null);

  const show = useCallback(() => {
    const rect = triggerRef.current?.getBoundingClientRect();
    if (!rect) return;
    // Right-align to the cue, then clamp inside the viewport.
    const left = Math.max(8, Math.min(rect.right - TIP_WIDTH, window.innerWidth - TIP_WIDTH - 8));
    const above = rect.bottom + 140 > window.innerHeight;
    setTip({ top: above ? rect.top - 6 : rect.bottom + 6, left, above });
  }, []);

  const hide = useCallback(() => { setTip(null); }, []);

  /* The anchor rect is measured once, so any movement invalidates it. */
  useEffect(() => {
    if (!tip) return;
    window.addEventListener("scroll", hide, true);
    window.addEventListener("resize", hide);
    return () => {
      window.removeEventListener("scroll", hide, true);
      window.removeEventListener("resize", hide);
    };
  }, [tip, hide]);

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        aria-label={`what does "${label}" do?`}
        aria-expanded={tip !== null}
        onMouseEnter={show}
        onMouseLeave={hide}
        onFocus={show}
        onBlur={hide}
        onClick={() => { tip ? hide() : show(); }}
        className={`flex size-3.5 shrink-0 items-center justify-center rounded-full border font-mono text-[8px] leading-none transition-colors duration-150 cursor-help outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 ${
          tip
            ? "border-[#ff6600]/60 text-[#ff6600]"
            : "border-[#e5e5e5]/25 text-[#b2b2b2] hover:border-[#ff6600]/60 hover:text-[#ff6600]"
        }`}
      >
        ?
      </button>
      {tip && createPortal(
        <div
          role="tooltip"
          style={{
            top: tip.above ? undefined : tip.top,
            bottom: tip.above ? window.innerHeight - tip.top : undefined,
            left: tip.left,
            width: TIP_WIDTH,
          }}
          className="fixed z-[300] border border-[#e5e5e5]/20 bg-[#0f0e12] px-3 py-2 font-sans text-[10px] leading-[1.4] lowercase text-[#b2b2b2] motion-safe:animate-[impeccable-dialog-in_120ms_cubic-bezier(0.16,1,0.3,1)]"
        >
          {text}
        </div>,
        document.body,
      )}
    </>
  );
}

type SwitchFieldProps = {
  id: string;
  title: string;
  description: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  /**
   * Single-row form: the description moves behind a help cue so the row is
   * no taller than the switch. Used by the audio-device inspector rail.
   */
  compact?: boolean;
};

/** Labelled switch: title + description on the left, track on the right. */
export function SwitchField({ id, title, description, checked, onChange, compact = false }: SwitchFieldProps) {
  const describedBy = `${id}-description`;
  return (
    <div className="flex items-center justify-between gap-4">
      {compact ? (
        <div className="flex min-w-0 items-center gap-1.5">
          <label
            htmlFor={id}
            className="text-xs font-semibold leading-tight text-[#f5f5f5] lowercase tracking-tight cursor-pointer"
          >
            {title}
          </label>
          <HelpTip label={title} text={description} />
          <span id={describedBy} className="sr-only">{description}</span>
        </div>
      ) : (
        <div className="flex flex-col gap-1 text-left min-w-0">
          <label
            htmlFor={id}
            className="text-xs font-semibold leading-tight text-[#f5f5f5] lowercase tracking-tight cursor-pointer"
          >
            {title}
          </label>
          <p id={describedBy} className="text-[10px] text-[#b2b2b2] lowercase leading-[1.35]">
            {description}
          </p>
        </div>
      )}
      <button
        type="button"
        id={id}
        role="switch"
        aria-checked={checked}
        aria-label={title}
        aria-describedby={describedBy}
        onClick={() => { onChange(!checked); }}
        className={`shrink-0 w-9 h-4 border flex items-center px-0.5 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 bg-[#0a090d] ${
          checked ? "border-[#ff6600] justify-end" : "border-[#e5e5e5]/30 justify-start"
        }`}
      >
        <span
          aria-hidden="true"
          className={`block w-2.5 h-2.5 transition-transform duration-150 ${
            checked ? "bg-[#ff6600]" : "bg-[#b2b2b2]/40"
          }`}
        />
      </button>
    </div>
  );
}

type PanelSectionProps = {
  /** Visible header text. */
  label: string;
  /** Accessible name when it needs to be more specific than `label`. */
  ariaLabel?: string;
  /** Right-aligned header annotation, e.g. a capability revision. */
  meta?: ReactNode;
  children: ReactNode;
};

/**
 * Rule-and-label header over a bordered card. Matches the backend group
 * headers in the device catalog so the list and the rail share one rhythm.
 */
export function PanelSection({ label, ariaLabel, meta, children }: PanelSectionProps) {
  return (
    <section aria-label={ariaLabel ?? label} className="flex flex-col gap-2">
      <div className="flex select-none items-center gap-2">
        <span aria-hidden="true" className="font-mono text-[10px] tracking-normal text-[#ff6600]">
          ▸
        </span>
        <h4 className="font-mono text-[10px] tracking-normal text-[#b2b2b2] lowercase">{label}</h4>
        <div aria-hidden="true" className="h-px flex-1 bg-[#e5e5e5]/10" />
        {meta}
      </div>
      <div className="flex flex-col gap-3 border border-[#e5e5e5]/10 bg-[#0a090d] px-4 py-3.5">
        {children}
      </div>
    </section>
  );
}
