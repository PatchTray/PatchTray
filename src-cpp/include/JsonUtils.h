#pragma once

#include <string>

#include <juce_core/juce_core.h>

namespace patchtray {

// Serializes a JUCE value as compact JSON after recursively rejecting every
// non-finite floating-point value. juce::JSON::toString otherwise renders
// NaN/Inf as invalid JSON tokens on some JUCE versions, so all native JSON
// producers share this checked boundary.
std::string json_to_string(const juce::var& value);

std::string device_state_json(const char* status,
                              const juce::String& driver_name,
                              double sample_rate,
                              int buffer_size,
                              int input_latency_samples = 0,
                              int output_latency_samples = 0,
                              const juce::String& error = {});

std::string plugin_status_json(const char* status,
                               const juce::String& path = {},
                               const juce::String& error = {},
                               bool editor_open = false);

int json_int(const juce::var& obj, const char* key, int fallback = 0);
juce::String json_string(const juce::var& obj, const char* key, const juce::String& fallback = {});
bool json_bool(const juce::var& obj, const char* key, bool fallback = false);

}  // namespace patchtray
