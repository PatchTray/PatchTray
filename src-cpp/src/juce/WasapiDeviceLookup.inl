// Replaces the first two lines of createDevice() in JUCE 8.0.14's WASAPI type.
// Included by the private copy of that file (PatchJuceWasapi.cmake).
//
// An empty name means that the caller wants no device in that direction. JUCE
// looks it up all the same and finds an endpoint whose name Windows could not
// supply. A playback-only device would then take hold of that microphone too.
const auto outputIndex = outputDeviceName.isEmpty() ? -1 : devices.outputDeviceNames.indexOf (outputDeviceName);
const auto inputIndex  = inputDeviceName.isEmpty()  ? -1 : devices.inputDeviceNames .indexOf (inputDeviceName);
