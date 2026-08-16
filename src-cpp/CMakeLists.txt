cmake_minimum_required(VERSION 3.22)

# Select MSVC runtime via CMAKE_MSVC_RUNTIME_LIBRARY to align CRT with Rust.
if(POLICY CMP0091)
  cmake_policy(SET CMP0091 NEW)
endif()

project(PatchTrayEngine LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

option(PATCHTRAY_BUILD_TESTS "Build the native PatchTray audit test executable" OFF)
option(PATCHTRAY_ENABLE_ASAN "Enable AddressSanitizer for PatchTray native targets" OFF)

# MSVC's Debug defaults include /RTC1 and incremental linking, both of which
# are incompatible with AddressSanitizer.  Remove the runtime-check option at
# configure time and explicitly disable incremental linking on executables
# below.  This keeps the normal (ASan-off) Debug configuration unchanged.
if(PATCHTRAY_ENABLE_ASAN AND MSVC)
  foreach(_patchtray_flag_var CMAKE_CXX_FLAGS_DEBUG)
    string(REGEX REPLACE "(^|[ \\t])/RTC(1|s|u)([ \\t]|$)" " "
      _patchtray_sanitized_flags "${${_patchtray_flag_var}}")
    set(${_patchtray_flag_var} "${_patchtray_sanitized_flags}" CACHE STRING "" FORCE)
  endforeach()
endif()

# Production archives use /MD to match Rust. A Debug CTest executable must use
# the matching debug CRT because JUCE's _DEBUG paths call the debug allocation
# APIs; this conditional applies only when the opt-in test target is present.
if(MSVC AND PATCHTRAY_BUILD_TESTS)
  set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>DLL")
else()
  set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreadedDLL")
endif()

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
  # Git for Windows otherwise rejects JUCE's deeply nested iOS asset paths
  # when this project is built from a long workspace path.
  GIT_CONFIG core.longpaths=true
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
  src/engine/AudioEngineCadenceProbe.cpp
  src/engine/AudioEngineDevice.cpp
  src/engine/AudioEngineEditor.cpp
  src/engine/AudioEngineGraph.cpp
  src/engine/AudioEngineParameters.cpp
  src/engine/AudioEnginePlugin.cpp
  src/engine/AudioEngineSession.cpp
  src/engine/AudioEngineSplitDuplex.cpp
  src/engine/AudioEngineTelemetry.cpp
  src/engine/Diagnostics.cpp
  src/engine/MidiDeviceRegistry.cpp
  src/engine/MidiControlEngine.cpp
  src/engine/MidiControlRuntime.cpp
  src/engine/WindowsEndpointIdentity.cpp
  src/engine/WindowsRtBoost.cpp
  src/JsonUtils.cpp
  src/ParameterDiscovery.cpp
  src/ParameterMetadataWorker.cpp
  src/PluginProbe.cpp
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

# cfgmgr32 resolves the CM_Locate_DevNodeW / CM_Get_Parent / CM_Get_Device_IDW
# parent-devnode walk in WindowsEndpointIdentity.cpp (device_parent). Linked
# PUBLIC so the test runner, which links only this static archive, inherits it
# as well; the source also carries a #pragma comment(lib) for standalone TUs.
# avrt resolves the MMCSS AvSetMmThreadCharacteristicsW / AvRevertMmThread-
# Characteristics calls in WindowsRtBoost.cpp (opt-in real-time boost
# experiment, default off). Same PUBLIC inheritance for the test runner.
if(WIN32)
  target_link_libraries(patchtray_engine PUBLIC cfgmgr32 avrt)
endif()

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

if(PATCHTRAY_ENABLE_ASAN)
  if(MSVC)
    target_compile_options(patchtray_engine PRIVATE /fsanitize=address /Zi)
  else()
    target_compile_options(patchtray_engine PRIVATE -fsanitize=address -fno-omit-frame-pointer)
  endif()
endif()

# Compile the substantial test translation unit into the engine archive.  It
# therefore receives the exact same private JUCE include paths and compile
# definitions as the production sources.  The tiny executable below links only
# patchtray_engine, avoiding a second copy of JUCE's INTERFACE module sources.
if(PATCHTRAY_BUILD_TESTS)
  target_sources(patchtray_engine PRIVATE
    tests/NativeTests.cpp
    tests/EndpointIdentityTests.cpp
    tests/SplitDuplexSessionTests.cpp
    tests/DeviceCatalogTests.cpp
    tests/ExclusiveCadenceProbeTests.cpp
    tests/ApplyResultTests.cpp
    tests/ArrivalDiagnosticsTests.cpp
    tests/FakeAudioDevice.h
  )
  target_compile_definitions(patchtray_engine PRIVATE
    PATCHTRAY_NATIVE_TESTS=1
    PATCHTRAY_TEST_SOURCE_DIR="${CMAKE_CURRENT_SOURCE_DIR}"
  )

  add_executable(patchtray_engine_tests tests/TestMain.cpp)
  target_compile_features(patchtray_engine_tests PRIVATE cxx_std_20)
  target_link_libraries(patchtray_engine_tests PRIVATE patchtray_engine)

  if(PATCHTRAY_ENABLE_ASAN)
    if(MSVC)
      target_compile_options(patchtray_engine_tests PRIVATE /fsanitize=address /Zi)
      # MSVC records the ASan runtime dependency in instrumented objects;
      # /fsanitize=address is a cl.exe option and link.exe warns if it is
      # forwarded as a raw linker flag.  Only the required non-incremental
      # link setting belongs here.
      target_link_options(patchtray_engine_tests PRIVATE /INCREMENTAL:NO)

      # The MSVC ASan runtime is not normally on PATH outside a Developer
      # Command Prompt.  Keep the CTest executable directly runnable by
      # placing the matching runtime DLL beside it.
      get_filename_component(_patchtray_msvc_bin_dir
        "${CMAKE_CXX_COMPILER}" DIRECTORY)
      if(CMAKE_SIZEOF_VOID_P EQUAL 8)
        set(_patchtray_asan_arch x86_64)
      else()
        set(_patchtray_asan_arch i386)
      endif()
      set(_patchtray_asan_runtime
        "${_patchtray_msvc_bin_dir}/clang_rt.asan_dynamic-${_patchtray_asan_arch}.dll")
      if(NOT EXISTS "${_patchtray_asan_runtime}")
        message(FATAL_ERROR
          "PATCHTRAY_ENABLE_ASAN requires the MSVC ASan runtime: ${_patchtray_asan_runtime}")
      endif()
      add_custom_command(TARGET patchtray_engine_tests POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different
          "${_patchtray_asan_runtime}"
          "$<TARGET_FILE_DIR:patchtray_engine_tests>"
        VERBATIM)
    else()
      target_compile_options(patchtray_engine_tests PRIVATE
        -fsanitize=address -fno-omit-frame-pointer)
      target_link_options(patchtray_engine_tests PRIVATE -fsanitize=address)
    endif()
  endif()

  include(CTest)
  add_test(NAME patchtray_engine_tests COMMAND patchtray_engine_tests)
  set_tests_properties(patchtray_engine_tests PROPERTIES
    RUN_SERIAL TRUE
    TIMEOUT 60
  )
endif()

# Install the engine archive to <prefix>/lib so build.rs can link it. Because
# JUCE modules compile into this target, this single archive is self-contained.
install(TARGETS patchtray_engine
  ARCHIVE DESTINATION lib
  LIBRARY DESTINATION lib
  RUNTIME DESTINATION bin
)
