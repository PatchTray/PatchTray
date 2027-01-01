//! Resolve the owner on Rune's window thread. RFD copies the HWND, then
//! performs the blocking parts of the Windows dialog on a worker thread.
use rune::raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle,
};
use std::num::NonZeroIsize;

struct Owner(NonZeroIsize);

impl HasDisplayHandle for Owner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}
impl HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = Win32WindowHandle::new(self.0);
        // SAFETY: Owner is a private, short-lived borrow of our native Rune
        // window. It exists only during set_parent on the UI thread.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

pub fn owned() -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new();
    if rune::is_headless() {
        return dialog;
    }
    match crate::shell::owner_hwnd().and_then(NonZeroIsize::new) {
        Some(hwnd) => dialog.set_parent(&Owner(hwnd)),
        None => dialog,
    }
}
