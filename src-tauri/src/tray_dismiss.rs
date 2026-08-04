//! Win32 low-level mouse hook for tray menu dismissal.
//!
//! Installs a `WH_MOUSE_LL` global hook on a dedicated background thread with
//! its own message pump. When a mouse button is pressed outside the tray-menu
//! window bounds, the menu is closed — mirroring native context-menu behavior.
//! A debounce timestamp prevents the double-toggle bug where the tray-icon
//! click that dismissed the menu would immediately re-open it.

#![cfg(windows)]

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use tauri::Manager;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
    MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCLBUTTONDOWN,
    WM_NCRBUTTONDOWN, WM_QUIT, WM_RBUTTONDOWN,
};

static HOOK: Mutex<Option<HookHandle>> = Mutex::new(None);
static HOOK_THREAD_ID: Mutex<Option<u32>> = Mutex::new(None);
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
static LAST_DISMISS: Mutex<Option<Instant>> = Mutex::new(None);

/// Newtype wrapper around `HHOOK` so it can be stored in a `static Mutex`.
/// `HHOOK` wraps a raw pointer and thus is not `Send`/`Sync` by default. This
/// is safe because the handle is only ever set, read, and unhooked under the
/// `HOOK` mutex by the hook thread itself — it is never dereferenced across
/// threads. The inner handle is kept so the static outlives the hook (the
/// owning thread holds its own copy for the actual `UnhookWindowsHookEx` call).
#[allow(dead_code)]
struct HookHandle(HHOOK);
unsafe impl Send for HookHandle {}
unsafe impl Sync for HookHandle {}

const DISMISS_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);

/// Returns `true` if the tray menu was dismissed via outside-click less than
/// 300ms ago. Used by `spawn_tray_menu` to suppress the tray-icon click that
/// would otherwise immediately re-open the menu (double-toggle bug).
pub fn recently_dismissed() -> bool {
    if let Ok(guard) = LAST_DISMISS.lock() {
        if let Some(t) = *guard {
            return t.elapsed() < DISMISS_DEBOUNCE;
        }
    }
    false
}

/// Installs the outside-click hook. Idempotent — does nothing if already
/// installed. Spawns a dedicated thread that owns the hook + its message pump.
pub fn install(app: &tauri::AppHandle) {
    // AppHandle is refcounted and valid for the app's lifetime; storing once
    // is fine even across open/close cycles.
    let _ = APP.set(app.clone());

    // Idempotency: if the hook thread is already running, do nothing.
    if let Ok(guard) = HOOK_THREAD_ID.lock() {
        if guard.is_some() {
            return;
        }
    }

    let _ = std::thread::Builder::new()
        .name("tray-dismiss-hook".into())
        .spawn(hook_thread_main);
}

/// Uninstalls the hook by posting `WM_QUIT` to the hook thread so its message
/// pump exits and it cleans up. Idempotent.
pub fn uninstall() {
    let thread_id = match HOOK_THREAD_ID.lock() {
        Ok(g) => *g,
        Err(_) => return,
    };
    let Some(tid) = thread_id else { return };
    unsafe {
        let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
    }
}

/// Hook thread entry point: installs the LL hook, runs a message pump until
/// `WM_QUIT`, then unhooks and clears state so `install()` can run again.
fn hook_thread_main() {
    // Record this thread's ID so uninstall() can post WM_QUIT to it.
    let thread_id = unsafe { GetCurrentThreadId() };
    if let Ok(mut g) = HOOK_THREAD_ID.lock() {
        *g = Some(thread_id);
    }

    // Install the low-level mouse hook. For WH_MOUSE_LL the hmod parameter is
    // ignored and dwThreadId=0 means "global" (all threads).
    let hhook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), None, 0) };
    let hhook = match hhook {
        Ok(h) => h,
        Err(_) => {
            if let Ok(mut g) = HOOK_THREAD_ID.lock() {
                *g = None;
            }
            return;
        }
    };
    if let Ok(mut g) = HOOK.lock() {
        *g = Some(HookHandle(hhook));
    }

    // Message pump — required for WH_MOUSE_LL: the system calls hook_proc in
    // the context of this thread, which must be dispatching messages.
    let mut msg = MSG::default();
    loop {
        // GetMessageW returns 0 (false) on WM_QUIT, non-zero otherwise.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if !ret.as_bool() {
            break;
        }
        // For a LL hook we don't need TranslateMessage/DispatchMessage — the
        // system invokes hook_proc directly. The pump just keeps the thread
        // alive and processing hook callbacks.
    }

    // Cleanup: unhook and clear state so install() can run again later.
    unsafe {
        let _ = UnhookWindowsHookEx(hhook);
    }
    if let Ok(mut g) = HOOK.lock() {
        *g = None;
    }
    if let Ok(mut g) = HOOK_THREAD_ID.lock() {
        *g = None;
    }
}

/// Low-level mouse hook callback. Must return quickly (<200ms) or Windows
/// unhooks it — never block, lock across Tauri calls, or await.
unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // HC_ACTION == 0; only process when code >= 0, otherwise pass through.
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    // Filter to button-down events only (ignores mouse moves, wheel, etc.).
    let is_button_down = matches!(
        wparam.0 as u32,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN
    );
    if !is_button_down {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    // Extract the screen-space click point from the hook struct.
    let ll = &*(lparam.0 as *const MSLLHOOKSTRUCT);
    let (px, py) = (ll.pt.x, ll.pt.y);

    // Bounds check against the tray-menu window. These are fast Win32 queries
    // (IsWindowVisible / GetWindowRect) and safe from any thread. No locks are
    // held across these calls.
    let Some(app) = APP.get() else {
        return CallNextHookEx(None, code, wparam, lparam);
    };
    let Some(win) = app.get_webview_window("tray-menu") else {
        return CallNextHookEx(None, code, wparam, lparam);
    };
    if !win.is_visible().unwrap_or(false) {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let pos = win.outer_position().ok();
    let size = win.outer_size().ok();
    let (Some(pos), Some(size)) = (pos, size) else {
        return CallNextHookEx(None, code, wparam, lparam);
    };

    // If the click is inside the menu, let it through (the webview handles it).
    let inside = px >= pos.x
        && px < pos.x + size.width as i32
        && py >= pos.y
        && py < pos.y + size.height as i32;
    if inside {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    // Outside click — dismiss the menu. Record the timestamp for debounce.
    if let Ok(mut g) = LAST_DISMISS.lock() {
        *g = Some(Instant::now());
    }

    // Fire-and-forget: close the window + uninstall from a spawned thread so
    // the hook proc returns immediately. run_on_main_thread marshals to the
    // Tauri main thread; calling it directly here could exceed the 200ms LL
    // hook timeout.
    let handle = app.clone();
    std::thread::spawn(move || {
        let handle2 = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if let Some(w) = handle2.get_webview_window("tray-menu") {
                let _ = w.close();
            }
        });
        // Self-uninstall as a safety net (CloseRequested also calls this).
        uninstall();
    });

    CallNextHookEx(None, code, wparam, lparam)
}
