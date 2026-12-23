// Replaces the wait in JUCE 8.0.14's capture-only WASAPI loop. Included by the
// private copy of that file (PatchJuceWasapi.cmake) and by the test of the loop.
//
// Windows signals one event for any number of waiting packets. After a stall,
// JUCE moves them all into its reservoir but then runs one callback per event.
// Every extra block stays in the reservoir, where nothing else can see it, and
// delays the input until the device is reopened.
//
// Here the loop waits only when less than one block is left. The number of
// callbacks in a row is bounded by the reservoir, because no new packets are
// read until it has been emptied.
if (inputDevice->getNumSamplesInReservoir() < bufferSize)
{
    if (WaitForSingleObject (inputDevice->clientEvent, 1000) == WAIT_TIMEOUT)
        break;

    inputDevice->handleDeviceBuffer();

    if (inputDevice->getNumSamplesInReservoir() < bufferSize)
        continue;
}
