#include "PluginEditorChildWindow.h"

#include <cstdio>
#include <utility>

#include <juce_events/juce_events.h>

#if JUCE_WINDOWS
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <commctrl.h>
#pragma comment(lib, "Comctl32.lib")
#endif

namespace patchtray {

PluginEditorChildWindow::PluginEditorChildWindow(juce::AudioProcessorEditor* editor,
                                                 std::size_t parent_hwnd,
                                                 int strip_height_physical,
                                                 std::function<void()> on_closed,
                                                 std::function<void(int, int)> on_editor_resized)
    : juce::DocumentWindow("",
                           juce::Colour(0xff1e1e1e) /* dark gray matching app --card token, not pure black */,
                           0 /* no title-bar buttons */,
                           true),
      on_closed_(std::move(on_closed)),
      on_editor_resized_(std::move(on_editor_resized)),
      parent_hwnd_(parent_hwnd),
      strip_height_physical_(strip_height_physical) {
    // No native title bar: the Tauri window supplies the React title-bar strip.
    setUsingNativeTitleBar(false);
    setTitleBarHeight(0);
    setContentOwned(editor, true);

    if (getWidth() <= 0 || getHeight() <= 0) {
        setSize(800, 520);
    }

    setVisible(false);

#if JUCE_WINDOWS
    if (auto* peer = getPeer()) {
        juce_hwnd_ = reinterpret_cast<HWND>(peer->getNativeHandle());
        auto* parent = reinterpret_cast<HWND>(parent_hwnd);
        if (juce_hwnd_ != nullptr && parent != nullptr && ::IsWindow(parent)) {
            // Reparent the top-level JUCE window as a borderless WS_CHILD of the Tauri parent.
            LONG_PTR style = ::GetWindowLongPtrW(juce_hwnd_, GWL_STYLE);
            style &= ~(WS_POPUP | WS_OVERLAPPED | WS_CAPTION | WS_THICKFRAME |
                       WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_BORDER |
                       WS_DLGFRAME);
            style |= WS_CHILD | WS_CLIPSIBLINGS;
            ::SetWindowLongPtrW(juce_hwnd_, GWL_STYLE, style);

            ::SetParent(juce_hwnd_, parent);

            const int w = getWidth();
            const int h = getHeight();
            ::SetWindowPos(juce_hwnd_, HWND_TOP,
                           0, strip_height_physical_, w, h,
                           SWP_FRAMECHANGED | SWP_SHOWWINDOW | SWP_NOACTIVATE);

            // Intercept WM_ERASEBKGND to paint the client area dark gray, preventing a one-frame white flash.
            subclass_id_ = 1; // arbitrary non-zero ID to identify our subclass
            ::SetWindowSubclass(juce_hwnd_, &PluginEditorChildWindow::erase_subclass_proc,
                                subclass_id_, 0);
        }
    }
#else
    juce::ignoreUnused(parent_hwnd, strip_height_physical);
#endif
    // Re-enable visibility after reparenting to activate JUCE peer and preserve content listener.
    setVisible(true);
    toFront(true);
}

PluginEditorChildWindow::~PluginEditorChildWindow() {
#if JUCE_WINDOWS
    // Remove the WM_ERASEBKGND subclass FIRST, before the base class chain runs
    // clearContentComponent(). getPeer() may be null here, so use cached juce_hwnd_.
    if (juce_hwnd_ != nullptr && subclass_id_ != 0 && ::IsWindow(juce_hwnd_)) {
        ::RemoveWindowSubclass(juce_hwnd_, &PluginEditorChildWindow::erase_subclass_proc,
                               subclass_id_);
        subclass_id_ = 0;
    }

    // Synchronously hide the Tauri parent BEFORE the base destructor runs
    // clearContentComponent() -> SetParent(hwnd, nullptr), which causes a
    // one-frame DWM flash at screen (0,0). Covers all destruction paths.
    if (parent_hwnd_ != 0) {
        if (auto* parent = reinterpret_cast<HWND>(parent_hwnd_)) {
            if (::IsWindow(parent)) {
                ::ShowWindow(parent, SW_HIDE);
            }
        }
    }

    setVisible(false);
#endif
}

void PluginEditorChildWindow::closeButtonPressed() {
    setVisible(false);
    if (on_closed_) {
        // Defer destruction callback to next message-pump cycle to avoid delete-this stack issues.
        // Try-catch blocks prevent foreign exceptions from unwinding into the Rust event loop.
        auto cb = std::move(on_closed_);
        juce::MessageManager::callAsync([cb = std::move(cb)]() mutable {
            try {
                cb();
            } catch (const std::exception& e) {
                std::fprintf(stderr,
                    "[PatchTray DBG] child editor close callback threw: %s\n", e.what());
                std::fflush(stderr);
            } catch (...) {
                std::fprintf(stderr,
                    "[PatchTray DBG] child editor close callback threw unknown exception\n");
                std::fflush(stderr);
            }
        });
    }
}

void PluginEditorChildWindow::reposition(int strip_height_physical) {
    strip_height_physical_ = strip_height_physical;
#if JUCE_WINDOWS
    if (auto* peer = getPeer()) {
        auto* juce_hwnd = reinterpret_cast<HWND>(peer->getNativeHandle());
        if (juce_hwnd != nullptr && ::IsWindow(juce_hwnd)) {
            ::MoveWindow(juce_hwnd, 0, strip_height_physical_,
                         getWidth(), getHeight(), TRUE);
        }
    }
#else
    juce::ignoreUnused(strip_height_physical);
#endif
}

void PluginEditorChildWindow::resize_to(int width, int height, int strip_height_physical) {
    strip_height_physical_ = strip_height_physical;
    // Suppress resized() callback to avoid a feedback loop during programmatic resize.
    suppress_resized_ = true;
#if JUCE_WINDOWS
    // Use JUCE's setBounds to keep the DocumentWindow and VST3 editor in sync.
    // Raw MoveWindow on the HWND would leave JUCE's component model unaware of the size change.
    const int child_w = juce::jmax(0, width);
    const int child_h = juce::jmax(0, height - strip_height_physical_);
    setBounds(0, strip_height_physical_, child_w, child_h);
    // Explicitly resize the content component to ensure the VST3 editor fills the area.
    if (auto* content = getContentComponent()) {
        content->setBounds(0, 0, child_w, child_h);
    }
#else
    juce::ignoreUnused(width, height, strip_height_physical);
#endif
    suppress_resized_ = false;
}

void PluginEditorChildWindow::resized() {
    juce::DocumentWindow::resized();
    // Only handle plugin-driven resizes; user-driven resizes go through resize_to() (sets suppress_resized_).
    if (suppress_resized_) return;
    const int w = getWidth();
    const int h = getHeight();
    if (w <= 0 || h <= 0) return;

#if JUCE_WINDOWS
    // NOTE: The parent Tauri window resize is handled exclusively by the Rust
    // event pump's set_size() call (Tauri's API bypasses tao's WM_GETMINMAXINFO
    // clamping that blocks raw Win32 SetWindowPos when .resizable(false) is set).
    // A raw SetWindowPos(parent, ...) here is a silent no-op because tao clamps
    // the max tracking size to the current size. We rely on on_editor_resized_()
    // below to push EVENT_EDITOR_RESIZE to the event pump, which calls set_size().
    juce::ignoreUnused(parent_hwnd_, strip_height_physical_);
#endif

    // Still emit the event for the event pump to resize the strip webview width
    // (the strip doesn't auto-resize with the parent). This is non-critical for
    // the resize smoothness — the strip width update can lag by 10ms without
    // being visible.
    if (on_editor_resized_ != nullptr) {
        on_editor_resized_(w, h);
    }
}

#if JUCE_WINDOWS
// WM_ERASEBKGND subclass: paints the client area dark gray (#1e1e1e) to prevent
// a white flash before the VST3 plugin renders its first frame.
LRESULT CALLBACK PluginEditorChildWindow::erase_subclass_proc(
    HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam,
    UINT_PTR subclass_id, DWORD_PTR /*ref_data*/)
{
    if (msg == WM_ERASEBKGND) {
        static HBRUSH dark_brush = ::CreateSolidBrush(RGB(0x1e, 0x1e, 0x1e));
        RECT rc{};
        if (::GetClientRect(hwnd, &rc)) {
            auto* hdc = reinterpret_cast<HDC>(wparam);
            ::FillRect(hdc, &rc, dark_brush);
        }
        return TRUE; // background erased; suppress default white fill
    }
    return ::DefSubclassProc(hwnd, msg, wparam, lparam);
}
#endif

}  // namespace patchtray
