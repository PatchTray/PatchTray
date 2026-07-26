# PatchTray

PatchTray is a lightweight, system-tray VST3 host designed for low-latency audio processing via ASIO, featuring a modern web-based nodal routing interface.

## Tech Stack

* **Frontend**: React 19, TypeScript, Tailwind CSS, `@xyflow/react` (React Flow v12)
* **Backend**: Rust, Tauri v2
* **Audio Engine**: C++20, JUCE 8 (compiled as a headless static library)
* **FFI Bridge**: `cxx` (safe Rust <-> C++ interop)

## Architecture

* **Frontend Web UI**: Renders the nodal editor and dashboard. Invokes Tauri IPC commands to configure routing and settings, and receives real-time engine telemetry.
* **Rust Application Core**: Manages app initialization, system tray lifecycle, local preset storage, and machine-bound licensing. New PatchTray keys use locally verified Ed25519 leases from the PatchTray licensing service; existing Lemon Squeezy state remains readable during the migration window.
* **C++ Audio Engine**: Owns the ASIO device lifecycle (e.g., Voicemeeter Insert Virtual ASIO) and executes the visual routing graph as an immutable topological snapshot on the high-priority real-time thread. It hosts VST3 plugins and spawns their native editors as owned Win32 windows parented to the main Tauri window.
