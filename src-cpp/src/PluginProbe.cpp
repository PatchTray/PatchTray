#include "PluginProbe.h"

#include "SafetyLimits.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <exception>
#include <memory>
#include <string>
#include <string_view>
#include <utility>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_events/juce_events.h>

namespace {

enum class ProbeStage {
    initialization,
    discovery,
    instantiation,
    capabilities,
    prepare,
    cleanup,
};

const char* stage_name(ProbeStage stage) noexcept {
    switch (stage) {
        case ProbeStage::initialization:
            return "initialization";
        case ProbeStage::discovery:
            return "discovery";
        case ProbeStage::instantiation:
            return "instantiation";
        case ProbeStage::capabilities:
            return "capabilities";
        case ProbeStage::prepare:
            return "prepare";
        case ProbeStage::cleanup:
            return "cleanup";
    }
    return "initialization";
}

void report_stage(ProbeStage stage,
                  PatchTrayProbeProgressCallback callback,
                  void* context) noexcept {
    if (callback != nullptr) callback(stage_name(stage), context);
}

const char* failure_code(ProbeStage stage) noexcept {
    switch (stage) {
        case ProbeStage::initialization:
            return "probe_initialization_failed";
        case ProbeStage::discovery:
            return "probe_discovery_failed";
        case ProbeStage::instantiation:
            return "probe_instantiation_failed";
        case ProbeStage::capabilities:
            return "probe_capability_query_failed";
        case ProbeStage::prepare:
            return "probe_prepare_failed";
        case ProbeStage::cleanup:
            return "probe_cleanup_failed";
    }
    return "probe_internal_error";
}

const char* failure_message(ProbeStage stage) noexcept {
    switch (stage) {
        case ProbeStage::initialization:
            return "VST3 probe initialization failed";
        case ProbeStage::discovery:
            return "VST3 discovery failed";
        case ProbeStage::instantiation:
            return "VST3 instance creation failed";
        case ProbeStage::capabilities:
            return "VST3 capability query failed";
        case ProbeStage::prepare:
            return "VST3 preparation failed";
        case ProbeStage::cleanup:
            return "VST3 cleanup failed";
    }
    return "VST3 probe failed";
}

void copy_bounded(char* destination, std::size_t capacity,
                  std::string_view value) noexcept {
    if (destination == nullptr || capacity == 0) return;
    const auto count = std::min(value.size(), capacity - 1u);
    if (count != 0) {
        std::memcpy(destination, value.data(), count);
    }
    destination[count] = '\0';
}

int finish_probe(bool success, const char* stable_code,
                 std::string diagnostic, char* code,
                 std::size_t code_capacity, char* message,
                 std::size_t message_capacity) noexcept {
    if (stable_code == nullptr || *stable_code == '\0') {
        stable_code = "probe_internal_error";
        success = false;
    }
    if (diagnostic.empty()) {
        diagnostic = success ? "VST3 probe succeeded" : "VST3 probe failed";
    }
    copy_bounded(code, code_capacity, stable_code);
    copy_bounded(message, message_capacity, diagnostic);
    return success ? 1 : 0;
}

std::string exception_diagnostic(const char* prefix,
                                 const std::exception& error) {
    std::string result(prefix != nullptr ? prefix : "VST3 probe failed");
    if (const char* detail = error.what(); detail != nullptr && *detail != '\0') {
        result += ": ";
        result += detail;
    }
    return result;
}

bool cleanup_instance(
    std::unique_ptr<juce::AudioPluginInstance>& instance) noexcept {
    if (!instance) return true;
    bool clean = true;
    try {
        instance->suspendProcessing(true);
    } catch (...) {
        clean = false;
    }
    try {
        instance->releaseResources();
    } catch (...) {
        clean = false;
    }
    // Destruction is deliberately part of the probe. If vendor code hangs or
    // faults here, the supervising parent terminates/classifies this child.
    instance.reset();
    return clean;
}

bool bounded_utf8_path(const char* path, std::size_t& bytes) noexcept {
    bytes = 0;
    if (path == nullptr) return false;
    while (bytes <= patchtray::safety_limits::kPluginPathBytes &&
           path[bytes] != '\0') {
        ++bytes;
    }
    return bytes != 0 && bytes <= patchtray::safety_limits::kPluginPathBytes;
}

}  // namespace

extern "C" int patchtray_probe_vst3(
    const char* utf8_path, double sample_rate, int block_size,
    int input_channels, int output_channels,
    PatchTrayProbeProgressCallback progress_callback,
    void* progress_context, char* code,
    std::size_t code_capacity, char* message,
    std::size_t message_capacity) noexcept {
    // Establish deterministic empty strings even when validation itself fails.
    copy_bounded(code, code_capacity, {});
    copy_bounded(message, message_capacity, {});

    std::size_t path_bytes = 0;
    if (!bounded_utf8_path(utf8_path, path_bytes) ||
        !std::isfinite(sample_rate) || sample_rate <= 0.0 ||
        sample_rate > 768000.0 || block_size <= 0 || block_size > 65536 ||
        input_channels < 0 ||
        input_channels > patchtray::safety_limits::kChannelsPerNode ||
        output_channels < 0 ||
        output_channels > patchtray::safety_limits::kChannelsPerNode) {
        return finish_probe(
            false, "probe_invalid_argument",
            "VST3 probe arguments are invalid", code, code_capacity,
            message, message_capacity);
    }

    ProbeStage stage = ProbeStage::initialization;
    try {
        // MessageManager/COM initialization and every plug-in-owned object are
        // scoped to this call. No live AudioEngine, graph, or device state is
        // constructed or referenced.
        report_stage(stage, progress_callback, progress_context);
        juce::ScopedJuceInitialiser_GUI juce_initializer;
        juce::AudioPluginFormatManager format_manager;
        format_manager.addFormat(std::make_unique<juce::VST3PluginFormat>());

        std::unique_ptr<juce::AudioPluginInstance> instance;
        try {
            const auto path = juce::String::fromUTF8(
                utf8_path, static_cast<int>(path_bytes));
            juce::OwnedArray<juce::PluginDescription> descriptions;

            stage = ProbeStage::discovery;
            report_stage(stage, progress_callback, progress_context);
            for (auto* format : format_manager.getFormats()) {
                if (format != nullptr) {
                    format->findAllTypesForFile(descriptions, path);
                }
            }
            if (descriptions.isEmpty()) {
                return finish_probe(
                    false, "probe_plugin_not_found",
                    "No VST3 plug-in type was found at the requested path",
                    code, code_capacity, message, message_capacity);
            }

            stage = ProbeStage::instantiation;
            report_stage(stage, progress_callback, progress_context);
            juce::String creation_error;
            instance = format_manager.createPluginInstance(
                *descriptions[0], sample_rate, block_size, creation_error);
            if (!instance) {
                auto diagnostic = creation_error.isNotEmpty()
                    ? creation_error.toStdString()
                    : std::string("VST3 instance creation returned no instance");
                return finish_probe(
                    false, "probe_instantiation_failed",
                    std::move(diagnostic), code, code_capacity, message,
                    message_capacity);
            }

            stage = ProbeStage::capabilities;
            report_stage(stage, progress_callback, progress_context);
            const bool accepts_midi = instance->acceptsMidi();
            const bool produces_midi = instance->producesMidi();
            const bool is_midi_effect = instance->isMidiEffect();
            const bool supports_mpe = instance->supportsMPE();
            const int discovered_inputs = instance->getTotalNumInputChannels();
            const int discovered_outputs = instance->getTotalNumOutputChannels();
            (void) accepts_midi;
            (void) produces_midi;
            (void) is_midi_effect;
            (void) supports_mpe;
            (void) discovered_inputs;
            (void) discovered_outputs;

            stage = ProbeStage::prepare;
            report_stage(stage, progress_callback, progress_context);
            instance->setPlayConfigDetails(
                std::max(1, input_channels), std::max(1, output_channels),
                sample_rate, block_size);
            instance->prepareToPlay(sample_rate, block_size);
            instance->suspendProcessing(false);
        } catch (const std::exception& error) {
            const auto code_for_stage = failure_code(stage);
            const auto diagnostic = exception_diagnostic(
                failure_message(stage), error);
            report_stage(ProbeStage::cleanup, progress_callback,
                         progress_context);
            (void) cleanup_instance(instance);
            return finish_probe(false, code_for_stage, diagnostic, code,
                                code_capacity, message, message_capacity);
        } catch (...) {
            const auto code_for_stage = failure_code(stage);
            const std::string diagnostic =
                std::string(failure_message(stage)) +
                " with an unknown native exception";
            report_stage(ProbeStage::cleanup, progress_callback,
                         progress_context);
            (void) cleanup_instance(instance);
            return finish_probe(false, code_for_stage, diagnostic, code,
                                code_capacity, message, message_capacity);
        }

        stage = ProbeStage::cleanup;
        report_stage(stage, progress_callback, progress_context);
        if (!cleanup_instance(instance)) {
            return finish_probe(
                false, "probe_cleanup_failed",
                "VST3 cleanup raised a native exception", code,
                code_capacity, message, message_capacity);
        }
        return finish_probe(true, "ok", "VST3 probe succeeded", code,
                            code_capacity, message, message_capacity);
    } catch (const std::exception& error) {
        return finish_probe(
            false, failure_code(stage),
            exception_diagnostic(failure_message(stage), error), code,
            code_capacity, message, message_capacity);
    } catch (...) {
        return finish_probe(
            false, stage == ProbeStage::initialization
                       ? "probe_initialization_failed"
                       : "probe_internal_error",
            stage == ProbeStage::initialization
                ? "VST3 probe initialization failed with an unknown native exception"
                : "VST3 probe failed with an unknown native exception",
            code, code_capacity, message, message_capacity);
    }
}
