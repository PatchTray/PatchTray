/// <reference types="vite/client" />

interface Window {
  /** Explicitly enabled deterministic App render-count probe used by E2E. */
  __PATCHTRAY_RENDER_PROBE__?: boolean;
  __PATCHTRAY_APP_RENDER_COUNT__?: number;
}
