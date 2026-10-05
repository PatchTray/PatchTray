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

void AudioEngine::Impl::open_plugin_editor(const juce::String& payload) {
    const auto parsed = juce::JSON::parse(payload);
    const auto node_id = json_string(parsed, "node_id");
    const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
    const auto title = json_string(parsed, "plugin_name", "PatchTray Plugin Editor");

    PluginHandle expected;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        if (node_id.isEmpty()) {
            expected = active_plugin;
        } else if (const auto it = plugin_cache.find(key); it != plugin_cache.end()) {
            expected = it->second.plugin;
        }
    }
    if (!expected || !expected->instance) {
        push_event(Event{EVENT_WINDOW, 1, "no plugin loaded for node " + node_id.toStdString()});
        return;
    }

    auto run = [alive = this->alive, this, node_id, key, expected,
                title] {
        if (!alive->load(std::memory_order_acquire)) return;

        // A delayed open must never attach an editor to a processor which has
        // since been replaced under the same node ID.
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            PluginHandle current;
            if (node_id.isEmpty()) {
                current = active_plugin;
            } else if (const auto it = plugin_cache.find(key); it != plugin_cache.end()) {
                current = it->second.plugin;
            }
            if (current != expected) {
                return;
            }
        }

        auto* plugin = expected->instance.get();
        if (plugin == nullptr) {
            push_event(Event{EVENT_WINDOW, 1, "no plugin loaded for node " + node_id.toStdString()});
            return;
        }
        if (!plugin->hasEditor()) {
            push_event(Event{EVENT_WINDOW, 1, "plugin does not provide an editor"});
            return;
        }

        if (const auto existing = editor_windows.find(key); existing != editor_windows.end()) {
            if (existing->second.plugin == expected) {
                existing->second.window->setMinimised(false);
                existing->second.window->setVisible(true);
                existing->second.window->toFront(true);
                return;
            }
            existing->second.plugin->editor_open.store(false, std::memory_order_release);
            editor_windows.erase(existing);
        }

        auto* editor = plugin->createEditorIfNeeded();
        if (editor == nullptr) {
            expected->editor_open.store(false, std::memory_order_release);
            push_event(Event{EVENT_WINDOW, 1, "failed to create plugin editor"});
            return;
        }

        auto window = std::make_unique<PluginEditorWindow>(
            editor, title,
            [alive, this, key, expected] {
                if (!alive->load(std::memory_order_acquire)) return;
                const auto it = editor_windows.find(key);
                if (it == editor_windows.end() || it->second.plugin != expected) {
                    return;
                }
                expected->editor_open.store(false, std::memory_order_release);
                editor_windows.erase(it);
                // code=2 => closed (disambiguated from code=0 opened / code=1 error).
                push_event(Event{EVENT_WINDOW, 2, "plugin editor closed:" + key});
            });

        const bool did_insert = editor_windows.emplace(
            key, EditorEntry{expected, std::move(window)}).second;
        if (!did_insert) {
            expected->editor_open.store(false, std::memory_order_release);
            return;
        }
        expected->editor_open.store(true, std::memory_order_release);

        // code=0 => opened.
        push_event(Event{EVENT_WINDOW, 0, "plugin editor opened:" + key});

    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        dbg_log("open_plugin_editor: MessageManager is unavailable; skipping open");
        push_event(Event{EVENT_WINDOW, 1,
            "message manager unavailable for plugin editor node " + key});
    } else if (!mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, run)) {
            push_event(Event{EVENT_WINDOW, 1,
                "failed to post plugin editor open for node " + key});
        }
    } else {
        run();
    }
}

void AudioEngine::Impl::close_plugin_editor(const juce::String& node_id, bool emit,
                                            PluginHandle expected) {
    const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
    if (!expected) {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        if (node_id.isEmpty()) {
            expected = active_plugin;
        } else if (const auto it = plugin_cache.find(key); it != plugin_cache.end()) {
            expected = it->second.plugin;
        }
    }

    auto close_now = [alive = this->alive, this, key, emit, expected] {
        if (!alive->load(std::memory_order_acquire)) return;
        if (!expected) return;

        const auto it = editor_windows.find(key);
        if (it == editor_windows.end() || it->second.plugin != expected) {
            return;
        }
        expected->editor_open.store(false, std::memory_order_release);
        editor_windows.erase(it);
        if (emit) {
            // code=2 => closed (disambiguated from code=0 opened / code=1 error).
            push_event(Event{EVENT_WINDOW, 2, "plugin editor closed:" + key});
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        // Retain the EditorEntry (and therefore the processor) rather than
        // destroying a native editor on an arbitrary control thread — but stop
        // retaining it FOREVER: remember the close and retry it from the
        // 33 ms control tick once the message pump recovers.
        dbg_log("close_plugin_editor: MessageManager is unavailable; "
                "queuing editor close for retry");
        enqueue_pending_editor_close(key, expected);
    } else if (!mm->isThisTheMessageThread()) {
        // Closing remains asynchronous even while another plugin stalls JUCE.
        if (!safe_call_async(mm, std::move(close_now))) {
            dbg_log(("close_plugin_editor: failed to post close for " + key).c_str());
            // Frontend contract unchanged: the EVENT_ERROR below is emitted
            // exactly as before. In addition, remember the close so a later
            // control tick can retry once the pump recovers instead of
            // retaining the editor forever.
            push_event(Event{EVENT_ERROR, 1,
                             "failed to post plugin editor close:" + key});
            enqueue_pending_editor_close(key, expected);
        }
    } else {
        // Already on the message thread.
        close_now();
    }
}

void AudioEngine::Impl::enqueue_pending_editor_close(
    const std::string& key, const PluginHandle& plugin) noexcept {
    if (!plugin) {
        // close_now() would no-op for a null handle anyway; nothing to retry.
        return;
    }
    if (pending_editor_closes.size() >= 32) {
        dbg_log(("close_plugin_editor: pending close queue full; "
                 "giving up on " + key).c_str());
        return;
    }
    for (const auto& pending : pending_editor_closes) {
        if (pending.key == key && pending.plugin == plugin) {
            return;  // already queued
        }
    }
    try {
        pending_editor_closes.push_back(PendingEditorClose{key, plugin, 0});
    } catch (...) {
        dbg_log("close_plugin_editor: failed to queue pending editor close "
                "(allocation)");
    }
}

void AudioEngine::Impl::retry_pending_editor_closes() {
    if (pending_editor_closes.empty()) {
        return;  // cheap early-out; the common case on every control tick
    }
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    for (std::size_t i = 0; i < pending_editor_closes.size();) {
        auto& pending = pending_editor_closes[i];
        const std::string key = pending.key;
        const PluginHandle expected = pending.plugin;

        // An editor that was closed (or replaced) meanwhile needs no retry.
        // expected->editor_open is the race-free proxy for "the editor_windows
        // entry is gone or holds a different plugin": both close paths set it
        // false before erasing the entry, and the open path sets it false on
        // the replaced plugin. editor_windows itself is only ever mutated on
        // the message thread, so the control thread must not traverse it.
        if (!expected ||
            !expected->editor_open.load(std::memory_order_acquire)) {
            pending_editor_closes.erase(
                pending_editor_closes.begin() + static_cast<std::ptrdiff_t>(i));
            continue;
        }
        if (pending.failed_attempts >= 30) {
            dbg_log(("close_plugin_editor: giving up after 30 failed retries "
                     "for " + key).c_str());
            pending_editor_closes.erase(
                pending_editor_closes.begin() + static_cast<std::ptrdiff_t>(i));
            continue;
        }
        if (mm == nullptr) {
            // Message pump still down; count the failed tick and retry later.
            ++pending.failed_attempts;
            ++i;
            continue;
        }
        if (mm->isThisTheMessageThread()) {
            // Never reached from the control tick, but mirror
            // close_plugin_editor's inline branch (no events) for safety.
            const auto it = editor_windows.find(key);
            if (it != editor_windows.end() && it->second.plugin == expected) {
                expected->editor_open.store(false, std::memory_order_release);
                editor_windows.erase(it);
            }
            pending_editor_closes.erase(
                pending_editor_closes.begin() + static_cast<std::ptrdiff_t>(i));
            continue;
        }
        // Same MessageManager path as close_plugin_editor's non-retaining
        // branches, WITHOUT re-enqueueing on failure and WITHOUT emitting
        // events. The lambda keeps the idempotent entry/plugin check, so a
        // stale post is a no-op; the EditorEntry is only ever destroyed on
        // the message thread.
        auto close_lambda = [alive = this->alive, this, key, expected] {
            if (!alive->load(std::memory_order_acquire)) return;
            if (!expected) return;
            const auto it = editor_windows.find(key);
            if (it == editor_windows.end() || it->second.plugin != expected) {
                return;
            }
            expected->editor_open.store(false, std::memory_order_release);
            editor_windows.erase(it);
        };
        if (safe_call_async(mm, std::move(close_lambda))) {
            // Handed off to the message thread; the request is done.
            pending_editor_closes.erase(
                pending_editor_closes.begin() + static_cast<std::ptrdiff_t>(i));
        } else {
            ++pending.failed_attempts;
            ++i;
        }
    }
}

void AudioEngine::Impl::close_editors_for_nodes(std::vector<EditorCloseRequest> requests) {
    if (requests.empty()) {
        return;
    }

    auto close_now = [alive = this->alive, this, requests = std::move(requests)] {
        if (!alive->load(std::memory_order_acquire)) return;
        for (const auto& request : requests) {
            if (!request.plugin) continue;
            const auto it = editor_windows.find(request.key);
            if (it == editor_windows.end() || it->second.plugin != request.plugin) {
                continue;
            }
            request.plugin->editor_open.store(false, std::memory_order_release);
            editor_windows.erase(it);
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        dbg_log("close_editors_for_nodes: MessageManager is unavailable; retaining editors");
    } else if (!mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, std::move(close_now))) {
            dbg_log("close_editors_for_nodes: failed to post editor cleanup");
            push_event(Event{EVENT_ERROR, 1,
                             "failed to post graph editor cleanup"});
        }
    } else {
        // Already on the message thread.
        close_now();
    }
}

}  // namespace patchtray
