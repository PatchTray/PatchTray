# PatchTray

PatchTray is a visual VST3 host for live audio. It lives in the system tray and provides a node-based routing interface for VST3 processing through compatible ASIO, Windows Audio, and DirectSound devices. VoiceMeeter Patch Inserts provide an expanded multichannel workflow but are not required.

## Tech Stack

* **Frontend**: React 19, TypeScript, Tailwind CSS, `@xyflow/react` (React Flow v12)
* **Backend**: Rust, Tauri v2
* **Audio Engine**: C++20, JUCE 8 (compiled as a headless static library)
* **FFI Bridge**: `cxx` (safe Rust <-> C++ interop)

## Architecture

* **Frontend Web UI**: Renders the nodal editor and dashboard. Invokes Tauri IPC commands to configure routing and settings, and receives real-time engine telemetry.
* **Rust Application Core**: Manages app initialization, system tray lifecycle, local preset storage, and machine-bound licensing. PatchTray Pro keys activate exclusively through the PatchTray License Service and use locally verified Ed25519 leases; no legacy provider migration is required because no earlier licenses were issued.
* **C++ Audio Engine**: Owns ASIO and same-container Windows capture/render sessions (WASAPI or DirectSound) and executes the visual routing graph as an immutable topological snapshot on the high-priority real-time thread. It hosts VST3 plugins and spawns their native editors as owned Win32 windows parented to the main Tauri window.
