#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "MessageThreadHelpers.h"
#include "JsonUtils.h"
#include "QueuedParameters.h"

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

std::atomic<std::uint64_t> next_hosted_plugin_generation{1};

std::uint64_t allocate_hosted_plugin_generation() noexcept {
    // A process cannot realistically exhaust uint64_t hosted instances. Keep
    // zero reserved as "identity absent" even if a synthetic wrap is forced.
    auto generation = next_hosted_plugin_generation.fetch_add(
        1, std::memory_order_relaxed);
    if (generation == 0) {
        generation = next_hosted_plugin_generation.fetch_add(
            1, std::memory_order_relaxed);
    }
    return generation;
}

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

HostedPlugin::HostedPlugin() noexcept
    : plugin_generation(allocate_hosted_plugin_generation()) {}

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

void AudioEngine::Impl::restore_unpublished_plugin_state(
    const PluginHandle& plugin, const juce::MemoryBlock& state) {
    if (!plugin || !plugin->instance) {
        throw std::runtime_error("plugin instance is unavailable");
    }

    auto restore = [this, &plugin, &state] {
        if (!alive->load(std::memory_order_acquire)) {
            throw std::runtime_error("engine stopped while applying plugin state");
        }

        auto* instance = plugin->instance.get();
        const double sample_rate =
            plugin->prepared_sample_rate.load(std::memory_order_acquire);
        const int block_size =
            plugin->prepared_block_size.load(std::memory_order_acquire);
        if (sample_rate <= 0.0 || block_size <= 0) {
            throw std::runtime_error("plugin has no prepared audio format");
        }

        // Steinberg component state belongs to the inactive lifecycle. JUCE
        // warns that some VST3s misbehave if get/set state is used while live.
        // This replacement is still unpublished, so deactivate it, restore,
        // and establish fresh rate-dependent DSP storage before publication.
        instance->suspendProcessing(true);
        instance->releaseResources();
        instance->setStateInformation(
            state.getData(), static_cast<int>(state.getSize()));
        instance->setPlayConfigDetails(
            std::max(1, plugin->num_inputs),
            std::max(1, plugin->num_outputs), sample_rate, block_size);
        instance->prepareToPlay(sample_rate, block_size);
        if (plugin->voice_routing)
            plugin->latency_samples.store(instance->getLatencySamples(), std::memory_order_release);
        instance->reset();
        instance->suspendProcessing(false);
    };

    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        throw std::runtime_error("MessageManager is unavailable for plugin state");
    }
    if (message_manager->isThisTheMessageThread()) {
        restore();
        return;
    }

    throw std::runtime_error("plugin state restore requires the JUCE message thread");
}

void AudioEngine::Impl::load_plugin(const juce::String& path) {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, [alive = this->alive, this, path] {
                if (alive->load(std::memory_order_acquire)) load_plugin(path);
            })) {
            push_event(Event{EVENT_ERROR, 1, "failed to post load_plugin"});
        }
        return;
    }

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
            // Let the callback deliver the last parameter changes. Only it knows
            // whether this plug-in has faulted, so it is never processed here,
            // and changes made while audio is stopped are not in the export.
            bool rendered = false;
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                rendered = active_plugin == plugin && !active_graph &&
                    audio_callback_registered.load(std::memory_order_acquire) &&
                    audio_callback.session_ready();
            }
            if (rendered) {
                (void) engine_detail::wait_for_next_callback(
                    audio_callback, std::chrono::steady_clock::now() +
                                        engine_detail::kParameterDeliveryTimeout);
            }

            juce::MemoryBlock state;
            plugin->instance->getStateInformation(state);
            if (state.getSize() > safety_limits::kPluginStateBytes) {
                push_event(Event{EVENT_PLUGIN_STATE, 1,
                                 plugin_status_json("Error", path,
                                                    "Captured plugin state exceeds 8 MiB")});
                return;
            }

            // Direct UTF-8 base64 (no 16-bit intermediate String);
            // byte-identical output to juce::Base64::toBase64.
            push_event(Event{EVENT_PLUGIN_STATE, 0,
                             base64_encode_utf8(state.getData(), state.getSize())});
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
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, [alive = this->alive, this, base64_state] {
                if (alive->load(std::memory_order_acquire)) set_plugin_state(base64_state);
            })) {
            push_event(Event{EVENT_ERROR, 1, "failed to post set_plugin_state"});
        }
        return;
    }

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
        // Decode straight into a pre-sized block — no UTF-16 intermediate
        // String and no streaming append. The strict decoder guarantees
        // written == decoded_size == state.getSize() (canonical form and the
        // decoded size were already validated above).
        state.setSize(decoded_size);
        std::size_t written = 0;
        if (!base64_decode_utf8(base64_state, state.getData(),
                                state.getSize(), written)) {
            reject("Invalid base64 plugin state");
            return;
        }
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
            restore_unpublished_plugin_state(replacement, state);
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

void AudioEngine::Impl::reload_plugin(const juce::String& node_id,
                                      bool run_inline_for_test) {
    const auto run = [alive = this->alive, this, node_id] {
        if (!alive->load(std::memory_order_acquire)) return;

        const auto fail = [this, node_id](const juce::String& detail) {
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                if (active_graph) {
                    const auto found = active_graph->node_index.find(node_id.toStdString());
                    if (found != active_graph->node_index.end()) {
                        active_graph->nodes[found->second].failed.store(
                            true, std::memory_order_release);
                    }
                }
            }
            push_event(Event{EVENT_ERROR, 34,
                "\"" + node_id.toStdString() +
                "\" could not reload at the current audio format; the slot is bypassed. " +
                detail.toStdString() + " (V34)"});
        };

        PluginHandle expected;
        juce::String path;
        int inputs = 0;
        int outputs = 0;
        std::size_t node_index = 0;
        bool has_midi_routes = false;
        bool previously_failed = false;
        juce::String lookup_error;
        struct Unpark {
            Impl& impl;
            ~Unpark() {
                std::lock_guard<std::mutex> lock(impl.plugin_mutex);
                impl.parked_plugin_node.clear();
            }
        } unpark{*this};
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (!active_graph) {
                lookup_error = "No graph is active.";
            } else {
                const auto found = active_graph->node_index.find(node_id.toStdString());
                if (found == active_graph->node_index.end() ||
                    active_graph->nodes[found->second].kind != NodeKind::Plugin) {
                    lookup_error = "The plugin node was not found.";
                } else {
                    node_index = found->second;
                    expected = active_graph->plugin_handles[node_index];
                    path = active_graph->nodes[node_index].path;
                    inputs = active_graph->nodes[node_index].num_inputs;
                    outputs = active_graph->nodes[node_index].num_outputs;
                    has_midi_routes =
                        node_index < active_graph->incoming_midi_routes.size() &&
                        !active_graph->incoming_midi_routes[node_index].empty();
                    // Before the slot is marked below, its own flags still say
                    // whether the callback renders it and whether it has faulted.
                    auto& node = active_graph->nodes[node_index];
                    engine_detail::deliver_queued_parameters(
                        audio_callback,
                        audio_callback_registered.load(std::memory_order_acquire),
                        {&node, 1});
                    previously_failed =
                        node.failed.exchange(true, std::memory_order_acq_rel);
                    if (!previously_failed) parked_plugin_node = node_id;
                }
            }
        }
        if (lookup_error.isNotEmpty()) {
            fail(lookup_error);
            return;
        }
        if (!expected || !expected->instance) {
            fail("The plugin instance is unavailable.");
            return;
        }

        // The target node is already atomically bypassed. Wait only for a
        // callback that could still hold its old pointer; every other graph
        // path remains live throughout the reload.
        const auto in_flight = audio_callback.callback_count();
        const auto deadline = juce::Time::getMillisecondCounterHiRes() + 250.0;
        while (audio_callback.completed_callback_count() < in_flight &&
               juce::Time::getMillisecondCounterHiRes() < deadline) {
            juce::Thread::sleep(1);
        }
        if (audio_callback.completed_callback_count() < in_flight) {
            fail("The audio callback did not quiesce.");
            return;
        }

        try {
            expected->instance->reset();
        } catch (...) {
            fail("MIDI panic/reset failed before reload.");
            return;
        }

        try {
            close_plugin_editor(node_id, false, expected);
        } catch (...) {
        }

        juce::MemoryBlock state;
        try {
            expected->instance->getStateInformation(state);
        } catch (...) {
            fail("State capture failed.");
            return;
        }
        const double sample_rate = audio_callback.sample_rate() > 0.0
                                       ? audio_callback.sample_rate() : 48000.0;
        const int block_size = audio_callback.buffer_size() > 0
                                   ? audio_callback.buffer_size() : 512;
        juce::String create_error;
        PluginHandle replacement;
        try {
            replacement = create_plugin_instance(
                path, inputs, outputs, sample_rate, block_size, create_error);
            if (!replacement || !replacement->instance) {
                fail(create_error.isNotEmpty() ? create_error
                                               : "Replacement creation failed.");
                return;
            }
            restore_unpublished_plugin_state(replacement, state);
        } catch (...) {
            fail("Replacement creation or same-rate state restore failed.");
            return;
        }
        if (has_midi_routes && !replacement->accepts_midi) {
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                if (active_graph && node_index < active_graph->nodes.size() &&
                    active_graph->plugin_handles[node_index] == expected) {
                    active_graph->nodes[node_index].failed.store(
                        previously_failed, std::memory_order_release);
                }
            }
            push_event(Event{
                EVENT_ERROR, 3,
                "[MIDI-03] Reloaded plugin does not accept MIDI input: " +
                    node_id.toStdString()});
            return;
        }

        PluginHandle retired;
        bool committed = false;
        {
            std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (!active_graph || node_index >= active_graph->nodes.size() ||
                active_graph->nodes[node_index].id != node_id ||
                active_graph->plugin_handles[node_index] != expected) {
                committed = false;
            } else {
                retired = std::move(active_graph->plugin_handles[node_index]);
                active_graph->plugin_handles[node_index] = replacement;
                active_graph->nodes[node_index].plugin = replacement->instance.get();
                active_graph->nodes[node_index].voice_routing = replacement->voice_routing.get();
                active_graph->nodes[node_index].accepts_midi =
                    replacement->accepts_midi;
                active_graph->nodes[node_index].produces_midi =
                    replacement->produces_midi;
                active_graph->nodes[node_index].is_midi_effect =
                    replacement->is_midi_effect;
                active_graph->nodes[node_index].supports_mpe =
                    replacement->supports_mpe;
                active_graph->nodes[node_index].failed.store(false, std::memory_order_release);
                plugin_cache[node_id.toStdString()] = PluginCacheEntry{replacement};
                param_poll_generation.fetch_add(1, std::memory_order_acq_rel);
                latency_dirty.store(true, std::memory_order_release);
                committed = true;
            }
        }
        if (!committed) {
            fail("The graph changed before reload completed.");
            return;
        }
        retired.reset(); // message thread: safe after callback quiescence
        push_event(Event{EVENT_ACK, 0,
                         "plugin reloaded: " + node_id.toStdString()});
        // The replacement owns a fresh, not-ready catalog. Invalidate the old
        // identity; the frontend's correlated base request starts discovery.
        refresh_plugin_params_after_replacement(node_id, expected);
    };

    if (run_inline_for_test) {
        run();
        return;
    }

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, run)) {
            push_event(Event{EVENT_ERROR, 34,
                             "Failed to schedule Reload Plugin. (V34)"});
        }
    } else if (mm != nullptr) {
        run();
    } else {
        push_event(Event{EVENT_ERROR, 34,
                         "Message manager unavailable for Reload Plugin. (V34)"});
    }
}

}  // namespace patchtray
