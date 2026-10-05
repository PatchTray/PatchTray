#include "PluginEditorWindow.h"

#include <cstdio>
#include <utility>
#include <juce_events/juce_events.h>

namespace patchtray {

PluginEditorWindow::PluginEditorWindow(juce::AudioProcessorEditor* editor,
                                       const juce::String& title,
                                       std::function<void()> on_closed)
    : juce::DocumentWindow(title,
                           juce::Colours::black,
                           juce::DocumentWindow::closeButton | juce::DocumentWindow::minimiseButton,
                           true),
      on_closed_(std::move(on_closed)) {
    setUsingNativeTitleBar(true);
    setResizable(editor->isResizable(), false);
    setContentOwned(editor, true);

    if (getWidth() <= 0 || getHeight() <= 0) {
        setSize(800, 520);
    }

    centreWithSize(getWidth(), getHeight());
    setVisible(true);
    toFront(true);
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
        // Vendor exceptions must not escape the native message dispatcher.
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
