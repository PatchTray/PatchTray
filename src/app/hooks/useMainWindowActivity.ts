import { useEffect, useRef, useState, type MutableRefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const MAIN_WINDOW_BACKGROUNDED_EVENT = "main-window-backgrounded";

type MainWindowActivity = {
  isBackgrounded: boolean;
  backgroundedRef: MutableRefObject<boolean>;
};

/**
 * Tracks the authoritative native main-window lifecycle.
 *
 * WebView2 keeps `document.hidden` false for Tauri hide/minimize operations,
 * so Page Visibility cannot be used to pause renderer work. The ref lets
 * long-lived event listeners read the current state without being recreated.
 */
export function useMainWindowActivity(): MainWindowActivity {
  const [isBackgrounded, setIsBackgrounded] = useState(false);
  const backgroundedRef = useRef(false);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    const apply = (backgrounded: boolean) => {
      if (disposed) return;
      backgroundedRef.current = backgrounded;
      setIsBackgrounded(backgrounded);
    };

    void (async () => {
      unlisten = await listen<boolean>(MAIN_WINDOW_BACKGROUNDED_EVENT, ({ payload }) => {
        apply(payload);
      });
      if (disposed) {
        unlisten();
        unlisten = undefined;
        return;
      }

      try {
        apply(Boolean(await invoke<boolean>("get_main_window_backgrounded")));
      } catch (error) {
        // Browser-only tests do not have a native window. Their foreground
        // default is correct, while native failures remain diagnosable.
        if (import.meta.env.DEV) {
          console.debug("main window activity query unavailable:", error);
        }
      }
    })();

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  return { isBackgrounded, backgroundedRef };
}
