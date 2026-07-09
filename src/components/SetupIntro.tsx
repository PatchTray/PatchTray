import { useCallback, useEffect, useState } from "react";

export type SetupIntroProps = {
  /** Called only when the user starts configuration (or explicitly skips). */
  onComplete: () => void;
};

/**
 * First-run full-window boot sequence (hardware self-test, not a logo splash).
 *
 * Parent must mount this ONLY after the native window is shown. On mount we paint
 * one idle frame, then arm CSS animations so the sequence never runs while hidden.
 *
 * Intentionally ignores OS `prefers-reduced-motion` — the boot sequence is the
 * product moment on first run; Windows "Show animations" off would otherwise
 * force the composed end-state with no choreography.
 *
 * Spec: local_doc/setup_wizard_spec.md §4 · mockup 00-intro-animation.html
 */
export function SetupIntro({ onComplete }: SetupIntroProps) {
  const [exiting, setExiting] = useState(false);
  /** False for first paint after mount; true starts CSS choreography. */
  const [playing, setPlaying] = useState(false);
  const [actionsReady, setActionsReady] = useState(false);

  // Arm on the frame AFTER first paint of this component (window already visible).
  useEffect(() => {
    let cancelled = false;
    let outer = 0;
    let inner = 0;
    outer = requestAnimationFrame(() => {
      inner = requestAnimationFrame(() => {
        if (!cancelled) setPlaying(true);
      });
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(outer);
      cancelAnimationFrame(inner);
    };
  }, []);

  // Reveal primary action after choreography (clock starts when playing).
  useEffect(() => {
    if (!playing) {
      setActionsReady(false);
      return;
    }
    const t = window.setTimeout(() => {
      setActionsReady(true);
    }, 2100);
    return () => {
      window.clearTimeout(t);
    };
  }, [playing]);

  const finish = useCallback(() => {
    if (exiting) return;
    setExiting(true);
    window.setTimeout(() => {
      onComplete();
    }, 160);
  }, [exiting, onComplete]);

  useEffect(() => {
    if (!actionsReady) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" || e.key === "Enter") {
        e.preventDefault();
        e.stopPropagation();
        finish();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
    };
  }, [actionsReady, finish]);

  return (
    <div
      className={`fixed inset-0 z-[200] flex h-screen w-screen flex-col overflow-hidden bg-[#0f0e12] font-sans text-[13px] leading-[1.4] text-[#e5e5e5] antialiased select-none ${
        exiting ? "te-backdrop-exit" : ""
      } ${playing ? "setup-intro-play" : "setup-intro-idle"}`}
      role="dialog"
      aria-modal="true"
      aria-label="patchtray boot sequence"
    >
      <div
        data-tauri-drag-region
        className="z-20 flex h-8 w-full shrink-0 cursor-default items-center justify-between border-b border-[#b2b2b2]/10 px-3 font-mono text-[11px] text-[#b2b2b2]"
      >
        <div data-tauri-drag-region className="flex items-center gap-2">
          <svg
            className="h-3.5 w-3.5 opacity-60"
            viewBox="0 0 1024 1024"
            fill="none"
            xmlns="http://www.w3.org/2000/svg"
            aria-hidden="true"
          >
            <g transform="translate(512, 512) scale(8.8) translate(-50, -45)">
              <circle cx="35" cy="30" r="10" fill="none" stroke="#b2b2b2" strokeWidth="4" />
              <circle cx="35" cy="30" r="3" fill="#b2b2b2" />
              <circle cx="65" cy="30" r="10" fill="none" stroke="#b2b2b2" strokeWidth="4" />
              <circle cx="65" cy="30" r="3" fill="#b2b2b2" />
              <circle cx="35" cy="60" r="10" fill="none" stroke="#b2b2b2" strokeWidth="4" />
              <circle cx="35" cy="60" r="3" fill="#b2b2b2" />
              <circle cx="65" cy="60" r="14" fill="#b2b2b2" />
              <circle cx="65" cy="60" r="4" fill="#0f0e12" />
              <path
                d="M 65 60 L 65 95"
                fill="none"
                stroke="#b2b2b2"
                strokeWidth="6"
                strokeLinecap="round"
              />
            </g>
          </svg>
          <span data-tauri-drag-region>patchtray · setup</span>
        </div>
        <div data-tauri-drag-region className="flex items-center gap-4">
          <span data-tauri-drag-region>
            sys_init: {!playing ? "waiting" : actionsReady ? "ready" : "pending"}
          </span>
          <div className="flex gap-1" aria-hidden="true">
            <span
              className={`h-2 w-2 ${actionsReady ? "bg-[#ff6600]" : "border border-[#b2b2b2]/30"}`}
            />
            <span className="h-2 w-2 border border-[#b2b2b2]/30" />
          </div>
        </div>
      </div>

      <div className="relative flex min-h-0 flex-1 w-full items-center justify-center overflow-hidden">
        <div className="setup-intro-grid absolute inset-0 z-0 opacity-60" aria-hidden="true" />

        <div
          className="setup-intro-line-h absolute left-0 right-0 top-1/2 z-10 mx-auto h-px -translate-y-1/2 bg-[#e5e5e5]/30"
          aria-hidden="true"
        />
        <div
          className="setup-intro-line-v absolute top-0 bottom-0 left-1/2 z-10 my-auto w-px -translate-x-1/2 bg-[#e5e5e5]/30"
          aria-hidden="true"
        />

        <svg
          className="pointer-events-none absolute z-10 h-[200px] w-[400px] max-w-[90vw]"
          viewBox="0 0 400 200"
          fill="none"
          aria-hidden="true"
        >
          <path
            className="setup-intro-signal-path"
            d="M 10,100 L 120,100 L 150,150 L 250,150 L 280,50 L 390,50"
            stroke="#ff6600"
            strokeWidth="1"
            strokeDasharray="800"
            strokeDashoffset="800"
          />
        </svg>

        <div className="z-20 flex flex-col items-center gap-6 text-center">
          <svg
            className="pointer-events-none h-24 w-24 select-none text-[#e5e5e5]"
            viewBox="0 0 1024 1024"
            fill="none"
            xmlns="http://www.w3.org/2000/svg"
            aria-hidden="true"
          >
            <g transform="translate(512, 512) scale(8.8) translate(-50, -45)">
              <g className="setup-intro-socket-1">
                <circle cx="35" cy="30" r="10" fill="none" stroke="#e5e5e5" strokeWidth="4" />
                <circle cx="35" cy="30" r="3" fill="#e5e5e5" />
              </g>
              <g className="setup-intro-socket-2">
                <circle cx="65" cy="30" r="10" fill="none" stroke="#e5e5e5" strokeWidth="4" />
                <circle cx="65" cy="30" r="3" fill="#e5e5e5" />
              </g>
              <g className="setup-intro-socket-3">
                <circle cx="35" cy="60" r="10" fill="none" stroke="#e5e5e5" strokeWidth="4" />
                <circle cx="35" cy="60" r="3" fill="#e5e5e5" />
              </g>
              <g className="setup-intro-plug">
                <circle cx="65" cy="60" r="14" fill="#ff6600" />
                <circle
                  className="setup-intro-plug-led"
                  cx="65"
                  cy="60"
                  r="4"
                  fill="#0f0e12"
                />
                <path
                  className="setup-intro-cable"
                  d="M 65 60 L 65 95"
                  fill="none"
                  stroke="#d95700"
                  strokeWidth="6"
                  strokeLinecap="round"
                />
              </g>
            </g>
          </svg>

          <div className="setup-intro-wordmark flex items-center gap-3">
            <span className="relative flex h-2 w-2" aria-hidden="true">
              <span className="setup-intro-led-pulse absolute inline-flex h-full w-full bg-[#ff6600]/60" />
              <span className="relative inline-flex h-2 w-2 bg-[#ff6600]" />
            </span>
            <h1 className="font-mono text-xl font-medium tracking-[0.2em] text-[#e5e5e5]">
              patchtray
            </h1>
          </div>

          <div
            className="flex h-16 w-64 flex-col gap-0.5 overflow-hidden border border-[#b2b2b2]/20 bg-[#0a090d]/85 p-2 text-left font-mono text-[11px] text-[#b2b2b2]"
            aria-hidden="true"
          >
            <div className="setup-intro-diag-1 opacity-0">loading settings.json...</div>
            <div className="setup-intro-diag-2 opacity-0 text-[#ef4444]">
              › settings.json not found
            </div>
            <div className="setup-intro-diag-3 opacity-0 text-[#ff6600]">
              › initial boot trigger active
            </div>
            <div className="setup-intro-diag-4 opacity-0 text-[#00ff66]">
              system ready for setup
            </div>
          </div>

          <div
            className={`mt-2 flex items-center justify-center gap-4 transition-opacity duration-300 ease-[cubic-bezier(0.16,1,0.3,1)] ${
              actionsReady
                ? "opacity-100"
                : "pointer-events-none opacity-0"
            }`}
          >
            <button
              type="button"
              onClick={finish}
              disabled={!actionsReady || exiting}
              className="font-mono text-xs lowercase tracking-normal text-[#ff6600] hover:text-[#ff8833] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 disabled:cursor-default"
            >
              [ start configuration ]
            </button>
          </div>
        </div>
      </div>

      <div className="z-20 flex h-8 w-full shrink-0 items-center justify-between border-t border-[#b2b2b2]/10 px-3 font-mono text-[10px] text-[#b2b2b2]/60">
        <span>boot · first run</span>
        <div className="flex items-center gap-3">
          <span className="hidden sm:inline">esc / enter when ready</span>
          <button
            type="button"
            onClick={finish}
            disabled={!actionsReady || exiting}
            className="hover:text-[#e5e5e5] cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2 disabled:opacity-40 disabled:cursor-default"
          >
            [ start configuration › ]
          </button>
        </div>
      </div>
    </div>
  );
}
