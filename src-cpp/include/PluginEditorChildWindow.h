#pragma once

#include <cstddef>
#include <functional>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_gui_basics/juce_gui_basics.h>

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

// Spike-only: a borderless JUCE window that hosts a VST3 editor and reparents
// itself as a WS_CHILD of a Tauri window HWND. No native title bar -- the Tauri
// window provides the React title-bar strip at the top. This validates the
// disjoint-airspace approach (native child below a webview strip) without the
// WebView2 occluding the plugin editor.
class PluginEditorChildWindow final : public juce::DocumentWindow {
public:
    PluginEditorChildWindow(juce::AudioProcessorEditor* editor,
                            std::size_t parent_hwnd,
                            int strip_height_physical,
                            std::function<void()> on_closed,
                            std::function<void(int, int)> on_editor_resized);

    ~PluginEditorChildWindow() override;

    void closeButtonPressed() override;
    void resized() override;

    void reposition(int strip_height_physical);

    // Resize the reparented JUCE child to fill the area below the strip. width
    // and height are the full Tauri client-area size in PHYSICAL px; the child
    // occupies (0, strip_height_physical) .. (width, height - strip). Used when
    // the user resizes the Tauri editor window.
    void resize_to(int width, int height, int strip_height_physical);

private:
#if JUCE_WINDOWS
    // Subclass proc that intercepts WM_ERASEBKGND on the reparented child HWND
    // and fills it with black, preventing the one-frame white flash that occurs
    // when the hidden Tauri parent is first shown.
    static LRESULT CALLBACK erase_subclass_proc(HWND hwnd, UINT msg,
                                                 WPARAM wparam, LPARAM lparam,
                                                 UINT_PTR subclass_id,
                                                 DWORD_PTR ref_data);
#endif

    std::function<void()> on_closed_;
    std::function<void(int, int)> on_editor_resized_;
    std::size_t parent_hwnd_{0};
    int strip_height_physical_{0};
    bool suppress_resized_{false};
#if JUCE_WINDOWS
    // Cached HWND of the JUCE peer so the destructor can remove the subclass
    // without calling getPeer() (which may already be null at that point).
    HWND juce_hwnd_{nullptr};
    // ID token returned by SetWindowSubclass; used to remove the subclass in
    // the destructor. 0 means no subclass is installed.
    UINT_PTR subclass_id_{0};
#endif
};

}  // namespace patchtray
