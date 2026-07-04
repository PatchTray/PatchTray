cmake_minimum_required(VERSION 3.22)

# CMP0091: select the MSVC runtime library via CMAKE_MSVC_RUNTIME_LIBRARY
# (abstract property) rather than by mutating CMAKE_CXX_FLAGS. This lets us keep
# the C++ side on the dynamic CRT (/MD, /MDd) so it stays in lockstep with the
# Rust MSVC toolchain, which links the dynamic CRT by default.
if(POLICY CMP0091)
  cmake_policy(SET CMP0091 NEW)
endif()

project(PatchTrayEngine LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

# Dynamic CRT. IMPORTANT: Rust on MSVC always links the NON-debug dynamic CRT
# (msvcrt / _ITERATOR_DEBUG_LEVEL=0), even in debug builds. To avoid LNK2038
# CRT-mismatch errors when this archive is linked into the Rust binary, we use
# the non-debug dynamic CRT (/MD) unconditionally -- not /MDd in Debug.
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
# NOTE: bridge.cpp (the cxx FFI shim) is intentionally NOT compiled here. It
# depends on the cxx-generated header (bridge.rs.h) which only exists during the
# Rust build, so it is compiled by cxx_build in build.rs instead. This static
# library carries the engine + native Win32 windowing; the FFI glue is linked
# alongside it at the final Rust link stage.
# ---------------------------------------------------------------------------
add_library(patchtray_engine STATIC
  src/AudioEngine.cpp
  src/AudioEngineCallback.cpp
  src/CrashHandler.cpp
  src/JsonUtils.cpp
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
