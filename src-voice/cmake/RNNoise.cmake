# Immutable build inputs. Nothing in Voice downloads, scans for or loads a model at runtime.
# An explicit cache is read-only and offline. With no cache CMake keeps its own in the build tree.
set(PATCHTRAY_RNNOISE_CACHE "" CACHE PATH "Offline directory with rnnoise.tar.gz and rnweights.tar.gz")
set(_rnn_revision 70f1d256acd4b34a572f999a05c87bf00b67730d)
set(_rnn_model 0a8755f8e2d834eff6a54714ecc7d75f9932e845df35f8b59bc52a7cfe6e8b37)

function(voice_archive result name url hash)
  if(PATCHTRAY_RNNOISE_CACHE)
    set(archive "${PATCHTRAY_RNNOISE_CACHE}/${name}.tar.gz")
    if(NOT EXISTS "${archive}")
      message(FATAL_ERROR "Missing offline Voice input ${archive}")
    endif()
  else()
    set(archive "${CMAKE_CURRENT_BINARY_DIR}/${name}.tar.gz")
    file(DOWNLOAD "${url}" "${archive}" TLS_VERIFY ON EXPECTED_HASH "SHA256=${hash}"
         TIMEOUT 300 INACTIVITY_TIMEOUT 60)
  endif()
  file(SHA256 "${archive}" actual)
  if(NOT actual STREQUAL hash)
    message(FATAL_ERROR "Unrecognized Voice input ${archive}. Expected SHA-256 ${hash}")
  endif()
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${archive}")
  set(${result} "${archive}" PARENT_SCOPE)
endfunction()

voice_archive(_rnn_source rnnoise
  "https://codeload.github.com/xiph/rnnoise/tar.gz/${_rnn_revision}"
  f61ee0b3f4c4cd337303e003d333357c5eaf25ef5d75a742109ee59e9a0a3932)
voice_archive(_rnn_weights rnweights
  "https://media.xiph.org/rnnoise/models/rnnoise_data-${_rnn_model}.tar.gz" "${_rnn_model}")

# Extract only the library, the Little arrays and their generated header. Keep paths short on Windows.
set(_rnn "${CMAKE_CURRENT_BINARY_DIR}/rnn")
set(_rnn_dir "rnnoise-${_rnn_revision}")
file(ARCHIVE_EXTRACT INPUT "${_rnn_source}" DESTINATION "${CMAKE_CURRENT_BINARY_DIR}"
     PATTERNS "${_rnn_dir}/COPYING" "${_rnn_dir}/model_version" "${_rnn_dir}/include/*" "${_rnn_dir}/src/*")
file(COPY "${CMAKE_CURRENT_BINARY_DIR}/${_rnn_dir}/" DESTINATION "${_rnn}")
file(STRINGS "${_rnn}/model_version" _rnn_expected LIMIT_COUNT 1)
if(NOT _rnn_expected STREQUAL _rnn_model)
  message(FATAL_ERROR "RNNoise code and model version do not match")
endif()
file(ARCHIVE_EXTRACT INPUT "${_rnn_weights}" DESTINATION "${_rnn}"
     PATTERNS src/rnnoise_data.h src/rnnoise_data_little.c)
file(SHA256 "${_rnn}/src/rnnoise_data_little.c" _little)
file(SHA256 "${_rnn}/src/rnnoise_data.h" _header)
if(NOT _little STREQUAL "eea1aa6fd8726d161876508a6f7d79022bf6ec82508660b4c1ac27c4f9b76c04"
   OR NOT _header STREQUAL "09ff880bddd0fc74a2ae0e5ec6c8d65714031b08d0c3f672493acd9e189c5855")
  message(FATAL_ERROR "Unexpected RNNoise Little arrays or header")
endif()

# Verify every upstream translation unit and included header, including the one included
# directly by the stereo bridge. The notice generator checks the same inventory against Ninja.
set(_rnn_manifest "${CMAKE_CURRENT_LIST_DIR}/RNNoise.sha256")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${_rnn_manifest}")
file(STRINGS "${_rnn_manifest}" _rnn_files)
foreach(record IN LISTS _rnn_files)
  if(NOT record MATCHES "^([a-f0-9]+)  ((src|include)/[A-Za-z0-9_./]+)$")
    message(FATAL_ERROR "Invalid RNNoise inventory entry: ${record}")
  endif()
  set(expected "${CMAKE_MATCH_1}")
  set(input "${_rnn}/${CMAKE_MATCH_2}")
  file(SHA256 "${input}" actual)
  if(NOT actual STREQUAL expected)
    message(FATAL_ERROR "Unreviewed RNNoise file: ${input}")
  endif()
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${input}")
endforeach()

function(voice_network_library target)
  add_library(${target} STATIC
    # The bridge includes denoise.c and RNNoisePitch includes pitch.c once each.
    src/RNNoiseBridge.c src/RNNoiseConv.c src/RNNoisePitch.c
    "${_rnn}/src/rnn.c" "${_rnn}/src/kiss_fft.c"
    "${_rnn}/src/celt_lpc.c" "${_rnn}/src/nnet.c" "${_rnn}/src/nnet_default.c"
    "${_rnn}/src/parse_lpcnet_weights.c" "${_rnn}/src/rnnoise_tables.c"
    "${_rnn}/src/rnnoise_data_little.c" "${_rnn}/src/x86/x86_dnn_map.c"
    "${_rnn}/src/x86/nnet_sse4_1.c" "${_rnn}/src/x86/nnet_avx2.c")
  set_target_properties(${target} PROPERTIES
    C_STANDARD 11 C_STANDARD_REQUIRED ON MSVC_RUNTIME_LIBRARY MultiThreadedDLL)
  target_include_directories(${target} PRIVATE "${_rnn}/include" "${_rnn}/src")
  target_compile_definitions(${target} PRIVATE
    DISABLE_DEBUG_FLOAT RNN_ENABLE_X86_RTCD OPUS_X86_MAY_HAVE_SSE OPUS_X86_MAY_HAVE_SSE2
    _USE_MATH_DEFINES _CRT_SECURE_NO_WARNINGS)
  target_compile_options(${target} PRIVATE /fp:precise /Gy /Gw /wd4305 /wd4244)
endfunction()
voice_network_library(PatchTrayVoiceRNNoise)
if(PATCHTRAY_VOICE_TESTS)
  # Count direct C heap and logging calls in the buffer tests without changing the DLL.
  voice_network_library(PatchTrayVoiceRNNoiseChecked)
  target_compile_options(PatchTrayVoiceRNNoiseChecked PRIVATE "/FI${CMAKE_CURRENT_SOURCE_DIR}/tests/CountCalls.h")
endif()
# Keep all AVX2 instructions behind the bridge's runtime CPU and OS checks.
set_source_files_properties(src/RNNoiseConv.c "${_rnn}/src/x86/nnet_sse4_1.c" "${_rnn}/src/x86/nnet_avx2.c"
  PROPERTIES COMPILE_DEFINITIONS OPUS_X86_MAY_HAVE_SSE4_1)
set_source_files_properties(src/RNNoiseConv.c "${_rnn}/src/x86/nnet_avx2.c" PROPERTIES COMPILE_OPTIONS /arch:AVX2)
