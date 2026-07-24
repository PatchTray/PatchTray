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
using engine_detail::safe_call_async_blocking;

void AudioEngine::Impl::open_plugin_editor(const juce::String& payload) {
    const auto parsed = juce::JSON::parse(payload);
    const auto node_id = json_string(parsed, "node_id");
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
    auto run = [alive = this->alive, this, node_id, parent_hwnd, strip_height_physical, strip_h, scale] {
        if (!*alive) return;
        std::lock_guard<std::mutex> lock(plugin_mutex);
        auto it = plugin_cache.find(node_id.toStdString());
        auto* plugin = it != plugin_cache.end() ? it->second.instance.get() : active_plugin.get();
        if (plugin == nullptr) {
            push_event(Event{EVENT_WINDOW, 1, "no plugin loaded for node " + node_id.toStdString()});
            return;
        }
        if (!plugin->hasEditor()) {
            push_event(Event{EVENT_WINDOW, 1, "plugin does not provide an editor"});
            return;
        }
        const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
        editor_windows.erase(key);
        auto* editor = plugin->createEditorIfNeeded();
        if (editor == nullptr) {
            push_event(Event{EVENT_WINDOW, 1, "failed to create plugin editor"});
            return;
        }
        editor_windows[key] = std::make_unique<PluginEditorChildWindow>(
            editor, parent_hwnd, strip_height_physical,
            [alive, this, key] {
                if (!*alive) return;
                editor_windows.erase(key);
                // code=2 => closed (disambiguated from code=0 opened / code=1 error).
                push_event(Event{EVENT_WINDOW, 2, "plugin editor closed:" + key});
            },
            [alive, this, key, scale, strip_h](int w, int h) {
                // Plugin-driven resize: the VST3 editor changed its own size
                // (e.g. Kilohearts expanding a preset panel). setContentOwned
                // auto-resized the DocumentWindow to fit. Emit the new desired
                // window size (editor + strip) in LOGICAL px so the event pump
                // can grow the Tauri window.
                if (!*alive) return;
                if (w <= 0 || h <= 0) return;
                const double logical_w = static_cast<double>(w) / scale;
                const double logical_h = (static_cast<double>(h) / scale)
                                         + static_cast<double>(strip_h);
                push_event(Event{EVENT_EDITOR_RESIZE, 0,
                    "{\"node_id\":\"" + json_escape(key)
                    + "\",\"width\":" + juce::String(logical_w, 1).toStdString()
                    + ",\"height\":" + juce::String(logical_h, 1).toStdString() + "}"});
            });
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
                "{\"node_id\":\"" + json_escape(key)
                + "\",\"width\":" + juce::String(logical_w, 1).toStdString()
                + ",\"height\":" + juce::String(logical_h, 1).toStdString() + "}"});
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        safe_call_async(mm, run);
    } else {
        if (mm != nullptr) {
            run();
        } else {
            dbg_log("open_plugin_editor: WARNING MessageManager is null, skipping open_plugin_editor.");
        }
    }
}

void AudioEngine::Impl::close_plugin_editor(const juce::String& node_id, bool emit) {
    auto close_now = [this, node_id, emit] {
        const auto key = node_id.isNotEmpty() ? node_id.toStdString() : std::string("active");
        if (node_id.isEmpty()) {
            editor_windows.clear();
        } else {
            editor_windows.erase(key);
        }
        if (emit) {
            // code=2 => closed (disambiguated from code=0 opened / code=1 error).
            push_event(Event{EVENT_WINDOW, 2, "plugin editor closed:" + key});
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        // Fire-and-forget: the control thread does NOT block waiting for the
        // message thread. The event pump closes the Tauri editor window only
        // after C++ confirms the child is detached (EVENT_WINDOW code=2), so
        // there is no need for the control thread to wait. Blocking here
        // (the old safe_call_async_blocking + wait(2000)) stalled the control
        // thread when the message thread was busy, causing the two-click Hide
        // bug: the first click's close command blocked the queue, and the
        // second click was needed to actually complete the close.
        safe_call_async(mm, [alive = this->alive, close_now] {
            if (!*alive) return;
            close_now();
        });
    } else {
        // Already on the message thread, or no message manager.
        close_now();
    }
}

void AudioEngine::Impl::close_editors_for_nodes(const std::vector<std::string>& node_ids) {
    if (node_ids.empty()) {
        return;
    }
    auto close_now = [this, node_ids] {
        for (const auto& id : node_ids) {
            editor_windows.erase(id);
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        auto done = std::make_shared<juce::WaitableEvent>();
        auto completed = std::make_shared<std::atomic<bool>>(false);
        safe_call_async_blocking(mm, [alive = this->alive, close_now] {
            if (!*alive) return;
            close_now();
        }, done, completed);
        const bool signaled = done->wait(2000);
        if (!signaled && !completed->load(std::memory_order_acquire)) {
            dbg_log("close_editors_for_nodes: WARNING wait(2000) TIMED OUT — callAsync never executed! The MSG thread may be blocked/dead. The lambda may execute later (dangling this).");
        } else if (!signaled) {
            dbg_log("close_editors_for_nodes: wait timed out but lambda reports completed (race)");
        }
    } else {
        // Already on the message thread, or no message manager.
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

    auto run = [alive = this->alive, this, key = node_id.toStdString(), w_phys, h_phys, strip_phys] {
        if (!*alive) return;
        auto it = editor_windows.find(key);
        if (it != editor_windows.end() && it->second != nullptr) {
            it->second->resize_to(w_phys, h_phys, strip_phys);
        }
    };

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        safe_call_async(mm, run);
    } else if (mm != nullptr) {
        run();
    }
}

}  // namespace patchtray
