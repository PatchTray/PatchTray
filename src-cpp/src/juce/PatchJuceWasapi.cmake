# Compiles juce_audio_devices from a private copy in the build directory with
# local WASAPI and DirectSound changes. The JUCE sources are never modified.
#
#   WasapiCaptureWait.inl    replaces the wait in the capture-only loop
#   WasapiDeviceLookup.inl   makes an empty name leave that direction out
#   WasapiDeviceNumbers.inl  gives every device a name of its own
#   WasapiEndpointIds.inl    adds a function that reads the endpoint IDs behind
#                            the device names
#   DirectSoundWait          wakes on 64-sample buffer notifications
#   DirectSoundRing          reserves playback space at startup and after stalls
#
# Every step is checked. When JUCE is updated, configuring fails here until
# someone has compared them with the new sources and updated the version.

set(_patchtray_juce_patch_version "8.0.14")

set(_patchtray_juce_wait [[
                    if (WaitForSingleObject (inputDevice->clientEvent, 1000) == WAIT_TIMEOUT)
                        break;

                    inputDevice->handleDeviceBuffer();

                    if (inputDevice->getNumSamplesInReservoir() < bufferSize)
                        continue;
]])

set(_patchtray_juce_lookup [[
        auto outputIndex = devices.outputDeviceNames.indexOf (outputDeviceName);
        auto inputIndex  = devices.inputDeviceNames .indexOf (inputDeviceName);
]])

set(_patchtray_juce_numbers [[
        result.inputDeviceNames .appendNumbersToDuplicates (false, false);
        result.outputDeviceNames.appendNumbersToDuplicates (false, false);
]])

function(_patchtray_read out path)
  if(NOT EXISTS "${path}")
    message(FATAL_ERROR "JUCE patch: ${path} is missing")
  endif()
  file(READ "${path}" text)
  string(REPLACE "\r\n" "\n" text "${text}")
  # A changed input has to run this file again.
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${path}")
  set(${out} "${text}" PARENT_SCOPE)
endfunction()

function(_patchtray_replace_once variable old new)
  string(FIND "${${variable}}" "${old}" first)
  string(FIND "${${variable}}" "${old}" last REVERSE)
  if(first EQUAL -1 OR NOT first EQUAL last)
    message(FATAL_ERROR
      "JUCE patch: expected exactly one match in the JUCE sources for:\n${old}")
  endif()
  string(REPLACE "${old}" "${new}" text "${${variable}}")
  set(${variable} "${text}" PARENT_SCOPE)
endfunction()

function(_patchtray_write path text)
  # Keeps the timestamp, so that configuring again does not recompile JUCE.
  if(EXISTS "${path}")
    file(READ "${path}" current)
    string(REPLACE "\r\n" "\n" current "${current}")
    if(current STREQUAL text)
      return()
    endif()
  endif()
  file(WRITE "${path}" "${text}")
endfunction()

# The wait handles must outlive every buffer, including a partially opened one.
# Use the nominal ring duration at 64 samples. Other buffer sizes retain
# JUCE's original cursor calculations, timeout and backoff.
function(_patchtray_directsound module output)
  _patchtray_read(ds "${module}/native/juce_DirectSound_windows.cpp")
  _patchtray_replace_once(ds "    OwnedArray<DSoundInternalInChannel> inChans;"
    "    patchtray::DirectSoundWait bufferWait;\n    std::atomic<int> startupLeadSamples { 0 };\n    OwnedArray<DSoundInternalInChannel> inChans;")
  _patchtray_replace_once(ds "    bufferSizeSamples = bufferSizeSamples_ & ~7;"
    "    bufferSizeSamples = bufferSizeSamples_ & ~7;\n    bufferWait.prepare (bufferSizeSamples, (int) sampleRate);\n    startupLeadSamples.store (0, std::memory_order_relaxed);")
  _patchtray_replace_once(ds "        outChans.clear();"
    "        outChans.clear();\n        bufferWait.reset();\n        startupLeadSamples.store (0, std::memory_order_relaxed);")

  foreach(direction IN ITEMS in out)
    set(extra "")
    set(stream "")
    if(direction STREQUAL "out")
      set(extra ", bool duplex")
      set(stream ", inChans.size() > 0 && outChans.size() == 1")
    endif()
    _patchtray_replace_once(ds
      "    String open()\n    {\n        JUCE_DS_LOG (\"opening ${direction}put: "
      "    String open (patchtray::DirectSoundWait& bufferWait${extra})\n    {\n        JUCE_DS_LOG (\"opening ${direction}put: ")
    _patchtray_replace_once(ds "${direction}Chans[i]->open();" "${direction}Chans[i]->open (bufferWait${stream});")
  endforeach()

  _patchtray_replace_once(ds
    "pDirectSound->CreateSoundBuffer (&secondaryDesc, &pOutputBuffer, nullptr)"
    "bufferWait.create_output (pDirectSound, secondaryDesc, &pOutputBuffer, totalBytesPerBuffer, bufferSizeSamples, duplex)")
  # The primary interface is only used to set the format. Drop the reference
  # on both paths, including when secondary setup needs a second open.
  _patchtray_replace_once(ds "                    hr = pPrimaryBuffer->SetFormat (&wfFormat);"
    "                    hr = pPrimaryBuffer->SetFormat (&wfFormat);\n                    pPrimaryBuffer->Release();")
  # If allocation succeeded but starting the large secondary buffer failed,
  # close it and retry exactly once with JUCE's original buffer geometry.
  _patchtray_replace_once(ds
    [[        error = DSoundLogging::getErrorMessage (hr);
        close();
        return error;
    }

    void synchronisePosition()
    {
        if (pOutputBuffer != nullptr)]]
    [[        if (duplex && pOutputBuffer != nullptr && bufferSizeSamples == patchtray::DirectSoundRing::frames
            && totalBytesPerBuffer == patchtray::DirectSoundRing::playback_blocks * bytesPerBuffer)
        {
            close();
            return open (bufferWait, false);
        }

        error = DSoundLogging::getErrorMessage (hr);
        close();
        return error;
    }

    void synchronisePosition()
    {
        if (pOutputBuffer != nullptr)]])
  _patchtray_replace_once(ds "hr = pOutputBuffer->Play (0, 0, 1 /* DSBPLAY_LOOPING */);"
    "bufferWait.attach (pOutputBuffer, bytesPerBuffer, totalBytesPerBuffer);\n                                        hr = pOutputBuffer->Play (0, 0, 1 /* DSBPLAY_LOOPING */);")
  _patchtray_replace_once(ds "hr = pInputBuffer->Start (1 /* DSCBSTART_LOOPING */);"
    "bufferWait.attach (pInputBuffer, bytesPerBuffer, totalBytesPerBuffer);\n                hr = pInputBuffer->Start (1 /* DSCBSTART_LOOPING */);")
  _patchtray_replace_once(ds "enum { blocksPerOverallBuffer = 16 };"
    "enum { blocksPerOverallBuffer = patchtray::DirectSoundRing::blocks };")
  # A failed I/O attempt must not complete a 64-sample callback. Recheck
  # both the stop flag and the device cursor before trying a restored buffer.
  foreach(direction IN ITEMS Input Output)
    _patchtray_replace_once(ds
      "    bool service()\n    {\n        if (p${direction}Buffer == nullptr)\n            return true;"
      "    bool service (patchtray::DirectSoundRing* ring = nullptr)\n    {\n        if (p${direction}Buffer == nullptr)\n            return ring == nullptr;")
  endforeach()
  _patchtray_replace_once(ds "pOutputBuffer->Restore();\n                continue;"
    "pOutputBuffer->Restore();\n                if (ring != nullptr) { ring->restored(); return false; }\n                continue;")
  _patchtray_replace_once(ds "pOutputBuffer->Restore();\n\n                hr = pOutputBuffer->Lock"
    "pOutputBuffer->Restore();\n                if (ring != nullptr) { ring->restored(); return false; }\n\n                hr = pOutputBuffer->Lock")
  _patchtray_replace_once(ds "            jassertfalse;\n            return true;\n        }\n\n        auto currentPlayTime"
    "            if (ring != nullptr) return false;\n            jassertfalse;\n            return true;\n        }\n\n        auto currentPlayTime")
  _patchtray_replace_once(ds "        if (FAILED (hr))\n            return true;\n\n        int bytesFilled"
    "        if (FAILED (hr))\n            return ring == nullptr;\n\n        int bytesFilled")
  foreach(error IN ITEMS "jassertfalse;\n                JUCE_DS_LOG_ERROR (hr);"
                         "JUCE_DS_LOG_ERROR (hr);\n                jassertfalse;")
    _patchtray_replace_once(ds "                ${error}"
      "                if (ring != nullptr) return false;\n                ${error}")
  endforeach()

  # Elapsed time is not additional writable space. On recovery wait for a
  # real cursor change, then start at the driver's current safe position.
  _patchtray_replace_once(ds "    DWORD writeOffset;"
    "    DWORD writeOffset;\n    DWORD lastPlayCursor = (DWORD) -1;")
  _patchtray_replace_once(ds "            pOutputBuffer->GetCurrentPosition (&playCursor, &writeOffset);"
    [[            if (SUCCEEDED (pOutputBuffer->GetCurrentPosition (&playCursor, &writeOffset)))
                lastPlayCursor = playCursor;]])
  _patchtray_replace_once(ds "        if (! firstPlayTime)"
    [[        if (ring != nullptr)
        {
            if (! ring->prepare_playback (playCursor, writeCursor, writeOffset, lastPlayCursor,
                                            (unsigned) totalBytesPerBuffer))
                return false;
        }
        else if (! firstPlayTime)]])
  _patchtray_replace_once(ds "            xruns++;"
    "            if (ring != nullptr) ring->underrun();\n            else ++xruns;")
  _patchtray_replace_once(ds "        if (bytesEmpty >= bytesPerBuffer)"
    [[        if (ring != nullptr && ! ring->can_queue (writeCursor, writeOffset, (unsigned) totalBytesPerBuffer,
                                                    (unsigned) bytesPerBuffer))
            return false;

        if (bytesEmpty >= bytesPerBuffer)]])
  _patchtray_replace_once(ds "        if (bytesFilled >= bytesPerBuffer)"
    [[        if (ring != nullptr && ! ring->prepare_capture (capturePos, readPos, (unsigned) totalBytesPerBuffer,
                                                         (unsigned) bytesPerBuffer, readOffset))
            return false;

        if (bytesFilled >= bytesPerBuffer)]])
  _patchtray_replace_once(ds "    int bitDepth, xruns;"
    "    int bitDepth;\n    std::atomic<int> xruns { 0 };")
  # Commit the graph result, startup lead and unqueued silence in one lock.
  _patchtray_replace_once(ds
    "            HRESULT hr = pOutputBuffer->Lock (writeOffset, (DWORD) bytesPerBuffer,"
    [[            const auto lead = ring != nullptr ? ring->startup_lead (writeCursor, writeOffset,
                (unsigned) totalBytesPerBuffer, (unsigned) bytesPerBuffer, (unsigned) bytesEmpty) : 0u;
            const auto tail = ring != nullptr ? ring->silence_tail ((unsigned) totalBytesPerBuffer,
                (unsigned) bytesPerBuffer, (unsigned) bytesEmpty, lead) : 0u;
            HRESULT hr = pOutputBuffer->Lock (writeOffset, (DWORD) bytesPerBuffer + lead + tail,]])
  _patchtray_replace_once(ds
    [[            if (SUCCEEDED (hr))
            {
                if (bitDepth == 16)
                {
                    const float* left = leftBuffer;]]
    [[            if (SUCCEEDED (hr))
            {
                auto* const locked1 = buf1;
                auto* const locked2 = buf2;
                const auto size1 = dwSize1, size2 = dwSize2;
                if (ring != nullptr && ! ring->audio_span (buf1, dwSize1, buf2, dwSize2, lead, tail))
                {
                    pOutputBuffer->Unlock (locked1, 0, locked2, 0);
                    ring->write_failed (lead, tail);
                    return false;
                }

                if (bitDepth == 16)
                {
                    const float* left = leftBuffer;]])
  _patchtray_replace_once(ds
    [[                writeOffset = (writeOffset + dwSize1 + dwSize2) % (DWORD) totalBytesPerBuffer;

                pOutputBuffer->Unlock (buf1, dwSize1, buf2, dwSize2);]]
    [[                const auto result = pOutputBuffer->Unlock (locked1, size1, locked2, size2);
                if (ring != nullptr && FAILED (result))
                {
                    ring->write_failed (lead, tail);
                    return false;
                }

                writeOffset = (writeOffset + size1 + size2 - tail) % (DWORD) totalBytesPerBuffer;
                if (ring != nullptr)
                {
                    lastPlayCursor = playCursor;
                    ring->written (lead, tail);
                }]])
  _patchtray_replace_once(ds
    [[                if (ring != nullptr) return false;
                jassertfalse;
                JUCE_DS_LOG_ERROR (hr);]]
    [[                if (ring != nullptr)
                {
                    ring->write_failed (lead, tail);
                    return false;
                }
                jassertfalse;
                JUCE_DS_LOG_ERROR (hr);]])
  _patchtray_replace_once(ds
    [[    int getOutputLatencyInSamples() override            { return (int) (getCurrentBufferSizeSamples() * 1.5); }
    int getInputLatencyInSamples() override             { return getOutputLatencyInSamples(); }]]
    [[    int getOutputLatencyInSamples() override
    {
        return getInputLatencyInSamples() + startupLeadSamples.load (std::memory_order_relaxed);
    }
    int getInputLatencyInSamples() override             { return (int) (getCurrentBufferSizeSamples() * 1.5); }]])
  _patchtray_replace_once(ds "outChans[0]->xruns : -1;"
    "outChans[0]->xruns.load (std::memory_order_relaxed) : -1;")
  # JUCE starts both buffers and waits 10 ms before releasing this worker.
  # Take fresh positions together, before the first capture or graph call.
  _patchtray_replace_once(ds "        const auto latencyMs ="
    [[        if (bufferSizeSamples == patchtray::DirectSoundRing::frames && ! threadShouldExit()
            && inChans.size() > 0 && outChans.size() == 1)
        {
            outChans.getUnchecked (0)->synchronisePosition();
            for (int i = 0; i < inChans.size(); ++i)
                inChans.getUnchecked (i)->synchronisePosition();
        }

        const auto latencyMs =]])
  _patchtray_replace_once(ds "        const auto maxTimeMS ="
    "        patchtray::DirectSoundRing ring ((int) sampleRate, Time::getHighResolutionTicksPerSecond(), &startupLeadSamples);\n        const auto maxTimeMS =")
  _patchtray_replace_once(ds "            if (numToDo > 0)"
    [[            if (numToDo > 0 && bufferSizeSamples == patchtray::DirectSoundRing::frames)
            {
                if (! ring.service (inChans, outChans, numToDo, bufferWait,
                                    [] { return Time::getHighResolutionTicks(); },
                                    [this] { return threadShouldExit(); }))
                {
                    if (threadShouldExit())
                        return;

                    if (ring.restart() && outChans.size() > 0)
                        ++outChans.getUnchecked (0)->xruns;

                    outputBuffers.clear();
                    continue;
                }
            }
            else if (numToDo > 0)]])
  string(PREPEND ds "#include \"${CMAKE_CURRENT_FUNCTION_LIST_DIR}/DirectSoundWait.h\"\n")
  _patchtray_write("${output}/patchtray_DirectSound_windows.cpp" "${ds}")
endfunction()

# Call from the directory that creates `target`.
function(patchtray_patch_juce_wasapi target)
  get_target_property(sources juce_audio_devices INTERFACE_SOURCES)
  set(original ${sources})
  list(FILTER original INCLUDE REGEX "/juce_audio_devices/juce_audio_devices\\.cpp$")
  list(LENGTH original count)
  if(NOT count EQUAL 1)
    message(FATAL_ERROR "JUCE patch: juce_audio_devices.cpp was not found once")
  endif()
  get_filename_component(module "${original}" DIRECTORY)

  _patchtray_read(header "${module}/juce_audio_devices.h")
  string(REGEX MATCH "\n[ \t]*version:[ \t]*([0-9.]+)" _ "${header}")
  if(NOT CMAKE_MATCH_1 STREQUAL _patchtray_juce_patch_version)
    message(FATAL_ERROR
      "JUCE patch: written for ${_patchtray_juce_patch_version}, found "
      "'${CMAKE_MATCH_1}'. Check the .inl files in src/juce first.")
  endif()

  set(output "${CMAKE_CURRENT_BINARY_DIR}/juce_patched")
  _patchtray_read(wasapi "${module}/native/juce_WASAPI_windows.cpp")
  _patchtray_replace_once(wasapi "${_patchtray_juce_wait}"
    "#include \"${CMAKE_CURRENT_FUNCTION_LIST_DIR}/WasapiCaptureWait.inl\"\n")
  _patchtray_replace_once(wasapi "${_patchtray_juce_lookup}"
    "#include \"${CMAKE_CURRENT_FUNCTION_LIST_DIR}/WasapiDeviceLookup.inl\"\n")
  _patchtray_replace_once(wasapi "${_patchtray_juce_numbers}"
    "#include \"${CMAKE_CURRENT_FUNCTION_LIST_DIR}/WasapiDeviceNumbers.inl\"\n")
  _patchtray_write("${output}/patchtray_WASAPI_windows.cpp" "${wasapi}")

  _patchtray_directsound("${module}" "${output}")
  target_sources(${target} PRIVATE "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/DirectSoundWait.cpp")
  _patchtray_read(unit "${module}/juce_audio_devices.cpp")
  _patchtray_replace_once(unit "#include \"native/juce_WASAPI_windows.cpp\""
    "#include \"${output}/patchtray_WASAPI_windows.cpp\"")
  _patchtray_replace_once(unit "#include \"native/juce_DirectSound_windows.cpp\""
    "#include \"${output}/patchtray_DirectSound_windows.cpp\"")
  # The engine refers to this constant, so it cannot link without the patch.
  string(APPEND unit
    "\nnamespace patchtray { extern const int kJuceWasapiPatch; const int kJuceWasapiPatch = 1; }\n"
    "#include \"${CMAKE_CURRENT_FUNCTION_LIST_DIR}/WasapiEndpointIds.inl\"\n")
  set(patched "${output}/patchtray_juce_audio_devices.cpp")
  _patchtray_write("${patched}" "${unit}")

  # The quoted includes are relative to the original directory.
  set_source_files_properties("${patched}" PROPERTIES
    INCLUDE_DIRECTORIES "${module}")
  set_source_files_properties("${original}" PROPERTIES HEADER_FILE_ONLY ON)
  target_sources(${target} PRIVATE "${patched}")

  if(PATCHTRAY_BUILD_TESTS)
    # Compiles the generated file again, for fake Windows audio objects.
    set(test "${CMAKE_CURRENT_SOURCE_DIR}/tests/JuceWasapiTests.cpp")
    set_source_files_properties("${test}" PROPERTIES
      INCLUDE_DIRECTORIES "${output}")
    target_sources(${target} PRIVATE "${test}")
  endif()
endfunction()
