// Appended to the private copy of juce_audio_devices.cpp that
// PatchJuceWasapi.cmake writes, the only place where JUCE's WASAPI classes are
// visible. Also included by the test of this function.
//
// JUCE shows device names only, but it keeps the endpoint ID of every name and
// opens devices by that ID. This returns those IDs, in the order of
// getDeviceNames(want_input). False means that `type` is not JUCE's WASAPI type.
namespace patchtray {

bool juce_wasapi_endpoint_ids(const juce::AudioIODeviceType& type,
                              bool want_input, juce::StringArray& ids);

bool juce_wasapi_endpoint_ids(const juce::AudioIODeviceType& type,
                              bool want_input, juce::StringArray& ids) {
#if JUCE_WASAPI
    using WasapiType = juce::WasapiClasses::WASAPIAudioIODeviceType;
    if (const auto* wasapi = dynamic_cast<const WasapiType*>(&type)) {
        ids = want_input ? wasapi->devices.inputDeviceIds
                         : wasapi->devices.outputDeviceIds;
        return true;
    }
#endif
    juce::ignoreUnused(type, want_input, ids);
    return false;
}

}  // namespace patchtray
