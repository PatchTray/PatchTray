#pragma once

#include <cstddef>
#include <functional>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_gui_basics/juce_gui_basics.h>

namespace patchtray {

class PluginEditorWindow final : public juce::DocumentWindow {
public:
    PluginEditorWindow(juce::AudioProcessorEditor* editor,
                       std::size_t parent_hwnd,
                       std::function<void()> on_closed);

    ~PluginEditorWindow() override;

    void closeButtonPressed() override;

private:
    std::function<void()> on_closed_;
    std::size_t parent_hwnd_{0};
};

}  // namespace patchtray
