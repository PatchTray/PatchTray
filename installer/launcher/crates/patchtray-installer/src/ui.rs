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

/// Widths, in device pixels, of the strings the bundle installer sizes boxes
/// from. WPF grows `Auto` columns around measured text, so the launcher has to
/// measure the same strings rather than reserve fixed slots for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct TextExtents {
    /// `None` while the heading carries an error sentence rather than the
    /// wordmark — the one state that has no brand mark beside it.
    wordmark: Option<i32>,
    percent: i32,
    cancel: i32,
    retry: i32,
    close: i32,
}

/// Font sizes in device-independent pixels, mirroring the `App.xaml` styles the
/// bundle installer draws with. WPF's `FontSize` is a DIP em size, not a point
/// size, so these are fed to `CreateFontW` as pixel heights.
const HEADING_FONT_SIZE: i32 = 22;
const TAGLINE_FONT_SIZE: i32 = 13;
const LABEL_FONT_SIZE: i32 = 12;
const META_FONT_SIZE: i32 = 11;

/// Geist and Geist Mono both declare 1.005/-0.295 em ascent/descent with no
/// line gap, so WPF sizes every `Auto` row at 1.30 em. GDI would instead report
/// the win-metric cell height (1.35 em for Geist, 1.482 em for Geist Mono),
/// which is why the rows are derived here rather than from a device context.
fn line_height(font_size: i32) -> i32 {
    (font_size * 13 + 5) / 10
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowLayout {
    header_label: RectI,
    header_meta: RectI,
    header_rule: RectI,
    brand_mark: RectI,
    heading: RectI,
    tagline: RectI,
    status: RectI,
    progress: RectI,
    percent: RectI,
    details: RectI,
    footer_rule: RectI,
    cancel: RectI,
    retry: RectI,
    close: RectI,
}

impl WindowLayout {
    /// Reproduces `MainWindow.xaml`: a 1px frame around a 40px header row, a
    /// body inset 48/28/48/20, and a footer of 12px padding around one row of
    /// bracket buttons.
    fn new(client_width: i32, client_height: i32, dpi: u32, extents: TextExtents) -> Self {
        let scale = |value: i32| value.saturating_mul(dpi as i32) / 96;
        let line = |font_size: i32| line_height(scale(font_size));

        let border = scale(1).max(1);
        let margin = scale(20);
        let gap = scale(8);
        let header_height = scale(40);
        let label_line = line(LABEL_FONT_SIZE);
        let meta_line = line(META_FONT_SIZE);
        let heading_line = line(HEADING_FONT_SIZE);
        let tagline_line = line(TAGLINE_FONT_SIZE);
        // Padding="14,7" around a single label line. The bracket buttons carry a
        // hairline border inside that box, and the whole row stretches to the
        // tallest button, so every box is border-inclusive.
        let button_height = label_line + scale(14) + border * 2;
        let button_padding = scale(28);
        // Where WPF centres both caption line boxes inside the 40px header.
        let header_text_y = scale(13);

        let content_x = border + scale(48);
        let content_width = (client_width - content_x * 2).max(scale(240));

        // Footer: hairline rule, 12px padding, buttons, 12px padding.
        let buttons_y = client_height - border - scale(12) - button_height;
        let footer_rule_y = buttons_y - scale(12) - border;
        let actions_right = client_width - border - margin;
        // Secondary buttons carry a hairline border; the primary fill has none.
        let cancel_width = extents.cancel + button_padding + border * 2;
        let close_width = extents.close + button_padding + border * 2;
        let retry_width = extents.retry + button_padding;
        let retry_x = actions_right - retry_width;

        // Body rows: [*][progress][status][*], the two star rows splitting
        // whatever the two content rows leave behind.
        let body_top = border + header_height + scale(28);
        let body_bottom = footer_rule_y - scale(20);
        let progress_row_height = meta_line.max(scale(8)) + scale(10);
        let status_row_height = meta_line + scale(4);
        // WPF rounds the split of the two star rows up, not down.
        let filler =
            ((body_bottom - body_top - progress_row_height - status_row_height + 1) / 2).max(0);
        let progress_row_y = body_top + filler;
        let status_y = progress_row_y + progress_row_height;

        // The wordmark stack is bottom-aligned in the first star row, 20px
        // clear of the progress block.
        let heading_y =
            (progress_row_y - scale(20) - tagline_line - scale(10) - heading_line).max(body_top);
        let tagline_y = heading_y + heading_line + scale(10);

        // Mark and wordmark are one horizontally centred group. The heading box
        // hugs its text so it cannot repaint over the mark beside it.
        let mark = scale(8);
        let mark_gap = scale(12);
        let slack = scale(2);
        let wordmark = extents.wordmark.filter(|width| *width > 0);
        let group_x = (client_width - (mark + mark_gap + wordmark.unwrap_or(0))) / 2;
        let heading = match wordmark {
            Some(width) => RectI {
                x: group_x + mark + mark_gap - slack,
                y: heading_y,
                width: width + slack * 2,
                height: heading_line,
            },
            None => RectI {
                x: content_x,
                y: heading_y,
                width: content_width,
                height: heading_line,
            },
        };

        // Progress block: a 420px box holding the bar, a 10px gap, and a
        // percentage label whose column is only as wide as its digits.
        let progress_box = content_width.min(scale(420));
        let progress_x = content_x + (content_width - progress_box) / 2;
        let percent_width = extents.percent.clamp(0, progress_box);
        let bar_width = (progress_box - scale(10) - percent_width).max(scale(24));

        Self {
            header_label: RectI {
                x: border + margin,
                y: header_text_y,
                width: scale(188),
                height: label_line,
            },
            header_meta: RectI {
                x: actions_right - scale(220),
                y: header_text_y,
                width: scale(220),
                height: meta_line,
            },
            header_rule: RectI {
                x: border,
                y: header_height,
                width: client_width - border * 2,
                height: border,
            },
            brand_mark: RectI {
                x: group_x,
                y: heading_y + (heading_line - mark) / 2,
                width: mark,
                height: mark,
            },
            heading,
            tagline: RectI {
                x: content_x,
                y: tagline_y,
                width: content_width,
                height: tagline_line,
            },
            status: RectI {
                x: content_x,
                y: status_y,
                width: content_width,
                height: meta_line * 2,
            },
            progress: RectI {
                x: progress_x,
                y: progress_row_y + (meta_line.max(scale(8)) - scale(8)) / 2,
                width: bar_width,
                height: scale(8),
            },
            percent: RectI {
                x: progress_x + progress_box - percent_width,
                y: progress_row_y,
                width: percent_width,
                height: meta_line,
            },
            // The error report replaces the tagline and everything under it, so
            // it takes the body from that line down to the bottom margin.
            details: RectI {
                x: content_x,
                y: tagline_y,
                width: content_width,
                height: (body_bottom - tagline_y).max(scale(40)),
            },
            footer_rule: RectI {
                x: border,
                y: footer_rule_y,
                width: client_width - border * 2,
                height: border,
            },
            cancel: RectI {
                x: actions_right - cancel_width,
                y: buttons_y,
                width: cancel_width,
                height: button_height,
            },
            retry: RectI {
                x: retry_x,
                y: buttons_y,
                width: retry_width,
                height: button_height,
            },
            close: RectI {
                x: retry_x - gap - close_width,
                y: buttons_y,
                width: close_width,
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
                    "Downloading PatchTray {version}… {:.1} MB of {:.1} MB ({percent:.0}%)",
                    current as f64 / 1_000_000.0,
                    total as f64 / 1_000_000.0,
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
            "patchtray"
        }
    }

    fn header_meta_text(&self) -> String {
        match self.payload_version.as_deref() {
            Some(version) => format!("{version}  x64"),
            None => "latest  x64".to_string(),
        }
    }

    fn progress_text(&self) -> String {
        format!("{:.0}%", self.progress.percentage().unwrap_or(0.0))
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
    use windows_sys::Win32::Foundation::{
        HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        AddFontMemResourceEx, BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW,
        EndPaint, FillRect, FrameRect, GetDC, GetMonitorInfoW, GetTextExtentPoint32W,
        InvalidateRect, MonitorFromWindow, ReleaseDC, RemoveFontMemResourceEx, SelectObject,
        SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DT_CENTER,
        DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FIXED_PITCH, FW_NORMAL, HBRUSH, HFONT, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, OPAQUE, PAINTSTRUCT, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::{
        InitCommonControlsEx, DRAWITEMSTRUCT, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX,
        ODS_DISABLED, ODS_FOCUS, ODS_SELECTED,
    };
    use windows_sys::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, GetDpiForWindow, SetThreadDpiAwarenessContext,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, SetFocus, VK_DOWN, VK_LEFT, VK_RIGHT, VK_TAB, VK_UP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnableMenuItem,
        FindWindowW, FlashWindow, GetClientRect, GetMessageW, GetSystemMenu, GetWindowLongPtrW,
        GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW, KillTimer,
        LoadCursorW, LoadIconW, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassExW,
        RegisterWindowMessageW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
        SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, BS_OWNERDRAW, CREATESTRUCTW,
        ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GWLP_USERDATA, HTCAPTION, IDC_ARROW,
        IDI_APPLICATION, MF_BYCOMMAND, MF_DISABLED, MF_ENABLED, MSG, SWP_NOZORDER, SW_HIDE,
        SW_RESTORE, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT,
        WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_ERASEBKGND, WM_KEYDOWN,
        WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETFONT, WM_SETTINGCHANGE, WM_SIZE,
        WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_POPUP,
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
    const ID_PROGRESS: usize = 1004;
    const WINDOW_WIDTH: i32 = 640;
    const WINDOW_HEIGHT: i32 = 360;
    const CANCEL_LABEL: &str = "[ cancel ]";
    const RETRY_LABEL: &str = "[ retry ]";
    const CLOSE_LABEL: &str = "[ exit ]";
    const SS_CENTER: u32 = 1;
    const SS_RIGHT: u32 = 2;
    const SS_OWNERDRAW: u32 = 13;
    const SS_CENTERIMAGE: u32 = 512;
    const GEIST_FONT: &[u8] = include_bytes!("../../../../src/Resources/Geist-Regular.ttf");
    const GEIST_MONO_FONT: &[u8] =
        include_bytes!("../../../../src/Resources/GeistMono-Regular.ttf");

    const fn rgb(red: u32, green: u32, blue: u32) -> u32 {
        red | (green << 8) | (blue << 16)
    }

    const BACKGROUND_COLOR: u32 = rgb(0x0f, 0x0e, 0x12);
    const FOREGROUND_COLOR: u32 = rgb(0xf5, 0xf5, 0xf5);
    const CARD_COLOR: u32 = rgb(0x12, 0x11, 0x15);
    const MUTED_COLOR: u32 = rgb(0x8a, 0x8a, 0x8e);
    const BORDER_COLOR: u32 = rgb(0x2b, 0x2b, 0x30);
    const PRIMARY_COLOR: u32 = rgb(0xff, 0x66, 0x00);
    const ERROR_BACKGROUND_COLOR: u32 = rgb(0x1a, 0x10, 0x10);
    const DESTRUCTIVE_COLOR: u32 = rgb(0xcc, 0x3d, 0x3d);

    static ACTIVATE_MESSAGE: OnceLock<u32> = OnceLock::new();

    struct AppWindow {
        hwnd: HWND,
        header_label: HWND,
        header_meta: HWND,
        brand_mark: HWND,
        heading: HWND,
        tagline: HWND,
        status: HWND,
        progress: HWND,
        percent: HWND,
        details: HWND,
        cancel: HWND,
        retry: HWND,
        close: HWND,
        body_font: HFONT,
        mono_font: HFONT,
        heading_font: HFONT,
        label_font: HFONT,
        geist_resource: HANDLE,
        geist_mono_resource: HANDLE,
        background_brush: HBRUSH,
        card_brush: HBRUSH,
        border_brush: HBRUSH,
        primary_brush: HBRUSH,
        error_brush: HBRUSH,
        destructive_brush: HBRUSH,
        model: UiModel,
        extents: TextExtents,
        /// WPF only rings a bracket button once focus arrives by keyboard, so
        /// the launcher withholds the ring until the user navigates.
        keyboard_navigation: bool,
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
                header_label: null_mut(),
                header_meta: null_mut(),
                brand_mark: null_mut(),
                heading: null_mut(),
                tagline: null_mut(),
                status: null_mut(),
                progress: null_mut(),
                percent: null_mut(),
                details: null_mut(),
                cancel: null_mut(),
                retry: null_mut(),
                close: null_mut(),
                body_font: null_mut(),
                mono_font: null_mut(),
                heading_font: null_mut(),
                label_font: null_mut(),
                geist_resource: null_mut(),
                geist_mono_resource: null_mut(),
                background_brush: null_mut(),
                card_brush: null_mut(),
                border_brush: null_mut(),
                primary_brush: null_mut(),
                error_brush: null_mut(),
                destructive_brush: null_mut(),
                model: UiModel::new(),
                extents: TextExtents::default(),
                keyboard_navigation: false,
                cancellation: LifecycleCancellation::new(),
                notifications: None,
                result: None,
                worker: None,
                exit_code: FatalErrorCode::LauncherUiInitializationFailed.exit_code(),
            }
        }

        unsafe fn create_controls(&mut self) -> bool {
            let hinstance = unsafe { GetModuleHandleW(null()) } as HINSTANCE;
            self.geist_resource = unsafe { add_private_font(GEIST_FONT) };
            self.geist_mono_resource = unsafe { add_private_font(GEIST_MONO_FONT) };
            if self.geist_resource.is_null() || self.geist_mono_resource.is_null() {
                return false;
            }
            self.background_brush = unsafe { CreateSolidBrush(BACKGROUND_COLOR) };
            self.card_brush = unsafe { CreateSolidBrush(CARD_COLOR) };
            self.border_brush = unsafe { CreateSolidBrush(BORDER_COLOR) };
            self.primary_brush = unsafe { CreateSolidBrush(PRIMARY_COLOR) };
            self.error_brush = unsafe { CreateSolidBrush(ERROR_BACKGROUND_COLOR) };
            self.destructive_brush = unsafe { CreateSolidBrush(DESTRUCTIVE_COLOR) };
            if [
                self.background_brush,
                self.card_brush,
                self.border_brush,
                self.primary_brush,
                self.error_brush,
                self.destructive_brush,
            ]
            .iter()
            .any(|brush| brush.is_null())
            {
                return false;
            }

            self.header_label = unsafe {
                create_control(
                    w!("STATIC"),
                    w!("patchtray"),
                    SS_CENTERIMAGE,
                    self.hwnd,
                    0,
                    hinstance,
                )
            };
            self.header_meta = unsafe {
                create_control(
                    w!("STATIC"),
                    w!("latest  x64"),
                    SS_RIGHT | SS_CENTERIMAGE,
                    self.hwnd,
                    0,
                    hinstance,
                )
            };
            self.heading = unsafe {
                create_control(
                    w!("STATIC"),
                    w!("patchtray"),
                    SS_CENTER | SS_CENTERIMAGE,
                    self.hwnd,
                    0,
                    hinstance,
                )
            };
            self.brand_mark =
                unsafe { create_control(w!("STATIC"), w!(""), 0, self.hwnd, 0, hinstance) };
            self.tagline = unsafe {
                create_control(
                    w!("STATIC"),
                    w!("a visual vst3 host for live audio"),
                    SS_CENTER | SS_CENTERIMAGE,
                    self.hwnd,
                    0,
                    hinstance,
                )
            };
            self.status =
                unsafe { create_control(w!("STATIC"), w!(""), SS_CENTER, self.hwnd, 0, hinstance) };
            self.progress = unsafe {
                create_control(
                    w!("STATIC"),
                    w!("Download progress"),
                    SS_OWNERDRAW,
                    self.hwnd,
                    ID_PROGRESS,
                    hinstance,
                )
            };
            self.percent = unsafe {
                create_control(
                    w!("STATIC"),
                    w!(""),
                    SS_RIGHT | SS_CENTERIMAGE,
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
            for (control, id) in [
                (&mut self.cancel, ID_CANCEL),
                (&mut self.retry, ID_RETRY),
                (&mut self.close, ID_CLOSE),
            ] {
                *control = unsafe {
                    create_control(
                        w!("BUTTON"),
                        w!(""),
                        WS_TABSTOP | BS_OWNERDRAW as u32,
                        self.hwnd,
                        id,
                        hinstance,
                    )
                };
            }
            // Button boxes are sized from their own text, so the labels live in
            // one place and are measured back off the controls.
            for (control, label) in [
                (self.cancel, CANCEL_LABEL),
                (self.retry, RETRY_LABEL),
                (self.close, CLOSE_LABEL),
            ] {
                if !control.is_null() {
                    unsafe { set_text(control, label) };
                }
            }

            let created = [
                self.header_label,
                self.header_meta,
                self.brand_mark,
                self.heading,
                self.tagline,
                self.status,
                self.progress,
                self.percent,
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
            let mono = |size| unsafe {
                create_ui_font(dpi, size, FW_NORMAL, w!("Geist Mono"), FIXED_PITCH as u32)
            };
            let body_font =
                unsafe { create_ui_font(dpi, TAGLINE_FONT_SIZE, FW_NORMAL, w!("Geist"), 0) };
            let mono_font = mono(META_FONT_SIZE);
            let heading_font = mono(HEADING_FONT_SIZE);
            let label_font = mono(LABEL_FONT_SIZE);
            if [body_font, mono_font, heading_font, label_font]
                .iter()
                .any(|font| font.is_null())
            {
                for font in [body_font, mono_font, heading_font, label_font] {
                    if !font.is_null() {
                        unsafe { DeleteObject(font) };
                    }
                }
                return;
            }

            for font in [
                self.body_font,
                self.mono_font,
                self.heading_font,
                self.label_font,
            ] {
                if !font.is_null() {
                    unsafe { DeleteObject(font) };
                }
            }

            self.body_font = body_font;
            self.mono_font = mono_font;
            self.heading_font = heading_font;
            self.label_font = label_font;
            for control in [self.header_meta, self.status, self.percent, self.details] {
                unsafe { SendMessageW(control, WM_SETFONT, mono_font as WPARAM, 1) };
            }
            unsafe { SendMessageW(self.heading, WM_SETFONT, heading_font as WPARAM, 1) };
            unsafe { SendMessageW(self.tagline, WM_SETFONT, body_font as WPARAM, 1) };
            // The caption label and the bracket buttons share Geist Mono 12.
            for control in [self.header_label, self.cancel, self.retry, self.close] {
                unsafe { SendMessageW(control, WM_SETFONT, label_font as WPARAM, 1) };
            }
            self.extents = unsafe { self.measure_extents() };
        }

        /// Measures the strings whose widths drive `Auto`-sized boxes.
        unsafe fn measure_extents(&self) -> TextExtents {
            let wordmark = if self.model.error.is_some() {
                None
            } else {
                Some(unsafe { self.text_width(self.heading_font, self.model.heading_text()) })
            };
            TextExtents {
                wordmark,
                percent: unsafe { self.text_width(self.mono_font, &self.model.progress_text()) },
                cancel: unsafe { self.text_width(self.label_font, CANCEL_LABEL) },
                retry: unsafe { self.text_width(self.label_font, RETRY_LABEL) },
                close: unsafe { self.text_width(self.label_font, CLOSE_LABEL) },
            }
        }

        unsafe fn text_width(&self, font: HFONT, text: &str) -> i32 {
            let text: Vec<u16> = text.encode_utf16().collect();
            let dc = unsafe { GetDC(self.hwnd) };
            if dc.is_null() {
                return 0;
            }
            let mut size = SIZE { cx: 0, cy: 0 };
            let previous = unsafe { SelectObject(dc, font) };
            let measured = unsafe {
                GetTextExtentPoint32W(
                    dc,
                    text.as_ptr(),
                    text.len().min(i32::MAX as usize) as i32,
                    &mut size,
                )
            };
            unsafe {
                SelectObject(dc, previous);
                ReleaseDC(self.hwnd, dc);
            }
            if measured == 0 {
                0
            } else {
                size.cx
            }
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
                self.extents,
            );
            for (handle, rect) in [
                (self.header_label, layout.header_label),
                (self.header_meta, layout.header_meta),
                (self.brand_mark, layout.brand_mark),
                (self.heading, layout.heading),
                (self.tagline, layout.tagline),
                (self.status, layout.status),
                (self.progress, layout.progress),
                (self.percent, layout.percent),
                (self.cancel, layout.cancel),
                (self.retry, layout.retry),
                (self.close, layout.close),
            ] {
                unsafe { MoveWindow(handle, rect.x, rect.y, rect.width, rect.height, 1) };
            }
            let details = layout.details;
            unsafe {
                MoveWindow(
                    self.details,
                    details.x + 1,
                    details.y + 1,
                    details.width - 2,
                    details.height - 2,
                    1,
                )
            };
        }

        unsafe fn render(&mut self) {
            unsafe { set_text(self.header_meta, &self.model.header_meta_text()) };
            unsafe { set_text(self.heading, self.model.heading_text()) };
            unsafe { set_text(self.status, &self.model.status_text()) };
            unsafe { set_text(self.percent, &self.model.progress_text()) };
            unsafe { set_text(self.details, &self.model.error_text()) };

            // The percentage column and the heading box are sized from the text
            // just written, so re-lay-out only when those widths actually move.
            let extents = unsafe { self.measure_extents() };
            if extents != self.extents {
                self.extents = extents;
                unsafe { self.layout() };
            }

            let failed = self.model.error.is_some();
            unsafe {
                ShowWindow(self.brand_mark, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.tagline, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.status, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.progress, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.percent, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.details, if failed { SW_SHOW } else { SW_HIDE });
                ShowWindow(self.cancel, if failed { SW_HIDE } else { SW_SHOW });
                ShowWindow(self.retry, if failed { SW_SHOW } else { SW_HIDE });
                ShowWindow(self.close, if failed { SW_SHOW } else { SW_HIDE });
                EnableWindow(self.cancel, self.model.can_cancel() as i32);
                set_system_close_enabled(self.hwnd, failed || self.model.can_cancel());
                InvalidateRect(self.hwnd, null(), 1);
            }

            if failed {
                unsafe { SetFocus(self.retry) };
                return;
            }
            unsafe { InvalidateRect(self.progress, null(), 1) };
        }

        unsafe fn paint(&self) {
            let mut paint: PAINTSTRUCT = unsafe { zeroed() };
            let dc = unsafe { BeginPaint(self.hwnd, &mut paint) };
            if dc.is_null() {
                return;
            }

            let mut client: RECT = unsafe { zeroed() };
            if unsafe { GetClientRect(self.hwnd, &mut client) } != 0 {
                let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
                unsafe {
                    FillRect(dc, &client, self.background_brush);
                    FrameRect(dc, &client, self.border_brush);
                }

                let layout = WindowLayout::new(client.right, client.bottom, dpi, self.extents);
                for rule in [layout.header_rule, layout.footer_rule] {
                    let rule = rect_to_win32(rule);
                    unsafe { FillRect(dc, &rule, self.border_brush) };
                }
                if self.model.error.is_some() {
                    let details = rect_to_win32(layout.details);
                    unsafe { FrameRect(dc, &details, self.destructive_brush) };
                }
            }
            unsafe { EndPaint(self.hwnd, &paint) };
        }

        unsafe fn draw_progress(&self, item: &DRAWITEMSTRUCT) {
            let bounds = item.rcItem;
            unsafe { FillRect(item.hDC, &bounds, self.card_brush) };
            let width = bounds.right - bounds.left;
            let filled = match self.model.progress {
                Progress::Bounded { current, total } if total > 0 => current
                    .saturating_mul(width.max(0) as u64)
                    .checked_div(total)
                    .unwrap_or(0)
                    .min(width.max(0) as u64)
                    as i32,
                _ => 0,
            };
            if filled > 0 {
                let fill = RECT {
                    left: bounds.left,
                    top: bounds.top,
                    right: bounds.left + filled,
                    bottom: bounds.bottom,
                };
                unsafe { FillRect(item.hDC, &fill, self.primary_brush) };
            }
            for segment in 1..32 {
                let x = bounds.left + width.saturating_mul(segment) / 32;
                let gap = RECT {
                    left: x - 1,
                    top: bounds.top,
                    right: x,
                    bottom: bounds.bottom,
                };
                unsafe { FillRect(item.hDC, &gap, self.background_brush) };
            }
        }

        unsafe fn draw_button(&self, item: &DRAWITEMSTRUCT) {
            let primary = item.CtlID as usize == ID_RETRY;
            let disabled = item.itemState & ODS_DISABLED != 0;
            let selected = item.itemState & ODS_SELECTED != 0;
            let focused = item.itemState & ODS_FOCUS != 0;
            let fill = if primary {
                self.primary_brush
            } else {
                self.card_brush
            };
            let mut bounds = item.rcItem;
            unsafe { FillRect(item.hDC, &bounds, fill) };
            if !primary {
                unsafe {
                    FrameRect(
                        item.hDC,
                        &bounds,
                        if focused && self.keyboard_navigation {
                            self.primary_brush
                        } else {
                            self.border_brush
                        },
                    )
                };
            }

            let text = unsafe { control_text(item.hwndItem) };
            let copied = text.len().min(i32::MAX as usize) as i32;
            if selected {
                bounds.left += 1;
                bounds.top += 1;
            }
            unsafe {
                SelectObject(item.hDC, self.label_font);
                SetBkMode(item.hDC, TRANSPARENT as i32);
                SetTextColor(
                    item.hDC,
                    if disabled {
                        MUTED_COLOR
                    } else if primary {
                        BACKGROUND_COLOR
                    } else {
                        FOREGROUND_COLOR
                    },
                );
                DrawTextW(
                    item.hDC,
                    text.as_ptr(),
                    copied,
                    &mut bounds,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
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

        /// Reveals the focus ring the first time the user navigates by keyboard,
        /// matching WPF's `IsKeyboardFocused` trigger.
        fn enable_keyboard_navigation(&mut self) {
            if self.keyboard_navigation {
                return;
            }
            self.keyboard_navigation = true;
            for control in [self.cancel, self.retry, self.close] {
                if !control.is_null() {
                    unsafe { InvalidateRect(control, null(), 1) };
                }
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
            for font in [
                self.body_font,
                self.mono_font,
                self.heading_font,
                self.label_font,
            ] {
                if !font.is_null() {
                    unsafe { DeleteObject(font) };
                }
            }
            if !self.geist_resource.is_null() {
                unsafe { RemoveFontMemResourceEx(self.geist_resource) };
            }
            if !self.geist_mono_resource.is_null() {
                unsafe { RemoveFontMemResourceEx(self.geist_mono_resource) };
            }
            for brush in [
                self.background_brush,
                self.card_brush,
                self.border_brush,
                self.primary_brush,
                self.error_brush,
                self.destructive_brush,
            ] {
                if !brush.is_null() {
                    unsafe { DeleteObject(brush) };
                }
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

        let style = WS_POPUP | WS_SYSMENU | WS_CLIPCHILDREN;
        let ex_style = WS_EX_CONTROLPARENT;
        let state = Box::into_raw(Box::new(AppWindow::new()));
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                CLASS_NAME,
                w!("PatchTray Setup"),
                style,
                0,
                0,
                WINDOW_WIDTH,
                WINDOW_HEIGHT,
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
            right: scale(WINDOW_WIDTH),
            bottom: scale(WINDOW_HEIGHT),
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
            if message.message == WM_KEYDOWN
                && matches!(
                    message.wParam as u16,
                    VK_TAB | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN
                )
            {
                unsafe { (*state).enable_keyboard_navigation() };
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

    #[allow(clippy::manual_dangling_ptr)] // Win32 MAKEINTRESOURCEW(1), never dereferenced.
    fn register_window_class(hinstance: HINSTANCE) -> bool {
        let icon = unsafe { LoadIconW(hinstance, 1usize as *const u16) };
        let icon = if icon.is_null() {
            unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }
        } else {
            icon
        };
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon,
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: CLASS_NAME,
            hIconSm: icon,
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
            WM_NCHITTEST => {
                let screen_y = ((lparam >> 16) as u16 as i16) as i32;
                let mut bounds: RECT = unsafe { zeroed() };
                let header_height =
                    40i32.saturating_mul(unsafe { GetDpiForWindow(hwnd) }.max(96) as i32) / 96;
                if unsafe { GetWindowRect(hwnd, &mut bounds) } != 0
                    && screen_y >= bounds.top
                    && screen_y < bounds.top + header_height
                {
                    HTCAPTION as isize
                } else {
                    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
                }
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                unsafe { state.paint() };
                0
            }
            WM_CTLCOLORSTATIC => {
                let dc = wparam as _;
                let control = lparam as HWND;
                if control == state.details {
                    unsafe {
                        SetBkMode(dc, OPAQUE as i32);
                        SetBkColor(dc, ERROR_BACKGROUND_COLOR);
                        SetTextColor(dc, FOREGROUND_COLOR);
                    }
                    return state.error_brush as isize;
                }
                if control == state.brand_mark {
                    unsafe {
                        SetBkMode(dc, OPAQUE as i32);
                        SetBkColor(dc, PRIMARY_COLOR);
                    }
                    return state.primary_brush as isize;
                }
                let color = if control == state.header_label || control == state.heading {
                    FOREGROUND_COLOR
                } else {
                    MUTED_COLOR
                };
                unsafe {
                    SetBkMode(dc, TRANSPARENT as i32);
                    SetTextColor(dc, color);
                }
                state.background_brush as isize
            }
            WM_CTLCOLOREDIT => {
                let dc = wparam as _;
                unsafe {
                    SetBkMode(dc, OPAQUE as i32);
                    SetBkColor(dc, ERROR_BACKGROUND_COLOR);
                    SetTextColor(dc, FOREGROUND_COLOR);
                }
                state.error_brush as isize
            }
            WM_DRAWITEM => {
                let item = lparam as *const DRAWITEMSTRUCT;
                if !item.is_null() {
                    if unsafe { (*item).CtlID } as usize == ID_PROGRESS {
                        unsafe { state.draw_progress(&*item) };
                    } else {
                        unsafe { state.draw_button(&*item) };
                    }
                    1
                } else {
                    0
                }
            }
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

    fn rect_to_win32(rect: RectI) -> RECT {
        RECT {
            left: rect.x,
            top: rect.y,
            right: rect.x + rect.width,
            bottom: rect.y + rect.height,
        }
    }

    unsafe fn add_private_font(bytes: &'static [u8]) -> HANDLE {
        let mut count = 0u32;
        unsafe {
            AddFontMemResourceEx(
                bytes.as_ptr() as *const c_void,
                bytes.len().min(u32::MAX as usize) as u32,
                null(),
                &mut count as *mut u32 as *const u32,
            )
        }
    }

    /// `font_size` is a device-independent pixel em size, the unit `App.xaml`
    /// states its `FontSize` values in — not a point size.
    unsafe fn create_ui_font(
        dpi: u32,
        font_size: i32,
        weight: u32,
        face: *const u16,
        pitch: u32,
    ) -> HFONT {
        let height = -(font_size.saturating_mul(dpi as i32) / 96).max(1);
        unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                pitch,
                face,
            )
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

    unsafe fn control_text(control: HWND) -> Vec<u16> {
        let length = unsafe { GetWindowTextLengthW(control) }.max(0) as usize;
        let mut text = vec![0u16; length + 1];
        let copied = unsafe {
            GetWindowTextW(
                control,
                text.as_mut_ptr(),
                text.len().min(i32::MAX as usize) as i32,
            )
        }
        .max(0) as usize;
        text.truncate(copied.min(length));
        text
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

    fn ui_initialization_error() -> LauncherError {
        LauncherError::from_code(FatalErrorCode::LauncherUiInitializationFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Widths Geist Mono reports through GDI at 96 dpi: 0.6 em per character,
    /// rounded to whole device pixels.
    fn sample_extents() -> TextExtents {
        TextExtents {
            wordmark: Some(117),
            percent: 21,
            cancel: 70,
            retry: 63,
            close: 56,
        }
    }

    #[test]
    fn layout_scales_and_keeps_actions_inside_client_area() {
        for dpi in [96u32, 144, 192, 288] {
            let width = 640 * dpi as i32 / 96;
            let height = 360 * dpi as i32 / 96;
            let scale = |value: i32| value * dpi as i32 / 96;
            let extents = TextExtents {
                wordmark: Some(scale(117)),
                percent: scale(21),
                cancel: scale(70),
                retry: scale(63),
                close: scale(56),
            };
            let layout = WindowLayout::new(width, height, dpi, extents);
            for rect in [
                layout.header_label,
                layout.header_meta,
                layout.header_rule,
                layout.brand_mark,
                layout.heading,
                layout.tagline,
                layout.status,
                layout.progress,
                layout.percent,
                layout.details,
                layout.footer_rule,
                layout.cancel,
                layout.retry,
                layout.close,
            ] {
                assert!(rect.x >= 0 && rect.y >= 0);
                assert!(rect.x + rect.width <= width);
                assert!(rect.y + rect.height <= height);
            }
            assert!(layout.close.x + layout.close.width < layout.retry.x);
        }
    }

    /// Pins the launcher to the boxes WPF arranges `MainWindow.xaml` into at
    /// 640x360. Every number here was read back off the rendered bundle
    /// installer, so a change that drifts from it breaks the handoff.
    #[test]
    fn layout_matches_bundle_installer_geometry() {
        let layout = WindowLayout::new(640, 360, 96, sample_extents());

        assert_eq!((layout.header_label.x, layout.header_label.y), (21, 13));
        assert_eq!(layout.header_meta.y, 13);
        assert_eq!(layout.header_rule.y, 40);
        assert_eq!(layout.footer_rule.y, 302);
        assert_eq!((layout.cancel.y, layout.cancel.height), (315, 32));
        assert_eq!(layout.cancel.x + layout.cancel.width, 619);
        // Hairline border outside the 14,7 padding; the orange fill has none.
        assert_eq!(layout.cancel.width, 70 + 28 + 2);
        assert_eq!(layout.retry.width, 63 + 28);

        assert_eq!((layout.heading.y, layout.heading.height), (79, 29));
        assert_eq!(layout.brand_mark.y, 89);
        assert_eq!(layout.tagline.y, 118);
        assert_eq!((layout.progress.y, layout.progress.height), (158, 8));
        assert_eq!(layout.percent.y, 155);
        assert_eq!(layout.status.y, 179);

        // 420px block: bar, 10px gap, then a column only as wide as its digits.
        assert_eq!(layout.progress.x, 110);
        assert_eq!(layout.percent.x + layout.percent.width, 110 + 420);
        assert_eq!(layout.progress.width + 10 + layout.percent.width, 420);
    }

    #[test]
    fn wordmark_and_brand_mark_are_laid_out_as_one_centred_group() {
        let extents = sample_extents();
        let layout = WindowLayout::new(640, 360, 96, extents);
        let wordmark = extents.wordmark.expect("wordmark width");

        assert_eq!((layout.brand_mark.width, layout.brand_mark.height), (8, 8));
        // 8px mark, 12px gap, then the wordmark; the heading box carries 2px of
        // slack on each side so it never repaints over the mark.
        assert_eq!(layout.heading.x + 2, layout.brand_mark.x + 8 + 12);
        assert_eq!(layout.heading.width, wordmark + 4);
        let group_centre = (layout.brand_mark.x + layout.heading.x + 2 + wordmark) / 2;
        assert!((group_centre - 320).abs() <= 1);
        // The mark is centred on the wordmark's line box.
        let mark_centre = layout.brand_mark.y + layout.brand_mark.height / 2;
        assert!((mark_centre - (layout.heading.y + layout.heading.height / 2)).abs() <= 1);
        // Rendered bundle installer: mark at 251,89 with the wordmark at 271.
        assert_eq!((layout.brand_mark.x, layout.brand_mark.y), (251, 89));
        assert_eq!(layout.heading.x + 2, 271);
    }

    /// The error sentence replaces the wordmark, so it centres on the body with
    /// no mark beside it.
    #[test]
    fn error_heading_spans_the_body_without_a_brand_mark() {
        let layout = WindowLayout::new(
            640,
            360,
            96,
            TextExtents {
                wordmark: None,
                ..sample_extents()
            },
        );

        assert_eq!(layout.heading.x, 49);
        assert_eq!(layout.heading.width, 542);
        assert_eq!(layout.details.x, 49);
        assert_eq!(layout.details.y, layout.tagline.y);
        assert_eq!(layout.details.y + layout.details.height, 282);
    }

    #[test]
    fn model_exposes_accessible_status_error_and_actions() {
        let mut model = UiModel::new();
        assert_eq!(model.heading_text(), "patchtray");
        assert_eq!(model.header_meta_text(), "latest  x64");
        assert_eq!(model.progress_text(), "0%");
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
        assert_eq!(model.header_meta_text(), "1.2.3  x64");
        assert_eq!(model.progress_text(), "0%");
        model.apply(LifecycleNotification::State(
            LauncherState::DownloadingPayload,
        ));
        model.apply(LifecycleNotification::Progress(Progress::Bounded {
            current: 524_288,
            total: 1_048_576,
        }));
        assert_eq!(
            model.status_text(),
            "Downloading PatchTray 1.2.3… 0.5 MB of 1.0 MB (50%)"
        );
        assert_eq!(model.progress_text(), "50%");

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
