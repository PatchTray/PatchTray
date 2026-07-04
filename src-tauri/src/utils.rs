use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

pub fn install_panic_hook(crash_dir: PathBuf) {
    let _ = fs::create_dir_all(&crash_dir);
    std::panic::set_hook(Box::new(move |panic_info| {
        let _ = fs::create_dir_all(&crash_dir);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        let path = crash_dir.join(format!("panic_{ts}.txt"));
        if let Ok(mut file) = fs::File::create(path) {
            let location = panic_info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".into());
            let payload = panic_info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| panic_info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".into());
            let backtrace = std::backtrace::Backtrace::force_capture();
            let _ = writeln!(file, "PatchTray Rust panic");
            let _ = writeln!(file, "location: {location}");
            let _ = writeln!(file, "message: {payload}");
            let _ = writeln!(file, "\nBacktrace:\n{backtrace}");
        }
    }));
}

pub fn updater_config_exists(app: &tauri::AppHandle) -> bool {
    app.path()
        .resource_dir()
        .map(|dir| dir.join(crate::state::UPDATER_CONFIG_PATH).exists())
        .unwrap_or(false)
}

// Kept for fallback (old PluginEditorWindow path). No longer wired to a command
// after the child-window spike replaced open_plugin_editor.
#[cfg(windows)]
#[allow(dead_code)]
pub fn main_window_hwnd(window: &tauri::Window) -> Result<usize, String> {
    // `hwnd()` returns the raw Win32 window handle for the WebView2 host window.
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    Ok(hwnd.0 as usize)
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn main_window_hwnd(_window: &tauri::Window) -> Result<usize, String> {
    Err("native owned window is only supported on Windows".into())
}

// Returns the raw Win32 HWND of any Tauri window as a usize, for passing across
// the FFI boundary to the C++ engine (which reparents the JUCE child into it).
#[cfg(windows)]
pub fn window_hwnd(window: &tauri::Window) -> Result<usize, String> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    Ok(hwnd.0 as usize)
}

#[cfg(not(windows))]
pub fn window_hwnd(_window: &tauri::Window) -> Result<usize, String> {
    Err("native owned window is only supported on Windows".into())
}

/// Percent-encode a string for safe use as a URL query-parameter value. Encodes
/// everything except the RFC 3986 unreserved set (ALPHA / DIGIT / -._~), so
/// spaces and reserved chars (& # ? = etc.) in plugin names never corrupt the
/// editor-titlebar strip URL.
pub fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{byte:02X}"));
            }
        }
    }
    out
}
