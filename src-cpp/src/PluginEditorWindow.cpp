#include "PluginEditorWindow.h"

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

PluginEditorWindow::PluginEditorWindow(juce::AudioProcessorEditor* editor,
                                       std::size_t parent_hwnd,
                                       std::function<void()> on_closed)
    : juce::DocumentWindow("PatchTray Plugin Editor",
                           juce::Colours::black,
                           juce::DocumentWindow::closeButton | juce::DocumentWindow::minimiseButton,
                           true),
      on_closed_(std::move(on_closed)) {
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

void PluginEditorWindow::closeButtonPressed() {
    setVisible(false);
    if (on_closed_) {
        on_closed_();
    }
}

}  // namespace patchtray
