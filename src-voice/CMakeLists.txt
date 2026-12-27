# PatchTray Voice, the first-party VST3 effect. Builds alone or through add_subdirectory().
#
#   cmake -S src-voice -B <build> -G Ninja -DPATCHTRAY_JUCE_DIR=<JUCE 8.0.14> [-DPATCHTRAY_VOICE_TESTS=ON]
#   cmake --build <build>
#   cmake --install <build> --prefix <prefix>     ->  <prefix>/effects/PatchTray Voice.vst3
#
# Only the MIT-licensed VST3 SDK sources inside the JUCE checkout are used, and no JUCE code.
cmake_minimum_required(VERSION 3.22)

if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR AND NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "")
endif()

project(PatchTrayVoice LANGUAGES C CXX)

if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
  message(FATAL_ERROR "PatchTray Voice targets Windows x64 with MSVC, like PatchTray.")
endif()

option(PATCHTRAY_VOICE_TESTS "Build the PatchTray Voice tests" OFF)

option(PATCHTRAY_VOICE_AI "Include RNNoise Little for local AI noise reduction" ON)
if(PATCHTRAY_VOICE_AI)
  include(cmake/RNNoise.cmake)
endif()

if(NOT PATCHTRAY_JUCE_DIR)
  set(PATCHTRAY_JUCE_DIR "$ENV{PATCHTRAY_JUCE_DIR}")
endif()
file(TO_CMAKE_PATH "${PATCHTRAY_JUCE_DIR}" _voice_juce)
set(_voice_sdk "${_voice_juce}/modules/juce_audio_processors_headless/format_types/VST3_SDK")
if(NOT EXISTS "${_voice_sdk}/pluginterfaces/base/funknown.h")
  message(FATAL_ERROR "Set PATCHTRAY_JUCE_DIR to a JUCE 8.0.14 checkout.")
endif()

add_library(PatchTrayVoiceSdk STATIC EXCLUDE_FROM_ALL
  "${_voice_sdk}/base/source/baseiids.cpp"
  "${_voice_sdk}/base/source/fbuffer.cpp"
  "${_voice_sdk}/base/source/fdebug.cpp"
  "${_voice_sdk}/base/source/fobject.cpp"
  "${_voice_sdk}/base/source/fstreamer.cpp"
  "${_voice_sdk}/base/source/fstring.cpp"
  "${_voice_sdk}/base/source/updatehandler.cpp"
  "${_voice_sdk}/base/thread/source/flock.cpp"
  "${_voice_sdk}/pluginterfaces/base/conststringtable.cpp"
  "${_voice_sdk}/pluginterfaces/base/coreiids.cpp"
  "${_voice_sdk}/pluginterfaces/base/funknown.cpp"
  "${_voice_sdk}/pluginterfaces/base/ustring.cpp"
  "${_voice_sdk}/public.sdk/source/common/pluginview.cpp"
  "${_voice_sdk}/public.sdk/source/vst/vstcomponentbase.cpp"
  "${_voice_sdk}/public.sdk/source/vst/vsteditcontroller.cpp"
  "${_voice_sdk}/public.sdk/source/vst/vstinitiids.cpp"
  "${_voice_sdk}/public.sdk/source/vst/vstparameters.cpp"
)
target_include_directories(PatchTrayVoiceSdk SYSTEM PUBLIC "${_voice_sdk}")
target_compile_definitions(PatchTrayVoiceSdk PUBLIC RELEASE=1 NOMINMAX WIN32_LEAN_AND_MEAN)

add_library(PatchTrayVoice SHARED
  src/VoiceDsp.cpp
  src/VoicePlugin.cpp
  src/VoicePlugin.rc
)
target_link_libraries(PatchTrayVoice PRIVATE PatchTrayVoiceSdk)
set_target_properties(PatchTrayVoice PROPERTIES
  OUTPUT_NAME "PatchTray Voice"
  PREFIX ""
  SUFFIX ".vst3")

# PatchTray.exe checks the effect's SHA-256. Cargo links it again for each build mode.
# /Brepro uses a content hash for timestamps so identical builds keep the same checksum.
target_link_options(PatchTrayVoice PRIVATE /Brepro)

install(TARGETS PatchTrayVoice RUNTIME DESTINATION effects)

set(_voice_targets PatchTrayVoiceSdk PatchTrayVoice)

if(PATCHTRAY_VOICE_TESTS)
  enable_testing()

  add_executable(patchtray_voice_dsp_tests tests/DspTests.cpp src/VoiceDsp.cpp)
  add_test(NAME patchtray_voice_dsp_tests COMMAND patchtray_voice_dsp_tests)

  if(PATCHTRAY_VOICE_AI)
    add_executable(patchtray_voice_noise_tests tests/NoiseTests.cpp src/VoiceDsp.cpp)
    target_include_directories(patchtray_voice_noise_tests PRIVATE src "${_rnn}/include")
    list(APPEND _voice_targets patchtray_voice_noise_tests)
    add_test(NAME patchtray_voice_noise_tests COMMAND patchtray_voice_noise_tests)
    set_tests_properties(patchtray_voice_noise_tests PROPERTIES TIMEOUT 90)
  endif()

  # Runs every check twice: on the plug-in compiled into the test, where allocations can be
  # counted, and on the built .vst3 file.
  add_executable(patchtray_voice_plugin_tests tests/PluginTests.cpp src/VoiceDsp.cpp src/VoicePlugin.cpp
    "${_voice_sdk}/public.sdk/source/common/memorystream.cpp")
  target_link_libraries(patchtray_voice_plugin_tests PRIVATE PatchTrayVoiceSdk)
  add_dependencies(patchtray_voice_plugin_tests PatchTrayVoice)
  add_test(NAME patchtray_voice_plugin_tests
    COMMAND patchtray_voice_plugin_tests "$<TARGET_FILE:PatchTrayVoice>")

  foreach(_voice_test patchtray_voice_dsp_tests patchtray_voice_plugin_tests)
    target_include_directories(${_voice_test} PRIVATE src)
    set_tests_properties(${_voice_test} PROPERTIES TIMEOUT 60)
    list(APPEND _voice_targets ${_voice_test})
  endforeach()
endif()

foreach(_voice_target IN LISTS _voice_targets)
  set_target_properties(${_voice_target} PROPERTIES
    CXX_STANDARD 20
    CXX_STANDARD_REQUIRED ON
    CXX_EXTENSIONS OFF
    MSVC_RUNTIME_LIBRARY MultiThreadedDLL)
  if(NOT _voice_target STREQUAL "PatchTrayVoiceSdk")
    target_compile_definitions(${_voice_target} PRIVATE PATCHTRAY_VOICE_AI=$<BOOL:${PATCHTRAY_VOICE_AI}>)
    if(PATCHTRAY_VOICE_AI)
      target_sources(${_voice_target} PRIVATE src/NoiseReduction.cpp)
      if(_voice_target STREQUAL "patchtray_voice_noise_tests")
        target_link_libraries(${_voice_target} PRIVATE PatchTrayVoiceRNNoiseChecked)
      else()
        target_link_libraries(${_voice_target} PRIVATE PatchTrayVoiceRNNoise)
      endif()
    endif()
    # Strict floating point: the checks for broken samples depend on it.
    target_compile_options(${_voice_target} PRIVATE
      $<$<COMPILE_LANGUAGE:CXX>:/W4> $<$<COMPILE_LANGUAGE:CXX>:/fp:precise> $<$<COMPILE_LANGUAGE:CXX>:/utf-8>)
  endif()
endforeach()
