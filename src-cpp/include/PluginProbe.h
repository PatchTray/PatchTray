#pragma once

#include <cstddef>

// Called synchronously immediately before each lifecycle stage begins. The
// callback must not throw and must return promptly; it is intended for a
// sacrificial probe child to publish bounded progress to its supervising
// parent. `stage` is one of initialization, discovery, instantiation,
// capabilities, prepare, or cleanup and remains valid for the call.
using PatchTrayProbeProgressCallback = void (*)(
    const char* stage, void* context) noexcept;

// Runs one destructive VST3 compatibility probe in the calling process.
//
// This entry point is intentionally independent of AudioEngine: callers are
// expected to invoke it in a sacrificial child process and enforce the wall
// clock timeout there. A plug-in can execute arbitrary native code, so no
// in-process timeout can safely recover a thread that never returns.
//
// Returns 1 only after discovery, construction, capability queries,
// preparation, and cleanup all complete. Returns 0 for every failure. `code`
// and `message` are always NUL-terminated when their pointer is non-null and
// capacity is nonzero. The code values are a stable machine contract; message
// is bounded diagnostic copy.
extern "C" int patchtray_probe_vst3(
    const char* utf8_path,
    double sample_rate,
    int block_size,
    int input_channels,
    int output_channels,
    PatchTrayProbeProgressCallback progress_callback,
    void* progress_context,
    char* code,
    std::size_t code_capacity,
    char* message,
    std::size_t message_capacity) noexcept;
