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
#endif

namespace patchtray {

PluginEditorChildWindow::PluginEditorChildWindow(juce::AudioProcessorEditor* editor,
                                                 std::size_t parent_hwnd,
                                                 int strip_height_physical,
                                                 std::function<void()> on_closed,
                                                 std::function<void(int, int)> on_editor_resized)
    : juce::DocumentWindow("",
                           juce::Colours::black,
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

    setVisible(true);

#if JUCE_WINDOWS
    if (auto* peer = getPeer()) {
        auto* juce_hwnd = reinterpret_cast<HWND>(peer->getNativeHandle());
        auto* parent = reinterpret_cast<HWND>(parent_hwnd);
        if (juce_hwnd != nullptr && parent != nullptr && ::IsWindow(parent)) {
            // Convert the top-level JUCE window into a borderless child of the
            // Tauri window. Strip the popup/overlapped/caption/frame bits and
            // set WS_CHILD so it lives inside the Tauri window's client area,
            // occupying the bare native region below the webview strip.
            LONG_PTR style = ::GetWindowLongPtrW(juce_hwnd, GWL_STYLE);
            style &= ~(WS_POPUP | WS_OVERLAPPED | WS_CAPTION | WS_THICKFRAME |
                       WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_BORDER |
                       WS_DLGFRAME);
            style |= WS_CHILD | WS_CLIPSIBLINGS;
            ::SetWindowLongPtrW(juce_hwnd, GWL_STYLE, style);

            ::SetParent(juce_hwnd, parent);

            const int w = getWidth();
            const int h = getHeight();
            ::SetWindowPos(juce_hwnd, HWND_TOP,
                           0, strip_height_physical_, w, h,
                           SWP_FRAMECHANGED | SWP_SHOWWINDOW | SWP_NOACTIVATE);
        }
    }
#else
    juce::ignoreUnused(parent_hwnd, strip_height_physical);
#endif
    toFront(true);
}

PluginEditorChildWindow::~PluginEditorChildWindow() {
#if JUCE_WINDOWS
    // Detach from the Tauri parent before destruction so tearing down the JUCE
    // window does not race the parent's own teardown.
    if (parent_hwnd_ != 0) {
        auto* parent = reinterpret_cast<HWND>(parent_hwnd_);
        if (::IsWindow(parent)) {
            if (auto* peer = getPeer()) {
                auto* juce_hwnd = reinterpret_cast<HWND>(peer->getNativeHandle());
                if (juce_hwnd != nullptr && ::IsWindow(juce_hwnd)) {
                    ::SetParent(juce_hwnd, nullptr);
                }
            }
        }
    }
#endif
}

void PluginEditorChildWindow::closeButtonPressed() {
    setVisible(false);
    if (on_closed_) {
        // Same deferral + exception-boundary pattern as PluginEditorWindow:
        // on_closed_ erases this window from editor_windows (delete-this), so we
        // defer to the next message-pump cycle to let closeButtonPressed()
        // return first. The lambda is try/catch-wrapped because it runs on the
        // JUCE message thread (= Tauri main thread) and no C++ exception may
        // unwind into the Rust/Windows event loop. (/EHsc: catches C++
        // exceptions, not SEH.) This handles Alt+F4 routed to the child.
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
    // Suppress the resized() callback during user-driven resize to avoid a
    // feedback loop (user resize -> RESIZE_EDITOR -> resize_to -> resized() ->
    // EVENT_EDITOR_RESIZE -> window resize -> ...).
    suppress_resized_ = true;
#if JUCE_WINDOWS
    // Use JUCE's setBounds to resize the component — this keeps the DocumentWindow
    // and its content component (the VST3 editor) in sync. Calling raw MoveWindow
    // on the HWND changes the native window size but JUCE's component model doesn
    // t learn about it, so the content component stays at its old size and leaves
    // blank space inside the child window.
    const int child_w = juce::jmax(0, width);
    const int child_h = juce::jmax(0, height - strip_height_physical_);
    setBounds(0, strip_height_physical_, child_w, child_h);
    // Force the content component to fill the new bounds. setContentOwned with
    // resizeToFit=true should handle this, but explicitly resizing the content
    // component ensures the VST3 editor fills the area.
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
    // Only handle plugin-driven resizes (when the editor itself changes size
    // and setContentOwned auto-resizes the DocumentWindow to fit). User-driven
    // resizes go through resize_to() which sets suppress_resized_.
    if (suppress_resized_) return;
    const int w = getWidth();
    const int h = getHeight();
    if (w <= 0 || h <= 0) return;

#if JUCE_WINDOWS
    // Directly resize the parent Tauri window via Win32 SetWindowPos — one
    // synchronous call, no event queue, no 10ms poll latency. The old path
    // (emit EVENT_EDITOR_RESIZE -> event pump polls at 10ms -> set_size -> Resized
    // -> resize_to) had too much latency and caused choppy resizing ("low fps").
    //
    // The parent window size = editor size + strip height (physical px). We
    // resize the parent, which triggers Tauri's Resized event, which calls
    // patchtray_resize_editor to resize this JUCE child to fill the area below
    // the strip. But since the parent is already the right size, the child
    // resize is immediate.
    if (parent_hwnd_ != 0) {
        auto* parent = reinterpret_cast<HWND>(parent_hwnd_);
        if (::IsWindow(parent)) {
            const int parent_w = w;
            const int parent_h = h + strip_height_physical_;
            // SWP_NOMOVE: keep the window position (don't move it, just resize).
            // SWP_NOZORDER: keep the z-order (don't change always-on-top).
            // SWP_NOACTIVATE: don't steal focus.
            ::SetWindowPos(parent, nullptr, 0, 0, parent_w, parent_h,
                           SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
#endif

    // Still emit the event for the event pump to resize the strip webview width
    // (the strip doesn't auto-resize with the parent). This is non-critical for
    // the resize smoothness — the strip width update can lag by 10ms without
    // being visible.
    if (on_editor_resized_ != nullptr) {
        on_editor_resized_(w, h);
    }
}

}  // namespace patchtray
