import React, { createContext, useContext, useState, useCallback, useMemo, useEffect } from "react";

export interface ToastOptions {
  type?: "info" | "warning" | "error" | "success";
  duration?: number;
}

interface ToastItem {
  id: string;
  message: string;
  type: "info" | "warning" | "error" | "success";
  duration: number;
}

interface AppToastContextType {
  showToast: (message: string, options?: ToastOptions) => void;
  dismissToast: (id: string) => void;
}

const AppToastContext = createContext<AppToastContextType | undefined>(undefined);

export function useAppToast() {
  const context = useContext(AppToastContext);
  if (!context) {
    throw new Error("useAppToast must be used within an AppToastProvider");
  }
  return context;
}

export function AppToastProvider({ children }: { children: React.ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [exitingIds, setExitingIds] = useState<Set<string>>(new Set());

  const dismissToast = useCallback((id: string) => {
    // Two-phase dismissal: mark exiting, then remove after the exit animation completes.
    // Reduced-motion users skip straight to removal (the CSS guard zeroes the animation).
    setExitingIds((prev) => new Set(prev).add(id));
    const reducedMotion = typeof window !== "undefined"
      && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const delay = reducedMotion ? 0 : 180;
    window.setTimeout(() => {
      setToasts((current) => current.filter((t) => t.id !== id));
      setExitingIds((prev) => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
    }, delay);
  }, []);

  const showToast = useCallback((message: string, options?: ToastOptions) => {
    const id = Math.random().toString(36).substring(2, 9);
    const type = options?.type ?? "info";
    const duration = options?.duration ?? 4000;
    
    setToasts((current) => [
      ...current,
      { id, message, type, duration }
    ]);
  }, []);

  const contextValue = useMemo(() => ({
    showToast,
    dismissToast
  }), [showToast, dismissToast]);

  return (
    <AppToastContext.Provider value={contextValue}>
      {children}
      
      <style>{`
        @keyframes toast-slide-in {
          from { transform: translateX(120%); opacity: 0; }
          to { transform: translateX(0); opacity: 1; }
        }
        .animate-toast-in {
          animation: toast-slide-in 0.25s cubic-bezier(0.16, 1, 0.3, 1) forwards;
        }
        @media (prefers-reduced-motion: reduce) {
          .animate-toast-in {
            animation: none;
            opacity: 1;
            transform: none;
          }
        }
      `}</style>

      {/* Floating toast container */}
      <div className="fixed top-14 right-4 z-[9999] flex flex-col gap-2.5 pointer-events-none select-none">
        {toasts.map((toast) => (
          <div
            key={toast.id}
            className={`pointer-events-auto ${exitingIds.has(toast.id) ? "te-toast-exit" : "animate-toast-in"}`}
          >
            <ToastCard {...toast} onDismiss={() => { dismissToast(toast.id); }} />
          </div>
        ))}
      </div>
    </AppToastContext.Provider>
  );
}

function ToastCard({ message, type, duration, onDismiss }: Omit<ToastItem, "id"> & { onDismiss: () => void }) {
  useEffect(() => {
    if (duration === Infinity) return;
    const timer = setTimeout(onDismiss, duration);
    return () => { clearTimeout(timer); };
  }, [duration, onDismiss]);

  const ledClass = 
    type === "error" 
      ? "led-red" 
      : type === "warning" 
        ? "led-amber" 
        : type === "success" 
          ? "led-green" 
          : "led-off";

  return (
    <div
      className="w-[320px] border border-[#e5e5e5]/15 bg-[#0f0e12] flex flex-col"
      role="alert"
    >
      <div className="flex h-7 items-center justify-between border-b border-[#e5e5e5]/10 bg-[#0a090d] px-3">
        <span className="font-mono text-tiny lowercase tracking-[0.08em] text-[#b2b2b2] flex items-center gap-1.5">
          <span className={`h-1.5 w-1.5 ${ledClass}`} />
          system // {type}
        </span>
        <button
          onClick={onDismiss}
          className="font-mono text-label lowercase text-[#b2b2b2] hover:text-[#f5f5f5] cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] select-none transition-colors"
        >
          [ dismiss ]
        </button>
      </div>
      <div className="p-3 text-label lowercase text-[#e5e5e5] leading-relaxed break-words font-sans">
        {message}
      </div>
    </div>
  );
}
