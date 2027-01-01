#include "AudioEngine.h"

#include "CrashHandler.h"
#include "JsonUtils.h"
#include "engine/AudioEngineImpl.h"
#include "engine/Diagnostics.h"
#include "engine/MessageThreadHelpers.h"
#if PATCHTRAY_SESSION_FIXTURE
#include "../tests/SessionFixtureDevice.h"
#endif

#include <algorithm>
#include <atomic>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <future>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <utility>

#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

// Windows COM headers for the H3 diagnostic probe (apartment model check).
// JUCE's ScopedJuceInitialiser_GUI calls OleInitialize; if Tauri/WebView2
// already initialized COM as MTA, OleInitialize returns RPC_E_CHANGED_MODE.
#if defined(_WIN32)
#include <objbase.h>
#include <ole2.h>
#endif

namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::dbg_logf;
using engine_detail::dbg_thread_tag;

namespace cmd_kind {
// PINNED WIRE CONTRACT: existing values must never move; new commands append.
constexpr std::uint32_t kNoop = 0;
constexpr std::uint32_t kPing = 1;
constexpr std::uint32_t kSetGain = 2;
constexpr std::uint32_t kEnumerateDevices = 3;
// 4 was the retired string-only open-device command.
constexpr std::uint32_t kCloseDevice = 5;
constexpr std::uint32_t kLoadPlugin = 8;
constexpr std::uint32_t kGetPluginState = 9;
constexpr std::uint32_t kSetPluginState = 10;
constexpr std::uint32_t kOpenPluginEditor = 11;
constexpr std::uint32_t kClosePluginEditor = 12;
// 13 was the retired standalone graph command.
constexpr std::uint32_t kResizeEditor = 14;
constexpr std::uint32_t kGetGraph = 15;
constexpr std::uint32_t kGetPluginParams = 16;
constexpr std::uint32_t kSetParam = 17;
constexpr std::uint32_t kProbeDevice = 18;
constexpr std::uint32_t kApplyAudioSession = 19;
constexpr std::uint32_t kReloadPlugin = 20;
constexpr std::uint32_t kSetVoiceMeeterEngineState = 21;
constexpr std::uint32_t kMidiPanic = 22;
constexpr std::uint32_t kApplyMidiControlBindings = 23;
constexpr std::uint32_t kStartMidiLearn = 24;
constexpr std::uint32_t kCancelMidiLearn = 25;
constexpr std::uint32_t kRetryMidiLearn = 26;
constexpr std::uint32_t kSetNodeRuntimeControl = 27;
constexpr std::uint32_t kSetHeadphoneMonitor = 28;  // JSON: HeadphoneMonitor.h
}  // namespace cmd_kind

namespace {

bool same_plugin_owner(const std::weak_ptr<HostedPlugin>& weak,
                       const PluginHandle& strong) noexcept {
    return !weak.owner_before(strong) && !strong.owner_before(weak);
}

double db_to_linear(double db) noexcept {
    return std::pow(10.0, db / 20.0);
}

bool is_replaceable_event(std::uint32_t kind) noexcept {
    return kind == EVENT_TELEMETRY || kind == EVENT_METER_UPDATE ||
           kind == EVENT_PARAMETER_CHANGED || kind == EVENT_IO_METERS ||
           kind == EVENT_MIDI_ACTIVITY || kind == EVENT_MIDI_CONTROL_STATE ||
           kind == EVENT_MIDI_LEARN_CANDIDATE ||
           kind == EVENT_MIDI_CONTROL_ACTIVITY;
}

#if !defined(NDEBUG)
std::uint64_t diagnostic_steady_micros() noexcept {
    return static_cast<std::uint64_t>(
        std::chrono::duration_cast<std::chrono::microseconds>(
            std::chrono::steady_clock::now().time_since_epoch())
            .count());
}

bool is_plugin_parameter_event(std::uint32_t kind) noexcept {
    return kind == EVENT_PLUGIN_PARAMS ||
           kind == EVENT_PLUGIN_PARAM_DISCOVERY ||
           kind == EVENT_PLUGIN_PARAM_METADATA;
}
#endif

bool add_dropped_event_count(Event& event, std::uint64_t count) {
    if (count == 0) {
        return false;
    }
    if (event.kind == EVENT_TELEMETRY) {
        auto parsed = juce::JSON::parse(juce::String::fromUTF8(
            event.message.data(), static_cast<int>(event.message.size())));
        if (auto* object = parsed.getDynamicObject()) {
            object->setProperty("dropped_events", static_cast<juce::int64>(count));
            event.message = json_to_string(parsed);
            return true;
        }
    } else if (event.kind == EVENT_STATUS) {
        event.message += " | dropped_events=" + std::to_string(count);
        return true;
    }
    return false;
}

double gain_db_from_json_property(const juce::var& value, const char* key) {
    if (!(value.isDouble() || value.isInt() || value.isInt64())) {
        throw std::runtime_error(std::string(key) + " must be a number");
    }

    const auto db = static_cast<double>(value);
    if (!std::isfinite(db)) {
        throw std::runtime_error(std::string(key) + " must be finite");
    }

    return db;
}

}  // namespace

AudioEngine::Impl::Impl(std::atomic<double>& input_gain_ref, std::atomic<double>& output_gain_ref)
    : input_gain(input_gain_ref),
      output_gain(output_gain_ref),
      audio_callback(telemetry_fifo, io_meter_fifo, input_gain, output_gain) {
#if PATCHTRAY_SESSION_FIXTURE
    install_session_fixture(device_manager);
#endif
    plugin_work_queue = std::make_shared<MessageThreadWorkQueue>();
    param_discovery_scheduler =
        std::make_shared<ParameterDiscoveryScheduler>(plugin_work_queue);
    param_metadata_worker = std::make_shared<ParameterMetadataWorker>();
    retired_graphs.reserve(safety_limits::kRetiredGraphs);
    plugin_format_manager.addFormat(std::make_unique<juce::VST3PluginFormat>());

    // Flush denormals on the message thread for plugin setup/state operations.
    // Windows floating-point mode is thread-local; the ASIO callback installs
    // its own ScopedNoDenormals guard around every processing block.
    juce::FloatVectorOperations::disableDenormalisedNumberSupport();

    // --- Diagnostic: COM apartment model probe (H3) -------------------
    // ScopedJuceInitialiser_GUI runs OleInitialize() on this thread. If
    // Tauri/WebView2 already initialized COM as COINIT_MULTITHREADED,
    // OleInitialize returns RPC_E_CHANGED_MODE and JUCE's message manager
    // is left in a partially-initialized state — callAsync may post
    // messages that never dispatch, and ASIO COM objects may have wrong
    // threading affinity. Probe the actual OleInitialize result here.
    // OleInitialize is reentrant (just bumps the init count if already
    // initialized in the same apartment), so calling it is safe.
    HRESULT ole_hr = OleInitialize(nullptr);
    if (ole_hr == RPC_E_CHANGED_MODE) {
        dbg_log("Impl ctor: OleInitialize returned RPC_E_CHANGED_MODE — "
                "COM apartment conflict! Tauri initialized COM as MTA but "
                "JUCE needs STA. This likely breaks ASIO callback dispatch. (H3)");
    } else if (SUCCEEDED(ole_hr)) {
        // We successfully initialized OLE (or it was already initialized
        // in STA mode). JUCE's apartment is compatible.
        char buf[128];
        std::snprintf(buf, sizeof(buf),
                      "Impl ctor: OleInitialize OK hr=0x%08lX (STA compatible)",
                      static_cast<unsigned long>(ole_hr));
        dbg_log(buf);
        // OleInitialize bumped the ref count; release it to avoid
        // altering the app's COM lifetime. JUCE's ScopedJuceInitialiser
        // holds its own reference.
        OleUninitialize();
    } else {
        char buf[128];
        std::snprintf(buf, sizeof(buf),
                      "Impl ctor: OleInitialize failed hr=0x%08lX",
                      static_cast<unsigned long>(ole_hr));
        dbg_log(buf);
    }
}

AudioEngine::Impl::~Impl() {
    alive->store(false, std::memory_order_release);
    active_graph_build_job.reset();
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        for (auto& [_, job] : param_discovery_jobs) {
            if (job) job->cancel();
        }
    }
    if (param_metadata_worker) param_metadata_worker->shutdown();
    if (param_discovery_scheduler) param_discovery_scheduler->shutdown();
    if (plugin_work_queue) plugin_work_queue->shutdown();
    param_discovery_jobs.clear();
    for (auto* type : observed_device_types) {
        if (type != nullptr) type->removeListener(this);
    }
    observed_device_types.clear();
    audio_callback.set_graph_snapshot(nullptr);
    audio_callback.set_active_plugin(nullptr);
    auto local_windows = std::move(editor_windows);
    local_windows.clear();
    std::unique_ptr<GraphSnapshot> local_graph;
    std::vector<RetiredGraph> local_retired;
    std::unordered_map<std::string, PluginCacheEntry> local_cache;
    PluginHandle local_plugin;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        local_graph = std::move(active_graph);
        local_retired = std::move(retired_graphs);
        local_cache = std::move(plugin_cache);
        local_plugin = std::move(active_plugin);
    }
}

bool AudioEngine::Impl::push_event(Event ev) {
    std::lock_guard<std::mutex> lock(evt_mutex);
    return push_event_locked(std::move(ev));
}

bool AudioEngine::Impl::push_event_locked(Event ev) {
#if !defined(NDEBUG)
    if (is_plugin_parameter_event(ev.kind)) {
        ev.diagnostic_enqueued_at_us = diagnostic_steady_micros();
    }
#endif
    const auto erase_queued_event = [this](auto position) {
        const auto erased_index = static_cast<std::size_t>(
            std::distance(evt_queue.begin(), position));
        for (auto& failure : deferred_plugin_param_failures) {
            if (erased_index < failure.preceding_events) {
                --failure.preceding_events;
            }
        }
        queued_event_bytes -= position->message.size();
        if (is_replaceable_event(position->kind)) {
            --queued_replaceable_events;
        }
        evt_queue.erase(position);
    };

    const bool replaceable = is_replaceable_event(ev.kind);
    const auto reported_drop_count = dropped_replaceable_events;
    bool reports_dropped_events = false;
    if ((ev.kind == EVENT_TELEMETRY || ev.kind == EVENT_STATUS) &&
        reported_drop_count != 0) {
        try {
            reports_dropped_events = add_dropped_event_count(ev, reported_drop_count);
        } catch (...) {
            // Keep the original event if decorating a diagnostic payload fails.
        }
    }

    if (ev.message.size() > safety_limits::kEventPayloadBytes) {
        if (replaceable) {
            ++dropped_replaceable_events;
        } else {
            ++authoritative_overflow_events;
            overflow_error_pending = true;
        }
        return false;
    }

    auto event_fits = [&] {
        return evt_queue.size() < safety_limits::kQueuedEvents &&
               ev.message.size() <= safety_limits::kEventPayloadBytes &&
               queued_event_bytes <= safety_limits::kQueuedEventBytes - ev.message.size();
    };

    if (replaceable) {
        // Coalesce telemetry to the newest sample before applying limits.
        if (ev.kind == EVENT_TELEMETRY) {
            const auto existing = std::find_if(evt_queue.begin(), evt_queue.end(),
                [](const Event& queued) { return queued.kind == EVENT_TELEMETRY; });
            if (existing != evt_queue.end()) {
                erase_queued_event(existing);
                ++dropped_replaceable_events;
            }
        }

        if (queued_replaceable_events >= safety_limits::kReplaceableEventSlots ||
            !event_fits()) {
            ++dropped_replaceable_events;
            return false;
        }
    } else {
        while (!event_fits()) {
            const auto oldest_replaceable = std::find_if(
                evt_queue.begin(), evt_queue.end(),
                [](const Event& queued) { return is_replaceable_event(queued.kind); });
            if (oldest_replaceable == evt_queue.end()) {
                ++authoritative_overflow_events;
                overflow_error_pending = true;
                return false;
            }
            erase_queued_event(oldest_replaceable);
            ++dropped_replaceable_events;
        }
    }

    evt_queue.push_back(std::move(ev));
    queued_event_bytes += evt_queue.back().message.size();
    if (replaceable) {
        ++queued_replaceable_events;
    }
    if (reports_dropped_events) {
        dropped_replaceable_events -= reported_drop_count;
    }
    return true;
}

AuthoritativeBatchResult AudioEngine::Impl::push_authoritative_event_pair(
    Event first, Event second, const std::string& node_id,
    const PluginHandle& plugin) {
    std::vector<Event> events;
    events.reserve(2);
    events.push_back(std::move(first));
    events.push_back(std::move(second));
    return push_authoritative_event_batch(std::move(events), node_id, plugin);
}

template <std::size_t Capacity>
bool apply_id_ledger_contains(
    const std::array<std::uint64_t, Capacity>& ledger, std::size_t count,
    std::uint64_t request_id) noexcept {
    const auto bounded_count = std::min(count, Capacity);
    return std::find(ledger.begin(), ledger.begin() + bounded_count,
                     request_id) != ledger.begin() + bounded_count;
}

template <std::size_t Capacity>
void apply_id_ledger_remember(
    std::array<std::uint64_t, Capacity>& ledger, std::size_t& count,
    std::uint64_t request_id) noexcept {
    static_assert(Capacity != 0);
    if (apply_id_ledger_contains(ledger, count, request_id)) return;
    if (count < Capacity) {
        ledger[count++] = request_id;
        return;
    }
    std::move(ledger.begin() + 1, ledger.end(), ledger.begin());
    ledger.back() = request_id;
}

template <std::size_t Capacity>
bool apply_id_ledger_erase(
    std::array<std::uint64_t, Capacity>& ledger, std::size_t& count,
    std::uint64_t request_id) noexcept {
    const auto bounded_count = std::min(count, Capacity);
    const auto end = ledger.begin() + bounded_count;
    const auto it = std::find(ledger.begin(), end, request_id);
    if (it == end) return false;
    std::move(it + 1, end, it);
    --count;
    ledger[count] = 0;
    return true;
}

AuthoritativeBatchResult AudioEngine::Impl::push_authoritative_event_batch(
    std::vector<Event> events, const std::string& node_id,
    const PluginHandle&) {
    if (events.empty()) return AuthoritativeBatchResult::Queued;
    std::lock_guard<std::mutex> lock(evt_mutex);

    auto payload_limit = safety_limits::kEventPayloadBytes;
#if defined(PATCHTRAY_NATIVE_TESTS)
    payload_limit = authoritative_batch_payload_limit_for_test;
#endif
    if (events.size() > safety_limits::kQueuedEvents) {
        ++authoritative_overflow_events;
        overflow_error_pending = true;
        return AuthoritativeBatchResult::PayloadTooLarge;
    }
    std::size_t batch_bytes = 0;
    for (const auto& event : events) {
        if (event.message.size() > payload_limit ||
            event.message.size() >
                safety_limits::kQueuedEventBytes - batch_bytes) {
            ++authoritative_overflow_events;
            overflow_error_pending = true;
            return AuthoritativeBatchResult::PayloadTooLarge;
        }
        batch_bytes += event.message.size();
    }
    const auto batch_fits = [&] {
        return evt_queue.size() <=
                   safety_limits::kQueuedEvents - events.size() &&
               queued_event_bytes <=
                   safety_limits::kQueuedEventBytes - batch_bytes;
    };
    const auto erase_queued_event = [this](auto position) {
        const auto erased_index = static_cast<std::size_t>(
            std::distance(evt_queue.begin(), position));
        for (auto& failure : deferred_plugin_param_failures) {
            if (erased_index < failure.preceding_events) {
                --failure.preceding_events;
            }
        }
        queued_event_bytes -= position->message.size();
        if (is_replaceable_event(position->kind)) {
            --queued_replaceable_events;
        }
        evt_queue.erase(position);
    };

    while (!batch_fits()) {
        const auto oldest_replaceable = std::find_if(
            evt_queue.begin(), evt_queue.end(),
            [](const Event& queued) { return is_replaceable_event(queued.kind); });
        if (oldest_replaceable == evt_queue.end()) {
            ++authoritative_overflow_events;
            overflow_error_pending = true;
            return AuthoritativeBatchResult::QueuePressure;
        }
        erase_queued_event(oldest_replaceable);
        ++dropped_replaceable_events;
    }

    for (auto& event : events) {
#if !defined(NDEBUG)
        if (is_plugin_parameter_event(event.kind)) {
            event.diagnostic_enqueued_at_us = diagnostic_steady_micros();
        }
#endif
        evt_queue.push_back(std::move(event));
        queued_event_bytes += evt_queue.back().message.size();
    }
    const auto stale_failure = std::find_if(
        deferred_plugin_param_failures.begin(),
        deferred_plugin_param_failures.end(),
        [&](const DeferredPluginParamFailure& pending) {
            // A successfully queued current catalog supersedes every older
            // terminal failure for this node. It must not supersede a queued
            // invalidation: the frontend needs that event before it can accept
            // a replacement identity's discovering/snapshot batch.
            return !pending.invalidation && pending.node_id == node_id;
        });
    if (stale_failure != deferred_plugin_param_failures.end()) {
        deferred_plugin_param_failures.erase(stale_failure);
    }
    return AuthoritativeBatchResult::Queued;
}

bool AudioEngine::Impl::push_plugin_param_invalidation(
    Event invalidation, const std::string& node_id,
    const PluginHandle& stale_plugin) {
    std::lock_guard<std::mutex> lock(evt_mutex);
    auto same_invalidation = std::find_if(
        deferred_plugin_param_failures.begin(),
        deferred_plugin_param_failures.end(),
        [&](const DeferredPluginParamFailure& pending) {
            return pending.invalidation && pending.node_id == node_id &&
                   same_plugin_owner(pending.plugin, stale_plugin);
        });

    if (same_invalidation != deferred_plugin_param_failures.end()) {
        // A same-handle retry may add a pre-identity request token without
        // moving its original ordering barrier. Distinct handles are never
        // coalesced: A -> B -> C must retain both A and B invalidations.
        same_invalidation->event = std::move(invalidation);
        return true;
    }

    if (push_event_locked(invalidation)) {
        const auto stale_error = std::find_if(
            deferred_plugin_param_failures.begin(),
            deferred_plugin_param_failures.end(),
            [&](const DeferredPluginParamFailure& pending) {
                return !pending.invalidation && pending.node_id == node_id &&
                       same_plugin_owner(pending.plugin, stale_plugin);
            });
        if (stale_error != deferred_plugin_param_failures.end()) {
            deferred_plugin_param_failures.erase(stale_error);
        }
        return true;
    }

    // Invalidation dominates a deferred error for the same node. Its actual
    // enqueue attempt defines the replacement FIFO barrier.
    std::erase_if(deferred_plugin_param_failures,
                  [&](const DeferredPluginParamFailure& pending) {
                      return !pending.invalidation &&
                             pending.node_id == node_id;
                  });
    // Rapid replacement can produce several exact identities for one graph
    // node before the event consumer resumes. Bound that chain by the same
    // count limit as the main event queue; no processor ownership is retained.
    if (deferred_plugin_param_failures.size() >=
        safety_limits::kQueuedEvents) {
        dbg_log("deferred plugin parameter invalidation bound exceeded");
        return false;
    }
    deferred_plugin_param_failures.push_back(DeferredPluginParamFailure{
        node_id, std::weak_ptr<HostedPlugin>(stale_plugin), true, true,
        std::move(invalidation), evt_queue.size()});
    return true;
}

bool AudioEngine::Impl::defer_plugin_param_failure(
    std::string node_id, PluginHandle plugin, Event failure) {
    std::lock_guard<std::mutex> lock(evt_mutex);

    // The fallback must remain small regardless of caller behavior. Node IDs
    // are validated at both IPC/native request boundaries; recheck here so a
    // future caller cannot retain attacker-sized identity or JSON payload.
    constexpr std::size_t kTerminalFailurePayloadBytes = 4096u;
    if (node_id.empty() || node_id.size() > safety_limits::kNodeIdBytes ||
        failure.kind != EVENT_PLUGIN_PARAM_DISCOVERY ||
        failure.message.size() > kTerminalFailurePayloadBytes) {
        dbg_log("defer_plugin_param_failure: rejected invalid fallback payload");
        return false;
    }

    // Callers serialize this with plugin_mutex. Identity-scoped entries for
    // IDs no longer in the authoritative cache belong to removed graph nodes;
    // frontend teardown already releases them. A pre-identity cache-miss is
    // retained precisely because no cache entry exists.
    std::erase_if(deferred_plugin_param_failures,
                  [this](const DeferredPluginParamFailure& pending) {
                      return !pending.invalidation &&
                             pending.identity_scoped &&
                             plugin_cache.find(pending.node_id) ==
                                 plugin_cache.end();
                  });

    const auto existing = std::find_if(
        deferred_plugin_param_failures.begin(),
        deferred_plugin_param_failures.end(),
        [&](const DeferredPluginParamFailure& pending) {
            return pending.node_id == node_id;
        });
    if (existing != deferred_plugin_param_failures.end()) {
        if (existing->invalidation) {
            // The old catalog must be discarded before a later error for the
            // node can matter; keep the invalidation's earlier FIFO barrier.
            return true;
        }
        if (existing->identity_scoped && plugin != nullptr &&
            same_plugin_owner(existing->plugin, plugin)) {
            // One terminal error releases every coalesced request for this
            // exact hosted identity; keep the earlier FIFO position.
            return true;
        }
        // A newer hosted identity or pre-identity request owns a distinct
        // lifecycle. Empty weak handles do not identify a cache-miss request:
        // node reuse is instead disambiguated by the request_token carried in
        // the event. Replace the old failure so the latest accepted request
        // can never be stranded behind a stale token, and give it a fresh
        // ordering barrier at the tail.
        deferred_plugin_param_failures.erase(existing);
    }

    // Exact current-plugin identities and accepted cache-miss requests share
    // the native graph-node bound. Invalidation chains have their own slots,
    // but the combined lane remains bounded by the main event-queue limit.
    // Never evict an older terminal result: that would strand its request.
    const auto deferred_error_count = static_cast<std::size_t>(std::count_if(
        deferred_plugin_param_failures.begin(),
        deferred_plugin_param_failures.end(),
        [](const DeferredPluginParamFailure& pending) {
            return !pending.invalidation;
        }));
    if (deferred_error_count >= safety_limits::kGraphNodes ||
        deferred_plugin_param_failures.size() >=
            safety_limits::kQueuedEvents) {
        dbg_log("defer_plugin_param_failure: current-plugin node bound exceeded");
        return false;
    }
    deferred_plugin_param_failures.push_back(DeferredPluginParamFailure{
        std::move(node_id), std::weak_ptr<HostedPlugin>(plugin),
        plugin != nullptr, false,
        std::move(failure),
        evt_queue.size()});
    return true;
}

void AudioEngine::Impl::erase_deferred_plugin_param_failure(
    const std::string& node_id, const PluginHandle& plugin) {
    std::lock_guard<std::mutex> lock(evt_mutex);
    const auto existing = std::find_if(
        deferred_plugin_param_failures.begin(),
        deferred_plugin_param_failures.end(),
        [&](const DeferredPluginParamFailure& pending) {
            return !pending.invalidation && pending.node_id == node_id &&
                   same_plugin_owner(pending.plugin, plugin);
        });
    if (existing != deferred_plugin_param_failures.end()) {
        deferred_plugin_param_failures.erase(existing);
    }
}

// --- WIN-11 dedicated apply-result channel (spec A3/A6) ----------------------

void AudioEngine::Impl::push_apply_result(ApplyResult result) noexcept {
    // No size bound and no replaceable-entry eviction: an accepted apply's
    // completion is never discarded (spec A3). The only failure mode is
    // allocation failure, which cannot be queued through — report it loudly
    // rather than silently dropping the completion.
    try {
        std::lock_guard<std::mutex> lock(apply_result_mutex);
        apply_result_queue.push_back(std::move(result));
    } catch (...) {
        dbg_log("push_apply_result: FAILED to enqueue completion (allocation "
                "failure); the Rust waiter for this request will be orphaned");
    }
}

bool AudioEngine::Impl::poll_apply_result(ApplyResult& out) noexcept {
    try {
        std::lock_guard<std::mutex> lock(apply_result_mutex);
        if (apply_result_queue.empty()) {
            return false;
        }
        out = std::move(apply_result_queue.front());
        apply_result_queue.pop_front();
        return true;
    } catch (...) {
        return false;
    }
}

bool AudioEngine::Impl::register_in_flight_apply(
    const std::shared_ptr<ApplyTransaction>& transaction) {
    if (!transaction) return false;
    bool cancellation_preclaimed = false;
    try {
        std::lock_guard<std::mutex> lock(in_flight_applies_mutex);
        cancellation_preclaimed = apply_id_ledger_contains(
            pre_registration_cancelled_apply_ids,
            pre_registration_cancelled_apply_count, transaction->request_id);
        in_flight_applies.push_back(transaction);
        if (cancellation_preclaimed) {
            apply_id_ledger_erase(pre_registration_cancelled_apply_ids,
                                  pre_registration_cancelled_apply_count,
                                  transaction->request_id);
            transaction->cancel_requested.store(true,
                                                std::memory_order_release);
        }
        return cancellation_preclaimed;
    } catch (...) {
        // Registration failure cannot stop the transaction: completion still
        // works through the shared_ptr held by the caller/lambda. Only the
        // shutdown-cancellation sweep would miss it, and Lane B's event-pump
        // shutdown drain is the final orphan-prevention guarantee.
        dbg_log("register_in_flight_apply: FAILED to track transaction");
        if (cancellation_preclaimed) {
            transaction->cancel_requested.store(true,
                                                std::memory_order_release);
            return true;
        }
        return false;
    }
}

void AudioEngine::Impl::complete_apply_once(
    const std::shared_ptr<ApplyTransaction>& transaction,
    ApplyResult result) noexcept {
    if (!transaction) return;
    bool expected = false;
    if (!transaction->completed.compare_exchange_strong(
            expected, true, std::memory_order_acq_rel)) {
        dbg_logf("complete_apply_once: duplicate completion ignored "
                 "(request_id=%llu)",
                 static_cast<unsigned long long>(transaction->request_id));
        return;
    }
    // The transaction is the authority for correlation identity: every result
    // carries the exact Command::id and the generation allocated for this
    // request, regardless of what the caller stamped.
    result.request_id = transaction->request_id;
    result.session_generation = transaction->session_generation;
    // The session is final and, if it runs, already live: the reconnect
    // watchdog may judge it again.
    transaction->device_work.reset();
    {
        std::lock_guard<std::mutex> lock(in_flight_applies_mutex);
        apply_id_ledger_remember(terminal_apply_ids, terminal_apply_count,
                                 transaction->request_id);
        in_flight_applies.erase(
            std::remove(in_flight_applies.begin(), in_flight_applies.end(),
                        transaction),
            in_flight_applies.end());
    }
    dbg_logf("complete_apply_once: request_id=%llu generation=%llu status=%d "
             "active=%d rollback_attempted=%d rollback_succeeded=%d code=%s",
             static_cast<unsigned long long>(result.request_id),
             static_cast<unsigned long long>(result.session_generation),
             static_cast<int>(result.status),
             result.active_session_available ? 1 : 0,
             result.rollback_attempted ? 1 : 0,
             result.rollback_succeeded ? 1 : 0,
             result.error_code.c_str());
    push_apply_result(std::move(result));
}

void AudioEngine::Impl::complete_apply_after_exception(
    const std::shared_ptr<ApplyTransaction>& transaction,
    const char* what) noexcept {
    dbg_logf("native device work threw: %s", what);
    if (!transaction ||
        transaction->completed.load(std::memory_order_acquire)) {
        return;
    }
    // The work stopped at an unknown point, perhaps with the candidate device
    // open and the old graph still published. Close it rather than let recovery
    // resume that combination, unless a newer request owns the device.
    if (session_generation.load(std::memory_order_acquire) ==
        transaction->session_generation) {
        clear_reconnect_target();
        try {
            close_device_on_message_thread(true);
        } catch (...) {
            dbg_log("closing the device after a failed apply threw as well");
        }
    }
    ApplyResult result;
    result.status = ApplyResultStatus::failed;
    result.active_session_available =
        audio_callback_registered.load(std::memory_order_acquire);
    result.error_code = apply_result_code::kNativeApplyException;
    result.error_message = std::string("native apply exception: ") + what;
    complete_apply_once(transaction, std::move(result));
}

void AudioEngine::Impl::complete_apply_superseded(
    const std::shared_ptr<ApplyTransaction>& transaction) {
    ApplyResult result;
    result.status = ApplyResultStatus::superseded;
    result.active_session_available =
        audio_callback_registered.load(std::memory_order_acquire);
    result.error_code = apply_result_code::kApplySuperseded;
    result.error_message =
        "a newer apply transaction owns the final session state";
    complete_apply_once(transaction, std::move(result));
}

void AudioEngine::Impl::complete_in_flight_apply(std::uint64_t request_id,
                                                 ApplyResult result) noexcept {
    std::shared_ptr<ApplyTransaction> transaction;
    {
        std::lock_guard<std::mutex> lock(in_flight_applies_mutex);
        const auto it = std::find_if(
            in_flight_applies.begin(), in_flight_applies.end(),
            [request_id](const std::shared_ptr<ApplyTransaction>& candidate) {
                return candidate && candidate->request_id == request_id;
            });
        if (it == in_flight_applies.end()) {
            return;  // never registered, or already completed and removed
        }
        transaction = *it;
    }
    complete_apply_once(transaction, std::move(result));
}

ApplyCancellationOutcome AudioEngine::Impl::request_apply_cancellation(
    std::uint64_t request_id) noexcept {
    try {
        // The publication boundary takes this mutex before its final
        // cancellation checkpoint. Therefore a successful request linearizes
        // either before publication (the job will reject) or after the
        // publication marker (the terminal result owns completion).
        std::lock_guard<std::mutex> generation_lock(session_generation_mutex);
        std::lock_guard<std::mutex> lock(in_flight_applies_mutex);
        const auto it = std::find_if(
            in_flight_applies.begin(), in_flight_applies.end(),
            [request_id](const std::shared_ptr<ApplyTransaction>& transaction) {
                return transaction && transaction->request_id == request_id;
            });
        if (it == in_flight_applies.end()) {
            if (apply_id_ledger_contains(terminal_apply_ids,
                                         terminal_apply_count, request_id)) {
                return ApplyCancellationOutcome::terminal_won;
            }
            if (request_id == 0) {
                return ApplyCancellationOutcome::not_found;
            }
            apply_id_ledger_remember(pre_registration_cancelled_apply_ids,
                                     pre_registration_cancelled_apply_count,
                                     request_id);
            return ApplyCancellationOutcome::cancellation_requested;
        }
        if ((*it)->completed.load(std::memory_order_acquire) ||
            (*it)->publication_committed.load(std::memory_order_acquire)) {
            return ApplyCancellationOutcome::terminal_won;
        }
        (*it)->cancel_requested.store(true, std::memory_order_release);
        return ApplyCancellationOutcome::cancellation_requested;
    } catch (...) {
        return ApplyCancellationOutcome::not_found;
    }
}

void AudioEngine::Impl::cancel_in_flight_applies_on_shutdown() noexcept {
    std::vector<std::shared_ptr<ApplyTransaction>> pending;
    {
        std::lock_guard<std::mutex> lock(in_flight_applies_mutex);
        pending.swap(in_flight_applies);
    }
    if (pending.empty()) return;
    // Final shutdown state is the authority for active_session_available.
    const bool active_available =
        audio_callback_registered.load(std::memory_order_acquire);
    dbg_logf("cancel_in_flight_applies_on_shutdown: failing %zu in-flight "
             "apply transaction(s) as apply_cancelled",
             pending.size());
    for (auto& transaction : pending) {
        transaction->cancel_requested.store(true, std::memory_order_release);
        ApplyResult result;
        result.status = ApplyResultStatus::failed;
        result.active_session_available = active_available;
        result.error_code = apply_result_code::kApplyCancelled;
        result.error_message =
            "engine shut down before the apply transaction completed";
        complete_apply_once(transaction, std::move(result));
    }
}

void AudioEngine::Impl::drain_retired_graphs(bool force) {
    engine_detail::PluginDisposalBag disposal_bag;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto completed = audio_callback.completed_graph_generation();
        std::size_t write = 0;
        for (std::size_t read = 0; read < retired_graphs.size(); ++read) {
            auto& entry = retired_graphs[read];
            if (force || completed >= entry.safe_after_generation) {
                disposal_bag.graphs.push_back(std::move(entry.graph));
            } else {
                if (write != read) {
                    retired_graphs[write] = std::move(entry);
                }
                ++write;
            }
        }
        retired_graphs.resize(write);
    }
    if (!disposal_bag.graphs.empty()) {
        dbg_logf("drain_retired_graphs: thread=%s queued_for_msg_destroy=%zu",
                 dbg_thread_tag(), disposal_bag.graphs.size());
    }
    // Destruction (and HostedPlugin::releaseResources) occurs outside the lock.
    engine_detail::dispose_plugins_on_message_thread(std::move(disposal_bag));
}

void AudioEngine::Impl::shutdown_owners_on_message_thread() {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    jassert(mm != nullptr && mm->isThisTheMessageThread());

    // WIN-11 (spec A7.9): every still-in-flight apply must receive exactly one
    // failed/apply_cancelled result before the result infrastructure and native
    // owners are destroyed, so no accepted request silently disappears and Rust
    // can poll the cancellation even as the engine goes away. Runs on the
    // message thread, so no queued transaction lambda can execute concurrently;
    // any that dispatch later observe alive==false / a completed transaction.
    cancel_in_flight_applies_on_shutdown();

    alive->store(false, std::memory_order_release);
    input_check_timer.stop();
    pending_input_check.reset();
    // Normally already closed together with the main device.
    close_headphone_monitor();
    active_graph_build_job.reset();
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        for (auto& [_, job] : param_discovery_jobs) {
            if (job) job->cancel();
        }
    }
    if (param_metadata_worker) param_metadata_worker->shutdown();
    if (param_discovery_scheduler) param_discovery_scheduler->shutdown();
    if (plugin_work_queue) plugin_work_queue->shutdown();
    param_poll_generation.fetch_add(1, std::memory_order_acq_rel);
    // Cancel any legacy in-flight cadence qualification job and release its
    // temporary session on the message thread, where resetting it is safe.
    if (exclusive_cadence_probe_job) {
        exclusive_cadence_probe_job->cancel();
        exclusive_cadence_probe_job.reset();
    }
    if (pending_exclusive_cadence_apply) {
        if (pending_exclusive_cadence_apply->job) {
            pending_exclusive_cadence_apply->job->cancel();
        }
        pending_exclusive_cadence_apply.reset();
    }
    audio_callback.set_graph_snapshot(nullptr);
    audio_callback.set_active_plugin(nullptr);

    auto local_windows = std::move(editor_windows);
    local_windows.clear();
    // The control thread has been joined by the caller, so the pending close
    // queue can no longer be touched; drop the retained plugin handles so the
    // editor-close retry machinery does not outlive the engine owners.
    pending_editor_closes.clear();

    std::unique_ptr<GraphSnapshot> local_graph;
    std::vector<RetiredGraph> local_retired;
    std::unordered_map<std::string, PluginCacheEntry> local_cache;
    PluginHandle local_plugin;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        local_graph = std::move(active_graph);
        local_retired = std::move(retired_graphs);
        local_cache = std::move(plugin_cache);
        local_plugin = std::move(active_plugin);
        active_plugin_path = {};
    }
}

void AudioEngine::Impl::control_loop() {
    push_event(Event{EVENT_STATUS, 0, "engine control thread started"});
    dbg_log("control_loop: ENTER");
    auto next_telemetry = std::chrono::steady_clock::now() + std::chrono::milliseconds(33);
    auto next_midi_catalog = std::chrono::steady_clock::now();
    publish_midi_catalog_and_states();

    while (running.load(std::memory_order_acquire)) {
        std::optional<Command> next_command;
        {
            std::unique_lock<std::mutex> lock(cmd_mutex);
            cmd_cv.wait_until(lock, next_telemetry, [this] {
                return !cmd_queue.empty() || !running.load(std::memory_order_acquire);
            });
            if (!cmd_queue.empty()) {
                next_command.emplace(std::move(cmd_queue.front()));
                cmd_queue.pop_front();
            }
        }

        if (next_command) {
            try {
                handle_command(*next_command);
            } catch (const std::exception& e) {
                dbg_logf("control_loop: handle_command threw: %s", e.what());
                // WIN-11 (spec A7.8): an accepted apply must still complete
                // exactly once when its handler throws, or the Rust waiter is
                // orphaned forever. Complete any still-pending transaction for
                // this request ID; no-op when nothing was registered (the throw
                // preceded acceptance) or it already completed.
                if (next_command->kind == cmd_kind::kApplyAudioSession) {
                    ApplyResult result;
                    result.status = ApplyResultStatus::failed;
                    result.active_session_available =
                        audio_callback_registered.load(std::memory_order_acquire);
                    result.error_code = apply_result_code::kNativeApplyException;
                    result.error_message = std::string("native apply exception: ") + e.what();
                    complete_in_flight_apply(next_command->id, std::move(result));
                }
            } catch (...) {
                dbg_log("control_loop: handle_command threw unknown exception");
                if (next_command->kind == cmd_kind::kApplyAudioSession) {
                    ApplyResult result;
                    result.status = ApplyResultStatus::failed;
                    result.active_session_available =
                        audio_callback_registered.load(std::memory_order_acquire);
                    result.error_code = apply_result_code::kNativeApplyException;
                    result.error_message = "native apply exception: unknown";
                    complete_in_flight_apply(next_command->id, std::move(result));
                }
            }
            const auto processed_bytes = next_command->payload.size();
            {
                std::lock_guard<std::mutex> lock(cmd_mutex);
                queued_command_bytes -= processed_bytes;
                --outstanding_command_count;
            }
        }

        const auto now = std::chrono::steady_clock::now();
        if (now >= next_telemetry) {
            publish_telemetry();
            publish_headphone_monitor(now);
            drain_retired_graphs(
                !audio_callback_registered.load(std::memory_order_acquire));
            // Phase 7: piggyback parameter meter polling + performEdit
            // polling fallback on the 30 Hz telemetry drain.
            poll_plugin_parameters();
            re_evaluate_latency();
            // Retry editor closes that could not be posted while the message
            // pump was down; cheap empty-vector early-out.
            retry_pending_editor_closes();
            const bool learn_was_active = midi_control.learn_active();
            midi_control.process(midi_registry, *this, now);
            if (learn_was_active && !midi_control.learn_active()) {
                publish_midi_catalog_and_states();
            }
            service_runtime_control_resets();
            // A plug-in can only fail while the callback renders it.
            if (audio_callback_registered.load(std::memory_order_acquire)) {
                publish_plugin_faults();
            }
            publish_midi_activity();
            next_telemetry = now + std::chrono::milliseconds(33);
        }
        if (now >= next_midi_catalog) {
            const bool changed = midi_registry.refresh();
            const bool learn_was_active = midi_control.learn_active();
            midi_control.refresh_sources(midi_registry, *this);
            if (changed || learn_was_active || midi_control.learn_active()) {
                publish_midi_catalog_and_states();
            }
            next_midi_catalog = now + std::chrono::seconds(1);
        }
    }

    // --- Diagnostic: log control loop exit + reason. ---
    // The loop exits when running==false, which happens when stop() is
    // called (either from stop_engine Tauri command or ~AudioEngine).
    dbg_log("control_loop: EXITING (running=false) — calling epilogue close_device");

    // Close the device if it's still open. This is the safety-net close
    // for the case where the engine is stopped without an explicit
    // CLOSE_DEVICE command. If close_device was already handled by a
    // CLOSE_DEVICE command, audio_callback_registered will be false and
    // this is a fast no-op (no callbacks to remove, closeAudioDevice on
    // an already-closed device is safe and cheap).
    // NOTE: We do NOT emit a "Stopped" EVENT_DEVICE_STATE here if the
    // device was already closed by a CLOSE_DEVICE command, to avoid a
    // duplicate event that desyncs the frontend label. emit_state=false
    // keeps the event path quiet; the command-driven close already
    // emitted the authoritative "Stopped" event.
    // The audio_callback_registered flag is the authoritative source for
    // whether we need to close. We deliberately do NOT call
    // device_manager.getCurrentAudioDevice() here: that pointer can UAF
    // if a device switch (close+reopen on the message thread) is in
    // flight, and the callback flag already tells us whether we own a
    // registered callback that must be removed.
    const bool device_still_open = audio_callback_registered.load(std::memory_order_acquire);
    if (device_still_open) {
        dbg_log("control_loop: device still open, calling close_device(emit_state=false)");
        close_device(false);
    } else {
        dbg_log("control_loop: device already closed, skipping epilogue close_device");
    }
    midi_control.shutdown(midi_registry);
    midi_registry.close_all();
    push_event(Event{EVENT_STATUS, 0, "engine control thread stopped"});
    dbg_log("control_loop: EXIT");
}

void AudioEngine::Impl::handle_command(const Command& c) {
    // --- Verbose: trace every command dispatched by the control loop. ---
    dbg_logf("handle_command: kind=%u payload_len=%zu", c.kind, c.payload.size());
    switch (c.kind) {
        case cmd_kind::kPing:
            push_event(Event{EVENT_ACK, 0, "pong: " + c.payload});
            break;
        case cmd_kind::kSetGain:
            handle_set_gain(c.payload);
            break;
        case cmd_kind::kEnumerateDevices:
            enumerate_devices();
            break;
        case cmd_kind::kProbeDevice:
            probe_device(c.payload);
            break;
        case cmd_kind::kApplyAudioSession:
            apply_audio_session(c.id, c.payload, c.max_plugin_nodes);
            break;
        case cmd_kind::kReloadPlugin:
            reload_plugin(juce::String(c.payload));
            break;
        case cmd_kind::kSetVoiceMeeterEngineState:
            set_voicemeeter_engine_state(c.payload);
            break;
        case cmd_kind::kCloseDevice:
            close_device();
            break;
        case cmd_kind::kLoadPlugin:
            load_plugin(juce::String(c.payload));
            break;
        case cmd_kind::kGetPluginState:
            get_plugin_state();
            break;
        case cmd_kind::kSetPluginState:
            set_plugin_state(c.payload);
            break;
        case cmd_kind::kOpenPluginEditor:
            open_plugin_editor(juce::String(c.payload));
            break;
        case cmd_kind::kClosePluginEditor:
            close_plugin_editor(juce::String(c.payload));
            break;
        case cmd_kind::kResizeEditor:
            // Retired wire ID: native JUCE windows own their resizing.
            break;
        case cmd_kind::kGetGraph:
            get_graph();
            break;
        case cmd_kind::kGetPluginParams:
            get_plugin_params(c.payload);
            break;
        case cmd_kind::kSetParam:
            set_param(c.payload);
            break;
        case cmd_kind::kMidiPanic:
            midi_panic(c.payload);
            break;
        case cmd_kind::kApplyMidiControlBindings:
            midi_control.apply_bindings(c.payload, midi_registry, *this);
            publish_midi_catalog_and_states();
            break;
        case cmd_kind::kStartMidiLearn:
            midi_control.start_learn(c.payload, midi_registry, *this);
            publish_midi_catalog_and_states();
            break;
        case cmd_kind::kCancelMidiLearn:
            midi_control.cancel_learn(c.payload, midi_registry, *this);
            publish_midi_catalog_and_states();
            break;
        case cmd_kind::kRetryMidiLearn:
            midi_control.retry_learn(c.payload, midi_registry, *this);
            publish_midi_catalog_and_states();
            break;
        case cmd_kind::kSetNodeRuntimeControl:
            set_node_runtime_control(c.payload);
            break;
        case cmd_kind::kSetHeadphoneMonitor:
            set_headphone_monitor(c.payload);
            break;
        case cmd_kind::kNoop:
        default:
            push_event(Event{EVENT_ACK, static_cast<std::int32_t>(c.kind),
                             "noop/unknown command kind"});
            break;
    }
}

void AudioEngine::Impl::handle_set_gain(const std::string& payload) {
    try {
        const auto parsed = juce::JSON::parse(juce::String(payload));
        auto* obj = parsed.getDynamicObject();
        if (obj == nullptr) {
            push_event(Event{EVENT_ERROR, 1, "set_gain failed: expected JSON object"});
            return;
        }

        bool changed_input = false;
        bool changed_output = false;
        double next_input_gain = input_gain.load(std::memory_order_relaxed);
        double next_output_gain = output_gain.load(std::memory_order_relaxed);

        const auto input_value = obj->getProperty("input_gain_db");
        if (!input_value.isVoid()) {
            next_input_gain = db_to_linear(gain_db_from_json_property(input_value, "input_gain_db"));
            changed_input = true;
        }

        const auto output_value = obj->getProperty("output_gain_db");
        if (!output_value.isVoid()) {
            next_output_gain = db_to_linear(gain_db_from_json_property(output_value, "output_gain_db"));
            changed_output = true;
        }

        if (changed_input) {
            input_gain.store(next_input_gain, std::memory_order_relaxed);
        }
        if (changed_output) {
            output_gain.store(next_output_gain, std::memory_order_relaxed);
        }

        std::string message = "set_gain applied";
        if (!changed_input && !changed_output) {
            message += " (no gain fields provided)";
        } else {
            message += ":";
            if (changed_input) {
                message += " input_gain_db";
            }
            if (changed_output) {
                message += " output_gain_db";
            }
        }
        push_event(Event{EVENT_ACK, 0, std::move(message)});
    } catch (const std::exception& e) {
        push_event(Event{EVENT_ERROR, 1, std::string("set_gain failed: ") + e.what()});
    } catch (...) {
        push_event(Event{EVENT_ERROR, 1, "set_gain failed: unknown error"});
    }
}

AudioEngine::AudioEngine(MessageThread mode) {
    install_crash_handler_once();
    if (mode == MessageThread::current_for_tests) {
        impl_ = std::make_unique<Impl>(input_gain, output_gain);
        return;
    }
    // Startup is the only host-side wait before commands become available.
    // Construct and destroy JUCE/COM and every native owner on this thread.
    std::promise<void> ready;
    auto started = ready.get_future();
    message_thread_ = std::thread([this, ready = std::move(ready)]() mutable {
        try {
            impl_ = std::make_unique<Impl>(input_gain, output_gain);
        } catch (...) {
            ready.set_exception(std::current_exception());
            return;
        }
        auto* mm = juce::MessageManager::getInstance();
        ready.set_value();
        mm->runDispatchLoop();
        destroy_on_message_thread();
        impl_.reset();
    });
    try {
        started.get();
    } catch (...) {
        message_thread_.join();
        throw;
    }
}

AudioEngine::~AudioEngine() {
    stop();
    if (impl_ && impl_->control_thread.joinable()) {
        impl_->control_thread.join();
    }
    if (message_thread_.joinable()) {
        juce::MessageManager::getInstance()->stopDispatchLoop();
        message_thread_.join();
    } else {
        destroy_on_message_thread();
        impl_.reset();
    }
}

void AudioEngine::destroy_on_message_thread() {
    if (impl_) {
        // Invalidate any callAsync lambda (e.g. the control loop epilogue's
        // fire-and-forget close_device) still sitting in the message queue: bump
        // the generation so those lambdas observe a mismatch and no-op. We are on
        // the JUCE message thread, so we can then close the device
        // synchronously and correctly ourselves.
        std::uint64_t gen = 0;
        {
            std::lock_guard<std::mutex> generation_lock(
                impl_->session_generation_mutex);
            gen = impl_->session_generation.fetch_add(
                      1, std::memory_order_release) +
                1;
        }
        dbg_logf("AudioEngine::~AudioEngine: bumped session_generation to %llu "
                 "(invalidates any queued open/close lambdas)",
                 static_cast<unsigned long long>(gen));

        const bool device_still_open =
            impl_->audio_callback_registered.load(std::memory_order_acquire) ||
            impl_->device_manager.getCurrentAudioDevice() != nullptr;
        if (device_still_open) {
            dbg_log("AudioEngine::~AudioEngine: device still open — closing directly "
                    "on JUCE message thread");
            impl_->close_device_on_message_thread(false);
        } else {
            dbg_log("AudioEngine::~AudioEngine: device already closed, nothing to do");
        }

        impl_->shutdown_owners_on_message_thread();
    }
}

bool AudioEngine::start() {
    if (impl_->running.load(std::memory_order_acquire)) {
        return false;
    }
    // Rust serializes lifecycle entrypoints. A prior stop() only signals the
    // old control thread, so keep running false until it has exited. Restoring
    // true before joining would let that loop resume and prevent the join.
    if (impl_->control_thread.joinable()) {
        dbg_log("AudioEngine::start: joining leftover control thread "
                "(stop_engine was called without ~AudioEngine join)");
        impl_->control_thread.join();
    }
    bool expected = false;
    if (!impl_->running.compare_exchange_strong(expected, true)) {
        return false;
    }
    impl_->control_thread = std::thread([this] { impl_->control_loop(); });
    return true;
}

void AudioEngine::stop() {
    // Never wait for vendor work while a host command holds the engine mutex.
    // Destruction joins the control thread before stopping the JUCE pump.
    impl_->running.store(false, std::memory_order_release);
    impl_->cmd_cv.notify_all();
}

bool AudioEngine::send_command(Command cmd) {
    const auto payload_size = cmd.payload.size();
    if (payload_size > safety_limits::kCommandPayloadBytes) {
        return false;
    }
    {
        std::lock_guard<std::mutex> lock(impl_->cmd_mutex);
        if (impl_->outstanding_command_count >= safety_limits::kQueuedCommands ||
            impl_->queued_command_bytes > safety_limits::kQueuedCommandBytes - payload_size) {
            return false;
        }
        impl_->cmd_queue.push_back(std::move(cmd));
        ++impl_->outstanding_command_count;
        impl_->queued_command_bytes += payload_size;
    }
    impl_->cmd_cv.notify_one();
    return true;
}

bool AudioEngine::poll_event(Event& out) {
    std::lock_guard<std::mutex> lock(impl_->evt_mutex);

    // A terminal parameter failure waits behind exactly the normal events
    // that were already queued when it was deferred, but never behind newer
    // producers. This preserves lifecycle FIFO while ensuring a continuously
    // busy main queue cannot starve the typed failure forever.
    if (!impl_->deferred_plugin_param_failures.empty() &&
        impl_->deferred_plugin_param_failures.front().preceding_events == 0) {
        out = std::move(impl_->deferred_plugin_param_failures.front().event);
        impl_->deferred_plugin_param_failures.pop_front();
        return true;
    }
    if (impl_->evt_queue.empty()) {
        if (!impl_->deferred_plugin_param_failures.empty()) {
            out = std::move(impl_->deferred_plugin_param_failures.front().event);
            impl_->deferred_plugin_param_failures.pop_front();
            return true;
        }
        if (impl_->overflow_error_pending) {
            out = Event{EVENT_ERROR, 2,
                "event queue overflow: rejected " +
                    std::to_string(impl_->authoritative_overflow_events) +
                    " authoritative event(s)"};
            impl_->authoritative_overflow_events = 0;
            impl_->overflow_error_pending = false;
            return true;
        }
        return false;
    }
    out = std::move(impl_->evt_queue.front());
    impl_->queued_event_bytes -= out.message.size();
    if (is_replaceable_event(out.kind)) {
        --impl_->queued_replaceable_events;
    }
    impl_->evt_queue.pop_front();
    for (auto& failure : impl_->deferred_plugin_param_failures) {
        if (failure.preceding_events != 0) {
            --failure.preceding_events;
        }
    }

    if (impl_->overflow_error_pending &&
        impl_->deferred_plugin_param_failures.empty()) {
        Event overflow{EVENT_ERROR, 2,
            "event queue overflow: rejected " +
                std::to_string(impl_->authoritative_overflow_events) +
                " authoritative event(s)"};
        if (impl_->evt_queue.size() < safety_limits::kQueuedEvents &&
            impl_->queued_event_bytes <=
                safety_limits::kQueuedEventBytes - overflow.message.size()) {
            impl_->evt_queue.push_front(std::move(overflow));
            impl_->queued_event_bytes += impl_->evt_queue.front().message.size();
            impl_->authoritative_overflow_events = 0;
            impl_->overflow_error_pending = false;
        }
    }
    return true;
}

bool AudioEngine::poll_apply_result(ApplyResult& out) noexcept {
    // Same PIMPL/lifetime discipline as poll_event: impl_ is valid for the
    // whole lifetime of the engine object, and the FFI bridge additionally
    // guards the boundary with try/catch.
    return impl_->poll_apply_result(out);
}

ApplyCancellationOutcome AudioEngine::cancel_apply(
    std::uint64_t request_id) noexcept {
    return impl_ != nullptr
               ? impl_->request_apply_cancellation(request_id)
               : ApplyCancellationOutcome::not_found;
}

bool AudioEngine::is_running() const {
    return impl_->running.load(std::memory_order_acquire);
}

}  // namespace patchtray
