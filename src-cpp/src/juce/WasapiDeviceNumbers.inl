// Replaces the numbering of repeated names at the end of scan() in JUCE 8.0.14's
// WASAPI type. Included by the private copy of that file (PatchJuceWasapi.cmake).
//
// createDevice() opens the first device with a matching name, but the numbers
// JUCE adds can repeat a name that comes earlier: "HDMI (2)", "HDMI", "HDMI"
// becomes "HDMI (2)", "HDMI", "HDMI (2)", and the last device cannot be opened.
// Only such a repeated name gets another number, one that no device uses:
// "HDMI (2) (2)". The endpoint IDs keep their places next to the names.
for (auto* names : { &result.inputDeviceNames, &result.outputDeviceNames })
{
    names->appendNumbersToDuplicates (false, false);

    for (int i = 0; i < names->size(); ++i)
    {
        const auto name = (*names)[i];

        if (names->indexOf (name) == i)
            continue;

        auto unique = name;

        for (int number = 2; names->contains (unique); ++number)
            unique = name + " (" + String (number) + ")";

        names->set (i, unique);
    }
}
