import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

export interface DialogOptions {
  title: string;
  message: string;
  defaultValue?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
}

export interface ChoiceDialogOptions extends DialogOptions {
  secondaryLabel?: string;
}

interface DialogState extends DialogOptions {
  type: "alert" | "confirm" | "prompt" | "choice";
  secondaryLabel?: string;
  resolve: (value: boolean | string | null | undefined) => void;
}

interface AppDialogContextType {
  alert: (options: DialogOptions | string) => Promise<void>;
  confirm: (options: DialogOptions | string) => Promise<boolean>;
  prompt: (options: DialogOptions | string) => Promise<string | null>;
  choice: (options: ChoiceDialogOptions | string) => Promise<"confirm" | "secondary" | "cancel">;
}

const AppDialogContext = createContext<AppDialogContextType | undefined>(undefined);

export function useAppDialog() {
  const context = useContext(AppDialogContext);
  if (!context) {
    throw new Error("useAppDialog must be used within an AppDialogProvider");
  }
  return context;
}

function normalizeOptions(options: DialogOptions | string, title: string) {
  return typeof options === "string" ? { message: options, title } : options;
}

export function AppDialogProvider({ children }: { children: ReactNode }) {
  const [dialog, setDialog] = useState<DialogState | null>(null);
  const [closing, setClosing] = useState(false);
  const [inputValue, setInputValue] = useState("");
  const inputRef = useRef<HTMLInputElement>(null);
  const confirmBtnRef = useRef<HTMLButtonElement>(null);
  const secondaryBtnRef = useRef<HTMLButtonElement>(null);
  const cancelBtnRef = useRef<HTMLButtonElement>(null);

  const closeTimerRef = useRef<number | null>(null);

  const finishClose = useCallback(() => {
    closeTimerRef.current = null;
    setDialog(null);
    setClosing(false);
  }, []);

  const startClose = useCallback(() => {
    // Two-phase close: play exit animation, then unmount.
    // Reduced-motion users skip straight to unmount.
    const reducedMotion = typeof window !== "undefined"
      && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (reducedMotion) {
      finishClose();
      return;
    }
    setClosing(true);
    closeTimerRef.current = window.setTimeout(finishClose, 110);
  }, [finishClose]);

  /**
   * Chained dialogs — a prompt that resolves straight into a confirm — open
   * inside the previous one's 110ms exit window. Without cancelling that
   * pending unmount, it fires late and wipes the dialog that just opened.
   */
  const cancelPendingClose = useCallback(() => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
    setClosing(false);
  }, []);

  const handleConfirm = useCallback(() => {
    if (!dialog) return;
    const value = dialog.type === "prompt" ? inputValue : dialog.type === "choice" ? "confirm" : true;
    dialog.resolve(value);
    startClose();
  }, [dialog, inputValue, startClose]);

  const handleCancel = useCallback(() => {
    if (!dialog) return;
    const value = dialog.type === "prompt" ? null : dialog.type === "choice" ? "cancel" : false;
    dialog.resolve(value);
    startClose();
  }, [dialog, startClose]);

  const handleSecondary = useCallback(() => {
    if (!dialog || dialog.type !== "choice") return;
    dialog.resolve("secondary");
    startClose();
  }, [dialog, startClose]);

  useEffect(() => {
    if (!dialog) return;

    if (dialog.type === "prompt") {
      setInputValue(dialog.defaultValue || "");
      setTimeout(() => {
        if (inputRef.current) {
          inputRef.current.focus();
          inputRef.current.select();
        }
      }, 50);
    } else if (dialog.type === "confirm" && dialog.danger) {
      setTimeout(() => {
        cancelBtnRef.current?.focus();
      }, 50);
    } else {
      setTimeout(() => {
        confirmBtnRef.current?.focus();
      }, 50);
    }
  }, [dialog]);

  useEffect(() => {
    if (!dialog) return;

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        handleCancel();
      } else if (e.key === "Enter") {
        e.preventDefault();
        handleConfirm();
      } else if (e.key === "Tab") {
        const focusableElements: HTMLElement[] = [];
        if (dialog.type === "prompt" && inputRef.current) {
          focusableElements.push(inputRef.current);
        }
        if (cancelBtnRef.current) {
          focusableElements.push(cancelBtnRef.current);
        }
        if (dialog.type === "choice" && secondaryBtnRef.current) {
          focusableElements.push(secondaryBtnRef.current);
        }
        if (confirmBtnRef.current) {
          focusableElements.push(confirmBtnRef.current);
        }

        if (focusableElements.length > 0) {
          const activeElement = document.activeElement;
          const first = focusableElements[0];
          const last = focusableElements[focusableElements.length - 1];

          if (e.shiftKey) {
            if (activeElement === first || !(activeElement instanceof HTMLElement) || !focusableElements.includes(activeElement)) {
              e.preventDefault();
              last.focus();
            }
          } else {
            if (activeElement === last || !(activeElement instanceof HTMLElement) || !focusableElements.includes(activeElement)) {
              e.preventDefault();
              first.focus();
            }
          }
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [dialog, handleCancel, handleConfirm]);

  const showAlert = useCallback((options: DialogOptions | string) => {
    return new Promise<void>((resolve) => {
      const opts = normalizeOptions(options, "system // alert");
      cancelPendingClose();
      setDialog({
        type: "alert",
        confirmLabel: opts.confirmLabel || "ok",
        resolve: () => { resolve(); },
        ...opts,
      });
    });
  }, [cancelPendingClose]);

  const showConfirm = useCallback((options: DialogOptions | string) => {
    return new Promise<boolean>((resolve) => {
      const opts = normalizeOptions(options, "system // confirm");
      cancelPendingClose();
      setDialog({
        type: "confirm",
        confirmLabel: opts.confirmLabel || "yes",
        cancelLabel: opts.cancelLabel || "no",
        resolve: (value) => { resolve(value === true); },
        ...opts,
      });
    });
  }, [cancelPendingClose]);

  const showPrompt = useCallback((options: DialogOptions | string) => {
    return new Promise<string | null>((resolve) => {
      const opts = normalizeOptions(options, "system // prompt");
      cancelPendingClose();
      setDialog({
        type: "prompt",
        confirmLabel: opts.confirmLabel || "ok",
        cancelLabel: opts.cancelLabel || "cancel",
        resolve: (value) => { resolve(typeof value === "string" ? value : null); },
        ...opts,
      });
    });
  }, [cancelPendingClose]);

  const showChoice = useCallback((options: ChoiceDialogOptions | string) => {
    return new Promise<"confirm" | "secondary" | "cancel">((resolve) => {
      const opts = normalizeOptions(options, "system // choice") as ChoiceDialogOptions;
      cancelPendingClose();
      setDialog({
        type: "choice",
        confirmLabel: opts.confirmLabel || "confirm",
        cancelLabel: opts.cancelLabel || "cancel",
        resolve: (value) => {
          resolve(value === "confirm" ? "confirm" : value === "secondary" ? "secondary" : "cancel");
        },
        ...opts,
      });
    });
  }, [cancelPendingClose]);

  const contextValue = useMemo(() => ({
    alert: showAlert,
    confirm: showConfirm,
    prompt: showPrompt,
    choice: showChoice,
  }), [showAlert, showConfirm, showPrompt, showChoice]);

  return (
    <AppDialogContext.Provider value={contextValue}>
      {children}
      {dialog && (
        <div className={`fixed inset-0 z-[9999] flex items-center justify-center bg-black/85 p-6 font-sans ${closing ? "te-backdrop-exit" : "te-backdrop-enter"}`}>
          <div
            className={`flex w-full max-w-[380px] flex-col overflow-hidden rounded-none border border-[#e5e5e5]/15 bg-[#0f0e12] ${closing ? "te-dialog-exit" : "motion-safe:animate-[impeccable-dialog-in_150ms_cubic-bezier(0.16,1,0.3,1)]"}`}
            role="dialog"
            aria-modal="true"
            aria-labelledby="app-dialog-title"
          >
            <div className="flex h-10 select-none items-center justify-between border-b border-[#e5e5e5]/10 bg-[#0a090d] px-4">
              <span id="app-dialog-title" className="text-label font-medium lowercase tracking-tight text-[#f5f5f5]">
                {dialog.title} ————————
              </span>
              <button
                onClick={handleCancel}
                className="font-mono text-label tracking-normal text-[#b2b2b2] hover:text-[#f5f5f5] transition duration-150 cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              >
                [ × ]
              </button>
            </div>

            <div className="flex select-none flex-col gap-4 p-5 text-body">
              <div className="whitespace-pre-line lowercase leading-relaxed text-[#b2b2b2]">
                {dialog.message}
              </div>

              {dialog.type === "prompt" && (
                <input
                  ref={inputRef}
                  type="text"
                  value={inputValue}
                  onChange={(e) => { setInputValue(e.target.value); }}
                  className="h-8 w-full rounded-none border border-[#e5e5e5]/15 bg-[#0a090d] px-3 py-1 font-mono text-label lowercase text-[#f5f5f5] outline-none transition-colors focus:border-[#ff6600] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] tracking-normal"
                />
              )}

              <div className="mt-1 flex items-center justify-end gap-3">
                {dialog.type !== "alert" && (
                  <button
                    ref={cancelBtnRef}
                    onClick={handleCancel}
                    className="h-8 cursor-pointer rounded-none border border-[#e5e5e5]/15 px-4 font-mono text-label lowercase tracking-normal text-[#b2b2b2] outline-none transition-colors hover:border-[#e5e5e5]/30 hover:text-[#f5f5f5] focus:border-[#e5e5e5]/30 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                  >
                    [ {dialog.cancelLabel || "cancel"} ]
                  </button>
                )}
                {dialog.type === "choice" && (
                  <button
                    ref={secondaryBtnRef}
                    onClick={handleSecondary}
                    className="h-8 cursor-pointer rounded-none border px-4 font-mono text-label lowercase tracking-normal outline-none transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] border-[#ef4444]/30 text-[#ef4444] hover:text-[#ff6666] hover:border-[#ef4444]/50 focus:border-[#ef4444]/50 bg-[#ef4444]/5"
                  >
                    [ {dialog.secondaryLabel || "discard"} ]
                  </button>
                )}
                <button
                  ref={confirmBtnRef}
                  onClick={handleConfirm}
                  className={`h-8 cursor-pointer rounded-none border px-4 font-mono text-label lowercase tracking-normal outline-none transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
                    dialog.danger
                      ? "border-[#ef4444]/30 text-[#ef4444] hover:text-[#ff6666] hover:border-[#ef4444]/50 focus:border-[#ef4444]/50 bg-[#ef4444]/5"
                      : "border-[#ff6600]/30 text-[#ff6600] hover:text-[#ff8833] hover:border-[#ff6600]/50 focus:border-[#ff6600]/50 bg-[#ff6600]/5"
                  }`}
                >
                  [ {dialog.confirmLabel || "confirm"} ]
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </AppDialogContext.Provider>
  );
}
