#include "TestWindow.h"

// This translation unit is deliberately isolated from all JUCE headers so the
// raw Win32 include set never collides with JUCE (e.g. the min/max macros).
#ifdef _WIN32

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
// Force the wide-char API so resource macros (IDC_ARROW etc.) resolve to their
// W forms, matching our explicit ...W calls.
#ifndef UNICODE
#define UNICODE
#endif
#ifndef _UNICODE
#define _UNICODE
#endif
#include <windows.h>

#include <thread>

namespace patchtray {
namespace {

constexpr wchar_t kClassName[] = L"PatchTrayTestWindowClass";

LRESULT CALLBACK TestWndProc(HWND hwnd, UINT msg, WPARAM wparam,
                             LPARAM lparam) {
    switch (msg) {
        case WM_PAINT: {
            PAINTSTRUCT ps;
            HDC hdc = BeginPaint(hwnd, &ps);

            RECT rc;
            GetClientRect(hwnd, &rc);

            // Fill with a dark background matching the app theme.
            HBRUSH bg = CreateSolidBrush(RGB(10, 10, 12));
            FillRect(hdc, &rc, bg);
            DeleteObject(bg);

            // Draw a confirmation message.
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, RGB(59, 130, 246));
            const wchar_t* text =
                L"PatchTray native owned window (Phase 1 windowing spike)";
            DrawTextW(hdc, text, -1, &rc,
                      DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_WORDBREAK);

            EndPaint(hwnd, &ps);
            return 0;
        }
        case WM_CLOSE: {
            DestroyWindow(hwnd);
            return 0;
        }
        case WM_DESTROY: {
            PostQuitMessage(0);
            return 0;
        }
        default:
            return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
}

// Runs a dedicated message pump for one owned window. This mirrors the Phase 1
// model: each native window lives on its own thread with its own loop, owned by
// (not child-parented to) the Tauri main window HWND.
void window_thread(std::size_t parent_hwnd) {
    HINSTANCE hinst = GetModuleHandleW(nullptr);

    WNDCLASSEXW wc = {};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = TestWndProc;
    wc.hInstance = hinst;
    wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    wc.lpszClassName = kClassName;
    // Register the class once; ignore "already registered" on repeat calls.
    RegisterClassExW(&wc);

    HWND owner = reinterpret_cast<HWND>(parent_hwnd);

    // WS_POPUP + a non-null owner gives an OWNED top-level window: it floats
    // above the owner, minimizes/closes with it, but is not a child (no
    // reparenting into the WebView2 surface).
    HWND hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,             // keep it off the taskbar
        kClassName,
        L"PatchTray Engine Window",
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
        CW_USEDEFAULT, CW_USEDEFAULT, 520, 200,
        owner,                        // OWNER (ownership, not child-parenting)
        nullptr, hinst, nullptr);

    if (hwnd == nullptr) {
        return;
    }

    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);

    MSG msg;
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

}  // namespace

bool spawn_owned_test_window(std::size_t parent_hwnd) {
    // Detach: the window owns its lifetime via its own message pump and tears
    // down on WM_CLOSE. This proves the owned-window model without embedding.
    std::thread(window_thread, parent_hwnd).detach();
    return true;
}

}  // namespace patchtray

#else  // !_WIN32

namespace patchtray {
bool spawn_owned_test_window(std::size_t) {
    return false;  // native owned window is a Windows-only Phase 1 spike
}
}  // namespace patchtray

#endif
