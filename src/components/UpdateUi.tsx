import { useEffect, useId, useRef } from "react";
import { createPortal } from "react-dom";

export type UpdateUiState = {
  phase: "checking" | "available" | "up_to_date" | "downloading" | "verifying" | "preparing" | "installing" | "error" | "idle";
  version?: string;
  notes?: string;
  downloadedBytes?: number;
  totalBytes?: number;
  error?: string;
  dismissed: boolean;
};

export type StartupStatus = {
  running_version: string;
  recovery_mode: boolean;
  recovery_required: boolean;
  source_version?: string;
  target_version?: string;
  phase?: "awaiting_updated_boot" | "booting_target" | "interrupted";
  attempt_count: number;
  message?: string;
};

const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Full update notice + compact recheck chip. Anchored bottom-right so it never stacks on top-right toasts. */
export function UpdateNotice({
  state,
  interruptedMessage,
  onInstall,
  onRetryCheck,
  onDismiss,
  onDismissInterrupted,
}: {
  state: UpdateUiState;
  /** Interrupted installer transition while still on the previous binary. */
  interruptedMessage?: string | null;
  onInstall: () => void;
  onRetryCheck: () => void;
  onDismiss: () => void;
  onDismissInterrupted?: () => void;
}) {
  const isInstalling = ["downloading", "verifying", "preparing", "installing"].includes(state.phase);
  const showPanel =
    (!state.dismissed && (state.phase === "available" || state.phase === "error" || isInstalling)) ||
    Boolean(interruptedMessage);

  const showRecheckChip =
    !showPanel &&
    !isInstalling &&
    (state.dismissed || state.phase === "idle" || state.phase === "up_to_date" || state.phase === "checking");

  const progress =
    state.totalBytes && state.totalBytes > 0 && state.downloadedBytes !== undefined
      ? Math.min(100, Math.round((state.downloadedBytes / state.totalBytes) * 100))
      : null;

  const activity =
    state.phase === "downloading"
      ? progress === null
        ? "downloading update"
        : `downloading update — ${progress}%`
      : state.phase === "verifying"
        ? "verifying download"
        : state.phase === "preparing"
          ? "preparing safe shutdown"
          : state.phase === "installing"
            ? "starting installer"
            : "working";

  // Bottom-right, above status bar (~28px). Below dialogs (9999) but clear of top-right toasts.
  const anchorClass =
    "fixed bottom-10 right-4 z-[200] font-mono text-[10px] lowercase tracking-[0.06em] text-[#b2b2b2]";

  if (showRecheckChip) {
    return (
      <div className={anchorClass}>
        <button
          type="button"
          onClick={onRetryCheck}
          disabled={state.phase === "checking"}
          className="cursor-pointer border border-[#e5e5e5]/15 bg-[#0f0e12] px-3 py-1.5 text-[#b2b2b2] transition-colors hover:border-[#e5e5e5]/30 hover:text-white disabled:cursor-wait disabled:opacity-50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          aria-label={state.phase === "checking" ? "checking for updates" : "check for updates"}
        >
          [ {state.phase === "checking" ? "checking…" : "check for updates"} ]
        </button>
      </div>
    );
  }

  if (!showPanel) return null;

  return (
    <aside
      className={`${anchorClass} w-[340px] border border-[#e5e5e5]/15 bg-[#0f0e12] motion-safe:animate-[impeccable-dialog-in_150ms_cubic-bezier(0.16,1,0.3,1)]`}
      aria-live="polite"
      aria-label="update status"
    >
      <div className="flex h-8 items-center justify-between border-b border-[#e5e5e5]/10 bg-[#0a090d] px-3">
        <span className="flex items-center gap-2 text-[#f5f5f5]">
          <span
            className={`h-1.5 w-1.5 ${
              state.phase === "error" || interruptedMessage
                ? "led-red"
                : isInstalling
                  ? "led-amber"
                  : "led-green"
            }`}
          />
          system // update
        </span>
        {!isInstalling && (
          <button
            type="button"
            onClick={() => {
              if (interruptedMessage && onDismissInterrupted) onDismissInterrupted();
              onDismiss();
            }}
            className="cursor-pointer text-[#666] transition-colors hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          >
            [ dismiss ]
          </button>
        )}
      </div>

      <div className="space-y-3 p-3 leading-relaxed">
        {interruptedMessage && !isInstalling && state.phase !== "available" && (
          <>
            <p className="text-[#ef6666]">update was interrupted</p>
            <p>{interruptedMessage.toLowerCase()}</p>
            <p>your current version is still running. you can check for updates again when ready.</p>
            <div className="flex justify-end gap-3 pt-1">
              <button
                type="button"
                onClick={() => {
                  onDismissInterrupted?.();
                  onDismiss();
                }}
                className="cursor-pointer text-[#b2b2b2] hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              >
                [ later ]
              </button>
              <button
                type="button"
                onClick={onRetryCheck}
                className="cursor-pointer text-[#ff6600] hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              >
                [ check again ]
              </button>
            </div>
          </>
        )}

        {state.phase === "available" && (
          <>
            <p className="text-[#f5f5f5]">patchtray {state.version ?? "update"} is ready</p>
            <p>
              install when you are ready. patchtray will shut down safely, then the installer will open.
            </p>
            {state.notes && (
              <p className="max-h-16 overflow-y-auto border-l border-[#ff6600]/40 pl-2 text-[#8f8f8f]">
                {state.notes}
              </p>
            )}
            <div className="flex justify-end gap-3 pt-1">
              <button
                type="button"
                onClick={onDismiss}
                className="cursor-pointer text-[#b2b2b2] hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              >
                [ later ]
              </button>
              <button
                type="button"
                onClick={onInstall}
                className="cursor-pointer text-[#ff6600] hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              >
                [ install update ]
              </button>
            </div>
          </>
        )}

        {isInstalling && (
          <>
            <p className="text-[#f5f5f5]">{activity}</p>
            <p>
              patchtray will close after a safe shutdown so the installer can replace this build. you do not
              need to keep the window open once that begins.
            </p>
            <UpdateProgressBar progress={progress} label={activity} />
            {state.downloadedBytes !== undefined && (
              <p className="text-[#777]">
                {formatBytes(state.downloadedBytes)}
                {state.totalBytes ? ` / ${formatBytes(state.totalBytes)}` : ""}
              </p>
            )}
          </>
        )}

        {state.phase === "error" && !interruptedMessage && (
          <>
            <p className="text-[#ef6666]">update could not finish</p>
            <p>{state.error ?? "an unknown update error occurred."}</p>
            <p>your current version is still running normally.</p>
            <div className="flex justify-end gap-3 pt-1">
              <button
                type="button"
                onClick={onDismiss}
                className="cursor-pointer text-[#b2b2b2] hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              >
                [ later ]
              </button>
              <button
                type="button"
                onClick={onRetryCheck}
                className="cursor-pointer text-[#ff6600] hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              >
                [ check again ]
              </button>
            </div>
          </>
        )}
      </div>
    </aside>
  );
}

function UpdateProgressBar({ progress, label }: { progress: number | null; label: string }) {
  const determinate = progress !== null;

  return (
    <div
      className="h-1 w-full overflow-hidden bg-[#e5e5e5]/10"
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      {...(determinate
        ? { "aria-valuenow": progress, "aria-valuetext": `${progress}% complete` }
        : { "aria-valuetext": "in progress" })}
    >
      {determinate ? (
        <div
          className="h-full bg-[#ff6600] transition-[width] duration-200"
          style={{ width: `${progress}%` }}
        />
      ) : (
        // Indeterminate: full-track pulse — not a fake fixed percentage fill.
        <div
          className="h-full w-full bg-[#ff6600]/35 motion-safe:animate-pulse"
          aria-hidden="true"
        />
      )}
    </div>
  );
}

/**
 * Full-screen recovery / health-check surface (portaled to body).
 * - health check in progress (recovery_mode && !recovery_required): calm wait, no manual bypass
 * - recovery required: accessible alertdialog with focus trap + restore
 */
export function UpdateRecoveryScreen({
  status,
  retrying,
  onRetry,
}: {
  status: StartupStatus;
  retrying: boolean;
  onRetry: () => void;
}) {
  const titleId = useId();
  const descId = useId();
  const panelRef = useRef<HTMLElement>(null);
  const primaryBtnRef = useRef<HTMLButtonElement>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const recoveryRequired = status.recovery_required;

  useEffect(() => {
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;

    const panel = panelRef.current;
    if (!panel) return;

    const focusFirst = () => {
      if (recoveryRequired && primaryBtnRef.current) {
        primaryBtnRef.current.focus();
        return;
      }
      const nodes = panel.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR);
      (nodes[0] ?? panel).focus();
    };
    const timer = window.setTimeout(focusFirst, 40);

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Tab") return;
      const nodes = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
        (el) => !el.hasAttribute("disabled") && el.tabIndex !== -1,
      );
      if (nodes.length === 0) {
        event.preventDefault();
        panel.focus();
        return;
      }
      const first = nodes[0];
      const last = nodes[nodes.length - 1];
      const active = document.activeElement;
      if (event.shiftKey) {
        if (active === first || !panel.contains(active)) {
          event.preventDefault();
          last.focus();
        }
      } else if (active === last || !panel.contains(active)) {
        event.preventDefault();
        first.focus();
      }
    };

    // Capture-phase so nothing under the modal can steal Tab.
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("keydown", onKeyDown, true);
      const prev = previousFocusRef.current;
      if (prev && document.contains(prev)) {
        prev.focus();
      }
    };
  }, [recoveryRequired]);

  // Hide and inert the app root so assistive tech / focus cannot escape into the live UI.
  useEffect(() => {
    const root = document.getElementById("root");
    if (!root) return;
    const previousHidden = root.getAttribute("aria-hidden");
    root.setAttribute("aria-hidden", "true");
    const htmlRoot = root as HTMLElement & { inert?: boolean };
    const hadInert = Boolean(htmlRoot.inert);
    htmlRoot.inert = true;
    return () => {
      if (previousHidden === null) root.removeAttribute("aria-hidden");
      else root.setAttribute("aria-hidden", previousHidden);
      htmlRoot.inert = hadInert;
    };
  }, []);

  const body = (
    <div
      className="fixed inset-0 z-[300] flex items-center justify-center bg-[#0a090d]/95 p-6 font-mono lowercase tracking-[0.07em]"
      onMouseDown={(e) => {
        e.stopPropagation();
      }}
    >
      <section
        ref={panelRef}
        tabIndex={-1}
        className="w-full max-w-[460px] border border-[#e5e5e5]/20 bg-[#0f0e12] text-[11px] text-[#b2b2b2] outline-none"
        role={recoveryRequired ? "alertdialog" : "dialog"}
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descId}
      >
        <div className="flex h-10 items-center gap-2 border-b border-[#e5e5e5]/10 bg-[#0a090d] px-4 text-[#f5f5f5]">
          <span className={`h-1.5 w-1.5 ${recoveryRequired ? "led-red" : "led-amber"}`} />
          <span id={titleId}>
            {recoveryRequired ? "system // update recovery" : "system // post-update health check"}
          </span>
        </div>

        <div id={descId} className="space-y-4 p-5 leading-relaxed">
          {recoveryRequired ? (
            <>
              <p className="text-[#f5f5f5]">normal audio startup is paused</p>
              <p>
                {(status.message ??
                  "patchtray needs your confirmation before it starts normally after an update."
                ).toLowerCase()}
              </p>
              <div className="border border-[#e5e5e5]/10 bg-black px-3 py-2 text-[10px] text-[#777]">
                <p>
                  running {status.running_version}
                  {status.target_version ? ` / update target ${status.target_version}` : ""}
                </p>
                {status.attempt_count > 0 && <p>startup attempts: {status.attempt_count}</p>}
              </div>
              <p>
                retrying clears the update recovery check and starts patchtray normally. no settings or
                presets will be changed.
              </p>
              <div className="flex justify-end pt-1">
                <button
                  ref={primaryBtnRef}
                  type="button"
                  onClick={onRetry}
                  disabled={retrying}
                  className="h-8 cursor-pointer border border-[#ff6600]/35 bg-[#ff6600]/5 px-3 text-[#ff6600] transition-colors hover:border-[#ff6600]/60 hover:text-white disabled:cursor-wait disabled:opacity-50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                >
                  [ {retrying ? "starting" : "retry normal startup"} ]
                </button>
              </div>
            </>
          ) : (
            <>
              <p className="text-[#f5f5f5]">confirming this build is healthy</p>
              <p>
                {(status.message ??
                  "patchtray is finishing a short post-update health check before normal startup."
                ).toLowerCase()}
              </p>
              <div className="border border-[#e5e5e5]/10 bg-black px-3 py-2 text-[10px] text-[#777]">
                <p>
                  running {status.running_version}
                  {status.target_version ? ` / update target ${status.target_version}` : ""}
                </p>
                {status.attempt_count > 0 && <p>health-check pass: {status.attempt_count}</p>}
              </div>
              <p className="text-[#8f8f8f]">
                this screen clears automatically when the check passes. audio engine and graph stay asleep
                until then.
              </p>
              <div
                className="h-1 w-full overflow-hidden bg-[#e5e5e5]/10"
                role="progressbar"
                aria-label="health check in progress"
                aria-valuetext="in progress"
              >
                <div
                  className="h-full w-full bg-[#ff6600]/35 motion-safe:animate-pulse"
                  aria-hidden="true"
                />
              </div>
            </>
          )}
        </div>
      </section>
    </div>
  );

  if (typeof document === "undefined") return body;
  return createPortal(body, document.body);
}

function formatBytes(bytes: number) {
  return bytes < 1024 * 1024
    ? `${Math.round(bytes / 1024)} kb`
    : `${(bytes / (1024 * 1024)).toFixed(1)} mb`;
}
