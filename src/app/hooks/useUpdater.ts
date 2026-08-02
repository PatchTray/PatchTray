import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { ToastOptions } from "../../components/AppToast";
import type { StartupStatus, UpdateUiState } from "../../components/UpdateUi";

type ShowToast = (message: string, options?: ToastOptions) => void;

type UpdateCheckResult = {
  available: boolean;
  current_version: string;
  version?: string;
  notes?: string;
  published_at?: string;
};

type UpdateStatusPayload = {
  phase: Exclude<UpdateUiState["phase"], "idle">;
  version?: string;
  downloaded_bytes?: number;
  total_bytes?: number;
  error?: string;
};

const INITIAL_UPDATE_UI: UpdateUiState = { phase: "idle", dismissed: false };

/** Owns update checks, installation progress, and recovery-mode startup state. */
export function useUpdater(showToast: ShowToast) {
  const [startupStatus, setStartupStatus] = useState<StartupStatus | null>(null);
  const [bootAttempt, setBootAttempt] = useState(0);
  const [recoveryRetrying, setRecoveryRetrying] = useState(false);
  const [updateUi, setUpdateUi] = useState<UpdateUiState>(INITIAL_UPDATE_UI);
  const [interruptedDismissed, setInterruptedDismissed] = useState(false);

  const quietUpdateCheckRef = useRef(false);
  const updateUiRef = useRef<UpdateUiState>(updateUi);
  const lastPassiveRecheckRef = useRef(Date.now());
  const startupRetryTimersRef = useRef<number[]>([]);

  const loadStartupStatus = useCallback(async (): Promise<StartupStatus> => {
    const status = await invoke<StartupStatus>("get_startup_status");
    setStartupStatus(status);
    if (status.phase === "interrupted" || (status.message && !status.recovery_mode)) {
      setInterruptedDismissed(false);
    }
    return status;
  }, []);

  /** Returns true when the check completed without error, whether or not an update exists. */
  const checkForUpdate = useCallback(async (options?: { userInitiated?: boolean }): Promise<boolean> => {
    const userInitiated = options?.userInitiated === true;
    quietUpdateCheckRef.current = !userInitiated;
    setUpdateUi((current) => ({
      ...current,
      phase: "checking",
      error: undefined,
      operation: "check",
      dismissed: userInitiated ? false : current.dismissed,
    }));

    try {
      const result = await invoke<UpdateCheckResult>("check_for_update");
      quietUpdateCheckRef.current = false;
      if (result.available && result.version) {
        setUpdateUi({
          phase: "available",
          currentVersion: result.current_version,
          version: result.version,
          notes: result.notes,
          operation: "check",
          dismissed: false,
        });
      } else {
        setUpdateUi({
          phase: "up_to_date",
          currentVersion: result.current_version,
          operation: "check",
          dismissed: true,
        });
        if (userInitiated) {
          showToast("already on the latest version", { type: "success", duration: 2500 });
        }
      }
      return true;
    } catch (error) {
      const message = String(error).toLowerCase();
      quietUpdateCheckRef.current = false;
      if (userInitiated) {
        setUpdateUi({
          phase: "error",
          error: message,
          operation: "check",
          dismissed: false,
        });
      } else {
        console.warn("background update check failed:", error);
        setUpdateUi((current) => ({
          ...current,
          phase: "idle",
          error: undefined,
          operation: "check",
          dismissed: true,
        }));
      }
      return false;
    }
  }, [showToast]);

  const installUpdate = useCallback(() => {
    quietUpdateCheckRef.current = false;
    setUpdateUi((current) => ({
      ...current,
      phase: "downloading",
      error: undefined,
      operation: "install",
      dismissed: false,
    }));
    void invoke("install_update").catch((error) => {
      setUpdateUi((current) => ({
        ...current,
        phase: "error",
        error: String(error).toLowerCase(),
        operation: "install",
        dismissed: false,
      }));
    });
  }, []);

  const retryRecovery = useCallback(async () => {
    setRecoveryRetrying(true);
    try {
      const next = await invoke<StartupStatus>("retry_after_update_recovery");
      setStartupStatus(next);
      if (!next.recovery_mode) setBootAttempt((attempt) => attempt + 1);
    } catch (error) {
      showToast(`could not retry startup: ${String(error).toLowerCase()}`, { type: "error" });
    } finally {
      setRecoveryRetrying(false);
    }
  }, [showToast]);

  useEffect(() => {
    const unlistenPromise = listen<UpdateStatusPayload>("update-status", ({ payload }) => {
      if (payload.phase === "error" && quietUpdateCheckRef.current) {
        quietUpdateCheckRef.current = false;
        setUpdateUi((current) => ({
          ...current,
          phase: "idle",
          error: undefined,
          dismissed: true,
        }));
        return;
      }
      if (payload.phase !== "checking") quietUpdateCheckRef.current = false;
      setUpdateUi((current) => ({
        ...current,
        phase: payload.phase,
        version: payload.version ?? current.version,
        downloadedBytes: payload.downloaded_bytes ?? current.downloadedBytes,
        totalBytes: payload.total_bytes ?? current.totalBytes,
        error: payload.error,
        operation:
          ["downloading", "verifying", "preparing", "installing"].includes(payload.phase)
            ? "install"
            : payload.phase === "error"
              ? current.operation
              : "check",
        dismissed:
          payload.phase === "up_to_date"
            ? true
            : payload.phase === "checking"
              ? current.dismissed
              : false,
      }));
    });
    return () => {
      void unlistenPromise.then((unlisten) => { unlisten(); });
    };
  }, []);

  useEffect(() => {
    updateUiRef.current = updateUi;
  }, [updateUi]);

  const recheckUpdateQuietly = useCallback(async (): Promise<boolean | null> => {
    const { phase, operation } = updateUiRef.current;
    const mayRecheck =
      phase === "idle" ||
      phase === "up_to_date" ||
      (phase === "error" && operation === "check");
    if (!mayRecheck) return null;
    return checkForUpdate({ userInitiated: false });
  }, [checkForUpdate]);

  const checkForUpdateWithStartupRetry = useCallback(() => {
    startupRetryTimersRef.current.forEach((timer) => { window.clearTimeout(timer); });
    startupRetryTimersRef.current = [];
    const retryDelaysMs = [30_000, 2 * 60_000, 10 * 60_000];
    const scheduleAttempt = (attempt: number) => {
      if (attempt >= retryDelaysMs.length) return;
      const timer = window.setTimeout(() => {
        void recheckUpdateQuietly().then((result) => {
          if (result === null || result) return;
          scheduleAttempt(attempt + 1);
        });
      }, retryDelaysMs[attempt]);
      startupRetryTimersRef.current.push(timer);
    };
    void checkForUpdate({ userInitiated: false }).then((ok) => {
      if (!ok) scheduleAttempt(0);
    });
  }, [checkForUpdate, recheckUpdateQuietly]);

  useEffect(() => {
    const interval = window.setInterval(() => {
      void recheckUpdateQuietly();
    }, 4 * 60 * 60 * 1000);
    return () => { window.clearInterval(interval); };
  }, [recheckUpdateQuietly]);

  useEffect(() => {
    const passiveThrottleMs = 5 * 60 * 1000;
    const onMaybeRecheck = () => {
      const now = Date.now();
      if (now - lastPassiveRecheckRef.current < passiveThrottleMs) return;
      lastPassiveRecheckRef.current = now;
      void recheckUpdateQuietly();
    };
    window.addEventListener("focus", onMaybeRecheck);
    window.addEventListener("online", onMaybeRecheck);
    return () => {
      window.removeEventListener("focus", onMaybeRecheck);
      window.removeEventListener("online", onMaybeRecheck);
    };
  }, [recheckUpdateQuietly]);

  useEffect(() => () => {
    startupRetryTimersRef.current.forEach((timer) => { window.clearTimeout(timer); });
    startupRetryTimersRef.current = [];
  }, []);

  useEffect(() => {
    const unlistenPromise = listen("update-recovery-complete", () => {
      setStartupStatus((current) => current
        ? {
            ...current,
            recovery_mode: false,
            recovery_required: false,
            phase: undefined,
            message: undefined,
            attempt_count: 0,
          }
        : {
            running_version: "",
            recovery_mode: false,
            recovery_required: false,
            attempt_count: 0,
          });
      setBootAttempt((attempt) => attempt + 1);
    });
    return () => {
      void unlistenPromise.then((unlisten) => { unlisten(); });
    };
  }, []);

  const interruptedMessage = useMemo(() => {
    if (
      interruptedDismissed ||
      !startupStatus ||
      startupStatus.recovery_mode ||
      !(
        startupStatus.phase === "interrupted" ||
        (Boolean(startupStatus.message) && Boolean(startupStatus.source_version || startupStatus.target_version))
      )
    ) {
      return null;
    }
    return startupStatus.message ?? "the previous update did not finish.";
  }, [interruptedDismissed, startupStatus]);

  const dismissUpdate = useCallback(() => {
    setUpdateUi((current) => ({ ...current, dismissed: true }));
  }, []);

  const dismissInterrupted = useCallback(() => {
    setInterruptedDismissed(true);
  }, []);

  return {
    startupStatus,
    bootAttempt,
    recoveryRetrying,
    updateUi,
    interruptedMessage,
    loadStartupStatus,
    checkForUpdate,
    checkForUpdateWithStartupRetry,
    installUpdate,
    retryRecovery,
    dismissUpdate,
    dismissInterrupted,
  };
}
