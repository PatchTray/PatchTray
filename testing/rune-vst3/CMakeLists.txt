# Test-only VST3 fixture and host check. Independent of src-cpp/CMakeLists.txt and Cargo.
# Nothing here is installed, packaged or copied to a VST3 folder. See README.md.
cmake_minimum_required(VERSION 3.22)

if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "" FORCE)
endif()

project(PatchTrayRuneVst3Fixture LANGUAGES C CXX)

if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
  message(FATAL_ERROR "The fixture targets Windows x64 with MSVC, like PatchTray.")
endif()

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

# A local checkout only: this project never downloads anything.
set(PATCHTRAY_JUCE_DIR "$ENV{PATCHTRAY_JUCE_DIR}" CACHE PATH "JUCE 8.0.14 checkout")
if(NOT EXISTS "${PATCHTRAY_JUCE_DIR}/CMakeLists.txt")
  message(FATAL_ERROR "Set PATCHTRAY_JUCE_DIR to a JUCE 8.0.14 checkout.")
endif()
file(STRINGS "${PATCHTRAY_JUCE_DIR}/CMakeLists.txt" juce_version REGEX "^project\\(JUCE VERSION ")
if(NOT juce_version MATCHES "VERSION 8\\.0\\.14 ")
  message(FATAL_ERROR "Expected JUCE 8.0.14, the version src-cpp pins. Found: ${juce_version}")
endif()

set(engine_dir "${CMAKE_CURRENT_SOURCE_DIR}/../../src-cpp")
set(fixture_dir "${CMAKE_BINARY_DIR}/fixtures")

# --- The plug-in: the VST3 SDK sources bundled with JUCE, and no JUCE code -------------------
set(sdk "${PATCHTRAY_JUCE_DIR}/modules/juce_audio_processors_headless/format_types/VST3_SDK")
add_library(fixture_vst3_sdk STATIC
  "${sdk}/base/source/baseiids.cpp"
  "${sdk}/base/source/fbuffer.cpp"
  "${sdk}/base/source/fdebug.cpp"
  "${sdk}/base/source/fobject.cpp"
  "${sdk}/base/source/fstreamer.cpp"
  "${sdk}/base/source/fstring.cpp"
  "${sdk}/base/source/updatehandler.cpp"
  "${sdk}/base/thread/source/flock.cpp"
  "${sdk}/pluginterfaces/base/conststringtable.cpp"
  "${sdk}/pluginterfaces/base/coreiids.cpp"
  "${sdk}/pluginterfaces/base/funknown.cpp"
  "${sdk}/pluginterfaces/base/ustring.cpp"
  "${sdk}/public.sdk/source/common/pluginview.cpp"
  "${sdk}/public.sdk/source/vst/vstbus.cpp"
  "${sdk}/public.sdk/source/vst/vstcomponent.cpp"
  "${sdk}/public.sdk/source/vst/vstcomponentbase.cpp"
  "${sdk}/public.sdk/source/vst/vsteditcontroller.cpp"
  "${sdk}/public.sdk/source/vst/vstinitiids.cpp"
  "${sdk}/public.sdk/source/vst/vstparameters.cpp"
)
target_include_directories(fixture_vst3_sdk SYSTEM PUBLIC "${sdk}")
target_compile_definitions(fixture_vst3_sdk PUBLIC RELEASE=1 NOMINMAX WIN32_LEAN_AND_MEAN)

add_library(patchtray_test_gain MODULE plugin/TestGain.cpp)
target_link_libraries(patchtray_test_gain PRIVATE fixture_vst3_sdk)
target_compile_options(patchtray_test_gain PRIVATE /W4)
set_target_properties(patchtray_test_gain PROPERTIES
  OUTPUT_NAME PatchTrayTestGain PREFIX "" SUFFIX ".vst3"
  LIBRARY_OUTPUT_DIRECTORY "${fixture_dir}/flat")

# The same binary in the standard bundle layout. It has no moduleinfo.json on purpose: JUCE would
# read that instead of loading the library to scan it. The space in the path is deliberate too.
set(bundle_dir "${fixture_dir}/bundle layout/PatchTrayTestGain.vst3/Contents/x86_64-win")
add_custom_command(TARGET patchtray_test_gain POST_BUILD
  COMMAND "${CMAKE_COMMAND}" -E make_directory "${bundle_dir}"
  COMMAND "${CMAKE_COMMAND}" -E copy_if_different "$<TARGET_FILE:patchtray_test_gain>" "${bundle_dir}"
  VERBATIM)

# Negative control: a loadable DLL that is named .vst3 but exports no plug-in factory.
add_library(patchtray_no_factory MODULE plugin/NoFactory.cpp)
set_target_properties(patchtray_no_factory PROPERTIES
  OUTPUT_NAME NoFactory PREFIX "" SUFFIX ".vst3"
  LIBRARY_OUTPUT_DIRECTORY "${fixture_dir}/control")

# The plug-ins must load without a Visual C++ runtime being installed.
set_target_properties(fixture_vst3_sdk patchtray_test_gain patchtray_no_factory PROPERTIES
  MSVC_RUNTIME_LIBRARY MultiThreaded)

# --- The host check: PatchTray's own PluginProbe.cpp and JUCE's VST3 host --------------------
set(JUCE_MODULES_ONLY ON CACHE BOOL "" FORCE)
add_subdirectory("${PATCHTRAY_JUCE_DIR}" juce EXCLUDE_FROM_ALL)

# A static library, as in src-cpp, so another harness can link the production probe too.
add_library(fixture_probe STATIC "${engine_dir}/src/PluginProbe.cpp" host/Roundtrip.cpp)
target_include_directories(fixture_probe PUBLIC "${engine_dir}/include")
target_link_libraries(fixture_probe PRIVATE juce::juce_audio_processors juce::juce_events)
# Keep in step with patchtray_engine in src-cpp/CMakeLists.txt.
target_compile_definitions(fixture_probe PRIVATE
  JUCE_PLUGINHOST_VST3=1
  JUCE_PLUGINHOST_VST=0
  JUCE_USE_CURL=0
  JUCE_WEB_BROWSER=0
  JUCE_DONT_AUTOLINK_TO_WIN32_LIBRARIES=0
  JUCE_STANDALONE_APPLICATION=1)
add_executable(vst3_fixture_host host/Main.cpp)
target_link_libraries(vst3_fixture_host PRIVATE fixture_probe)
set_target_properties(fixture_probe vst3_fixture_host PROPERTIES
  MSVC_RUNTIME_LIBRARY MultiThreadedDLL)
