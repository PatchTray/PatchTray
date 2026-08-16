import { useEffect } from "react";

import { useMidiLearnUi } from "../stores/midiLearnUiStore";

function candidateSummary(candidate: NonNullable<ReturnType<typeof useMidiLearnUi>["candidate"]>): string {
  const number = candidate.message.number;
  return `${candidate.device_name} · ${candidate.message.kind.replaceAll("_", " ")}${number == null ? "" : ` ${number}`} · ch ${candidate.channel}`;
}

export function LearnMode() {
  const learn = useMidiLearnUi();
  const active = learn.phase !== "idle";

  useEffect(() => {
    document.body.classList.toggle("midi-learn-active", active);
    if (!active) return;

    const blockInertSurface = (event: Event) => {
      const element = event.target instanceof Element ? event.target : null;
      if (!element || element.closest("[data-midi-learn-coach]")) return;
      const eligible = element.closest('[data-midi-learn-eligible="true"]');
      if (eligible && learn.phase === "selecting_target") return;
      const safeNodePrimary = element.closest<HTMLElement>("[data-midi-learn-safe-node-primary]");
      if (safeNodePrimary) {
        const repeatedClick = event instanceof MouseEvent && event.type === "click" && event.detail > 1;
        if (event.type === "pointerdown" || (event.type === "click" && !repeatedClick)) return;
        // Primary click selects/opens the inspector, but overview double-click,
        // context-menu, and their zoom/config side effects remain inert.
        event.preventDefault();
        event.stopImmediatePropagation();
        return;
      }
      const aria = element.closest<HTMLElement>("button")?.getAttribute("aria-label")?.toLowerCase() ?? "";
      const explicitlyAllowed = element.closest("[data-midi-learn-allowed]") ||
        aria.startsWith("previous parameter page") ||
        aria.startsWith("next parameter page") ||
        aria.startsWith("close selected node inspector");
      if (explicitlyAllowed) return;
      const interactive = element.closest("button,input,select,textarea,[role='button'],.react-flow__handle");
      const nodeSurface = element.closest(".react-flow__node");
      const pane = element.closest(".react-flow__pane");
      if (!interactive && (nodeSurface || pane)) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      learn.hint?.();
    };

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopImmediatePropagation();
        learn.cancel?.();
        return;
      }
      const isArrow = ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key);
      if (learn.phase === "selecting_target" && isArrow) {
        const targets = Array.from(document.querySelectorAll<HTMLElement>('[data-midi-learn-eligible="true"]'))
          .filter((target) => target.offsetParent !== null);
        if (targets.length === 0) return;
        const current = document.activeElement instanceof HTMLElement
          ? targets.findIndex((target) => target === document.activeElement || target.contains(document.activeElement))
          : -1;
        const direction = event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 1;
        targets[(current + direction + targets.length) % targets.length]?.focus();
        event.preventDefault();
        event.stopImmediatePropagation();
        return;
      }
      if (event.key === "Tab") return;
      const element = document.activeElement instanceof Element ? document.activeElement : null;
      if (!element || element.closest("[data-midi-learn-coach]")) return;
      const eligible = element.closest('[data-midi-learn-eligible="true"]');
      if (eligible && learn.phase === "selecting_target" && (event.key === "Enter" || event.key === " ")) return;
      const safeNodePrimary = element.closest<HTMLElement>("[data-midi-learn-safe-node-primary]");
      if (safeNodePrimary && (event.key === "Enter" || event.key === " ")) {
        event.preventDefault();
        event.stopImmediatePropagation();
        safeNodePrimary.click();
        return;
      }
      const aria = element.closest<HTMLElement>("button")?.getAttribute("aria-label")?.toLowerCase() ?? "";
      if (
        element.closest("[data-midi-learn-allowed]") ||
        aria.startsWith("previous parameter page") ||
        aria.startsWith("next parameter page") ||
        aria.startsWith("close selected node inspector")
      ) return;
      if (element.closest("button,input,select,textarea,[role='button']")) {
        event.preventDefault();
        event.stopImmediatePropagation();
        learn.hint?.();
      }
    };

    document.addEventListener("pointerdown", blockInertSurface, true);
    document.addEventListener("click", blockInertSurface, true);
    document.addEventListener("dblclick", blockInertSurface, true);
    document.addEventListener("contextmenu", blockInertSurface, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", blockInertSurface, true);
      document.removeEventListener("click", blockInertSurface, true);
      document.removeEventListener("dblclick", blockInertSurface, true);
      document.removeEventListener("contextmenu", blockInertSurface, true);
      window.removeEventListener("keydown", onKeyDown, true);
      document.body.classList.remove("midi-learn-active");
    };
  }, [active, learn]);

  if (!active) {
    return learn.announcement
      ? <span className="sr-only" aria-live="polite">{learn.announcement}</span>
      : null;
  }

  const instruction = learn.phase === "selecting_target"
    ? "learning — pick an outlined control"
    : learn.phase === "capturing_source"
      ? `learning ${learn.targetLabel ? `for ${learn.targetLabel}` : ""} — move a MIDI control`
      : "learning — candidate ready";

  return (
    <section
      className="midi-learn-coach fixed bottom-9 left-1/2 z-[125] min-w-[min(38rem,calc(100vw-2rem))] -translate-x-1/2 border border-[#ff6600]/70 bg-[#0a090d] px-4 py-3 font-mono text-label lowercase shadow-2xl"
      role="status"
      aria-live="polite"
      data-midi-learn-coach
    >
      <div className="flex items-center gap-3">
        <span className="shrink-0 text-[#ff6600]">[ learning ]</span>
        <span id="midi-learn-instruction" className="min-w-0 flex-1 text-[#f5f5f5]">{instruction}</span>
        <button
          type="button"
          onClick={learn.cancel}
          className="text-[#b2b2b2] hover:text-[#ef4444] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600]"
        >
          [ cancel ]
        </button>
      </div>
      {learn.candidate && (
        <div className="mt-2 flex items-center gap-3 border-t border-[#e5e5e5]/10 pt-2">
          <span className="min-w-0 flex-1 text-[#b2b2b2]">{candidateSummary(learn.candidate)}</span>
          {learn.phase === "confirming" && (
            <>
              <button type="button" onClick={learn.useCandidate} className="text-[#ff6600] hover:text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600]">
                [ use this ]
              </button>
              <button type="button" onClick={learn.retry} className="text-[#b2b2b2] hover:text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600]">
                [ retry ]
              </button>
            </>
          )}
        </div>
      )}
      {learn.error && <p role="alert" className="mt-2 text-[#ef6666]">// {learn.error.toLowerCase()}</p>}
      {learn.sourceSelection && (
        <fieldset className="mt-2 border-t border-[#e5e5e5]/10 pt-2">
          <legend className="text-[#ff9f43]">choose capture sources · {learn.sourceSelection.maxAdditional} additional available</legend>
          <div className="mt-1 grid max-h-28 grid-cols-2 gap-1 overflow-y-auto">
            {learn.sourceSelection.options.map((source) => (
              <label key={source.identifier} className="flex min-w-0 items-center gap-2 text-[#b2b2b2]">
                <input
                  type="checkbox"
                  checked={learn.sourceSelection?.selected.includes(source.identifier) ?? false}
                  disabled={
                    !(learn.sourceSelection?.selected.includes(source.identifier) ?? false) &&
                    !(learn.sourceSelection?.alreadyRequired.includes(source.identifier) ?? false) &&
                    (learn.sourceSelection?.selected.filter((identifier) =>
                      !(learn.sourceSelection?.alreadyRequired.includes(identifier) ?? false)
                    ).length ?? 0) >= (learn.sourceSelection?.maxAdditional ?? 0)
                  }
                  onChange={() => learn.toggleSource?.(source.identifier)}
                />
                <span className="truncate">{source.name}</span>
              </label>
            ))}
          </div>
          <button
            type="button"
            disabled={learn.sourceSelection.selected.length === 0}
            onClick={learn.startSelectedSources}
            className="mt-2 text-[#ff6600] hover:text-white disabled:opacity-40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600]"
          >
            [ start selected sources ]
          </button>
        </fieldset>
      )}
      <span className="sr-only" aria-live="polite">{learn.announcement}</span>
    </section>
  );
}
