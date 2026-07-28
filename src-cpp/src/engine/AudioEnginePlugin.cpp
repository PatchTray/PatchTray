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
using engine_detail::dbg_logf;
using engine_detail::dbg_thread_tag;
using engine_detail::safe_call_async;

namespace {

juce::AudioPluginInstance* raw_instance(const PluginHandle& plugin) noexcept {
    return plugin && plugin->instance ? plugin->instance.get() : nullptr;
}

// Tracks whether this operation synchronously removed the device callback and
// restores it on every exit.  The registration mutex remains held through the
// owner/raw-pointer publication, excluding an asynchronous device open.
class ScopedCallbackPause final {
public:
    ScopedCallbackPause(juce::AudioDeviceManager& manager,
                        AudioEngineCallback& callback,
                        std::mutex& registration_mutex,
                        std::atomic<bool>& registered) noexcept
        : manager_(manager), callback_(callback),
          registration_mutex_(registration_mutex), registered_(registered) {}

    ScopedCallbackPause(const ScopedCallbackPause&) = delete;
    ScopedCallbackPause& operator=(const ScopedCallbackPause&) = delete;

    ~ScopedCallbackPause() noexcept {
        (void) resume();
    }

    bool pause() noexcept {
        if (registration_lock_.owns_lock()) {
            return true;
        }
        try {
            registration_lock_ = std::unique_lock<std::mutex>(registration_mutex_);
        } catch (...) {
            return false;
        }
        if (!registered_.load(std::memory_order_acquire)) {
            return true;
        }

        try {
            // JUCE removes the callback under its callback lock and does not
            // return until an in-flight invocation has completed.
            manager_.removeAudioCallback(&callback_);
            registered_.store(false, std::memory_order_release);
            restore_on_exit_ = true;
            return true;
        } catch (...) {
            registration_lock_.unlock();
            return false;
        }
    }

    bool resume() noexcept {
        if (!restore_on_exit_) {
            if (registration_lock_.owns_lock()) {
                registration_lock_.unlock();
            }
            return true;
        }
        if (registered_.load(std::memory_order_acquire)) {
            restore_on_exit_ = false;
            registration_lock_.unlock();
            return true;
        }

        try {
            // Mark the callback as potentially active before JUCE can invoke
            // it.  Retirement treats true conservatively during registration.
            registered_.store(true, std::memory_order_release);
            manager_.addAudioCallback(&callback_);
            restore_on_exit_ = false;
            registration_lock_.unlock();
            return true;
        } catch (...) {
            // Do not publish false unless a synchronous removal proves that a
            // partially successful registration cannot still be executing.
            try {
                manager_.removeAudioCallback(&callback_);
                registered_.store(false, std::memory_order_release);
            } catch (...) {
                registered_.store(true, std::memory_order_release);
            }
            return false;
        }
    }

private:
    juce::AudioDeviceManager& manager_;
    AudioEngineCallback& callback_;
    std::mutex& registration_mutex_;
    std::atomic<bool>& registered_;
    std::unique_lock<std::mutex> registration_lock_;
    bool restore_on_exit_{};
};

}  // namespace

HostedPlugin::~HostedPlugin() noexcept {
    dbg_logf("~HostedPlugin: thread=%s path=%s", dbg_thread_tag(),
             path.toStdString().c_str());
    if (!instance) {
        return;
    }

    // Both cleanup calls are attempted exactly once. A misbehaving plugin may
    // throw from either call; neither exception may escape shared ownership
    // teardown, and the unique_ptr destroys the instance after this body.
    try {
        instance->suspendProcessing(true);
    } catch (...) {
    }
    try {
        instance->releaseResources();
    } catch (...) {
    }
}

void AudioEngine::Impl::load_plugin(const juce::String& path) {
    if (path.isEmpty()) {
        unload_plugin();
        return;
    }

    bool published = false;
    try {
        // Use callback-owned atomics rather than querying a device pointer that
        // may be concurrently replaced by a message-thread device switch.
        const double sr = audio_callback.sample_rate() > 0.0
            ? audio_callback.sample_rate() : 48000.0;
        const int bs = audio_callback.buffer_size() > 0
            ? audio_callback.buffer_size() : 512;
        const int ins = std::max(1, audio_callback.input_channels());
        const int outs = std::max(1, audio_callback.output_channels());

        juce::String error;
        auto replacement = create_plugin_instance(path, ins, outs, sr, bs, error);
        if (!replacement || !replacement->instance) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                plugin_status_json("Error", path,
                    error.isNotEmpty() ? error : juce::String("Plugin load failed"))});
            return;
        }

        // Plugin construction is independent and may be slow.  Quiesce only
        // for the owner/raw publication; the registration guard then excludes
        // a device-open callback until the swap is complete.
        ScopedCallbackPause callback_pause(
            device_manager, audio_callback, audio_callback_mutex,
            audio_callback_registered);
        if (!callback_pause.pause()) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                plugin_status_json("Error", path,
                    "Failed to pause audio callback; current plugin was kept")});
            return;
        }
        // A synchronous callback removal proves every retired graph safe.
        drain_retired_graphs(true);

        PluginHandle old;
        juce::String old_path;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            old = std::move(active_plugin);
            old_path = active_plugin_path;
            active_plugin = replacement;
            active_plugin_path = path;
            audio_callback.set_active_plugin(raw_instance(active_plugin));
            published = true;
        }

        const bool callback_restored = callback_pause.resume();
        if (!callback_restored) {
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                if (active_plugin == replacement) {
                    active_plugin = old;
                    active_plugin_path = old_path;
                    audio_callback.set_active_plugin(raw_instance(active_plugin));
                }
            }
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path,
                                                "Plugin load rolled back because the audio callback could not be restored")});
            return;
        }
        if (old) {
            try {
                close_plugin_editor({}, false, old);
            } catch (...) {
                // EditorEntry still owns the exact old processor. A failed UI
                // close post must not affect the successfully loaded plugin.
            }
            engine_detail::PluginDisposalBag disposal_bag;
            disposal_bag.handles.push_back(std::move(old));
            engine_detail::dispose_plugins_on_message_thread(std::move(disposal_bag));
        }
        push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Loaded", path)});
    } catch (const std::exception& e) {
        push_event(Event{EVENT_PLUGIN_STATE, 1,
            plugin_status_json("Error", path,
                juce::String(published ? "Plugin load notification failed: "
                                       : "Plugin load failed: ") + e.what())});
    } catch (...) {
        push_event(Event{EVENT_PLUGIN_STATE, 1,
            plugin_status_json("Error", path,
                published ? "Plugin loaded but notification failed"
                          : "Plugin load failed with an unknown error")});
    }
}

void AudioEngine::Impl::unload_plugin() {
    juce::String old_path;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        old_path = active_plugin_path;
    }

    ScopedCallbackPause callback_pause(
        device_manager, audio_callback, audio_callback_mutex,
        audio_callback_registered);
    if (!callback_pause.pause()) {
        push_event(Event{EVENT_PLUGIN_STATE, 1,
                         plugin_status_json("Error", old_path,
                                            "Failed to pause audio callback; plugin remains loaded")});
        return;
    }
    drain_retired_graphs(true);

    PluginHandle old;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        old = std::move(active_plugin);
        active_plugin_path = {};
        audio_callback.set_active_plugin(nullptr);
    }
    if (!callback_pause.resume()) {
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (!active_plugin) {
                active_plugin = old;
                active_plugin_path = old_path;
                audio_callback.set_active_plugin(raw_instance(active_plugin));
            }
        }
        push_event(Event{EVENT_PLUGIN_STATE, 1,
                         plugin_status_json("Error", old_path,
                                            "Plugin unload rolled back because the audio callback could not be restored")});
        return;
    }
    if (old) {
        try {
            close_plugin_editor({}, false, old);
        } catch (...) {
            // Exact handle ownership still makes the old processor safe.
        }
        engine_detail::PluginDisposalBag disposal_bag;
        disposal_bag.handles.push_back(std::move(old));
        engine_detail::dispose_plugins_on_message_thread(std::move(disposal_bag));
    }
    push_event(Event{EVENT_PLUGIN_STATE, 0, plugin_status_json("Unloaded")});
}

void AudioEngine::Impl::get_plugin_state() {
    PluginHandle plugin;
    juce::String path;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        plugin = active_plugin;
        path = active_plugin_path;
    }
    if (!plugin || !plugin->instance) {
        push_event(Event{EVENT_PLUGIN_STATE, 1,
                         plugin_status_json("Error", {}, "No plugin loaded")});
        return;
    }

    auto run = [alive = this->alive, this, plugin, path] {
        if (!alive->load(std::memory_order_acquire)) {
            return;
        }
        try {
            juce::MemoryBlock state;
            plugin->instance->getStateInformation(state);
            if (state.getSize() > safety_limits::kPluginStateBytes) {
                push_event(Event{EVENT_PLUGIN_STATE, 1,
                                 plugin_status_json("Error", path,
                                                    "Captured plugin state exceeds 8 MiB")});
                return;
            }

            const auto b64 = juce::Base64::toBase64(
                state.getData(), state.getSize()).toStdString();
            push_event(Event{EVENT_PLUGIN_STATE, 0, b64});
            push_event(Event{EVENT_ACK, 0, "plugin state exported"});
        } catch (const std::exception& e) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path,
                                                juce::String("Plugin state export failed: ") + e.what())});
        } catch (...) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path,
                                                "Plugin state export failed with an unknown error")});
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, std::move(run))) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                plugin_status_json("Error", path,
                    "Failed to post plugin state export to the message thread")});
        }
    } else {
        if (mm != nullptr) {
            run();
        } else {
            dbg_log("get_plugin_state: WARNING MessageManager is null, skipping get_plugin_state.");
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path,
                                                "Message manager unavailable for plugin state export")});
        }
    }
}

void AudioEngine::Impl::set_plugin_state(const std::string& base64_state) {
    PluginHandle expected;
    juce::String path;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        expected = active_plugin;
        path = active_plugin_path;
    }
    if (!expected || !expected->instance) {
        push_event(Event{EVENT_PLUGIN_STATE, 1,
                         plugin_status_json("Error", {}, "No plugin loaded")});
        return;
    }

    auto reject = [this, &path](const juce::String& message) {
        push_event(Event{EVENT_PLUGIN_STATE, 1,
                         plugin_status_json("Error", path, message)});
    };

    if (base64_state.find('\0') != std::string::npos) {
        reject("Plugin state contains an embedded NUL byte");
        return;
    }

    std::size_t decoded_size = 0;
    if (!safety_limits::canonical_base64_decoded_size(
            base64_state, decoded_size)) {
        reject("Invalid base64 plugin state");
        return;
    }
    if (decoded_size > safety_limits::kPluginStateBytes) {
        reject("Decoded plugin state exceeds 8 MiB");
        return;
    }

    juce::MemoryBlock state;
    try {
        const auto encoded = juce::String::fromUTF8(
            base64_state.data(), static_cast<int>(base64_state.size()));
        juce::MemoryOutputStream out(state, false);
        if (!juce::Base64::convertFromBase64(out, encoded)) {
            reject("Invalid base64 plugin state");
            return;
        }
        out.flush();
    } catch (const std::exception& e) {
        reject(juce::String("Plugin state decode failed: ") + e.what());
        return;
    } catch (...) {
        reject("Plugin state decode failed with an unknown error");
        return;
    }
    if (state.getSize() != decoded_size) {
        reject("Invalid base64 plugin state");
        return;
    }

    const double sr = audio_callback.sample_rate() > 0.0
        ? audio_callback.sample_rate() : 48000.0;
    const int bs = audio_callback.buffer_size() > 0
        ? audio_callback.buffer_size() : 512;
    const int ins = expected->num_inputs;
    const int outs = expected->num_outputs;

    juce::String create_error;
    PluginHandle replacement;
    try {
        replacement = create_plugin_instance(path, ins, outs, sr, bs, create_error);
    } catch (const std::exception& e) {
        reject(juce::String("Failed to create replacement plugin: ") + e.what());
        return;
    } catch (...) {
        reject("Failed to create replacement plugin with an unknown error");
        return;
    }
    if (!replacement || !replacement->instance) {
        reject(create_error.isNotEmpty()
                   ? juce::String("Failed to create replacement plugin: ") + create_error
                   : juce::String("Failed to create replacement plugin"));
        return;
    }

    auto run = [alive = this->alive, this, expected, replacement, path,
                state = std::move(state)]() mutable {
        if (!alive->load(std::memory_order_acquire)) {
            return;
        }

        auto fail = [this, &path](const juce::String& message) {
            push_event(Event{EVENT_PLUGIN_STATE, 1,
                             plugin_status_json("Error", path, message)});
        };

        // The replacement is unpublished and owned by this job, so applying
        // state here can never race the real-time callback.
        try {
            replacement->instance->setStateInformation(
                state.getData(), static_cast<int>(state.getSize()));
        } catch (const std::exception& e) {
            fail(juce::String("Plugin state restore failed: ") + e.what());
            return;
        } catch (...) {
            fail("Plugin state restore failed with an unknown error");
            return;
        }

        if (!alive->load(std::memory_order_acquire)) {
            return;
        }

        ScopedCallbackPause callback_pause(
            device_manager, audio_callback, audio_callback_mutex,
            audio_callback_registered);
        if (!callback_pause.pause()) {
            fail("Failed to pause audio callback; current plugin was kept");
            return;
        }

        PluginHandle old;
        juce::String old_path;
        bool committed = false;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_plugin == expected) {
                old = active_plugin;
                old_path = active_plugin_path;
                active_plugin = replacement;
                active_plugin_path = path;
                audio_callback.set_active_plugin(raw_instance(active_plugin));
                committed = true;
            }
        }

        if (!committed) {
            drain_retired_graphs(true);
            const bool callback_restored = callback_pause.resume();
            fail(callback_restored
                     ? juce::String("Plugin changed before state restore completed; current plugin was kept")
                     : juce::String("Plugin changed before state restore completed; audio callback could not be restored"));
            return;
        }

        // Callback removal is synchronous, so every retired graph is now safe.
        drain_retired_graphs(true);

        if (!callback_pause.resume()) {
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                if (active_plugin == replacement) {
                    active_plugin = old;
                    active_plugin_path = old_path;
                    audio_callback.set_active_plugin(raw_instance(active_plugin));
                }
            }
            fail("Plugin state restore rolled back because the audio callback could not be restored");
            return;
        }
        if (old) {
            try {
                close_plugin_editor({}, false, old);
            } catch (...) {
                // The exact old handle remains owned even if posting UI close
                // work fails, so processor lifetime is still correct.
            }
        }
        push_event(Event{EVENT_ACK, 0, "plugin state restored"});
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, std::move(run))) {
            reject("Failed to post plugin state restore to the message thread");
        }
    } else {
        if (mm != nullptr) {
            run();
        } else {
            dbg_log("set_plugin_state: WARNING MessageManager is null, skipping set_plugin_state.");
            reject("Message manager unavailable for plugin state restore");
        }
    }
}

}  // namespace patchtray
