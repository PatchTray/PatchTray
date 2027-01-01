// Loads the fixture through juce::VST3PluginFormat, the format the engine registers, then checks
// its description, its samples and its state. Everything runs offline: no audio device is opened.

#include "Checks.h"

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_events/juce_events.h>

#include <memory>

namespace {

constexpr double kSampleRate = 48000.0;
constexpr int kBlockSize = 256;

juce::AudioProcessorParameter* find_gain(juce::AudioPluginInstance& plugin) {
    for (auto* parameter : plugin.getParameters())
        if (parameter->getName(64) == "Gain") return parameter;
    return nullptr;
}

// Multiples of 1/128, so scaling by the gains used below is exact in float.
float sample_at(int channel, int frame) {
    return static_cast<float>((frame * 37 + channel * 101) % 255 - 127) / 128.0f;
}

// 1000 frames in blocks of 256 ends on a short block. Every sample must match exactly.
bool scales_by(juce::AudioPluginInstance& plugin, float gain) {
    constexpr int kFrames = 1000;
    juce::MidiBuffer midi;
    for (int start = 0; start < kFrames; start += kBlockSize) {
        const int count = std::min(kBlockSize, kFrames - start);
        juce::AudioBuffer<float> buffer(2, count);
        for (int channel = 0; channel < 2; ++channel)
            for (int i = 0; i < count; ++i)
                buffer.setSample(channel, i, sample_at(channel, start + i));
        plugin.processBlock(buffer, midi);
        for (int channel = 0; channel < 2; ++channel)
            for (int i = 0; i < count; ++i)
                if (buffer.getSample(channel, i) != sample_at(channel, start + i) * gain) return false;
    }
    return true;
}

void prepare(juce::AudioPluginInstance& plugin) {
    plugin.setPlayConfigDetails(2, 2, kSampleRate, kBlockSize);
    plugin.prepareToPlay(kSampleRate, kBlockSize);
}

}  // namespace

void check_roundtrip(Checks& checks, const char* utf8_path) {
    const juce::ScopedJuceInitialiser_GUI juce_initializer;
    juce::AudioPluginFormatManager formats;
    formats.addFormat(std::make_unique<juce::VST3PluginFormat>());

    juce::OwnedArray<juce::PluginDescription> found;
    formats.getFormat(0)->findAllTypesForFile(found, juce::String::fromUTF8(utf8_path));
    if (!checks.expect(found.size() == 1, "scan finds exactly one plug-in")) return;
    const auto& description = *found[0];
    checks.expect(description.name == "PatchTray Test Gain" &&
                      description.manufacturerName == "PatchTray Tests" &&
                      description.version == "1.0.0" && description.pluginFormatName == "VST3",
                  "scan reports the fixture's name, vendor, version and format");
    checks.expect(description.numInputChannels == 2 && description.numOutputChannels == 2 &&
                      !description.isInstrument,
                  "scan reports a stereo effect");

    const auto create = [&] {
        juce::String error;
        auto plugin = formats.createPluginInstance(description, kSampleRate, kBlockSize, error);
        checks.expect(plugin != nullptr, "create an instance " + error.toStdString());
        return plugin;
    };

    juce::MemoryBlock saved;
    {
        auto plugin = create();
        if (!plugin) return;
        checks.expect(!plugin->hasEditor(), "the fixture has no editor");
        prepare(*plugin);
        auto* gain = find_gain(*plugin);
        if (!checks.expect(gain != nullptr, "the Gain parameter is exposed")) return;
        checks.expect(scales_by(*plugin, 1.0f), "the default gain passes samples through unchanged");
        gain->setValue(0.75f);
        checks.expect(scales_by(*plugin, 1.5f), "gain 0.75 scales every sample by 1.5");
        gain->setValue(0.125f);
        checks.expect(scales_by(*plugin, 0.25f), "gain 0.125 scales every sample by 0.25");
        plugin->getStateInformation(saved);
        checks.expect(!saved.isEmpty(), "the plug-in returns state");
        plugin->releaseResources();
    }
    {
        auto plugin = create();
        if (!plugin) return;
        auto* gain = find_gain(*plugin);
        if (!checks.expect(gain != nullptr && gain->getValue() == 0.5f,
                           "a new instance starts at the default"))
            return;
        // As in the engine, restore state while the plug-in is inactive. No parameter change is
        // queued afterwards, so the samples below prove the processor itself took the state.
        plugin->setStateInformation(saved.getData(), static_cast<int>(saved.getSize()));
        checks.expect(gain->getValue() == 0.125f, "restored state updates the parameter");
        prepare(*plugin);
        checks.expect(scales_by(*plugin, 0.25f), "restored state scales every sample by 0.25");
        juce::MemoryBlock again;
        plugin->getStateInformation(again);
        checks.expect(again == saved, "saving again returns identical state");
        plugin->releaseResources();
    }
}
