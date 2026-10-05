#pragma once

#include <cstddef>
#include <functional>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_gui_basics/juce_gui_basics.h>

namespace patchtray {

class PluginEditorWindow final : public juce::DocumentWindow {
public:
    PluginEditorWindow(juce::AudioProcessorEditor* editor,
                       const juce::String& title,
                       std::function<void()> on_closed);

    ~PluginEditorWindow() override = default;

    void closeButtonPressed() override;

private:
    std::function<void()> on_closed_;
};

}  // namespace patchtray
