#include "JsonUtils.h"

namespace patchtray {

std::string json_escape(const juce::String& input) {
    std::string out;
    const auto text = input.toStdString();
    out.reserve(text.size() + 8);
    for (const char c : text) {
        switch (c) {
            case '\\': out += "\\\\"; break;
            case '"': out += "\\\""; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default: out += c; break;
        }
    }
    return out;
}

std::string json_escape(const std::string& input) {
    return json_escape(juce::String(input));
}

std::string device_state_json(const char* status,
                              const juce::String& driver_name,
                              double sample_rate,
                              int buffer_size,
                              int input_latency_samples,
                              int output_latency_samples,
                              const juce::String& error) {
    juce::String json;
    json << "{\"status\":\"" << status << "\""
         << ",\"driver_name\":\"" << json_escape(driver_name) << "\""
         << ",\"sample_rate\":" << juce::String(sample_rate, 1)
         << ",\"buffer_size\":" << buffer_size
         << ",\"input_latency\":" << input_latency_samples
         << ",\"output_latency\":" << output_latency_samples;
    if (error.isNotEmpty()) {
        json << ",\"error_message\":\"" << json_escape(error) << "\"";
    }
    json << "}";
    return json.toStdString();
}

std::string plugin_status_json(const char* status,
                               const juce::String& path,
                               const juce::String& error,
                               bool editor_open) {
    juce::String json;
    json << "{\"status\":\"" << status << "\""
         << ",\"path\":\"" << json_escape(path) << "\""
         << ",\"editor_open\":" << (editor_open ? "true" : "false");
    if (error.isNotEmpty()) {
        json << ",\"error_message\":\"" << json_escape(error) << "\"";
    }
    json << "}";
    return json.toStdString();
}

int json_int(const juce::var& obj, const char* key, int fallback) {
    if (auto* dyn = obj.getDynamicObject()) {
        const auto value = dyn->getProperty(key);
        if (!value.isVoid()) {
            return static_cast<int>(value);
        }
    }
    return fallback;
}

juce::String json_string(const juce::var& obj, const char* key, const juce::String& fallback) {
    if (auto* dyn = obj.getDynamicObject()) {
        const auto value = dyn->getProperty(key);
        if (!value.isVoid()) {
            return value.toString();
        }
    }
    return fallback;
}

bool json_bool(const juce::var& obj, const char* key, bool fallback) {
    if (auto* dyn = obj.getDynamicObject()) {
        const auto value = dyn->getProperty(key);
        if (!value.isVoid()) {
            return static_cast<bool>(value);
        }
    }
    return fallback;
}

}  // namespace patchtray
