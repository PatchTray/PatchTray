#pragma once

// SEH guards for driver-facing JUCE device calls, shared by the paired session
// (AudioEngineSplitDuplex.cpp) and the independent route device
// (IndependentDuplexDevice.cpp).
//
// A WASAPI/DirectSound driver fault inside createDevice/open/start/stop/close
// is a structured exception that catch(...) cannot see under /EHsc. Each guard
// turns it into a logged, survivable failure. On toolchains without SEH the
// call is made directly. Message thread only.

#include <string>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_core/juce_core.h>

namespace patchtray::engine_detail {

// Returns nullptr when creation fails or faults. The caller owns the device.
juce::AudioIODevice* seh_create_device(juce::AudioIODeviceType* type,
                                       const juce::String* output_name,
                                       const juce::String* input_name) noexcept;

// Returns false on a driver fault. An ordinary failure returns true with a
// non-empty error, exactly as JUCE reports it.
bool seh_open_device(juce::AudioIODevice* device,
                     const juce::BigInteger* input_channels,
                     const juce::BigInteger* output_channels,
                     double sample_rate, int buffer_size,
                     std::string* error_out) noexcept;

bool seh_start_device(juce::AudioIODevice* device,
                      juce::AudioIODeviceCallback* callback) noexcept;
bool seh_stop_device(juce::AudioIODevice* device) noexcept;
bool seh_close_device(juce::AudioIODevice* device) noexcept;

}  // namespace patchtray::engine_detail
