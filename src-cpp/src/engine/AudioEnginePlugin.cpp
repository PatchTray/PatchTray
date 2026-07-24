#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "MessageThreadHelpers.h"
#include "JsonUtils.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>
namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::safe_call_async;

void AudioEngine::Impl::load_plugin(const juce::String& path) {
    if (path.isEmpty()) {
        unload_plugin();
        return;
    }

    const bool was_registered = audio_callback_registered.load(std::memory_order_acquire);
    // RISK 3: removeAudioCallback() below blocks until the in-flight callback
    // returns and guarantees no further invocations, so the callback is fully
    // quiesced by the time it returns. No separate quiesce wait is needed.
    if (was_registered) {
        device_manager.removeAudioCallback(&audio_callback);
        audio_callback_registered.store(false, std::memory_order_release);
    }
    audio_callback.set_active_plugin(nullptr);
    close_plugin_editor({}, false);

    juce::OwnedArray<juce::PluginDescription> descriptions;
    for (auto* format : plugin_format_manager.getFormats()) {
        if (format != nullptr) {
            format->findAllTypesForFile(descriptions, path);
        }
    }

    if (descriptions.isEmpty()) {
        if (was_registered) {
            device_manager.addAudioCallback(&audio_callback);
            audio_callback_registered.store(true, std::memory_order_release);
        }
        push_event(Event{EVENT_PLUGIN_STATE, 1,
                         plugin_status_json("Error", path, "No VST3 plugin found at path")});
        return;
    }

    auto description = *descriptions[0];
    // Use cached atomics from audio_callback instead of querying the live device.
    // device_manager.getCurrentAudioDevice() can UAF during a device switch (the
    // control thread races the message-thread close+reopen). The callback's
    // sample_rate()/buffer_size() are atomic accessors updated on
    // audioDeviceAboutToStart, so they reflect the last successfully-opened
    // device and are safe to read from any thread.
    const double sr = audio_callback.sample_rate() > 0.0 ? audio_callback.sample_rate() : 48000.0;
    const int bs = audio_callback.buffer_size() > 0 ? audio_callback.buffer_size() : 512;
    juce::String error;
    auto plugin = plugin_format_manager.createPluginInstance(description, sr, bs, error);

    if (plugin == nullptr) {
        if (was_registered) {
            device_manager.addAudioCallback(&audio_callback);
            audio_callback_registered.store(true, std::memory_order_release);
        }
        push_event(Event{EVENT_PLUGIN_STATE, 1,
                         plugin_status_json("Error", path, error.isNotEmpty() ? error : "Plugin load failed")});
        return;
    }

    const int ins = std::max(1, audio_callback.input_channels());
    const int outs = std::max(1, audio_callback.output_channels());
    plugin->setPlayConfigDetails(ins, outs, sr, bs);
    plugin->prepareToPlay(sr, bs);
    plugin->suspendProcessing(false);

    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        if (active_plugin) {
            active_plugin->suspendProcessing(true);
            active_plugin->releaseResources();
        }
        active_plugin = std::move(plugin);
        active_plugin_path = path;
        audio_callback.set_active_plugin(active_plugin.get());
    }

    if (was_registered) {
        device_manager.addAudioCallback(&audio_callback);
        audio_callback_registered.store(true, std::memory_order_release);
    }

    push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Loaded", path)});
}

void AudioEngine::Impl::unload_plugin() {
    const bool was_registered = audio_callback_registered.load(std::memory_order_acquire);
    // RISK 3: removeAudioCallback() below blocks until the in-flight callback
    // returns and guarantees no further invocations, so the callback is fully
    // quiesced by the time it returns. No separate quiesce wait is needed.
    if (was_registered) {
        device_manager.removeAudioCallback(&audio_callback);
        audio_callback_registered.store(false, std::memory_order_release);
    }
    audio_callback.set_active_plugin(nullptr);
    close_plugin_editor({}, false);

    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        if (active_plugin) {
            active_plugin->suspendProcessing(true);
            active_plugin->releaseResources();
            active_plugin.reset();
        }
        active_plugin_path = {};
    }
    if (was_registered) {
        device_manager.addAudioCallback(&audio_callback);
        audio_callback_registered.store(true, std::memory_order_release);
    }
    push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Unloaded")});
}

void AudioEngine::Impl::get_plugin_state() {
    auto run = [alive = this->alive, this] {
        if (!*alive) return;
        juce::MemoryBlock state;
        juce::String path;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin == nullptr) {
                push_event(Event{EVENT_PLUGIN_STATE, 1,
                                 plugin_status_json("Error", {}, "No plugin loaded")});
                return;
            }
            active_plugin->getStateInformation(state);
            path = active_plugin_path;
        }

        const auto b64 = juce::Base64::toBase64(state.getData(), state.getSize()).toStdString();
        push_event(Event{EVENT_PLUGIN_STATE, 0, b64});
        push_event(Event{EVENT_ACK, 0, "plugin state exported"});
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        safe_call_async(mm, run);
    } else {
        if (mm != nullptr) {
            run();
        } else {
            dbg_log("get_plugin_state: WARNING MessageManager is null, skipping get_plugin_state.");
        }
    }
}

void AudioEngine::Impl::set_plugin_state(const juce::String& base64_state) {
    auto run = [alive = this->alive, this, base64_state] {
        if (!*alive) return;
        juce::MemoryBlock state;
        juce::MemoryOutputStream out(state, false);
        if (!juce::Base64::convertFromBase64(out, base64_state)) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", active_plugin_path, "Invalid base64 plugin state")});
            return;
        }
        out.flush();

        std::lock_guard<std::mutex> lock(plugin_mutex);
        if (active_plugin == nullptr) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", {}, "No plugin loaded")});
            return;
        }
        active_plugin->setStateInformation(state.getData(), static_cast<int>(state.getSize()));
        push_event(Event{EVENT_ACK, 0, "plugin state restored"});
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        safe_call_async(mm, run);
    } else {
        if (mm != nullptr) {
            run();
        } else {
            dbg_log("set_plugin_state: WARNING MessageManager is null, skipping set_plugin_state.");
        }
    }
}

}  // namespace patchtray
