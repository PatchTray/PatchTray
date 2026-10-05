#pragma once

#include "Diagnostics.h"

#include <chrono>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <utility>

#include <juce_events/juce_events.h>
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

namespace patchtray {

// One budget for graph construction and controller discovery. Unlike a chain
// of callAsync/PostMessage callbacks, WM_TIMER lets Windows service input and
// paint first. Cheap continuations share a batch; a slow vendor call ends it.
class MessageThreadWorkQueue final
    : public std::enable_shared_from_this<MessageThreadWorkQueue> {
public:
    MessageThreadWorkQueue() {
        jassert(juce::MessageManager::getInstance()->isThisTheMessageThread());
        static const auto window_class = [] {
            WNDCLASSW value{};
            value.lpfnWndProc = window_proc;
            value.hInstance = GetModuleHandleW(nullptr);
            value.lpszClassName = L"PatchTrayPluginWorkQueue";
            return RegisterClassW(&value);
        }();
        if (window_class != 0) {
            window_ = CreateWindowExW(
                0, L"PatchTrayPluginWorkQueue", L"", 0, 0, 0, 0, 0,
                HWND_MESSAGE, nullptr, GetModuleHandleW(nullptr), this);
        }
        if (!window_) throw std::runtime_error("Cannot create plugin work queue");
    }

    ~MessageThreadWorkQueue() { shutdown(); }

    // Any non-audio thread. Only the first admission posts a wake-up message.
    bool post(std::function<void()> work) {
        std::lock_guard<std::mutex> lock(mutex_);
        if (stopped_) return false;
        pending_.push_back(std::move(work));
        if (!scheduled_) {
            if (!PostMessageW(window_, kWake, 0, 0)) {
                pending_.pop_back();
                return false;
            }
            scheduled_ = true;
        }
        return true;
    }

    // Engine shutdown owns this call on the message thread, after workers join.
    // Release queued plugin owners here even if no further messages are pumped.
    void shutdown() noexcept {
        std::deque<std::function<void()>> abandoned;
        HWND window = nullptr;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            if (stopped_) return;
            stopped_ = true;
            abandoned.swap(pending_);
            window = std::exchange(window_, nullptr);
        }
        jassert(GetWindowThreadProcessId(window, nullptr) == GetCurrentThreadId());
        KillTimer(window, kTimer);
        DestroyWindow(window);
    }

private:
    static constexpr UINT kWake = WM_APP + 1;
    static constexpr UINT_PTR kTimer = 1;
    static constexpr auto kBudget = std::chrono::milliseconds(4);
    static constexpr std::size_t kMaxBatch = 64;

    static LRESULT CALLBACK window_proc(HWND window, UINT message,
                                         WPARAM wparam, LPARAM lparam) noexcept {
        if (message == WM_NCCREATE) {
            const auto* create = reinterpret_cast<CREATESTRUCTW*>(lparam);
            SetWindowLongPtrW(window, GWLP_USERDATA,
                             reinterpret_cast<LONG_PTR>(create->lpCreateParams));
        }
        auto* queue = reinterpret_cast<MessageThreadWorkQueue*>(
            GetWindowLongPtrW(window, GWLP_USERDATA));
        if (queue && (message == kWake || (message == WM_TIMER && wparam == kTimer))) {
            // A vendor call may run a modal loop and trigger engine shutdown.
            const auto keep_alive = queue->shared_from_this();
            if (message == kWake) queue->arm();
            else queue->run_batch();
            return 0;
        }
        return DefWindowProcW(window, message, wparam, lparam);
    }

    void arm() noexcept {
        if (stopped_) return;
        if (!SetTimer(window_, kTimer, USER_TIMER_MINIMUM, nullptr)) {
            // Resource exhaustion must not strand an accepted apply/discovery.
            engine_detail::dbg_log("plugin work timer unavailable; draining inline");
            run_batch(false);
        }
    }

    void run_batch(bool paced = true) noexcept {
        KillTimer(window_, kTimer);
        const auto deadline = std::chrono::steady_clock::now() + kBudget;
        std::size_t count = 0;
        for (;;) {
            std::function<void()> work;
            {
                std::lock_guard<std::mutex> lock(mutex_);
                if (stopped_) return;
                if (pending_.empty()) {
                    scheduled_ = false;
                    return;
                }
                work = std::move(pending_.front());
                pending_.pop_front();
            }
            try { work(); }
            catch (const std::exception& error) { engine_detail::dbg_log(error.what()); }
            catch (...) { engine_detail::dbg_log("plugin work callback threw"); }
            // Count terminal owner destruction in this batch's budget too.
            work = {};
            if (paced && (++count >= kMaxBatch ||
                          std::chrono::steady_clock::now() >= deadline)) break;
        }
        arm();
    }

    HWND window_{};
    std::mutex mutex_;
    std::deque<std::function<void()>> pending_;
    bool scheduled_{};
    bool stopped_{};
};

}  // namespace patchtray
