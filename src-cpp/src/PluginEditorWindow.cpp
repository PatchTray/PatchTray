#include "PluginEditorWindow.h"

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
#pragma comment(lib, "comctl32.lib")

static LRESULT CALLBACK ParentWindowSubclassProc(HWND hWnd, UINT uMsg, WPARAM wParam, LPARAM lParam,
                                                 UINT_PTR uIdSubclass, DWORD_PTR dwRefData) {
    if (uMsg == WM_DESTROY) {
        auto* juce_hwnd = reinterpret_cast<HWND>(dwRefData);
        if (::IsWindow(juce_hwnd)) {
            ::SetWindowLongPtrW(juce_hwnd, GWLP_HWNDPARENT, 0);
        }
        ::RemoveWindowSubclass(hWnd, ParentWindowSubclassProc, uIdSubclass);
    }
    return ::DefSubclassProc(hWnd, uMsg, wParam, lParam);
}
#endif

namespace patchtray {

PluginEditorWindow::PluginEditorWindow(juce::AudioProcessorEditor* editor,
                                       std::size_t parent_hwnd,
                                       std::function<void()> on_closed)
    : juce::DocumentWindow("PatchTray Plugin Editor",
                           juce::Colours::black,
                           juce::DocumentWindow::closeButton | juce::DocumentWindow::minimiseButton,
                           true),
      on_closed_(std::move(on_closed)),
      parent_hwnd_(parent_hwnd) {
    setUsingNativeTitleBar(true);
    setResizable(true, true);
    setContentOwned(editor, true);

    if (getWidth() <= 0 || getHeight() <= 0) {
        setSize(800, 520);
    }

    setVisible(true);

#if JUCE_WINDOWS
    if (auto* peer = getPeer()) {
        auto* juce_hwnd = reinterpret_cast<HWND>(peer->getNativeHandle());
        auto* parent = reinterpret_cast<HWND>(parent_hwnd);
        if (juce_hwnd != nullptr && parent != nullptr) {
            ::SetWindowLongPtrW(juce_hwnd, GWLP_HWNDPARENT,
                                reinterpret_cast<LONG_PTR>(parent));
            ::SetWindowSubclass(parent, ParentWindowSubclassProc,
                                reinterpret_cast<UINT_PTR>(juce_hwnd),
                                reinterpret_cast<DWORD_PTR>(juce_hwnd));
            RECT rect{};
            if (::GetWindowRect(parent, &rect)) {
                setTopLeftPosition(rect.left + 50, rect.top + 50);
            }
        }
    }
#else
    juce::ignoreUnused(parent_hwnd);
#endif
    toFront(true);
}

PluginEditorWindow::~PluginEditorWindow() {
#if JUCE_WINDOWS
    if (parent_hwnd_ != 0) {
        auto* parent = reinterpret_cast<HWND>(parent_hwnd_);
        if (::IsWindow(parent)) {
            if (auto* peer = getPeer()) {
                auto* juce_hwnd = reinterpret_cast<HWND>(peer->getNativeHandle());
                if (juce_hwnd != nullptr) {
                    ::RemoveWindowSubclass(parent, ParentWindowSubclassProc, reinterpret_cast<UINT_PTR>(juce_hwnd));
                    ::SetWindowLongPtrW(juce_hwnd, GWLP_HWNDPARENT, 0);
                }
            }
        }
    }
#endif
}

void PluginEditorWindow::closeButtonPressed() {
    setVisible(false);
    if (on_closed_) {
        // Defer the destruction callback to the next message-pump cycle.
        // Rationale: on_closed_ calls editor_windows.erase(key), which destroys
        // `this` (the PluginEditorWindow whose member function is currently on
        // the stack). Destroying `this` synchronously here means ~DocumentWindow
        // runs while we're still inside closeButtonPressed() — a delete-this
        // pattern that can re-enter the Win32 message proc against a stale stack
        // frame. Deferring ensures closeButtonPressed() returns before the
        // PluginEditorWindow is destroyed.
        //
        // The deferred lambda is wrapped in try/catch(...) because it runs on the
        // JUCE message thread (= Tauri main thread). A C++ exception unwinding
        // from here propagates through JUCE dispatch -> Windows message loop ->
        // Tauri Rust event loop -> "Rust cannot catch foreign exceptions" abort.
        // catch(...) stops that. (Under /EHsc this catches C++ exceptions but not
        // SEH access violations — the ASIO initialise path has its own __try
        // guard; editor teardown is a C++ exception path.)
        auto cb = std::move(on_closed_);
        juce::MessageManager::callAsync([cb = std::move(cb)]() mutable {
            try {
                cb();
            } catch (const std::exception& e) {
                std::fprintf(stderr,
                    "[PatchTray DBG] editor close callback threw: %s\n", e.what());
                std::fflush(stderr);
            } catch (...) {
                std::fprintf(stderr,
                    "[PatchTray DBG] editor close callback threw unknown exception\n");
                std::fflush(stderr);
            }
        });
    }
}

}  // namespace patchtray
