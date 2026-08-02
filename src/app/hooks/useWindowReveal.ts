import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** Reveal the hidden Tauri window only after its first painted frame is ready. */
export function useWindowReveal(): boolean {
  const [windowRevealed, setWindowRevealed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    let revealTimer: number | undefined;
    const frame = requestAnimationFrame(() => {
      void invoke<boolean>("was_launched_with_autostart")
        .then(async (autostarted) => {
          if (cancelled) return;
          if (autostarted) {
            setWindowRevealed(true);
            return;
          }

          return getCurrentWindow()
            .show()
            .then(async () => {
              if (cancelled) return;
              try {
                const win = getCurrentWindow();
                for (let attempt = 0; attempt < 60; attempt += 1) {
                  if (cancelled) return;
                  if (await win.isVisible()) break;
                  await new Promise<void>((resolve) => {
                    window.setTimeout(resolve, 16);
                  });
                }
              } catch {
                // Browser and e2e environments do not expose a native window.
              }
              if (cancelled) return;
              requestAnimationFrame(() => {
                if (cancelled) return;
                revealTimer = window.setTimeout(() => {
                  if (!cancelled) setWindowRevealed(true);
                }, 200);
              });
            });
        })
        .catch((error) => {
          console.error("Failed to check autostart / show main window:", error);
          if (!cancelled) setWindowRevealed(true);
        });
    });

    return () => {
      cancelled = true;
      cancelAnimationFrame(frame);
      if (revealTimer !== undefined) window.clearTimeout(revealTimer);
    };
  }, []);

  return windowRevealed;
}
