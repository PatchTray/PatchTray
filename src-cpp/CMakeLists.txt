cmake_minimum_required(VERSION 3.22)

# Select MSVC runtime via CMAKE_MSVC_RUNTIME_LIBRARY to align CRT with Rust.
if(POLICY CMP0091)
  cmake_policy(SET CMP0091 NEW)
endif()

project(PatchTrayEngine LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

# Use /MD unconditionally to avoid LNK2038 CRT-mismatch errors with Rust.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreadedDLL")

# ---------------------------------------------------------------------------
# JUCE 8 (modules only, fetched from source and built as static libraries)
# ---------------------------------------------------------------------------
include(FetchContent)

# JUCE_MODULES_ONLY skips the Projucer, AudioPluginHost and other extras so we
# only build the module libraries we actually link against.
set(JUCE_MODULES_ONLY ON CACHE BOOL "" FORCE)

FetchContent_Declare(
  JUCE
  GIT_REPOSITORY https://github.com/juce-framework/JUCE.git
  GIT_TAG 8.0.14
  GIT_SHALLOW ON
)
FetchContent_MakeAvailable(JUCE)

# ---------------------------------------------------------------------------
# The PatchTray audio engine, built as a static library.
#
# bridge.cpp is compiled by build.rs because it depends on cxx-generated headers.
add_library(patchtray_engine STATIC
  src/AudioEngine.cpp
  src/AudioEngineCallback.cpp
  src/CrashHandler.cpp
  src/engine/AudioEngineDevice.cpp
  src/engine/AudioEngineEditor.cpp
  src/engine/AudioEngineGraph.cpp
  src/engine/AudioEngineParameters.cpp
  src/engine/AudioEnginePlugin.cpp
  src/engine/AudioEngineTelemetry.cpp
  src/engine/Diagnostics.cpp
  src/JsonUtils.cpp
  src/ParameterDiscovery.cpp
  src/PluginEditorWindow.cpp
  src/PluginEditorChildWindow.cpp
)

target_include_directories(patchtray_engine PUBLIC include)
target_compile_features(patchtray_engine PUBLIC cxx_std_20)

# JUCE modules are INTERFACE libraries: linking them compiles their sources into
# this target, so patchtray_engine.lib ends up containing all JUCE object code.
target_link_libraries(patchtray_engine
  PRIVATE
    juce::juce_core
    juce::juce_events
    juce::juce_audio_basics
    juce::juce_audio_devices
    juce::juce_audio_formats
    juce::juce_audio_processors
)

target_compile_definitions(patchtray_engine
  PRIVATE
    # Phase 2: enable ASIO. JUCE 8 ships the ASIO wrapper headers used when
    # JUCE_ASIO_USE_EXTERNAL_SDK is left unset/0.
    JUCE_ASIO=1
    JUCE_WASAPI=1
    JUCE_DIRECTSOUND=1
    JUCE_PLUGINHOST_VST3=1
    JUCE_PLUGINHOST_VST=0
    JUCE_USE_CURL=0
    JUCE_WEB_BROWSER=0
    # Let JUCE emit #pragma comment(lib, ...) autolink directives so its Win32
    # dependencies resolve at the final link without a hand-maintained list.
    JUCE_DONT_AUTOLINK_TO_WIN32_LIBRARIES=0
    # We consume JUCE modules directly (no juce_add_* app target), so mark this
    # as a standalone context for the modules that check it.
    JUCE_STANDALONE_APPLICATION=1
)

# Install the engine archive to <prefix>/lib so build.rs can link it. Because
# JUCE modules compile into this target, this single archive is self-contained.
install(TARGETS patchtray_engine
  ARCHIVE DESTINATION lib
  LIBRARY DESTINATION lib
  RUNTIME DESTINATION bin
)
