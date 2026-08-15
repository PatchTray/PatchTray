#![deny(unsafe_op_in_unsafe_fn)]

//! Native Win32 launcher window and worker lifecycle integration.

use patchtray_installer_core::{
    ExitOutcome, FatalErrorCode, LauncherError, LauncherState, Progress,
};

use crate::generated;
use crate::lifecycle::{LifecycleCancellation, LifecycleNotification};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RectI {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowLayout {
    heading: RectI,
    status: RectI,
    progress: RectI,
    details: RectI,
    cancel: RectI,
    retry: RectI,
    close: RectI,
}

impl WindowLayout {
    fn new(client_width: i32, client_height: i32, dpi: u32) -> Self {
        let scale = |value: i32| value.saturating_mul(dpi as i32) / 96;
        let margin = scale(24);
        let gap = scale(10);
        let button_width = scale(88);
        let button_height = scale(28);
        let content_width = (client_width - margin * 2).max(scale(120));
        let buttons_y = client_height - margin - button_height;
        let close_x = client_width - margin - button_width;
        let retry_x = close_x - gap - button_width;

        Self {
            heading: RectI {
                x: margin,
                y: margin,
                width: content_width,
                height: scale(24),
            },
            status: RectI {
                x: margin,
                y: margin + scale(38),
                width: content_width,
                height: scale(36),
            },
            progress: RectI {
                x: margin,
                y: margin + scale(82),
                width: content_width,
                height: scale(18),
            },
            details: RectI {
                x: margin,
                y: margin + scale(38),
                width: content_width,
                height: (buttons_y - margin - scale(48)).max(scale(72)),
            },
            cancel: RectI {
                x: close_x,
                y: buttons_y,
                width: button_width,
                height: button_height,
            },
            retry: RectI {
                x: retry_x,
                y: buttons_y,
                width: button_width,
                height: button_height,
            },
            close: RectI {
                x: close_x,
                y: buttons_y,
                width: button_width,
                height: button_height,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UiModel {
    state: LauncherState,
    progress: Progress,
    payload_version: Option<String>,
    error: Option<FatalErrorCode>,
}

impl UiModel {
    fn new() -> Self {
        Self {
            state: LauncherState::Idle,
            progress: Progress::Indeterminate,
            payload_version: None,
            error: None,
        }
    }

    fn apply(&mut self, notification: LifecycleNotification) {
        match notification {
            LifecycleNotification::State(state) => {
                self.state = state;
                if state != LauncherState::DownloadingPayload {
                    self.progress = Progress::Indeterminate;
                }
            }
            LifecycleNotification::Progress(progress) => self.progress = progress,
            LifecycleNotification::PayloadMetadata { version, total } => {
                self.payload_version = Some(version);
                self.progress = Progress::Bounded { current: 0, total };
            }
        }
    }

    fn set_error(&mut self, code: FatalErrorCode) {
        self.state = LauncherState::Failed;
        self.error = Some(code);
        self.progress = Progress::Indeterminate;
    }

    fn status_text(&self) -> String {
        match self.state {
            LauncherState::Idle => "Preparing the installer…".to_string(),
            LauncherState::CheckingFeed => "Finding the latest PatchTray installer…".to_string(),
            LauncherState::DownloadingPayload => match (
                self.payload_version.as_deref(),
                self.progress,
                self.progress.percentage(),
            ) {
                (Some(version), Progress::Bounded { current, total }, Some(percent)) => format!(
                    "Downloading PatchTray {version}… {current} of {total} bytes ({percent:.0}%)"
                ),
                (Some(version), _, _) => format!("Downloading PatchTray {version}…"),
                _ => "Downloading PatchTray…".to_string(),
            },
            LauncherState::VerifyingPayload => "Verifying the installer…".to_string(),
            LauncherState::StartingInstaller => "Opening PatchTray Setup…".to_string(),
            LauncherState::Cancelling => "Cancelling…".to_string(),
            LauncherState::Cancelled => "Cancelled.".to_string(),
            LauncherState::Succeeded => "Opening PatchTray Setup…".to_string(),
            LauncherState::Failed => "Something went wrong.".to_string(),
        }
    }

    fn error_text(&self) -> String {
        let Some(code) = self.error else {
            return String::new();
        };
        format!(
            "{}\r\n\r\nError ID: {}\r\n\r\n{}\r\n\r\nManual download: {}",
            code.description(),
            code.id(),
            code.recovery_guidance(),
            generated::RECOVERY_URL
        )
    }

    fn heading_text(&self) -> &'static str {
        if self.error.is_some() {
            "We couldn’t get PatchTray Setup."
        } else {
            "Get PatchTray Setup"
        }
    }

    fn can_cancel(&self) -> bool {
        self.error.is_none() && self.state.cancellation_availability().is_available()
    }
}

/// Runs the bare-invocation native launcher UI and returns its canonical process outcome.
#[cfg(windows)]
pub fn run_native_launcher() -> Result<ExitOutcome, LauncherError> {
    windows_ui::run()
}

/// Fails closed on unsupported non-Windows hosts.
#[cfg(not(windows))]
pub fn run_native_launcher() -> Result<ExitOutcome, LauncherError> {
    Err(LauncherError::from_code(
        FatalErrorCode::LauncherUiInitializationFailed,
    ))
}

#[cfg(windows)]
mod windows_ui {
    use super::*;
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::sync::OnceLock;
    use std::thread::JoinHandle;
    use std::time::Duration;
    use windows_sys::core::w;
    use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateFontIndirectW, DeleteObject, GetMonitorInfoW, MonitorFromWindow, COLOR_WINDOW, HFONT,
        MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::{
        InitCommonControlsEx, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, PBM_SETMARQUEE, PBM_SETPOS,
        PBM_SETRANGE32, PBS_MARQUEE, PROGRESS_CLASSW,
    };
    use windows_sys::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, GetDpiForWindow, SetThreadDpiAwarenessContext,
        SystemParametersInfoForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnableMenuItem,
        FindWindowW, FlashWindow, GetClientRect, GetMessageW, GetSystemMenu, GetWindowLongPtrW,
        IsDialogMessageW, KillTimer, LoadCursorW, LoadIconW, MoveWindow, PostMessageW,
        PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SendMessageW,
        SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
        SystemParametersInfoW, TranslateMessage, CREATESTRUCTW, ES_AUTOVSCROLL, ES_MULTILINE,
        ES_READONLY, GWLP_USERDATA, GWL_STYLE, IDC_ARROW, IDI_APPLICATION, MF_BYCOMMAND,
        MF_DISABLED, MF_ENABLED, MSG, NONCLIENTMETRICSW, SPI_GETCLIENTAREAANIMATION,
        SPI_GETNONCLIENTMETRICS, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
        SW_RESTORE, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_DPICHANGED,
        WM_NCCREATE, WM_NCDESTROY, WM_SETFONT, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSEXW,
        WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_MINIMIZEBOX, WS_OVERLAPPED,
        WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };

    use crate::lifecycle::run_production_attempt_with_notifications;
    use crate::runtime::{SessionAcquisition, SessionGuard};

    const CLASS_NAME: *const u16 = w!("PatchTrayInstallerWindow.v1");
    const ACTIVATE_MESSAGE_NAME: *const u16 = w!("PatchTrayInstaller.Activate.v1");
    const WM_START_ATTEMPT: u32 = WM_APP + 1;
    const TIMER_ID: usize = 1;
    const ID_CANCEL: usize = 1001;
    const ID_RETRY: usize = 1002;
    const ID_CLOSE: usize = 1003;

    static ACTIVATE_MESSAGE: OnceLock<u32> = OnceLock::new();

    struct AppWindow {
        hwnd: HWND,
        heading: HWND,
        status: HWND,
        progress: HWND,
        details: HWND,
        cancel: HWND,
        retry: HWND,
        close: HWND,
        font: HFONT,
        animations_enabled: bool,
        model: UiModel,
        cancellation: LifecycleCancellation,
        notifications: Option<Receiver<LifecycleNotification>>,
        result: Option<Receiver<Result<ExitOutcome, LauncherError>>>,
        worker: Option<JoinHandle<()>>,
        exit_code: i32,
    }

    impl AppWindow {
        fn new() -> Self {
            Self {
                hwnd: null_mut(),
                heading: null_mut(),
                status: null_mut(),
                progress: null_mut(),
                details: null_mut(),
                cancel: null_mut(),
                retry: null_mut(),
                close: null_mut(),
                font: null_mut(),
                animations_enabled: client_animations_enabled(),
                model: UiModel::new(),
                cancellation: LifecycleCancellation::new(),
                notifications: None,
                result: None,
                worker: None,
                exit_code: FatalErrorCode::LauncherUiInitializationFailed.exit_code(),
            }
        }

        unsafe fn create_controls(&mut self) -> bool {
            let hinstance = unsafe { GetModuleHandleW(null()) } as HINSTANCE;
            self.heading = unsafe {
                create_control(
                    w!("STATIC"),
                    w!("Get PatchTray Setup"),
                    0,
                    self.hwnd,
                    0,
                    hinstance,
                )
            };
            self.status =
                unsafe { create_control(w!("STATIC"), w!(""), 0, self.hwnd, 0, hinstance) };
            self.progress = unsafe {
                create_control(
                    PROGRESS_CLASSW,
                    w!("Download progress"),
                    PBS_MARQUEE,
                    self.hwnd,
                    0,
                    hinstance,
                )
            };
            self.details = unsafe {
                create_control(
                    w!("EDIT"),
                    w!(""),
                    WS_TABSTOP
                        | WS_VSCROLL
                        | ES_MULTILINE as u32
                        | ES_READONLY as u32
                        | ES_AUTOVSCROLL as u32,
                    self.hwnd,
                    0,
                    hinstance,
                )
            };
            self.cancel = unsafe {
                create_control(
                    w!("BUTTON"),
                    w!("Cancel"),
                    WS_TABSTOP,
                    self.hwnd,
                    ID_CANCEL,
                    hinstance,
                )
            };
            self.retry = unsafe {
                create_control(
                    w!("BUTTON"),
                    w!("Retry"),
                    WS_TABSTOP,
                    self.hwnd,
                    ID_RETRY,
                    hinstance,
                )
            };
            self.close = unsafe {
                create_control(
                    w!("BUTTON"),
                    w!("Close"),
                    WS_TABSTOP,
                    self.hwnd,
                    ID_CLOSE,
                    hinstance,
                )
            };

            let created = [
                self.heading,
                self.status,
                self.progress,
                self.details,
                self.cancel,
                self.retry,
                self.close,
            ]
            .iter()
            .all(|handle| !handle.is_null());
            if !created {
                return false;
            }

            unsafe { self.update_font() };
            unsafe { self.layout() };
            unsafe { self.render() };
            unsafe { SetTimer(self.hwnd, TIMER_ID, 50, None) != 0 }
        }

        unsafe fn update_font(&mut self) {
            let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
            let mut metrics: NONCLIENTMETRICSW = unsafe { zeroed() };
            metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            if unsafe {
                SystemParametersInfoForDpi(
                    SPI_GETNONCLIENTMETRICS,
                    metrics.cbSize,
                    &mut metrics as *mut _ as *mut c_void,
                    0,
                    dpi,
                )
            } == 0
            {
                return;
            }
            let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
            if font.is_null() {
                return;
            }
            for control in [
                self.heading,
                self.status,
                self.details,
                self.cancel,
                self.retry,
                self.close,
            ] {
                unsafe { SendMessageW(control, WM_SETFONT, font as WPARAM, 1) };
            }
            if !self.font.is_null() {
                unsafe { DeleteObject(self.font) };
            }
            self.font = font;
        }

        unsafe fn layout(&self) {
            let mut client: RECT = unsafe { zeroed() };
            if unsafe { GetClientRect(self.hwnd, &mut client) } == 0 {
                return;
            }
            let layout = WindowLayout::new(
                client.right - client.left,
                client.bottom - client.top,
                unsafe { GetDpiForWindow(self.hwnd) }.max(96),
            );
            for (handle, rect) in [
                (self.heading, layout.heading),
                (self.status, layout.status),
                (self.progress, layout.progress),
                (self.details, layout.details),
                (self.cancel, layout.cancel),
                (self.retry, layout.retry),
                (self.close, layout.close),
            ] {
                unsafe { MoveWindow(handle, rect.x, rect.y, rect.width, rect.height, 1) };
            }
        }

        unsafe fn render(&self) {
            unsafe { set_text(self.heading, self.model.heading_text()) };
            unsafe { set_text(self.status, &self.model.status_text()) };
            unsafe { set_text(self.details, &self.model.error_text()) };

            let failed = self.model.error.is_some();
            unsafe {
                ShowWindow(self.status, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.progress, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.details, if failed { SW_SHOW } else { SW_HIDE });
                ShowWindow(self.cancel, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.retry, if failed { SW_SHOW } else { SW_HIDE });
                ShowWindow(self.close, if failed { SW_SHOW } else { SW_HIDE });
                EnableWindow(self.cancel, self.model.can_cancel() as i32);
                set_system_close_enabled(self.hwnd, failed || self.model.can_cancel());
            }

            if failed {
                unsafe { SetFocus(self.retry) };
                return;
            }

            match self.model.progress {
                Progress::Indeterminate => unsafe {
                    set_progress_mode(self.progress, true, self.animations_enabled);
                },
                Progress::Bounded { current, total } => unsafe {
                    set_progress_mode(self.progress, false, false);
                    let position = if total == 0 {
                        1000
                    } else {
                        current
                            .saturating_mul(1000)
                            .checked_div(total)
                            .unwrap_or(0)
                            .min(1000) as usize
                    };
                    SendMessageW(self.progress, PBM_SETPOS, position, 0);
                },
            }
        }

        unsafe fn start_attempt(&mut self) {
            self.join_worker();
            self.model = UiModel::new();
            self.cancellation = LifecycleCancellation::new();
            self.exit_code = FatalErrorCode::LauncherUiInitializationFailed.exit_code();

            let (notification_tx, notification_rx) = mpsc::channel();
            let (result_tx, result_rx) = mpsc::channel();
            let cancellation = self.cancellation.clone();
            match std::thread::Builder::new()
                .name("patchtray-acquisition-worker".to_string())
                .spawn(move || {
                    let outcome =
                        run_production_attempt_with_notifications(cancellation, notification_tx);
                    let _ = result_tx.send(outcome);
                }) {
                Ok(worker) => {
                    self.notifications = Some(notification_rx);
                    self.result = Some(result_rx);
                    self.worker = Some(worker);
                    unsafe { self.render() };
                    unsafe { SetFocus(self.cancel) };
                }
                Err(_) => {
                    self.model
                        .set_error(FatalErrorCode::AcquisitionWorkerFailed);
                    self.exit_code = FatalErrorCode::AcquisitionWorkerFailed.exit_code();
                    unsafe { self.render() };
                }
            }
        }

        unsafe fn poll_worker(&mut self) {
            let mut changed = false;
            if let Some(notifications) = &self.notifications {
                while let Ok(notification) = notifications.try_recv() {
                    self.model.apply(notification);
                    changed = true;
                }
            }

            let result = self
                .result
                .as_ref()
                .and_then(|receiver| match receiver.try_recv() {
                    Ok(result) => Some(result),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Err(LauncherError::from_code(
                        FatalErrorCode::AcquisitionWorkerFailed,
                    ))),
                });

            if let Some(result) = result {
                self.notifications = None;
                self.result = None;
                self.join_worker();
                match result {
                    Ok(ExitOutcome::Success) => unsafe {
                        ShowWindow(self.hwnd, SW_HIDE);
                        self.exit_code = ExitOutcome::Success.exit_code();
                        PostQuitMessage(self.exit_code);
                    },
                    Ok(ExitOutcome::UserCancelled) => unsafe {
                        self.exit_code = ExitOutcome::UserCancelled.exit_code();
                        PostQuitMessage(self.exit_code);
                    },
                    Ok(outcome) => unsafe {
                        self.exit_code = outcome.exit_code();
                        PostQuitMessage(self.exit_code);
                    },
                    Err(error) => {
                        self.exit_code = error.code().exit_code();
                        self.model.set_error(error.code());
                        unsafe { self.render() };
                    }
                }
                return;
            }

            if changed {
                unsafe { self.render() };
            }
        }

        unsafe fn request_cancel(&mut self) {
            if self.model.can_cancel() && self.cancellation.request_cancel() {
                self.model
                    .apply(LifecycleNotification::State(LauncherState::Cancelling));
                unsafe { self.render() };
            }
        }

        fn join_worker(&mut self) {
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    impl Drop for AppWindow {
        fn drop(&mut self) {
            let _ = self.cancellation.request_cancel();
            self.join_worker();
            if !self.font.is_null() {
                unsafe { DeleteObject(self.font) };
            }
        }
    }

    pub(super) fn run() -> Result<ExitOutcome, LauncherError> {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }

        let activation_message = *ACTIVATE_MESSAGE
            .get_or_init(|| unsafe { RegisterWindowMessageW(ACTIVATE_MESSAGE_NAME) });
        if activation_message == 0 {
            return Err(ui_initialization_error());
        }

        let session_guard = match SessionAcquisition::acquire() {
            Ok(SessionAcquisition::Acquired(guard)) => guard,
            Ok(SessionAcquisition::AlreadyRunning) => {
                activate_existing_window(activation_message);
                return Ok(ExitOutcome::SecondInstanceActivated);
            }
            Err(code) => return Err(LauncherError::from_code(code)),
        };

        run_primary_window(session_guard)
    }

    fn run_primary_window(_session_guard: SessionGuard) -> Result<ExitOutcome, LauncherError> {
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        };
        if unsafe { InitCommonControlsEx(&controls) } == 0 {
            return Err(ui_initialization_error());
        }

        let hinstance = unsafe { GetModuleHandleW(null()) } as HINSTANCE;
        if hinstance.is_null() || !register_window_class(hinstance) {
            return Err(ui_initialization_error());
        }

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let ex_style = WS_EX_CONTROLPARENT;
        let state = Box::into_raw(Box::new(AppWindow::new()));
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                CLASS_NAME,
                w!("PatchTray Installer"),
                style,
                0,
                0,
                320,
                220,
                null_mut(),
                null_mut(),
                hinstance,
                state as *const c_void,
            )
        };
        if hwnd.is_null() {
            unsafe { drop(Box::from_raw(state)) };
            return Err(ui_initialization_error());
        }

        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let scale = |value: i32| value.saturating_mul(dpi as i32) / 96;
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: scale(320),
            bottom: scale(220),
        };
        if unsafe { AdjustWindowRectExForDpi(&mut bounds, style, 0, ex_style, dpi) } == 0 {
            unsafe { DestroyWindow(hwnd) };
            unsafe { drop(Box::from_raw(state)) };
            return Err(ui_initialization_error());
        }
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut monitor_info: MONITORINFO = unsafe { zeroed() };
        monitor_info.cbSize = size_of::<MONITORINFO>() as u32;
        if monitor.is_null() || unsafe { GetMonitorInfoW(monitor, &mut monitor_info) } == 0 {
            unsafe { DestroyWindow(hwnd) };
            unsafe { drop(Box::from_raw(state)) };
            return Err(ui_initialization_error());
        }
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        let x = monitor_info.rcWork.left
            + (monitor_info.rcWork.right - monitor_info.rcWork.left - width).max(0) / 2;
        let y = monitor_info.rcWork.top
            + (monitor_info.rcWork.bottom - monitor_info.rcWork.top - height).max(0) / 2;
        if unsafe { SetWindowPos(hwnd, null_mut(), x, y, width, height, SWP_NOZORDER) } == 0 {
            unsafe { DestroyWindow(hwnd) };
            unsafe { drop(Box::from_raw(state)) };
            return Err(ui_initialization_error());
        }
        if unsafe { PostMessageW(hwnd, WM_START_ATTEMPT, 0, 0) } == 0 {
            unsafe { DestroyWindow(hwnd) };
            unsafe { drop(Box::from_raw(state)) };
            return Err(ui_initialization_error());
        }
        unsafe { ShowWindow(hwnd, SW_SHOW) };
        let mut message: MSG = unsafe { zeroed() };
        loop {
            let status = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
            if status <= 0 {
                break;
            }
            if unsafe { IsDialogMessageW(hwnd, &message) } == 0 {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }

        unsafe { DestroyWindow(hwnd) };
        let state = unsafe { Box::from_raw(state) };
        let exit_code = state.exit_code;
        let error = state.model.error;
        drop(state);

        Ok(match exit_code {
            0 => ExitOutcome::Success,
            10 => ExitOutcome::UserCancelled,
            11 => ExitOutcome::SecondInstanceActivated,
            _ => ExitOutcome::Failure(
                error.unwrap_or(FatalErrorCode::LauncherUiInitializationFailed),
            ),
        })
    }

    fn register_window_class(hinstance: HINSTANCE) -> bool {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: unsafe { LoadIconW(null_mut(), IDI_APPLICATION) },
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hbrBackground: (COLOR_WINDOW + 1) as _,
            lpszMenuName: null(),
            lpszClassName: CLASS_NAME,
            hIconSm: unsafe { LoadIconW(null_mut(), IDI_APPLICATION) },
        };
        unsafe { RegisterClassExW(&class) != 0 }
    }

    fn activate_existing_window(message: u32) {
        for _ in 0..100 {
            let hwnd = unsafe { FindWindowW(CLASS_NAME, null()) };
            if !hwnd.is_null() {
                unsafe {
                    ShowWindow(hwnd, SW_RESTORE);
                    if SetForegroundWindow(hwnd) == 0 {
                        FlashWindow(hwnd, 1);
                    }
                    PostMessageW(hwnd, message, 0, 0);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_NCCREATE {
            let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
            let state = create.lpCreateParams as *mut AppWindow;
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize) };
            unsafe { (*state).hwnd = hwnd };
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        }

        let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppWindow };
        if state.is_null() {
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        }
        let state = unsafe { &mut *state };

        if Some(&message) == ACTIVATE_MESSAGE.get() {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                if SetForegroundWindow(hwnd) == 0 {
                    FlashWindow(hwnd, 1);
                }
                SetFocus(if state.model.error.is_some() {
                    state.retry
                } else {
                    state.cancel
                });
            }
            return 0;
        }

        match message {
            WM_CREATE => {
                if unsafe { state.create_controls() } {
                    0
                } else {
                    -1
                }
            }
            WM_START_ATTEMPT => {
                unsafe { state.start_attempt() };
                0
            }
            WM_TIMER if wparam == TIMER_ID => {
                unsafe { state.poll_worker() };
                0
            }
            WM_COMMAND => {
                match wparam & 0xffff {
                    ID_CANCEL => unsafe { state.request_cancel() },
                    ID_RETRY if state.model.error.is_some() => unsafe { state.start_attempt() },
                    ID_CLOSE if state.model.error.is_some() => unsafe {
                        PostQuitMessage(state.exit_code)
                    },
                    _ => {}
                }
                0
            }
            WM_CLOSE => {
                if state.model.error.is_some() {
                    unsafe { PostQuitMessage(state.exit_code) };
                } else {
                    unsafe { state.request_cancel() };
                }
                0
            }
            WM_SIZE => {
                unsafe { state.layout() };
                0
            }
            WM_DPICHANGED => {
                let bounds = unsafe { &*(lparam as *const RECT) };
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        bounds.left,
                        bounds.top,
                        bounds.right - bounds.left,
                        bounds.bottom - bounds.top,
                        SWP_NOZORDER,
                    );
                    state.update_font();
                    state.layout();
                }
                0
            }
            WM_SETTINGCHANGE => {
                state.animations_enabled = client_animations_enabled();
                unsafe {
                    state.update_font();
                    state.layout();
                    state.render();
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    KillTimer(hwnd, TIMER_ID);
                }
                0
            }
            WM_NCDESTROY => {
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }

    unsafe fn create_control(
        class_name: *const u16,
        text: *const u16,
        extra_style: u32,
        parent: HWND,
        id: usize,
        hinstance: HINSTANCE,
    ) -> HWND {
        unsafe {
            CreateWindowExW(
                0,
                class_name,
                text,
                WS_CHILD | WS_VISIBLE | extra_style,
                0,
                0,
                0,
                0,
                parent,
                id as _,
                hinstance,
                null(),
            )
        }
    }

    unsafe fn set_text(hwnd: HWND, text: &str) {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { SetWindowTextW(hwnd, wide.as_ptr()) };
    }

    unsafe fn set_system_close_enabled(hwnd: HWND, enabled: bool) {
        let menu = unsafe { GetSystemMenu(hwnd, 0) };
        if !menu.is_null() {
            unsafe {
                EnableMenuItem(
                    menu,
                    windows_sys::Win32::UI::WindowsAndMessaging::SC_CLOSE,
                    MF_BYCOMMAND | if enabled { MF_ENABLED } else { MF_DISABLED },
                )
            };
        }
    }

    unsafe fn set_progress_mode(progress: HWND, indeterminate: bool, animate: bool) {
        unsafe { SendMessageW(progress, PBM_SETMARQUEE, 0, 0) };
        let style = unsafe { GetWindowLongPtrW(progress, GWL_STYLE) } as u32;
        let next = if indeterminate && animate {
            style | PBS_MARQUEE
        } else {
            style & !PBS_MARQUEE
        };
        if next != style {
            unsafe {
                SetWindowLongPtrW(progress, GWL_STYLE, next as isize);
                SetWindowPos(
                    progress,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                );
            }
        }
        if indeterminate {
            if animate {
                unsafe { SendMessageW(progress, PBM_SETMARQUEE, 1, 30) };
            } else {
                unsafe {
                    SendMessageW(progress, PBM_SETRANGE32, 0, 1000);
                    SendMessageW(progress, PBM_SETPOS, 200, 0);
                }
            }
        } else {
            unsafe { SendMessageW(progress, PBM_SETRANGE32, 0, 1000) };
        }
    }

    fn client_animations_enabled() -> bool {
        let mut enabled = 0i32;
        unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                &mut enabled as *mut _ as *mut c_void,
                0,
            ) != 0
                && enabled != 0
        }
    }

    fn ui_initialization_error() -> LauncherError {
        LauncherError::from_code(FatalErrorCode::LauncherUiInitializationFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_scales_and_keeps_actions_inside_client_area() {
        for dpi in [96u32, 144, 192, 288] {
            let width = 320 * dpi as i32 / 96;
            let height = 220 * dpi as i32 / 96;
            let layout = WindowLayout::new(width, height, dpi);
            for rect in [
                layout.heading,
                layout.status,
                layout.progress,
                layout.details,
                layout.cancel,
                layout.retry,
                layout.close,
            ] {
                assert!(rect.x >= 0 && rect.y >= 0);
                assert!(rect.x + rect.width <= width);
                assert!(rect.y + rect.height <= height);
            }
        }
    }

    #[test]
    fn model_exposes_accessible_status_error_and_actions() {
        let mut model = UiModel::new();
        assert_eq!(model.status_text(), "Preparing the installer…");
        assert!(model.can_cancel());

        model.apply(LifecycleNotification::State(LauncherState::CheckingFeed));
        assert_eq!(
            model.status_text(),
            "Finding the latest PatchTray installer…"
        );

        model.apply(LifecycleNotification::PayloadMetadata {
            version: "1.2.3".to_string(),
            total: 1_048_576,
        });
        model.apply(LifecycleNotification::State(
            LauncherState::DownloadingPayload,
        ));
        model.apply(LifecycleNotification::Progress(Progress::Bounded {
            current: 524_288,
            total: 1_048_576,
        }));
        assert_eq!(
            model.status_text(),
            "Downloading PatchTray 1.2.3… 524288 of 1048576 bytes (50%)"
        );

        model.apply(LifecycleNotification::State(
            LauncherState::StartingInstaller,
        ));
        assert_eq!(model.status_text(), "Opening PatchTray Setup…");
        assert!(!model.can_cancel());

        let mut cancelling = UiModel::new();
        cancelling.apply(LifecycleNotification::State(LauncherState::CheckingFeed));
        cancelling.apply(LifecycleNotification::State(LauncherState::Cancelling));
        assert_eq!(cancelling.status_text(), "Cancelling…");
        assert!(!cancelling.can_cancel());

        model.set_error(FatalErrorCode::PayloadHashMismatch);
        assert_eq!(model.heading_text(), "We couldn’t get PatchTray Setup.");
        let text = model.error_text();
        assert!(text.contains("Error ID: PTI-204"));
        assert!(text.contains("Downloaded payload SHA-256 hash"));
        assert!(text.contains("https://patchtray.io/download"));
    }
}
