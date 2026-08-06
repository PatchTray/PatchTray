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

namespace {

std::string editor_resize_json(const std::string& key, double width, double height) {
    juce::var root(new juce::DynamicObject());
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", juce::String(key));
    object->setProperty("width", width);
    object->setProperty("height", height);
    return json_to_string(root);
}

}  // namespace

void AudioEngine::Impl::open_plugin_editor(const juce::String& payload) {
    const auto parsed = juce::JSON::parse(payload);
    const auto node_id = json_string(parsed, "node_id");
    const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
    const auto parent_text = json_string(parsed, "parent_hwnd", "0").toStdString();
    const auto parent_hwnd = static_cast<std::size_t>(std::stoull(parent_text.empty() ? "0" : parent_text));
    // Spike: the Tauri editor window hosts a React title-bar strip at the top;
    // the JUCE child is reparented into the bare native region below it.
    // strip_height is logical (CSS) px; scale is the window's DPI factor.
    const auto strip_height_text = json_string(parsed, "strip_height", "50").toStdString();
    const auto scale_text = json_string(parsed, "scale", "1.0").toStdString();
    const int strip_h = std::stoi(strip_height_text.empty() ? "50" : strip_height_text);
    const double scale = std::stod(scale_text.empty() ? "1.0" : scale_text);
    const int strip_height_physical = static_cast<int>(std::round(strip_h * scale));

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
                parent_hwnd, strip_height_physical, strip_h, scale] {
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

        // Erase before emplacing. EditorEntry destruction tears down the
        // window first and only then releases its processor handle.
        if (const auto existing = editor_windows.find(key); existing != editor_windows.end()) {
            if (existing->second.plugin) {
                existing->second.plugin->editor_open.store(false, std::memory_order_release);
            }
            editor_windows.erase(existing);
        }

        auto* editor = plugin->createEditorIfNeeded();
        if (editor == nullptr) {
            expected->editor_open.store(false, std::memory_order_release);
            push_event(Event{EVENT_WINDOW, 1, "failed to create plugin editor"});
            return;
        }

        auto window = std::make_unique<PluginEditorChildWindow>(
            editor, parent_hwnd, strip_height_physical,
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
            },
            [alive, this, key, expected, scale, strip_h](int w, int h) {
                // Plugin-driven resize: the VST3 editor changed its own size
                // (e.g. Kilohearts expanding a preset panel). setContentOwned
                // auto-resized the DocumentWindow to fit. Emit the new desired
                // window size (editor + strip) in LOGICAL px so the event pump
                // can grow the Tauri window.
                if (!alive->load(std::memory_order_acquire)) return;
                if (w <= 0 || h <= 0) return;
                const auto it = editor_windows.find(key);
                if (it == editor_windows.end() || it->second.plugin != expected) return;
                const double logical_w = static_cast<double>(w) / scale;
                const double logical_h = (static_cast<double>(h) / scale)
                                         + static_cast<double>(strip_h);
                try {
                    push_event(Event{EVENT_EDITOR_RESIZE, 0,
                                     editor_resize_json(key, logical_w, logical_h)});
                } catch (const std::exception& error) {
                    dbg_log((std::string("plugin editor resize serialization failed: ")
                             + error.what()).c_str());
                } catch (...) {
                    dbg_log("plugin editor resize serialization failed");
                }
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

        // Two-phase sizing: the plugin owns its editor's pixel size (which
        // Rust cannot know before the editor exists). Measure it now and ask
        // Rust to shrink the Tauri window to fit (editor + strip). Emit in
        // LOGICAL px so Rust can use set_size(LogicalSize); the editor size
        // is physical device px, so divide by the DPI scale.
        const int ed_w = editor->getWidth();
        const int ed_h = editor->getHeight();
        if (ed_w > 0 && ed_h > 0) {
            const double logical_w = static_cast<double>(ed_w) / scale;
            const double logical_h = (static_cast<double>(ed_h) / scale)
                                     + static_cast<double>(strip_h);
            push_event(Event{EVENT_EDITOR_RESIZE, 0,
                             editor_resize_json(key, logical_w, logical_h)});
        }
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
        // Fire-and-forget: the control thread does NOT block waiting for the
        // message thread. The event pump closes the Tauri editor window only
        // after C++ confirms the child is detached (EVENT_WINDOW code=2), so
        // there is no need for the control thread to wait. Blocking here
        // (the old blocking dispatch and two-second wait) stalled the control
        // thread when the message thread was busy, causing the two-click Hide
        // bug: the first click's close command blocked the queue, and the
        // second click was needed to actually complete the close.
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

void AudioEngine::Impl::resize_editor(const juce::String& payload) {
    const auto parsed = juce::JSON::parse(payload);
    const auto node_id = json_string(parsed, "node_id");
    if (node_id.isEmpty()) {
        return;
    }
    const auto w_text = json_string(parsed, "width", "0").toStdString();
    const auto h_text = json_string(parsed, "height", "0").toStdString();
    const auto strip_text = json_string(parsed, "strip_height", "50").toStdString();
    const auto scale_text = json_string(parsed, "scale", "1.0").toStdString();
    const double logical_w = std::stod(w_text.empty() ? "0" : w_text);
    const double logical_h = std::stod(h_text.empty() ? "0" : h_text);
    const double strip_h = std::stod(strip_text.empty() ? "50" : strip_text);
    const double scale = std::stod(scale_text.empty() ? "1.0" : scale_text);
    const int w_phys = static_cast<int>(std::round(logical_w * scale));
    const int h_phys = static_cast<int>(std::round(logical_h * scale));
    const int strip_phys = static_cast<int>(std::round(strip_h * scale));

    const auto key = node_id.toStdString();
    auto run = [alive = this->alive, this, key, w_phys, h_phys, strip_phys] {
        if (!alive->load(std::memory_order_acquire)) return;
        auto it = editor_windows.find(key);
        if (it != editor_windows.end() && it->second.window != nullptr) {
            it->second.window->resize_to(w_phys, h_phys, strip_phys);
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        if (!safe_call_async(mm, run)) {
            push_event(Event{EVENT_WINDOW, 1,
                "failed to post plugin editor resize for node " + key});
        }
    } else if (mm != nullptr) {
        run();
    }
}

}  // namespace patchtray
