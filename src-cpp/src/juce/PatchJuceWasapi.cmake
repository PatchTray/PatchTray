# Compiles juce_audio_devices from a private copy in the build directory with
# three changes and one addition to its WASAPI code. The JUCE sources themselves
# are never modified.
#
#   WasapiCaptureWait.inl    replaces the wait in the capture-only loop
#   WasapiDeviceLookup.inl   makes an empty name leave that direction out
#   WasapiDeviceNumbers.inl  gives every device a name of its own
#   WasapiEndpointIds.inl    adds a function that reads the endpoint IDs behind
#                            the device names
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

  _patchtray_read(unit "${module}/juce_audio_devices.cpp")
  _patchtray_replace_once(unit "#include \"native/juce_WASAPI_windows.cpp\""
    "#include \"${output}/patchtray_WASAPI_windows.cpp\"")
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
