#pragma once

#include "Diagnostics.h"

#include <atomic>
#include <exception>
#include <memory>
#include <utility>
#include <vector>

#include "GraphTypes.h"

#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray::engine_detail {

// --- Exception-safe callAsync wrapper --------------------------------------
// Every callAsync lambda executes on the JUCE message thread, which IS the
// Tauri main thread (Thread 0). A C++ exception unwinding from a lambda
// propagates: callAsync -> JUCE MessageManager::deliverMessage -> Windows
// DispatchMessage -> Tauri Rust event loop -> "Rust cannot catch foreign
// exceptions" -> abort (0xc0000409). The bridge.cpp FFI try/catch guards do
// NOT cover this path. This helper ensures no callAsync throw reaches Rust.
//
// For fire-and-forget posts: safe_call_async(mm, callable).
// For blocking posts (with done-event + completed flag): the caller still
// builds the done/completed shared_ptrs, but passes a callable that does the
// work; the helper wraps it in try/catch AND guarantees the done-event is
// signaled even on throw (so the control thread's wait(2000) never stalls).
//
// Under /EHsc, catch(...) catches C++ exceptions but NOT SEH access
// violations. The ASIO initialise path is separately guarded by seh_initialise
// (__try/__except). This helper covers the remaining C++ throw surface
// (JUCE String/JSON, createDevice probe, bad_alloc, VST3 view teardown, etc).

template <typename F>
bool safe_call_async(juce::MessageManager* mm, F&& f) {
    if (mm == nullptr) return false;
    return mm->callAsync([f = std::forward<F>(f)]() mutable {
        try {
            f();
        } catch (const std::exception& e) {
            dbg_logf("callAsync lambda threw: %s", e.what());
        } catch (...) {
            dbg_log("callAsync lambda threw unknown exception");
        }
    });
}

// Blocking variant: guarantees `done` is signaled and `completed` is set even
// if the body throws, so the control thread's wait(2000) never stalls.
template <typename F>
bool safe_call_async_blocking(juce::MessageManager* mm, F&& f,
                              std::shared_ptr<juce::WaitableEvent> done,
                              std::shared_ptr<std::atomic<bool>> completed) {
    if (mm == nullptr) return false;
    return mm->callAsync([f = std::forward<F>(f), done, completed]() mutable {
        try {
            f();
        } catch (const std::exception& e) {
            dbg_logf("callAsync (blocking) lambda threw: %s", e.what());
        } catch (...) {
            dbg_log("callAsync (blocking) lambda threw unknown exception");
        }
        completed->store(true, std::memory_order_release);
        done->signal();
    });
}

struct PluginDisposalBag {
    std::vector<std::unique_ptr<GraphSnapshot>> graphs;
    std::vector<PluginHandle> handles;

    void destroy_contents() noexcept {
        dbg_logf("PluginDisposalBag: destroying %zu graph(s) + %zu handle(s) on %s",
                 graphs.size(), handles.size(), dbg_thread_tag());
        graphs.clear();
        handles.clear();
    }
};

// Posts terminal ownership to the JUCE message thread. Fire-and-forget: the
// control thread NEVER blocks on the message thread (no new deadlock risk).
// Fallbacks (never a leak, never a new crash): mm == nullptr or already on the
// message thread -> bag destroys inline at scope exit; allocation/post failure
// -> unmoved bag destroys on this thread; posted but never delivered (pump
// stopped) -> JUCE destroys the queued message on the message thread during
// platform shutdown.
inline bool dispose_plugins_on_message_thread(PluginDisposalBag&& bag) noexcept {
    if (bag.graphs.empty() && bag.handles.empty()) {
        return true;
    }
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr || mm->isThisTheMessageThread()) {
        return true;
    }
    try {
        auto holder = std::make_shared<PluginDisposalBag>(std::move(bag));
        return safe_call_async(mm, [holder]() mutable { holder->destroy_contents(); });
    } catch (...) {
        return false;
    }
}

}  // namespace patchtray::engine_detail
