#include "JsonUtils.h"

#include <cmath>
#include <stdexcept>

namespace patchtray {

namespace {

void reject_non_finite_numbers(const juce::var& value) {
    if (value.isDouble()) {
        if (!std::isfinite(static_cast<double>(value))) {
            throw std::invalid_argument("JSON value contains a non-finite number");
        }
        return;
    }

    if (const auto* array = value.getArray()) {
        for (const auto& element : *array) {
            reject_non_finite_numbers(element);
        }
        return;
    }

    if (const auto* object = value.getDynamicObject()) {
        const auto& properties = object->getProperties();
        for (int i = 0; i < properties.size(); ++i) {
            reject_non_finite_numbers(properties.getValueAt(i));
        }
    }
}

juce::var make_object() {
    return juce::var(new juce::DynamicObject());
}

}  // namespace

std::string json_to_string(const juce::var& value) {
    reject_non_finite_numbers(value);
    return juce::JSON::toString(value, true).toStdString();
}

std::string device_state_json(const char* status,
                              const juce::String& driver_name,
                              double sample_rate,
                              int buffer_size,
                              int input_latency_samples,
                              int output_latency_samples,
                              const juce::String& error) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("status", juce::String(status != nullptr ? status : ""));
    object->setProperty("driver_name", driver_name);
    object->setProperty("sample_rate", sample_rate);
    object->setProperty("buffer_size", buffer_size);
    object->setProperty("input_latency", input_latency_samples);
    object->setProperty("output_latency", output_latency_samples);
    if (error.isNotEmpty()) {
        object->setProperty("error_message", error);
    }
    return json_to_string(root);
}

std::string plugin_status_json(const char* status,
                               const juce::String& path,
                               const juce::String& error,
                               bool editor_open) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("status", juce::String(status != nullptr ? status : ""));
    object->setProperty("path", path);
    object->setProperty("editor_open", editor_open);
    if (error.isNotEmpty()) {
        object->setProperty("error_message", error);
    }
    return json_to_string(root);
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
