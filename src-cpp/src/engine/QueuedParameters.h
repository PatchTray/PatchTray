#pragma once

#include "AudioEngineCallback.h"
#include "Diagnostics.h"
#include "GraphTypes.h"

#include <algorithm>
#include <chrono>
#include <span>
#include <string>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>

namespace patchtray::engine_detail {

// A VST3 receives parameter changes only when it is processed, and saves its
// state without the ones still queued. These helpers deliver them before a state
// capture. Message thread only.

inline constexpr std::chrono::milliseconds kParameterDeliveryTimeout{250};

// Waits for a callback that starts after this call to finish. It has given every
// plug-in it renders the changes queued before the call, and no older callback
// is still running.
inline bool wait_for_next_callback(
    const AudioEngineCallback& callback,
    std::chrono::steady_clock::time_point deadline) {
    const auto started = callback.callback_count();
    while (callback.completed_callback_count() <= started) {
        if (std::chrono::steady_clock::now() >= deadline) return false;
        juce::Thread::sleep(1);
    }
    return true;
}

// Call with plugin_mutex held, so that no graph, bypass or mute change can
// overlap it. `nodes` belong to the active graph.
//
// Nodes the callback renders get their changes from its next block. The ones it
// skips (bypassed, muted, or no live session) get one zero-length block here,
// which VST3 defines as a parameter flush. A plug-in the callback may enter is
// never processed here, even if the stream has stalled, and neither is one that
// has faulted. A fault here bypasses the node, as it does in the callback.
inline void deliver_queued_parameters(const AudioEngineCallback& callback,
                                      bool callback_registered,
                                      std::span<NodeState> nodes) {
    const auto can_process = [](const NodeState& node) {
        return node.plugin != nullptr &&
               !node.failed.load(std::memory_order_acquire) &&
               !node.plugin->isSuspended();
    };
    if (std::none_of(nodes.begin(), nodes.end(), can_process)) return;

    const auto deadline =
        std::chrono::steady_clock::now() + kParameterDeliveryTimeout;
    const bool live = callback_registered && callback.session_ready();
    if (!(live && wait_for_next_callback(callback, deadline)) &&
        !callback.wait_until_quiescent(
            std::chrono::duration_cast<std::chrono::milliseconds>(
                deadline - std::chrono::steady_clock::now()))) {
        dbg_log("audio callback is busy; queued parameter changes were not "
                "delivered before a state capture");
        return;
    }

    const auto skipped_by_callback = [](const NodeState& node) {
        return (node.bypass_active.load(std::memory_order_acquire) &&
                !node.bypass_pending.load(std::memory_order_acquire)) ||
               (node.mute_active.load(std::memory_order_acquire) &&
                !node.mute_pending.load(std::memory_order_acquire));
    };
    for (auto& node : nodes) {
        // Delayed Voice still processes bypassed blocks. When muted it receives a
        // callback-side reset request. Its controller already owns stopped edits.
        if (!can_process(node) || (live && (node.delayed_voice() || !skipped_by_callback(node)))) continue;
        try {
            juce::AudioBuffer<float> audio(
                std::max({1, node.plugin->getTotalNumInputChannels(),
                          node.plugin->getTotalNumOutputChannels()}),
                0);
            juce::MidiBuffer midi;
            node.plugin->processBlock(audio, midi);
        } catch (...) {
            node.failed.store(true, std::memory_order_release);
            dbg_log("plug-in threw while receiving queued parameter changes; "
                    "bypassing it: " + node.id.toStdString());
        }
    }
}

}  // namespace patchtray::engine_detail
