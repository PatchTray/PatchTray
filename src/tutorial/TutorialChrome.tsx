import { useState, useEffect } from "react";
import { useTutorial } from "./TutorialProvider";
import { useTutorialTargets } from "./useTutorialTargets";
import { getStep } from "./steps";
import { TutorialViewfinder } from "./TutorialViewfinder";
import { TutorialCoach } from "./TutorialCoach";
import { createPortal } from "react-dom";

export interface TutorialChromeProps {
  isPro?: boolean;
}

export function TutorialChrome({ isPro = false }: TutorialChromeProps) {
  const { state, dispatch } = useTutorial();
  const { status, step } = state;

  // Track if completion card was closed locally, since status="completed" is persistent.
  const [completionClosed, setCompletionClosed] = useState(false);

  // Reset completion closed state if we become active again (e.g. replay)
  useEffect(() => {
    if (status === "active") {
      setCompletionClosed(false);
    }
  }, [status]);

  // Hook to measure and dispatch target bounds.
  // Must run inside this component which is mounted under TutorialProvider.
  const { rect, missing } = useTutorialTargets();

  if (status === "completed" && !completionClosed) {
    return createPortal(
      <div className="tutorial-overlay fixed bottom-6 right-6 z-[121] pointer-events-none">
        <div className="w-[340px] pointer-events-auto border border-[#e5e5e5]/15 bg-[#131217] text-[#f5f5f5] flex flex-col font-sans p-4 relative tutorial-coach-enter">
          {/* Decorative Corner lines */}
          <div className="absolute top-0 left-0 w-2 h-[1px] bg-te-green" />
          <div className="absolute top-0 left-0 w-[1px] h-2 bg-te-green" />
          <div className="absolute top-0 right-0 w-2 h-[1px] bg-te-green" />
          <div className="absolute top-0 right-0 w-[1px] h-2 bg-te-green" />

          {/* Header */}
          <div className="flex items-center justify-between border-b border-[#e5e5e5]/10 pb-2 mb-3 select-none">
            <div className="font-mono text-[11px] lowercase tracking-wide flex items-center gap-1.5">
              <span className="text-te-green font-semibold">// guide complete</span>
            </div>
          </div>

          {/* Content */}
          <div className="text-[12px] leading-relaxed text-[#b2b2b2] lowercase mb-4 select-text font-mono">
            {isPro
              ? "preset saved. routing canvas unlocked."
              : "preset saved. routing canvas unlocked. // free: 1 preset slot — upgrade for unlimited"}
          </div>

          {/* Action */}
          <div className="flex items-center justify-end border-t border-[#e5e5e5]/10 pt-3 select-none">
            <button
              type="button"
              onClick={() => setCompletionClosed(true)}
              className="font-mono text-[11px] lowercase tracking-normal text-te-green hover:text-te-green/80 transition-colors cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-te-orange font-semibold"
            >
              [ close ]
            </button>
          </div>
        </div>
      </div>,
      document.body
    );
  }

  if (status !== "active" || step === 0) {
    return null;
  }

  const stepInfo = getStep(step);
  if (!stepInfo) {
    return null;
  }

  return (
    <>
      <TutorialViewfinder rect={rect} missing={missing} />
      <TutorialCoach
        step={step}
        title={stepInfo.title}
        body={stepInfo.body}
        bodyFree={stepInfo.bodyFree}
        targetMissing={missing}
        isPro={isPro}
        onSkipStep={() => dispatch({ type: "SKIP_STEP" })}
        onExit={() => dispatch({ type: "EXIT" })}
      />
    </>
  );
}
