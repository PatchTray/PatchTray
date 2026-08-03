import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { ToastOptions } from "../../components/AppToast";
import type { LicenseInfo, LicenseRecoveryRequestResult } from "../../types";

type ShowToast = (message: string, options?: ToastOptions) => void;

const FREE_LICENSE: LicenseInfo = { edition: "PatchTray Free", is_pro: false };

export function useLicenseManager(showToast: ShowToast) {
  const [licenseInfo, setLicenseInfo] = useState<LicenseInfo>(FREE_LICENSE);
  const [licenseKey, setLicenseKey] = useState("");

  useEffect(() => {
    const unlistenPromise = listen<LicenseInfo>("license-updated", ({ payload }) => {
      setLicenseInfo(payload);
    });
    return () => {
      void unlistenPromise.then((unlisten) => { unlisten(); });
    };
  }, []);

  const loadLicenseInfo = useCallback(() => {
    void invoke<LicenseInfo>("get_license_info").then(setLicenseInfo).catch(() => {});
  }, []);

  const activateLicense = useCallback(async (): Promise<boolean> => {
    try {
      const info = await invoke<LicenseInfo>("activate_license", { licenseKey });
      setLicenseInfo(info);
      setLicenseKey("");
      return info.is_pro === true;
    } catch (error) {
      showToast(String(error).toLowerCase(), { type: "error" });
      return false;
    }
  }, [licenseKey, showToast]);

  const deactivateLicense = useCallback(() => {
    void (async () => {
      try {
        await invoke("deactivate_license");
        setLicenseInfo(await invoke<LicenseInfo>("get_license_info"));
      } catch (error) {
        showToast(String(error).toLowerCase(), { type: "error" });
      }
    })();
  }, [showToast]);

  const refreshLicense = useCallback(async (): Promise<boolean> => {
    try {
      const info = await invoke<LicenseInfo>("refresh_license");
      setLicenseInfo(info);
      return info.is_pro === true;
    } catch (error) {
      showToast(String(error).toLowerCase(), { type: "error" });
      return false;
    }
  }, [showToast]);

  const requestLicenseRecovery = useCallback(
    async (email: string): Promise<LicenseRecoveryRequestResult> =>
      invoke<LicenseRecoveryRequestResult>("request_license_recovery", { email }),
    [],
  );

  const confirmLicenseRecovery = useCallback(
    async (email: string, code: string): Promise<boolean> => {
      const info = await invoke<LicenseInfo>("confirm_license_recovery", { email, code });
      setLicenseInfo(info);
      setLicenseKey("");
      return info.is_pro === true;
    },
    [],
  );

  const activateLicenseFromWizard = useCallback(async (key: string): Promise<boolean> => {
    try {
      const info = await invoke<LicenseInfo>("activate_license", { licenseKey: key });
      setLicenseInfo(info);
      return info.is_pro === true;
    } catch (error) {
      console.error("Wizard license activation failed:", error);
      return false;
    }
  }, []);

  return {
    licenseInfo,
    licenseKey,
    setLicenseKey,
    loadLicenseInfo,
    activateLicense,
    deactivateLicense,
    refreshLicense,
    requestLicenseRecovery,
    confirmLicenseRecovery,
    activateLicenseFromWizard,
  };
}
