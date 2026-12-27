#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "JsonUtils.h"
#include "MessageThreadHelpers.h"
#include "../ParameterDiscovery.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <memory>
#include <limits>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::dbg_logf;
using engine_detail::safe_call_async;

namespace {

class PluginMutexDiagnostic final {
public:
    PluginMutexDiagnostic(const char* phase, std::size_t payload_bytes) noexcept
#if !defined(NDEBUG)
        : phase_(phase), payload_bytes_(payload_bytes),
          wait_started_(std::chrono::steady_clock::now())
#endif
    {
        (void)phase;
        (void)payload_bytes;
    }

    void acquired() noexcept {
#if !defined(NDEBUG)
        acquired_ = std::chrono::steady_clock::now();
#endif
    }

    ~PluginMutexDiagnostic() {
#if !defined(NDEBUG)
        const auto finished = std::chrono::steady_clock::now();
        const auto acquired = acquired_.value_or(finished);
        dbg_logf(
            "parameter-commit timing phase=%s wait_us=%lld hold_us=%lld payload_bytes=%zu",
            phase_,
            static_cast<long long>(
                std::chrono::duration_cast<std::chrono::microseconds>(
                    acquired - wait_started_).count()),
            static_cast<long long>(
                std::chrono::duration_cast<std::chrono::microseconds>(
                    finished - acquired).count()),
            payload_bytes_);
#endif
    }

private:
#if !defined(NDEBUG)
    const char* phase_{};
    std::size_t payload_bytes_{};
    std::chrono::steady_clock::time_point wait_started_;
    std::optional<std::chrono::steady_clock::time_point> acquired_;
#endif
};

bool parse_param_id_str(const juce::String& id_string, std::uint32_t& output) {
    if (id_string.isEmpty()) return false;
    try {
        const auto value = std::stoul(id_string.trim().toStdString());
        if (value > std::numeric_limits<std::uint32_t>::max()) return false;
        output = static_cast<std::uint32_t>(value);
        return true;
    } catch (...) {
        return false;
    }
}

juce::var make_object() {
    return juce::var(new juce::DynamicObject());
}

// EVENT_PLUGIN_PARAM_DISCOVERY payload: exactly a JSON object with node_id and
// status; an optional error string is present only on failures. There is no
// partial catalog and no progress percentage.
std::string discovery_status_json(const juce::String& node_id,
                                  const char* status,
                                  const std::string& error = {},
                                  std::string_view request_token = {}) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", node_id);
    object->setProperty("status", juce::String(status));
    if (!request_token.empty()) {
        object->setProperty(
            "request_token",
            juce::String::fromUTF8(request_token.data(),
                                   static_cast<int>(request_token.size())));
    }
    if (!error.empty()) {
        object->setProperty("error", juce::String::fromUTF8(
            error.data(), static_cast<int>(error.size())));
    }
    return json_to_string(root);
}

void add_plugin_param_identity(juce::DynamicObject& object,
                               std::uint64_t generation,
                               std::uint64_t revision) {
    object.setProperty("plugin_generation", juce::String(generation));
    object.setProperty("catalog_revision", static_cast<juce::int64>(revision));
}

std::string discovery_status_json(
    const juce::String& node_id, std::uint64_t generation,
    std::uint64_t revision, const char* status, const char* phase,
    const std::string& error = {}, const char* scope = nullptr,
    const std::vector<std::uint32_t>& settled_ids = {},
    const std::vector<std::uint32_t>& unknown_ids = {},
    const std::vector<std::uint32_t>& failed_ids = {},
    std::string_view request_token = {}, bool stale_request = false) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", node_id);
    add_plugin_param_identity(*object, generation, revision);
    object->setProperty("status", juce::String(status));
    if (!request_token.empty()) {
        object->setProperty(
            "request_token",
            juce::String::fromUTF8(request_token.data(),
                                   static_cast<int>(request_token.size())));
    }
    if (stale_request) object->setProperty("stale_request", true);
    if (phase != nullptr && *phase != '\0') {
        object->setProperty("phase", juce::String(phase));
    }
    if (scope != nullptr && *scope != '\0') {
        object->setProperty("scope", juce::String(scope));
    }
    if (!error.empty()) {
        object->setProperty("error", juce::String::fromUTF8(
            error.data(), static_cast<int>(error.size())));
    }
    const auto add_ids = [&](const char* name,
                             const std::vector<std::uint32_t>& ids) {
        juce::Array<juce::var> values;
        values.ensureStorageAllocated(static_cast<int>(ids.size()));
        for (const auto id : ids) {
            values.add(static_cast<juce::int64>(id));
        }
        object->setProperty(name, juce::var(std::move(values)));
    };
    if (std::string_view(status) == "settled" || !settled_ids.empty() ||
        !unknown_ids.empty() || !failed_ids.empty()) {
        add_ids("settled_param_ids", settled_ids);
        add_ids("unknown_param_ids", unknown_ids);
        add_ids("failed_param_ids", failed_ids);
    }
    return json_to_string(root);
}

std::optional<std::uint64_t> parse_generation(const juce::var& value) {
    if (!value.isString()) return std::nullopt;
    const auto text = value.toString().toStdString();
    if (text.empty() || text.front() == '0') return std::nullopt;
    try {
        std::size_t consumed = 0;
        const auto parsed = std::stoull(text, &consumed, 10);
        if (consumed != text.size() || parsed == 0) return std::nullopt;
        return parsed;
    } catch (...) {
        return std::nullopt;
    }
}

std::optional<std::uint64_t> parse_catalog_revision(const juce::var& value) {
    if (!(value.isInt() || value.isInt64())) return std::nullopt;
    const auto parsed = static_cast<juce::int64>(value);
    if (parsed <= 0) return std::nullopt;
    return static_cast<std::uint64_t>(parsed);
}

std::optional<std::string> parse_request_token(const juce::var& value) {
    if (value.isVoid()) return std::string{};
    if (!value.isString()) return std::nullopt;
    const auto text = value.toString().toStdString();
    if (text.empty() || text.front() == '0' || text.size() > 20u) {
        return std::nullopt;
    }
    try {
        std::size_t consumed = 0;
        const auto parsed = std::stoull(text, &consumed, 10);
        if (consumed != text.size() || parsed == 0u) return std::nullopt;
        return text;
    } catch (...) {
        return std::nullopt;
    }
}

struct SelectedParameter {
    int descriptor_index{};
    int processor_index{};
    std::uint32_t id{};
    bool meter{};
    bool midi_mapped{};
    double previous{};
};

struct PollEntry {
    std::string node_id;
    PluginHandle plugin;
    std::vector<SelectedParameter> selected;
};

struct ChangedParameter {
    int index{};
    double value{};
    bool meter{};
    std::uint32_t id{};
    juce::String plain;
};

struct ReadParameter {
    int index{};
    std::uint32_t id{};
    double value{};
};

struct PollFlagReset {
    std::atomic<bool>& flag;
    ~PollFlagReset() { flag.store(false, std::memory_order_release); }
};

std::string parameter_change_json(const std::string& node_id,
                                  const ChangedParameter& change,
                                  std::uint64_t plugin_generation,
                                  std::uint64_t catalog_revision) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", juce::String::fromUTF8(
        node_id.data(), static_cast<int>(node_id.size())));
    object->setProperty("param_id", static_cast<juce::int64>(change.id));
    add_plugin_param_identity(*object, plugin_generation, catalog_revision);
    object->setProperty("value_norm", change.value);
    object->setProperty("plain", change.plain);
    return json_to_string(root);
}

std::string meter_change_json(const std::string& node_id,
                              const std::vector<ChangedParameter>& changes) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("node_id", juce::String::fromUTF8(
        node_id.data(), static_cast<int>(node_id.size())));
    juce::Array<juce::var> meters;
    for (const auto& change : changes) {
        if (!change.meter) continue;
        auto meter = make_object();
        auto* meter_object = meter.getDynamicObject();
        meter_object->setProperty("param_id", static_cast<juce::int64>(change.id));
        meter_object->setProperty("value_norm", change.value);
        meter_object->setProperty("plain", change.plain);
        meters.add(std::move(meter));
    }
    object->setProperty("meters", juce::var(std::move(meters)));
    return json_to_string(root);
}

std::string bounded_discovery_error(const std::string& error) {
    // Plug-in/controller exception text is untrusted. Keep the typed fallback
    // comfortably below its 4 KiB retention ceiling even after JSON escaping.
    constexpr std::size_t kMaxRawErrorBytes = 512u;
    if (error.size() <= kMaxRawErrorBytes) return error;
    return "plugin parameter discovery failed (error detail exceeded limit)";
}

}  // namespace

bool AudioEngine::Impl::publish_plugin_param_invalidation_locked(
    const juce::String& node_id, const PluginHandle& stale_plugin,
    const std::string& request_token) {
    if (stale_plugin && stale_plugin->parameter_invalidation_emitted) {
        return false;
    }

    const auto key = node_id.toStdString();
    const auto current_entry = plugin_cache.find(key);
    const auto current = current_entry == plugin_cache.end()
                             ? PluginHandle{}
                             : current_entry->second.plugin;
    if (stale_plugin && current && current != stale_plugin) {
        const auto current_job = param_discovery_jobs.find(key);
        const bool replacement_discovery_active =
            current_job != param_discovery_jobs.end() &&
            !current_job->second->cancelled() &&
            !current_job->second->finished() &&
            current_job->second->plugin_handle() == current;
        // A completed replacement catalog owns the newer lifecycle. A late
        // terminal callback for the old handle must not clear fresh metadata.
        if (current->parameter_catalog_ready) {
            erase_deferred_plugin_param_failure(key, stale_plugin);
            stale_plugin->parameter_invalidation_emitted = true;
            return false;
        }
        // Do not publish behind a replacement job that is already active,
        // but also do not consume the old handle's one-shot invalidation. The
        // authoritative replacement helper may still need to cancel that job
        // and clear the old catalog before it starts the canonical request.
        if (replacement_discovery_active) return false;
    }

    // Callers hold plugin_mutex through the queue insertion. This serializes
    // invalidation before any replacement job registration or final params
    // emission (the established lock order is plugin_mutex -> evt_mutex).
    const bool queued = push_plugin_param_invalidation(
        Event{EVENT_PLUGIN_PARAM_DISCOVERY, 0,
              discovery_status_json(
                  node_id,
                  stale_plugin ? stale_plugin->plugin_generation
                               : (current ? current->plugin_generation : 0),
                  stale_plugin ? stale_plugin->catalog_revision
                               : (current ? current->catalog_revision : 0),
                  "invalidated", "catalog", {}, nullptr, {}, {}, {},
                  request_token)},
        key, stale_plugin);
    // Queue pressure must not consume the old handle's one-shot marker: a
    // later stale callback or replacement pass can retry the authoritative
    // invalidation instead of treating a dropped event as delivered.
    if (queued && stale_plugin) {
        stale_plugin->parameter_invalidation_emitted = true;
    }
    return queued;
}

bool AudioEngine::Impl::publish_plugin_param_invalidation(
    const juce::String& node_id, const PluginHandle& stale_plugin,
    const std::string& request_token) {
    std::lock_guard<std::mutex> lock(plugin_mutex);
    return publish_plugin_param_invalidation_locked(
        node_id, stale_plugin, request_token);
}

void AudioEngine::Impl::get_plugin_params(const std::string& payload) {
    const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
        payload.data(), static_cast<int>(payload.size())));
    auto* object = parsed.getDynamicObject();
    if (object == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: expected JSON object"});
        return;
    }
    const auto node_id_value = object->getProperty("node_id");
    if (!node_id_value.isString() || node_id_value.toString().isEmpty()) {
        push_event(Event{EVENT_ERROR, 1, "get_plugin_params: missing node_id"});
        return;
    }
    const auto node_id = node_id_value.toString();
    const auto key = node_id.toStdString();
    if (key.size() > safety_limits::kNodeIdBytes) {
        // Reject before hydrate parsing or any typed payload/fallback retains
        // the untrusted identity. Rust applies the same UTF-8 byte ceiling at
        // IPC admission, so a real frontend invocation rejects synchronously
        // and releases its coordinator state.
        push_event(Event{
            EVENT_ERROR, 1,
            "get_plugin_params: node_id exceeds 128 UTF-8 bytes"});
        return;
    }

    // Optional "hydrate_param_ids" array: validated, deduped, malformed
    // entries ignored. These IDs get expensive detail work on later requests
    // even though they were not part of the curated top-N.
    const auto hydrate_ids =
        parseHydrateParamIds(object->getProperty("hydrate_param_ids"));
    const auto parsed_request_token =
        parse_request_token(object->getProperty("request_token"));
    if (!parsed_request_token) {
        push_event(Event{
            EVENT_ERROR, 1,
            "get_plugin_params: request_token must be a canonical non-zero decimal u64 string"});
        return;
    }
    const auto request_token = *parsed_request_token;
    const auto generation_value = object->getProperty("plugin_generation");
    const auto revision_value = object->getProperty("catalog_revision");
    const auto requested_generation = parse_generation(generation_value);
    const auto requested_revision = parse_catalog_revision(revision_value);
    const bool identity_supplied = !generation_value.isVoid() ||
                                   !revision_value.isVoid();
    const bool complete_identity = requested_generation.has_value() &&
                                   requested_revision.has_value();

    // Build the two authoritative terminal events outside plugin_mutex:
    // capability getters may touch the hosted instance, while the mutex is
    // reserved strictly for ownership/identity serialization. Insertion is a
    // single atomic batch below, so a rejected params event can never leave a
    // capabilities event behind to consume more space on every retry.
    const auto make_param_events = [](const PluginHandle& current) {
        // The worker produced these immutable bytes once. Cached
        // resynchronization never serializes on the control or message thread.
        auto capabilities = current->serialized_parameter_capabilities;
        auto parameters = current->serialized_parameter_catalog;
        return std::pair{
            Event{EVENT_PLUGIN_CAPABILITIES, 0, std::move(capabilities)},
            Event{EVENT_PLUGIN_PARAMS, 0, std::move(parameters)}};
    };

    const auto terminal_delivery_error = [node_id, request_token](
                                             const PluginHandle& current,
                                             const char* error) {
        return Event{EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                     discovery_status_json(
                         node_id, current->plugin_generation,
                         current->catalog_revision, "error", "catalog",
                         error, "catalog", {}, {}, {}, request_token)};
    };

    const auto emit_cached_params =
        [this, node_id, key, request_token, make_param_events,
         terminal_delivery_error](
            const PluginHandle& current) {
        auto events = make_param_events(current);
        // Keep the final exact-handle check and both authoritative emissions
        // in one plugin-mutex section. A reload/replacement can otherwise
        // land after commit but before push_event and enqueue stale metadata
        // after the replacement's invalidation event.
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        if (entry == plugin_cache.end() || entry->second.plugin != current) {
            return false;
        }
        std::vector<Event> batch;
        batch.reserve(3);
        // The frontend accepts a snapshot only after this matching identity
        // handshake. Keeping it in the same all-or-nothing batch prevents a
        // queued catalog from an old node incarnation populating a reused ID.
        batch.push_back(Event{
            EVENT_PLUGIN_PARAM_DISCOVERY, 0,
            discovery_status_json(
                node_id, current->plugin_generation,
                current->catalog_revision, "discovering", "catalog", {},
                nullptr, {}, {}, {}, request_token)});
        batch.push_back(std::move(events.first));
        batch.push_back(std::move(events.second));
        const auto result = push_authoritative_event_batch(
            std::move(batch), key, current);
        if (result != AuthoritativeBatchResult::Queued) {
            const auto* error = result == AuthoritativeBatchResult::PayloadTooLarge
                ? "plugin parameter catalog exceeds the event payload limit"
                : "plugin parameter result delivery was blocked by event queue pressure; retry";
            // Cached delivery has no discovery job to retain. Publish a
            // guaranteed-small typed terminal error so the coordinator can
            // release the request and retry after pressure subsides.
            if (!defer_plugin_param_failure(
                    key, current, terminal_delivery_error(current, error))) {
                push_event(Event{
                    EVENT_ERROR, 2,
                    "plugin parameter terminal fallback unavailable for node " +
                        key});
            }
        }
        return true;
    };

    // ONE coherent plugin_mutex critical section decides everything a request
    // needs before any message-thread work: the exact plugin handle, the
    // in-flight job coalescing, the current parameter_catalog_ready flag, and
    // the cached descriptor snapshot. A job commit runs under the same mutex
    // and erases its registry entry atomically with the commit, so the flag
    // read here can never be stale relative to the registry: a request can
    // never observe "no job + catalog not ready" right after a commit, and a
    // second full catalog job is never started for a just-committed catalog.
    PluginHandle plugin;
    bool immediate = false;
    bool hydration_mode = false;
    juce::Array<ParamDescriptor> cached_descriptors;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        if (entry != plugin_cache.end() && entry->second.plugin != nullptr &&
            entry->second.plugin->instance != nullptr) {
            plugin = entry->second.plugin;
            // Hydration against an installed catalog is authorized only by
            // its exact wire identity. Settle a stale request against its
            // ORIGINATING tuple and token: the old frontend incarnation can
            // release those IDs before invalidation, while a replacement
            // catalog rejects the event without inheriting stale success.
            const bool hydration_identity_required =
                !hydrate_ids.empty() && plugin->parameter_catalog_ready;
            const bool identity_mismatch = complete_identity &&
                (*requested_generation != plugin->plugin_generation ||
                 *requested_revision != plugin->catalog_revision);
            if (!hydrate_ids.empty() &&
                ((hydration_identity_required && !complete_identity) ||
                 (identity_supplied && (!complete_identity || identity_mismatch)))) {
                const auto settlement_generation = complete_identity
                    ? *requested_generation : plugin->plugin_generation;
                const auto settlement_revision = complete_identity
                    ? *requested_revision : plugin->catalog_revision;
                auto stale_settlement = Event{
                    EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                    discovery_status_json(
                        node_id, settlement_generation,
                        settlement_revision, "settled", "enrichment",
                        "stale hydration request ignored", nullptr, {},
                        hydrate_ids, {}, request_token, true)};
                if (!push_event(stale_settlement) &&
                    !defer_plugin_param_failure(
                        key, {}, std::move(stale_settlement))) {
                    dbg_log("stale hydration settlement fallback unavailable for node=" +
                            key);
                }
                return;
            }
            // Coalesce with any in-flight job for this node. One job per
            // plugin node supports both the initial catalog mode and cached
            // hydration mode; concurrent requests append their hydrate IDs
            // and receive the result when that job commits (late IDs are
            // never lost).
            const bool catalog_ready = plugin->parameter_catalog_ready;
            const auto existing = param_discovery_jobs.find(key);
            if (existing != param_discovery_jobs.end()) {
                auto& job = existing->second;
                const bool same_plugin = job->plugin_handle() == plugin;
                const bool active = !job->cancelled() && !job->finished();
                const bool token_matches =
                    job->request_token() == request_token;
                if (same_plugin && active &&
                    !(catalog_ready && hydrate_ids.empty()) &&
                    (catalog_ready || token_matches) &&
                    job->appendHydrateIds(hydrate_ids)) {
                    return;  // exact lifecycle coalesced; no second job
                }
                if (same_plugin && active && catalog_ready &&
                    hydrate_ids.empty()) {
                    // Do not let an enrichment job swallow a base
                    // resynchronization request. The immutable cached snapshot
                    // is emitted below with this request's token.
                } else if (same_plugin && job->finished()) {
                    // The terminal callback marks finished while holding the
                    // job IDs mutex before it waits for plugin_mutex. Do not
                    // append to that closed lifecycle; remove its registry
                    // entry and serve this request from the committed cache
                    // or a fresh job below. on_finished erases by pointer and
                    // therefore cannot remove the replacement registration.
                    param_discovery_jobs.erase(existing);
                } else {
                    // Stale job (the plugin was replaced since it was posted):
                    // cancel it and start a fresh job for the current handle.
                    // Its queued cancellation is silent, so emit invalidation
                    // here before the replacement job's discovering status.
                    const auto stale_plugin = job->plugin_handle();
                    const auto stale_request_token = job->request_token();
                    job->cancel();
                    param_discovery_jobs.erase(existing);
                    if (!same_plugin) {
                        publish_plugin_param_invalidation_locked(node_id,
                                                                  stale_plugin,
                                                                  stale_request_token);
                    }
                }
            }
            if (catalog_ready && hydrate_ids.empty()) {
                // Cached catalog and nothing to hydrate: emit the cached
                // payload immediately, without any message-thread round trip
                // or rediscovery. The snapshot is taken atomically with the
                // decision above.
                immediate = true;
                cached_descriptors = plugin->param_descriptors;
            } else if (catalog_ready) {
                // Hydration-mode job against the current cached catalog; the
                // snapshot is taken atomically with the decision above.
                hydration_mode = true;
                cached_descriptors = plugin->param_descriptors;
            }
        }
    }
    if (plugin == nullptr) {
        // Valid node_id but no hosted plugin: a typed discovery error lets
        // the frontend clear pending coordinator state and offer retry. The
        // generic EVENT_ERROR is kept for existing consumers.
        const auto error = "get_plugin_params: node not in cache: " + key;
        auto typed_error = Event{
            EVENT_PLUGIN_PARAM_DISCOVERY, 0,
            discovery_status_json(node_id, "error", error, request_token)};
        // The bounded deferred terminal lane is independent of main-queue
        // pressure. Cache misses have no hosted identity, but they still own a
        // frontend request that must be released exactly once.
        if (!push_event(typed_error)) {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (!defer_plugin_param_failure(key, {}, std::move(typed_error))) {
                push_event(Event{
                    EVENT_ERROR, 2,
                    "plugin parameter terminal fallback unavailable for node " +
                        key});
            }
        }
        push_event(Event{EVENT_ERROR, 1, error});
        return;
    }
    if (immediate) {
        if (!emit_cached_params(plugin)) {
            publish_plugin_param_invalidation(node_id, plugin);
        }
        return;
    }

    // Asynchronous job path: get_plugin_params returns immediately and the
    // job's cooperative slices run on the JUCE message thread. No blocking
    // wait and no timeout here.
    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto current = plugin_cache.find(key);
        if (current == plugin_cache.end() ||
            current->second.plugin != plugin) {
            publish_plugin_param_invalidation_locked(node_id, plugin);
            return;
        }
        auto typed_error = Event{
            EVENT_PLUGIN_PARAM_DISCOVERY, 0,
            discovery_status_json(
                node_id, plugin->plugin_generation,
                plugin->catalog_revision, "error", "catalog",
                "get_plugin_params: MessageManager is null", "catalog",
                {}, {}, {}, request_token)};
        if (!push_event(typed_error)) {
            if (!defer_plugin_param_failure(
                    key, plugin, std::move(typed_error))) {
                push_event(Event{
                    EVENT_ERROR, 2,
                    "plugin parameter terminal fallback unavailable for node " +
                        key});
            }
        }
        return;
    }

    const auto alive = this->alive;
    const auto job_generation = plugin->plugin_generation;
    const auto job_revision = plugin->catalog_revision;
    const auto is_current = [alive, this, key, plugin, job_generation,
                             job_revision]() {
        if (!alive->load(std::memory_order_acquire)) return false;
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin_cache.find(key);
        return entry != plugin_cache.end() && entry->second.plugin == plugin &&
               plugin->plugin_generation == job_generation &&
               plugin->catalog_revision == job_revision;
    };
    const auto publish_catalog =
        [alive, this, node_id, key, plugin, job_generation, job_revision,
         request_token](
            ParameterDiscoveryJob*,
            const juce::Array<ParamDescriptor>& descriptors,
            const std::string& capabilities_json,
            const std::string& snapshot_json)
            -> ParameterDiscoveryJob::CommitResult {
            using Outcome = ParameterDiscoveryJob::CommitOutcome;
            if (!alive->load(std::memory_order_acquire)) {
                return {Outcome::Invalidated, {}};
            }
            PluginMutexDiagnostic mutex_diagnostic(
                "catalog", capabilities_json.size() + snapshot_json.size());
            std::lock_guard<std::mutex> lock(plugin_mutex);
            mutex_diagnostic.acquired();
            const auto entry = plugin_cache.find(key);
            if (entry == plugin_cache.end() ||
                entry->second.plugin != plugin ||
                plugin->plugin_generation != job_generation ||
                plugin->catalog_revision != job_revision) {
                return {Outcome::Invalidated, {}};
            }
            std::vector<Event> batch;
            batch.reserve(3);
            batch.push_back(Event{
                EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                discovery_status_json(
                    node_id, plugin->plugin_generation,
                    plugin->catalog_revision, "discovering", "catalog", {},
                    nullptr, {}, {}, {}, request_token)});
            batch.push_back(Event{
                EVENT_PLUGIN_CAPABILITIES, 0, capabilities_json});
            batch.push_back(Event{EVENT_PLUGIN_PARAMS, 0, snapshot_json});
            const auto delivery = push_authoritative_event_batch(
                std::move(batch), key, plugin);
            if (delivery == AuthoritativeBatchResult::QueuePressure) {
                return {Outcome::RetryDelivery, {}};
            }
            if (delivery == AuthoritativeBatchResult::PayloadTooLarge) {
                return {Outcome::Failed,
                        "plugin parameter catalog exceeds the event payload limit"};
            }
            // Publication succeeded: install the base cache exactly once.
            // Hydration starts only after this point, so deltas can never
            // overtake their snapshot.
            plugin->param_descriptors = descriptors;
            refresh_parameter_processor_indices_locked(*plugin);
            plugin->last_param_values.assign(
                static_cast<std::size_t>(descriptors.size()), 0.0);
            plugin->meter_parameter_indices.clear();
            plugin->non_meter_parameter_indices.clear();
            for (int i = 0; i < descriptors.size(); ++i) {
                const auto& descriptor = descriptors.getReference(i);
                auto& cached_descriptor =
                    plugin->param_descriptors.getReference(i);
                auto effective_value = descriptor.currentValueNormalized;
                const auto processor_index =
                    cached_descriptor.processorIndex;
                if (plugin->instance &&
                    processor_index !=
                        std::numeric_limits<std::uint16_t>::max() &&
                    static_cast<int>(processor_index) != i) {
                    auto& parameters = plugin->instance->getParameters();
                    if (static_cast<int>(processor_index) < parameters.size() &&
                        parameters[static_cast<int>(processor_index)] !=
                            nullptr) {
                        const auto live_value = static_cast<double>(
                            parameters[static_cast<int>(processor_index)]
                                ->getValue());
                        if (std::isfinite(live_value)) {
                            effective_value = live_value;
                        }
                    }
                }
                cached_descriptor.currentValueNormalized = effective_value;
                plugin->last_param_values[static_cast<std::size_t>(i)] =
                    effective_value;
                (descriptor.widgetType == WidgetType::Meter
                     ? plugin->meter_parameter_indices
                     : plugin->non_meter_parameter_indices)
                    .push_back(i);
            }
            plugin->meter_poll_cursor = 0;
            plugin->non_meter_poll_cursor = 0;
            plugin->serialized_parameter_capabilities = capabilities_json;
            plugin->serialized_parameter_catalog = snapshot_json;
            plugin->parameter_catalog_ready = true;
            refresh_closed_editor_parameter_indices_locked(key, *plugin);
            midi_control.mark_targets_dirty();
            return {Outcome::Committed, {}};
        };
    const auto commit =
        [alive, this, key, plugin, job_generation, job_revision](
            ParameterDiscoveryJob* self,
            const juce::Array<ParamDescriptor>& descriptors,
            const std::vector<std::uint32_t>& hydrated_ids,
            bool catalog_mode) -> ParameterDiscoveryJob::CommitResult {
            using Outcome = ParameterDiscoveryJob::CommitOutcome;
            (void)catalog_mode;
            if (!alive->load(std::memory_order_acquire)) {
                return {Outcome::Invalidated, {}};
            }
            PluginMutexDiagnostic mutex_diagnostic(
                "metadata",
                self->metadata_delta_json().size() +
                    self->metadata_settlement_json().size());
            std::lock_guard<std::mutex> lock(plugin_mutex);
            mutex_diagnostic.acquired();
            if (self->deferCommitForPendingIds()) {
                return {Outcome::DeferredWork, {}};
            }
            const auto entry = plugin_cache.find(key);
            if (entry == plugin_cache.end() ||
                entry->second.plugin != plugin ||
                plugin->plugin_generation != job_generation ||
                plugin->catalog_revision != job_revision ||
                !plugin->parameter_catalog_ready) {
                return {Outcome::Invalidated, {}};
            }
            std::vector<Event> batch;
            batch.reserve(2);
            batch.push_back(Event{EVENT_PLUGIN_PARAM_METADATA, 0,
                                  self->metadata_delta_json()});
            batch.push_back(Event{EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                                  self->metadata_settlement_json()});
            const auto delivery = push_authoritative_event_batch(
                std::move(batch), key, plugin);
            if (delivery == AuthoritativeBatchResult::QueuePressure) {
                return {Outcome::RetryDelivery, {}};
            }
            if (delivery == AuthoritativeBatchResult::PayloadTooLarge) {
                return {Outcome::Failed,
                        "plugin parameter metadata exceeds the event payload limit"};
            }

            // Apply enrichment-owned cache fields only. Snapshot values and
            // polling remain separate authorities; a delta is never a live
            // parameter-value update.
            for (const auto id : hydrated_ids) {
                int source_index = -1;
                int target_index = -1;
                for (int i = 0; i < descriptors.size(); ++i) {
                    if (descriptors.getReference(i).id == id) {
                        source_index = i;
                        break;
                    }
                }
                for (int i = 0; i < plugin->param_descriptors.size(); ++i) {
                    if (plugin->param_descriptors.getReference(i).id == id) {
                        target_index = i;
                        break;
                    }
                }
                if (source_index < 0 || target_index < 0) continue;
                const auto& source = descriptors.getReference(source_index);
                auto& target =
                    plugin->param_descriptors.getReference(target_index);
                target.widgetType = source.widgetType;
                target.taper = source.taper;
                target.discreteOptions = source.discreteOptions;
                target.currentValuePlain = source.currentValuePlain;
                target.isHydrated = source.isHydrated;
                auto live_value = source.currentValueNormalized;
                const auto processor_index = target.processorIndex;
                if (plugin->instance &&
                    processor_index !=
                        std::numeric_limits<std::uint16_t>::max() &&
                    static_cast<int>(processor_index) != target_index) {
                    auto& parameters = plugin->instance->getParameters();
                    if (static_cast<int>(processor_index) < parameters.size() &&
                        parameters[static_cast<int>(processor_index)] !=
                            nullptr) {
                        const auto candidate = static_cast<double>(
                            parameters[static_cast<int>(processor_index)]
                                ->getValue());
                        if (std::isfinite(candidate)) live_value = candidate;
                    }
                }
                // `live_value` may be some slices old. A MIDI control must not
                // start from it, so its parameters are left to the polling.
                if (!plugin->midi_parameters.contains(id)) {
                    target.currentValueNormalized = live_value;
                }
                if (static_cast<std::size_t>(target_index) <
                    plugin->last_param_values.size()) {
                    plugin->last_param_values[
                        static_cast<std::size_t>(target_index)] =
                        live_value;
                }
            }
            const auto it = param_discovery_jobs.find(key);
            if (it != param_discovery_jobs.end() &&
                it->second.get() == self) {
                param_discovery_jobs.erase(it);
            }
            return {Outcome::Committed, {}};
        };
    const auto on_finished = [alive, this, key](ParameterDiscoveryJob* self) {
        if (!alive->load(std::memory_order_acquire)) return;
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto it = param_discovery_jobs.find(key);
        if (it != param_discovery_jobs.end() && it->second.get() == self) {
            param_discovery_jobs.erase(it);
        }
    };
    const auto on_error = [alive, this, node_id, key, plugin,
                           hydration_mode, hydrate_ids, request_token](
                              ParameterDiscoveryJob* self,
                              const std::string& error) {
        if (!alive->load(std::memory_order_acquire)) return;
#if defined(PATCHTRAY_NATIVE_TESTS)
        if (parameter_discovery_on_error_before_lock_for_test) {
            parameter_discovery_on_error_before_lock_for_test(self);
        }
#endif
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto registered = param_discovery_jobs.find(key);
        if (registered == param_discovery_jobs.end() ||
            registered->second.get() != self) {
            // A fresh same-handle request may remove this terminal job and
            // publish cached params while on_error is waiting for the plugin
            // mutex. Only the registry owner may terminate the lifecycle.
            return;
        }
        const auto entry = plugin_cache.find(key);
        if (entry == plugin_cache.end() || entry->second.plugin != plugin) {
            // A controller/plugin failure can race replacement after the
            // slice's initial identity check. Do not attach the old job's
            // error to the replacement node; release the old lifecycle
            // through the same ordered invalidation path instead.
            publish_plugin_param_invalidation_locked(node_id, plugin);
            return;
        }
        const auto safe_error = bounded_discovery_error(error);
        const bool enrichment_scope = hydration_mode ||
                                      plugin->parameter_catalog_ready;
        auto failed_ids = self->settled_hydrate_ids();
        failed_ids.insert(failed_ids.end(),
                          self->unknown_hydrate_ids().begin(),
                          self->unknown_hydrate_ids().end());
        if (failed_ids.empty() && enrichment_scope) failed_ids = hydrate_ids;
        dbg_log("parameter discovery failed: node=" + key +
                " error=\"" + safe_error + "\"");
        auto typed_error = Event{
            EVENT_PLUGIN_PARAM_DISCOVERY, 0,
            discovery_status_json(
                node_id, plugin->plugin_generation,
                plugin->catalog_revision, "error",
                enrichment_scope ? "enrichment" : "catalog", safe_error,
                enrichment_scope ? "enrichment" : "catalog", {}, {},
                enrichment_scope ? failed_ids
                                 : std::vector<std::uint32_t>{},
                request_token)};
        if (!push_event(typed_error)) {
            // Multiple failed enrichment jobs for one hosted identity can
            // carry disjoint ID lists. The bounded deferred lane keeps one
            // event per node, so its pressure-only form intentionally omits
            // failed_param_ids: the frontend releases every pending ID for
            // this exact identity. Normally queued errors retain per-ID UX.
            if (enrichment_scope) {
                typed_error = Event{
                    EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                    discovery_status_json(
                        node_id, plugin->plugin_generation,
                        plugin->catalog_revision, "error", "enrichment",
                        safe_error, "enrichment", {}, {}, {},
                        request_token)};
            }
            if (!defer_plugin_param_failure(
                    key, plugin, std::move(typed_error))) {
                push_event(Event{
                    EVENT_ERROR, 2,
                    "plugin parameter terminal fallback unavailable for node " +
                        key});
            }
        }
    };
    const auto on_invalidated =
        [alive, this, node_id, plugin, request_token]() {
        if (!alive->load(std::memory_order_acquire)) return;
        publish_plugin_param_invalidation(node_id, plugin, request_token);
    };

    ParameterCapabilityValue capability_values;
    capability_values.accepts_midi = plugin->accepts_midi;
    capability_values.produces_midi = plugin->produces_midi;
    capability_values.is_midi_effect = plugin->is_midi_effect;
    capability_values.supports_mpe = plugin->supports_mpe;
    capability_values.audio_inputs = plugin->num_inputs;
    capability_values.audio_outputs = plugin->num_outputs;
    ParameterCatalogIdentity parameter_identity{
        key, plugin->plugin_generation, plugin->catalog_revision};

    auto job = std::make_shared<ParameterDiscoveryJob>(
        key, plugin, plugin->instance.get(),
        hydration_mode ? ParameterDiscoveryJob::Mode::HydrateCached
                       : ParameterDiscoveryJob::Mode::Catalog,
        hydrate_ids, std::move(cached_descriptors),
        ParameterDiscoveryJob::Callbacks{std::move(is_current),
                                         std::move(commit),
                                         std::move(on_finished),
                                         std::move(on_error),
                                         std::move(on_invalidated),
                                         std::move(publish_catalog)},
        param_discovery_scheduler, param_metadata_worker,
        std::move(parameter_identity), capability_values, request_token);
    bool registered = false;
    bool coalesced = false;
    {
        // Revalidate the exact handle and registry after allocating the job.
        // Reload runs on the message thread while GET_PARAMS is accepted on
        // the control thread, so the earlier snapshot cannot authorize this
        // insertion by itself.
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto current_entry = plugin_cache.find(key);
        if (current_entry == plugin_cache.end() ||
            current_entry->second.plugin != plugin) {
            publish_plugin_param_invalidation_locked(node_id, plugin);
        } else {
            const auto existing = param_discovery_jobs.find(key);
            if (existing != param_discovery_jobs.end()) {
                auto& current_job = existing->second;
                const bool same_plugin =
                    current_job->plugin_handle() == plugin;
                if (same_plugin && !current_job->cancelled() &&
                    !current_job->finished() &&
                    (plugin->parameter_catalog_ready ||
                     current_job->request_token() == request_token) &&
                    current_job->appendHydrateIds(hydrate_ids)) {
                    coalesced = true;
                } else if (same_plugin && current_job->finished()) {
                    param_discovery_jobs.erase(existing);
                } else {
                    const auto stale_plugin = current_job->plugin_handle();
                    const auto stale_request_token =
                        current_job->request_token();
                    current_job->cancel();
                    param_discovery_jobs.erase(existing);
                    if (!same_plugin) {
                        publish_plugin_param_invalidation_locked(node_id,
                                                                  stale_plugin,
                                                                  stale_request_token);
                    }
                }
            }
            if (!coalesced) {
                registered = param_discovery_jobs.emplace(key, job).second;
                if (registered && hydration_mode) {
                    // Catalog discovering is inserted atomically beside its
                    // snapshot. Enrichment discovery is advisory—the delta +
                    // settlement batch remains the terminal authority.
                    push_event(Event{
                        EVENT_PLUGIN_PARAM_DISCOVERY, 0,
                        discovery_status_json(
                            node_id, plugin->plugin_generation,
                            plugin->catalog_revision, "discovering",
                            "enrichment", {}, nullptr, {}, {}, {},
                            request_token)});
                }
            }
        }
    }
    if (coalesced || !registered) return;
    job->start();
}

void AudioEngine::Impl::refresh_plugin_params_after_replacement(
    const juce::String& node_id, const PluginHandle& replaced_plugin) {
    const auto key = node_id.toStdString();
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        std::string replaced_request_token;
        const auto existing = param_discovery_jobs.find(key);
        if (existing != param_discovery_jobs.end()) {
            // The frontend may still be in its pre-identity pending state.
            // Preserve that request's correlation token on the terminal
            // invalidation so reload can release it without accepting an
            // arbitrary generation from a deleted/reused node lifecycle.
            if (existing->second->plugin_handle() == replaced_plugin) {
                replaced_request_token = existing->second->request_token();
            }
            existing->second->cancel();
            param_discovery_jobs.erase(existing);
        }
        // Queue the old-handle invalidation while registration/commit is
        // excluded. The frontend's next generation-scoped request owns the
        // fresh request token; starting an uncorrelated native request here
        // could let an old catalog lifecycle authorize a reused node ID.
        publish_plugin_param_invalidation_locked(
            node_id, replaced_plugin, replaced_request_token);
    }
}

void AudioEngine::Impl::set_param(const std::string& payload) {
    const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
        payload.data(), static_cast<int>(payload.size())));
    auto* object = parsed.getDynamicObject();
    if (object == nullptr) {
        push_event(Event{EVENT_ERROR, 1, "set_param: expected JSON object"});
        return;
    }
    const auto node_value = object->getProperty("node_id");
    const auto id_value = object->getProperty("param_id");
    const auto normalized_value = object->getProperty("value_norm");
    if (!node_value.isString() || node_value.toString().isEmpty() ||
        !(id_value.isInt() || id_value.isInt64()) ||
        !(normalized_value.isInt() || normalized_value.isInt64() ||
          normalized_value.isDouble())) {
        push_event(Event{EVENT_ERROR, 1,
                         "set_param: missing or invalid node_id/param_id/value_norm"});
        return;
    }
    const auto id_number = static_cast<juce::int64>(id_value);
    const double value = static_cast<double>(normalized_value);
    if (id_number < 0 || id_number > std::numeric_limits<std::uint32_t>::max() ||
        !std::isfinite(value) || value < 0.0 || value > 1.0) {
        push_event(Event{EVENT_ERROR, 1,
                         "set_param: param_id/value_norm is out of range"});
        return;
    }

    const auto key = node_value.toString().toStdString();
    const auto param_id = static_cast<std::uint32_t>(id_number);
    dispatch_param_value(key, param_id, value);
}

void AudioEngine::Impl::refresh_parameter_processor_indices_locked(
    HostedPlugin& plugin) {
    constexpr auto invalid = std::numeric_limits<std::uint16_t>::max();
    for (auto& descriptor : plugin.param_descriptors) {
        descriptor.processorIndex = invalid;
    }
    if (!plugin.instance) return;

    auto& parameters = plugin.instance->getParameters();
    std::vector<std::pair<std::uint32_t, std::uint16_t>> exact_indices;
    const auto bounded_count = std::min<std::size_t>(
        static_cast<std::size_t>(parameters.size()), invalid);
    exact_indices.reserve(bounded_count);
    for (std::size_t index = 0; index < bounded_count; ++index) {
        auto* hosted = dynamic_cast<juce::HostedAudioProcessorParameter*>(
            parameters[static_cast<int>(index)]);
        std::uint32_t id = 0;
        if (hosted != nullptr &&
            parse_param_id_str(hosted->getParameterID(), id)) {
            exact_indices.emplace_back(id, static_cast<std::uint16_t>(index));
        }
    }
    std::sort(exact_indices.begin(), exact_indices.end(),
              [](const auto& left, const auto& right) {
                  return left.first < right.first;
              });

    for (int descriptor_index = 0;
         descriptor_index < plugin.param_descriptors.size();
         ++descriptor_index) {
        auto& descriptor =
            plugin.param_descriptors.getReference(descriptor_index);
        const auto found = std::lower_bound(
            exact_indices.begin(), exact_indices.end(), descriptor.id,
            [](const auto& entry, std::uint32_t id) {
                return entry.first < id;
            });
        if (found != exact_indices.end() && found->first == descriptor.id) {
            descriptor.processorIndex = found->second;
            continue;
        }

        // Non-VST/fake formats can expose opaque hosted IDs. Their catalog
        // and processor arrays are the only available common ordering.
        if (descriptor_index < parameters.size()) {
            auto* hosted = dynamic_cast<juce::HostedAudioProcessorParameter*>(
                parameters[descriptor_index]);
            std::uint32_t ignored = 0;
            if (hosted == nullptr ||
                !parse_param_id_str(hosted->getParameterID(), ignored)) {
                descriptor.processorIndex =
                    static_cast<std::uint16_t>(descriptor_index);
            }
        }
    }
}

void AudioEngine::Impl::note_param_value_locked(HostedPlugin& plugin,
                                                ParamDescriptor& descriptor,
                                                double value) {
    if (!std::isfinite(value)) return;
    const auto tracker = plugin.midi_parameters.find(descriptor.id);
    if (tracker != plugin.midi_parameters.end()) {
        tracker->second.observe(descriptor.currentValueNormalized, value,
                                descriptor.stepCount > 0,
                                MidiParameterTracker::Clock::now());
    }
    descriptor.currentValueNormalized = value;
}

void AudioEngine::Impl::dispatch_param_value(
    const std::string& key, std::uint32_t param_id, double value,
    std::optional<MidiParameterWrite> midi) {
    const bool emit_ack = !midi;
    PluginHandle plugin;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        // Worked out just before another document's graph went live.
        if (midi && midi_control.bindings_retired()) return;
        const auto entry = plugin_cache.find(key);
        if (entry != plugin_cache.end()) plugin = entry->second.plugin;
    }
    if (!plugin || !plugin->instance) {
        if (emit_ack) {
            push_event(Event{EVENT_ERROR, 1,
                             "set_param: node not in cache: " + key});
        }
        return;
    }

    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        if (emit_ack) {
            push_event(Event{EVENT_ERROR, 1,
                             "set_param: MessageManager is null"});
        }
        return;
    }

    // Counted here and not when it is carried out: the control thread sees the
    // writes of the application and of MIDI controls in the order they go to
    // the plug-in. `plugin` keeps the tracker alive, and the map only grows.
    MidiParameterTracker* tracker = nullptr;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        const auto entry = plugin->midi_parameters.find(param_id);
        if (entry != plugin->midi_parameters.end()) {
            tracker = &entry->second;
            tracker->write_posted(value, midi.has_value());
            if (midi) midi->revision = tracker->requested_revision;
        }
    }

    auto apply = [alive = this->alive, this, key, plugin, param_id, value,
                  midi, emit_ack, tracker] {
        if (!alive->load(std::memory_order_acquire)) return;
        bool applied = false;
        int parameter_index = -1;
        int descriptor_index = -1;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            struct WriteFinished {
                MidiParameterTracker* tracker;
                ~WriteFinished() {
                    if (tracker != nullptr) tracker->write_finished();
                }
            } finished{tracker};
            const auto current = plugin_cache.find(key);
            if (current == plugin_cache.end() || current->second.plugin != plugin ||
                !plugin->instance) {
                return;
            }
            auto& parameters = plugin->instance->getParameters();
            for (int index = 0; index < plugin->param_descriptors.size(); ++index) {
                if (plugin->param_descriptors.getReference(index).id ==
                    param_id) {
                    descriptor_index = index;
                    break;
                }
            }

            if (descriptor_index >= 0) {
                const auto cached = plugin->param_descriptors
                                        .getReference(descriptor_index)
                                        .processorIndex;
                if (cached != std::numeric_limits<std::uint16_t>::max() &&
                    static_cast<int>(cached) < parameters.size() &&
                    parameters[static_cast<int>(cached)] != nullptr) {
                    parameter_index = static_cast<int>(cached);
                }
            }

            // A manually assembled/legacy cache may not have the catalog-time
            // mapping. Resolve its exact numeric hosted ID once and retain it.
            if (parameter_index < 0) {
                for (int index = 0; index < parameters.size(); ++index) {
                    auto* hosted = dynamic_cast<
                        juce::HostedAudioProcessorParameter*>(parameters[index]);
                    std::uint32_t parsed_id = 0;
                    if (hosted != nullptr &&
                        parse_param_id_str(hosted->getParameterID(), parsed_id) &&
                        parsed_id == param_id) {
                        parameter_index = index;
                        if (descriptor_index >= 0 &&
                            index < std::numeric_limits<std::uint16_t>::max()) {
                            plugin->param_descriptors
                                .getReference(descriptor_index)
                                .processorIndex =
                                static_cast<std::uint16_t>(index);
                        }
                        break;
                    }
                }
            }

            const auto positional_fallback_allowed = [&parameters](int index) {
                if (index < 0 || index >= parameters.size() ||
                    parameters[index] == nullptr) {
                    return false;
                }
                auto* hosted = dynamic_cast<juce::HostedAudioProcessorParameter*>(
                    parameters[index]);
                std::uint32_t ignored = 0;
                return hosted == nullptr ||
                       !parse_param_id_str(hosted->getParameterID(), ignored);
            };
            if (parameter_index < 0 && descriptor_index >= 0 &&
                positional_fallback_allowed(descriptor_index)) {
                parameter_index = descriptor_index;
            }
            if (parameter_index < 0 &&
                param_id < static_cast<std::uint32_t>(parameters.size()) &&
                positional_fallback_allowed(static_cast<int>(param_id))) {
                parameter_index = static_cast<int>(param_id);
            }
            if (parameter_index >= 0) {
                auto& parameter = *parameters[parameter_index];
                auto* descriptor =
                    descriptor_index >= 0
                        ? &plugin->param_descriptors.getReference(
                              descriptor_index)
                        : nullptr;
                auto target_value = value;
                double before = 0.0;
                if (midi && tracker != nullptr && descriptor != nullptr) {
                    // The plug-in may have moved the parameter after it was
                    // last polled. Then the control worked from a value that
                    // is gone.
                    note_param_value_locked(
                        *plugin, *descriptor,
                        static_cast<double>(parameter.getValue()));
                    before = descriptor->currentValueNormalized;
                    if (tracker->revision != midi->revision) {
                        const auto rebased = midi->rebased(value, before);
                        if (!rebased) return;
                        target_value = *rebased;
                    }
                }
                parameter.setValue(static_cast<float>(target_value));
                applied = true;
                if (descriptor != nullptr) {
                    const auto read_back =
                        static_cast<double>(parameter.getValue());
                    if (tracker != nullptr && midi) {
                        tracker->control_wrote(
                            before, target_value, read_back,
                            MidiParameterTracker::Clock::now());
                        tracker->descriptor_index = descriptor_index;
                    } else if (tracker != nullptr) {
                        tracker->application_wrote();
                    }
                    if (std::isfinite(read_back)) {
                        descriptor->currentValueNormalized = read_back;
                    }
                }
            }
            if (!emit_ack && applied && parameter_index >= 0 &&
                parameter_index < parameters.size() &&
                parameters[parameter_index] != nullptr) {
                const auto applied_value =
                    static_cast<double>(parameters[parameter_index]->getValue());
                const ChangedParameter change{
                    descriptor_index, applied_value, false, param_id,
                    parameters[parameter_index]->getText(
                        static_cast<float>(applied_value), 1024)};
                if (push_event(Event{
                        EVENT_PARAMETER_CHANGED, 0,
                        parameter_change_json(
                            key, change, plugin->plugin_generation,
                            plugin->catalog_revision)}) &&
                    descriptor_index >= 0 &&
                    static_cast<std::size_t>(descriptor_index) <
                        plugin->last_param_values.size()) {
                    // Advance the polling baseline only after the semantic
                    // feedback event is accepted. Queue pressure therefore
                    // retains the old value for a later polling retry.
                    plugin->last_param_values[
                        static_cast<std::size_t>(descriptor_index)] = applied_value;
                }
            }
        }
        if (applied && emit_ack) {
            push_event(Event{EVENT_ACK, 0, "set_param applied"});
        } else if (!applied && emit_ack) {
            push_event(Event{EVENT_ERROR, 1, "set_param: parameter not found"});
        }
    };

    if (message_manager->isThisTheMessageThread()) {
        apply();
    } else {
        if (!safe_call_async(message_manager, std::move(apply))) {
            if (tracker != nullptr) {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                tracker->write_finished();
            }
            if (emit_ack) {
                push_event(Event{
                    EVENT_ERROR, 1,
                    "set_param: failed to post to the message thread"});
            }
        }
    }
}

void AudioEngine::Impl::refresh_closed_editor_parameter_indices_locked(
    const std::string& node_id, HostedPlugin& plugin) noexcept {
    plugin.closed_editor_parameter_count = 0;
    plugin.closed_editor_poll_cursor = 0;
    if (!active_graph) return;

    const auto node_entry = active_graph->node_index.find(node_id);
    if (node_entry == active_graph->node_index.end() ||
        node_entry->second >= active_graph->nodes.size()) {
        return;
    }
    const auto& node = active_graph->nodes[node_entry->second];
    if (node.kind != NodeKind::Plugin || node.plugin != plugin.instance.get()) {
        return;
    }

    const auto assigned_end = node.assigned_param_ids.begin() +
                              node.assigned_param_count;
    for (int index = 0; index < plugin.param_descriptors.size(); ++index) {
        const auto& descriptor = plugin.param_descriptors.getReference(index);
        if (descriptor.widgetType == WidgetType::Meter) continue;
        const bool explicitly_assigned =
            std::find(node.assigned_param_ids.begin(), assigned_end,
                      descriptor.id) != assigned_end;
        if (!descriptor.isCurated && !explicitly_assigned) continue;
        if (plugin.closed_editor_parameter_count >=
            plugin.closed_editor_parameter_indices.size()) {
            break;
        }
        plugin.closed_editor_parameter_indices[
            plugin.closed_editor_parameter_count++] = index;
    }
}

void AudioEngine::Impl::refresh_all_closed_editor_parameter_indices_locked()
    noexcept {
    for (auto& [node_id, entry] : plugin_cache) {
        if (entry.plugin) {
            refresh_closed_editor_parameter_indices_locked(node_id,
                                                           *entry.plugin);
        }
    }
}

void AudioEngine::Impl::poll_plugin_parameters() {
    if (graph_capture_pending.load(std::memory_order_acquire)) return;
    bool expected = false;
    if (!param_poll_pending.compare_exchange_strong(
            expected, true, std::memory_order_acq_rel)) {
        return;
    }

    std::vector<PollEntry> entries;
    try {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        std::vector<std::pair<std::string, PluginHandle>> plugins;
        plugins.reserve(plugin_cache.size());
        for (const auto& [node_id, entry] : plugin_cache) {
            if (entry.plugin && entry.plugin->instance) {
                plugins.emplace_back(node_id, entry.plugin);
            }
        }
        std::sort(plugins.begin(), plugins.end(),
            [](const auto& left, const auto& right) { return left.first < right.first; });
        if (plugins.empty()) {
            param_poll_pending.store(false, std::memory_order_release);
            return;
        }

        const auto start = param_poll_plugin_cursor % plugins.size();
        entries.reserve(plugins.size());
        for (std::size_t offset = 0; offset < plugins.size(); ++offset) {
            auto& [node_id, plugin] = plugins[(start + offset) % plugins.size()];
            entries.push_back(PollEntry{node_id, plugin, {}});
        }
        param_poll_plugin_cursor = (start + 1) % plugins.size();

        const auto select = [](PollEntry& entry, int index, bool meter) {
            const auto& plugin = *entry.plugin;
            const auto& descriptor =
                plugin.param_descriptors.getReference(index);
            const auto previous =
                static_cast<std::size_t>(index) < plugin.last_param_values.size()
                    ? plugin.last_param_values[static_cast<std::size_t>(index)]
                    : descriptor.currentValueNormalized;
            const auto cached_processor_index = descriptor.processorIndex;
            const int processor_index =
                cached_processor_index !=
                        std::numeric_limits<std::uint16_t>::max()
                    ? static_cast<int>(cached_processor_index)
                    : index;
            entry.selected.push_back(SelectedParameter{
                index, processor_index, descriptor.id, meter,
                plugin.midi_parameters.contains(descriptor.id), previous});
        };

        // What a MIDI control has just written comes first, every time: how
        // soon another value shows tells the plug-in's rounding from a change
        // by the user. This is on top of the budget, but only for a moment
        // after each write and for no more parameters than there are controls.
        const auto awaits_answer = [](const HostedPlugin& plugin, int index) {
            const auto tracker = plugin.midi_parameters.find(
                plugin.param_descriptors.getReference(index).id);
            return tracker != plugin.midi_parameters.end() &&
                   tracker->second.echo_expected &&
                   tracker->second.descriptor_index == index;
        };
        for (auto& entry : entries) {
            for (const auto& [id, tracker] : entry.plugin->midi_parameters) {
                const int index = tracker.descriptor_index;
                if (tracker.echo_expected && index >= 0 &&
                    index < entry.plugin->param_descriptors.size() &&
                    entry.plugin->param_descriptors.getReference(index).id ==
                        id) {
                    select(entry, index, false);
                }
            }
        }

        std::size_t budget = safety_limits::kParameterPollBudget;
        auto select_group = [&](bool meters) {
            std::vector<std::size_t> taken(entries.size(), 0);
            bool progressed = true;
            while (budget > 0 && progressed) {
                progressed = false;
                for (std::size_t i = 0; i < entries.size() && budget > 0; ++i) {
                    auto& plugin = entries[i].plugin;
                    int index = -1;
                    if (meters) {
                        auto& indices = plugin->meter_parameter_indices;
                        if (taken[i] >= indices.size() || indices.empty()) continue;
                        index = indices[plugin->meter_poll_cursor % indices.size()];
                        plugin->meter_poll_cursor =
                            (plugin->meter_poll_cursor + 1) % indices.size();
                    } else if (plugin->editor_open.load(
                                   std::memory_order_acquire)) {
                        auto& indices = plugin->non_meter_parameter_indices;
                        if (taken[i] >= indices.size() || indices.empty()) continue;
                        index =
                            indices[plugin->non_meter_poll_cursor % indices.size()];
                        plugin->non_meter_poll_cursor =
                            (plugin->non_meter_poll_cursor + 1) % indices.size();
                    } else {
                        const auto count = static_cast<std::size_t>(
                            plugin->closed_editor_parameter_count);
                        if (taken[i] >= count || count == 0) continue;
                        index = plugin->closed_editor_parameter_indices[
                            plugin->closed_editor_poll_cursor % count];
                        plugin->closed_editor_poll_cursor =
                            (plugin->closed_editor_poll_cursor + 1) % count;
                    }
                    ++taken[i];
                    if (index < 0 || index >= plugin->param_descriptors.size()) continue;
                    progressed = true;
                    if (awaits_answer(*plugin, index)) continue;  // is selected
                    select(entries[i], index, meters);
                    --budget;
                }
            }
        };
        select_group(true);
        select_group(false);
    } catch (...) {
        param_poll_pending.store(false, std::memory_order_release);
        throw;
    }

    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        param_poll_pending.store(false, std::memory_order_release);
        return;
    }
    const auto poll_generation =
        param_poll_generation.fetch_add(1, std::memory_order_acq_rel) + 1;

    auto poll = [alive = this->alive, this, poll_generation,
                 entries = std::move(entries)]() mutable {
        PollFlagReset reset{param_poll_pending};
        if (!alive->load(std::memory_order_acquire)) return;
        if (param_poll_generation.load(std::memory_order_acquire) != poll_generation ||
            graph_capture_pending.load(std::memory_order_acquire)) {
            return;
        }

        for (auto& entry : entries) {
            if (!entry.plugin || !entry.plugin->instance) continue;

            const int latency = std::max(
                0, entry.plugin->instance->getLatencySamples());
            const bool voice_fault = entry.plugin->voice_routing && entry.plugin->voice_routing->noiseFault();
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                const auto current = plugin_cache.find(entry.node_id);
                if (current != plugin_cache.end() &&
                    current->second.plugin == entry.plugin &&
                    param_poll_generation.load(std::memory_order_acquire) == poll_generation) {
                    if (voice_fault && !entry.plugin->voice_fault_reported) {
                        push_event(Event{EVENT_ERROR, 1,
                            "Voice AI stopped. The aligned signal is still playing. Reload Voice to retry."});
                    }
                    entry.plugin->voice_fault_reported = voice_fault;
                    const int previous = entry.plugin->latency_samples.exchange(
                        latency, std::memory_order_acq_rel);
                    if (previous != latency) {
                        latency_dirty.store(true, std::memory_order_release);
                    }
                }
            }

            std::vector<ChangedParameter> changed;
            changed.reserve(entry.selected.size());
            std::vector<ReadParameter> midi_mapped;
            auto& parameters = entry.plugin->instance->getParameters();
            for (const auto& selected : entry.selected) {
                if (selected.processor_index < 0 ||
                    selected.processor_index >= parameters.size()) {
                    continue;
                }
                auto* parameter = parameters[selected.processor_index];
                if (parameter == nullptr) continue;
                const double current = static_cast<double>(parameter->getValue());
                if (!std::isfinite(current)) continue;
                if (selected.midi_mapped) {
                    // Also without a change: that is how the wait for an
                    // answer to a MIDI control's write ends. And `previous`
                    // is the last value reported, not the last one read.
                    midi_mapped.push_back(ReadParameter{
                        selected.descriptor_index, selected.id, current});
                }
                if (std::isfinite(selected.previous) &&
                    std::abs(current - selected.previous) <= 1.0e-6) {
                    continue;
                }
                changed.push_back(ChangedParameter{
                    selected.descriptor_index, current, selected.meter,
                    selected.id,
                    parameter->getText(static_cast<float>(current), 1024)});
            }
            if (changed.empty() && midi_mapped.empty()) continue;

            std::vector<ChangedParameter> meter_changes;
            meter_changes.reserve(changed.size());
            for (const auto& change : changed) {
                if (change.meter) meter_changes.push_back(change);
            }
            const auto meter_payload = meter_changes.empty()
                ? std::string{} : meter_change_json(entry.node_id, meter_changes);

            std::lock_guard<std::mutex> lock(plugin_mutex);
            const auto current = plugin_cache.find(entry.node_id);
            if (current == plugin_cache.end() || current->second.plugin != entry.plugin ||
                param_poll_generation.load(std::memory_order_acquire) != poll_generation ||
                graph_capture_pending.load(std::memory_order_acquire)) {
                continue;
            }

            for (const auto& read : midi_mapped) {
                if (read.index < 0 ||
                    read.index >= entry.plugin->param_descriptors.size()) {
                    continue;
                }
                auto& descriptor =
                    entry.plugin->param_descriptors.getReference(read.index);
                if (descriptor.id == read.id) {
                    note_param_value_locked(*entry.plugin, descriptor,
                                            read.value);
                }
            }
            // A control may have been mapped after this poll was posted, so
            // these count as well. A value noted above is not a change again.
            for (const auto& change : changed) {
                if (change.index < 0 ||
                    change.index >= entry.plugin->param_descriptors.size()) {
                    continue;
                }
                auto& descriptor =
                    entry.plugin->param_descriptors.getReference(change.index);
                if (descriptor.id == change.id) {
                    note_param_value_locked(*entry.plugin, descriptor,
                                            change.value);
                }
            }

            if (!meter_changes.empty() && push_event(
                    Event{EVENT_METER_UPDATE, 0, meter_payload})) {
                for (const auto& change : meter_changes) {
                    if (change.index >= 0 &&
                        static_cast<std::size_t>(change.index) <
                            entry.plugin->last_param_values.size()) {
                        entry.plugin->last_param_values[
                            static_cast<std::size_t>(change.index)] = change.value;
                    }
                }
            }
            for (const auto& change : changed) {
                if (change.meter) continue;
                if (push_event(Event{EVENT_PARAMETER_CHANGED, 0,
                        parameter_change_json(
                            entry.node_id, change,
                            entry.plugin->plugin_generation,
                            entry.plugin->catalog_revision)}) &&
                    change.index >= 0 &&
                    static_cast<std::size_t>(change.index) <
                        entry.plugin->last_param_values.size()) {
                    entry.plugin->last_param_values[
                        static_cast<std::size_t>(change.index)] = change.value;
                }
            }
        }
    };

    try {
        if (message_manager->isThisTheMessageThread()) {
            poll();
        } else {
            if (!safe_call_async(message_manager, std::move(poll))) {
                param_poll_pending.store(false, std::memory_order_release);
            }
        }
    } catch (...) {
        param_poll_pending.store(false, std::memory_order_release);
        throw;
    }
}

}  // namespace patchtray
