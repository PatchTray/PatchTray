#pragma once

#include <string>

#include <juce_core/juce_core.h>

namespace patchtray {

std::string json_escape(const juce::String& input);
std::string json_escape(const std::string& input);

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
