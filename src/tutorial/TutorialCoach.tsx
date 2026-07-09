import { createPortal } from "react-dom";

export interface TutorialCoachProps {
  step: number;
  title: string;
  body: string;
  bodyFree?: string;
  targetMissing?: boolean;
  isPro?: boolean;
  onSkipStep: () => void;
  onExit: () => void;
}

export function TutorialCoach({
  step,
  title,
  body,
  bodyFree,
  targetMissing = false,
  isPro = false,
  onSkipStep,
  onExit,
}: TutorialCoachProps) {
  // Esc is owned by useTutorialBridge (dialog-first, then exit tutorial) — not here.
  // Free and Pro both save on step 5 (free: 1 preset slot). Advance via PRESET_SAVED.
  const displayBody = !isPro && bodyFree ? bodyFree : body;

  return createPortal(
    <div
      role="region"
      aria-label={`tutorial step ${step}: ${title}`}
      aria-live="polite"
      className="tutorial-overlay fixed bottom-6 right-6 z-[121] pointer-events-none"
    >
      <div
        className="w-[340px] pointer-events-auto border border-[#e5e5e5]/15 bg-[#131217] text-[#f5f5f5] flex flex-col font-sans p-4 relative tutorial-coach-enter"
      >
        {/* Decorative corner highlights inside card */}
        <div className="absolute top-0 left-0 w-2 h-[1px] bg-te-orange" />
        <div className="absolute top-0 left-0 w-[1px] h-2 bg-te-orange" />
        <div className="absolute top-0 right-0 w-2 h-[1px] bg-te-orange" />
        <div className="absolute top-0 right-0 w-[1px] h-2 bg-te-orange" />

        {/* Header */}
        <div className="flex items-center justify-between border-b border-[#e5e5e5]/10 pb-2 mb-3 select-none">
          <div className="font-mono text-[11px] lowercase tracking-wide flex items-center gap-1.5">
            <span className="text-te-orange font-semibold">
              step {String(step).padStart(2, "0")}/05
            </span>
            <span className="text-[#b2b2b2]/40">·</span>
            <span className="text-[#b2b2b2]">{title.split("·")[1]?.trim() || title}</span>
          </div>
          <span className="font-mono text-[9px] lowercase tracking-tight text-[#ff6600]/80 bg-[#ff6600]/5 px-1.5 py-0.5 border border-[#ff6600]/15">
            coach
          </span>
        </div>

        {/* Content */}
        <div className="text-[12px] leading-relaxed text-[#b2b2b2] lowercase mb-4 select-text">
          <div>{displayBody}</div>

          {targetMissing && (
            <div className="mt-2 font-mono text-[10px] text-[#ef4444] leading-normal">
              // target unavailable — skip step or open settings
            </div>
          )}
        </div>

        {/* Footer Actions */}
        <div className="flex items-center justify-between border-t border-[#e5e5e5]/10 pt-3 select-none">
          <div>
            <button
              type="button"
              onClick={onExit}
              className="font-mono text-[11px] lowercase tracking-normal text-[#b2b2b2]/75 hover:text-[#ef4444] transition-colors cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-te-orange"
            >
              [ exit tutorial ]
            </button>
          </div>

          <div className="flex items-center gap-3">
            <button
              type="button"
              onClick={onSkipStep}
              className="font-mono text-[11px] lowercase tracking-normal text-te-orange hover:text-te-orange/80 transition-colors cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-te-orange font-semibold"
            >
              [ skip step ]
            </button>
          </div>
        </div>
      </div>
    </div>,
    document.body
  );
}
