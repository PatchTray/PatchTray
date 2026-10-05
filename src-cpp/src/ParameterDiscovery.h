#pragma once

#include <atomic>
#include <array>
#include <chrono>
#include <cstdint>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>

// Raw VST3 SDK headers so the async job can hold its scoped controller
// reference as a member. Only CMake-compiled translation units include this
// header (ParameterDiscovery.cpp, AudioEngineParameters.cpp, NativeTests.cpp);
// the cxx bridge includes only AudioEngine.h.
#include <pluginterfaces/base/smartpointer.h>
#include <pluginterfaces/vst/ivsteditcontroller.h>

#include "GraphTypes.h"
#include "ParameterMetadataWorker.h"
#include "ParameterTypes.h"

namespace patchtray {

// Two-stage parameter catalog discovery (Phase 7, cached catalog).
//
// Stage 1 (basic): a cheap metadata pass over every accepted parameter that
// preserves exact plugin/index order and stable IDs. Production async
// discovery and synchronous compatibility helpers both retain the first
// safety_limits::kPluginParameters entries when a plug-in reports more. It
// collects current/default normalized values, title/shortTitle/units,
// stepCount/unitId/flags, and the metadata-derived widgetType/taper. It NEVER
// calls probeLyingDiscrete,
// probeTaperMidpoint, enumerates discrete option strings, or computes the
// formatted current text for non-selected parameters.
//
// Stage 2 (curation): a deterministic marker that selects at most
// kMaxCuratedParameters eligible descriptors for default rendering. It never
// reorders the descriptor array.
//
// Stage 3 (hydration): the expensive detail work (discrete option
// enumeration, lying-discrete/taper probes, current plain text) performed
// ONLY for the requested ParamIDs on the JUCE message thread.

// Maximum number of descriptors marked isCurated by a single curation pass.
// Manually requested hydration IDs may hydrate additional descriptors beyond
// this count.
inline constexpr int kMaxCuratedParameters = 30;
inline constexpr int kInitialVisibleParameters = 6;

// Stage 1: builds the basic catalog for ALL parameters of a hosted plugin.
// MUST be called on the JUCE message thread (it queries
// IEditController::getParameterInfo, a UI-thread & connected API per the
// VST3 spec). Cheap by design: no probes, no option enumeration, no plain
// text formatting.
juce::Array<ParamDescriptor> discoverParameterCatalog(juce::AudioPluginInstance* plugin);

// Stage 2: deterministic curation. Marks at most kMaxCuratedParameters
// eligible descriptors `isCurated = true`; excluded categories are hidden,
// read-only/meter, bypass, program/preset, bypass-by-title, and MIDI/CC
// helper titles. Automatable parameters are preferred; common names (macro,
// gain, output, mix, drive, cutoff, frequency, resonance, threshold, ratio,
// attack, decay, sustain, release, volume, pan) are boosted. UnitId
// diversity is encouraged deterministically: one best eligible item per unit
// is selected before the remaining slots are filled by score, with the
// original index as the final tie-break. The descriptor array is never
// reordered or resized.
void curateParameterDescriptors(juce::Array<ParamDescriptor>& descriptors);

// Stage 3: performs the expensive detail work for every descriptor whose
// ParamID appears in `param_ids` and which is not already hydrated:
// discrete option enumeration, the lying-discrete probe, the taper midpoint
// probe, the current value refresh, and the current plain text. Unknown IDs
// are tolerated (ignored). Returns the ParamIDs actually hydrated in this
// call (empty when nothing new was hydrated). MUST be called on the JUCE
// message thread.
std::vector<std::uint32_t> hydrateParameterDescriptors(
    juce::AudioPluginInstance* plugin, juce::Array<ParamDescriptor>& descriptors,
    const std::vector<std::uint32_t>& param_ids);

// Full discovery: basic catalog pass, curation, then hydration of the union
// of curated IDs and the manually requested `hydrate_ids`. At most
// kMaxCuratedParameters descriptors are auto-hydrated; manual IDs are
// deduplicated and truncated to safety_limits::kPluginHydrateParamIds. MUST be
// called on the JUCE message thread.
juce::Array<ParamDescriptor> discoverParameters(
    juce::AudioPluginInstance* plugin,
    const std::vector<std::uint32_t>& hydrate_ids = {});

// Parses an optional `hydrate_param_ids` JSON value into a validated,
// deduplicated vector of ParamIDs. Non-array values yield an empty vector;
// malformed entries (non-integers, negative, out of uint32 range) are ignored
// safely. Only the first safety_limits::kPluginHydrateParamIds unique valid IDs
// are retained.
std::vector<std::uint32_t> parseHydrateParamIds(const juce::var& value);

// Serializes a parameter descriptor list to the JSON shape consumed by the
// PatchTray frontend:
//   { "node_id": "...", "params": [ { id, title, shortTitle, units,
//     defaultValueNormalized, currentValueNormalized, stepCount, unitId,
//     unitName, flags, widgetType, taper, discreteOptions, currentValuePlain,
//     plainMinimum/plainMaximum,
//     isModulated, modDepth, isCurated, isHydrated }, ... ] }
// Every existing field is always present; non-hydrated descriptors use safe
// basic defaults (empty discreteOptions/currentValuePlain/plain endpoints,
// metadata-derived taper/widget).
juce::String serializeParamDescriptors(const juce::String& nodeId,
                                       const juce::Array<ParamDescriptor>& descriptors);

// ---------------------------------------------------------------------------
// Asynchronous, cooperatively sliced parameter discovery.
//
// Production discovery never runs discoverParameters/hydrateParameterDescriptors
// inside a single message-loop turn. ParameterDiscoveryJob is a message-thread
// state machine that performs the SAME Stage 1/2/3 work in bounded slices:
// every slice stops after kDiscoverySliceOpsCap plugin/controller operations,
// kDiscoverySliceBudgetMs of normal work, or kDiscoverySliceHardLimitMs from
// the start of the scheduler turn (whichever comes first). Boundaries are
// enforced BETWEEN operations, so an indivisible slow vendor call is the only
// permitted overrun, and no second host-controlled operation starts afterward.
// The job then re-enqueues through the
// engine-owned scheduler. The JUCE message loop keeps
// servicing input and other jobs between slices. The IEditController reference
// is acquired and released on the message thread (VST3 UI-thread contract) and
// released before the terminal callback.
//
// One job per plugin node supports both the initial catalog mode and cached
// hydration mode; concurrent requests coalesce via appendHydrateIds and late
// IDs are never lost (the terminal commit defers while late IDs arrive).
// Stale jobs (their exact node_id + PluginHandle no longer current) suppress
// their descriptors on the next slice and report a terminal invalidation, so
// frontend request bookkeeping cannot remain pending after replacement/reload.
// No shared_ptr cycles are formed (callbacks capture the engine's alive flag,
// never the job; queued slices keep themselves alive).
// ---------------------------------------------------------------------------
// The wall-clock budget remains the primary responsiveness guard. A larger
// operation cap lets fast catalog calls make meaningful progress for synths
// with thousands of parameters instead of requiring hundreds of message-loop
// turns; pathological zero-cost loops are still bounded.
inline constexpr int kDiscoverySliceOpsCap = 1024;
inline constexpr int kDiscoverySliceBudgetMs = 2;
inline constexpr int kDiscoverySliceHardLimitMs = 8;
// Terminal event delivery is retried on separate message-loop turns so a
// temporarily saturated event queue can drain without duplicating half of an
// authoritative capabilities/params pair. The bound prevents a broken event
// consumer from keeping a discovery job alive forever; exhaustion is surfaced
// through the engine's small typed-failure fallback channel.
inline constexpr int kDiscoveryDeliveryRetryLimit = 16;
inline constexpr int kDiscoveryDeliveryRetryDelayMs = 10;

class ParameterDiscoveryScheduler;
class MessageThreadWorkQueue;

enum class ParameterDiscoveryPriority : std::uint8_t {
    Delivery = 0,
    Requested = 1,
    Catalog = 2,
    Speculative = 3,
};

class ParameterDiscoveryJob : public std::enable_shared_from_this<ParameterDiscoveryJob> {
public:
    enum class Mode {
        Catalog,        // full Stage 1 + 2 + 3 discovery (cache not ready)
        HydrateCached,  // Stage 3 only, against a cached catalog snapshot
    };

    enum class CommitOutcome {
        Committed,
        DeferredWork,
        RetryDelivery,
        Invalidated,
        Failed,
    };

    struct CommitResult {
        CommitOutcome outcome{CommitOutcome::Committed};
        std::string error;
    };

    // Engine-supplied callbacks. All are invoked on the JUCE message thread
    // (on_error/on_finished may additionally run on the caller's thread when
    // the job cannot even start). They must never re-enter the job.
    struct Callbacks {
        // True when the job's exact node_id + PluginHandle are still the
        // current cache entry. Called at the start of every slice and must
        // return false (never touch members) once the engine is gone.
        std::function<bool()> is_current;
        // Terminal commit, invoked only after the job completed. The caller
        // MUST call self->deferCommitForPendingIds() INSIDE its plugin-mutex
        // critical section, atomically with the exact-handle commit and the
        // registry erase (lock order: engine plugin mutex -> job ids mutex,
        // the same order the coalescing append path uses; deferCommitForPendingIds
        // performs no plugin API work, so holding the plugin mutex is safe).
        // Return DeferredWork after moving late IDs into the hydration queue;
        // return RetryDelivery when the atomic authoritative event batch was
        // rejected only because the main queue is temporarily full. The job
        // stays registered for either result. RetryDelivery is bounded and
        // delayed between message turns; exhaustion becomes a typed error.
        // Invalidated suppresses the stale result and publishes invalidation.
        // Failed terminates through on_error using CommitResult::error.
        std::function<CommitResult(
            ParameterDiscoveryJob* self,
            const juce::Array<ParamDescriptor>& descriptors,
            const std::vector<std::uint32_t>& hydrated_ids,
            bool catalog_mode)> commit;
        // Cleanup after the job ends (abort, error, or committed). Must not
        // throw; called exactly once.
        std::function<void(ParameterDiscoveryJob* self)> on_finished;
        // Terminal failure with a human-readable message. The self token lets
        // the engine suppress a late callback after this terminal job was
        // replaced in its registry by a fresh same-handle request.
        std::function<void(ParameterDiscoveryJob* self,
                           const std::string& error)> on_error;
        // Terminal identity invalidation (plugin removed/replaced/reloaded).
        // This is distinct from a discovery failure: callers may immediately
        // request a fresh catalog for the replacement handle.
        std::function<void()> on_invalidated;
        // Catalog-mode only: invoked after the pure worker has curated and
        // serialized the immutable base snapshot, before any hydration. The
        // engine atomically queues capabilities + kind 13 here and may retain
        // the exact serialized bytes across queue-pressure retries.
        std::function<CommitResult(
            ParameterDiscoveryJob* self,
            const juce::Array<ParamDescriptor>& descriptors,
            const std::string& capabilities_json,
            const std::string& snapshot_json)> publish_catalog;
    };

    ParameterDiscoveryJob(std::string node_id, PluginHandle plugin,
                          juce::AudioPluginInstance* instance, Mode mode,
                          std::vector<std::uint32_t> initial_hydrate_ids,
                          juce::Array<ParamDescriptor> cached_descriptors,
                          Callbacks callbacks,
                          std::weak_ptr<ParameterDiscoveryScheduler> scheduler,
                          std::shared_ptr<ParameterMetadataWorker> metadata_worker = {},
                          ParameterCatalogIdentity identity = {},
                          ParameterCapabilityValue capabilities = {},
                          std::string request_token = {});
    ~ParameterDiscoveryJob();

    ParameterDiscoveryJob(const ParameterDiscoveryJob&) = delete;
    ParameterDiscoveryJob& operator=(const ParameterDiscoveryJob&) = delete;

    // Any thread. Appends late hydration IDs; drained by the next slice (or by
    // the terminal-commit deferral). Empty input is a no-op.
    // Returns false once the job has entered a terminal callback. The IDs
    // mutex serializes this admission with mark_finished(), so a caller can
    // never observe active, append, and then have that request silently lost
    // behind an already-starting on_error/on_finished sequence.
    bool appendHydrateIds(std::vector<std::uint32_t> ids);
    // Any thread. Aborts the job; queued slices no-op without events.
    void cancel() noexcept;
    bool cancelled() const noexcept;
    bool finished() const noexcept;
    const PluginHandle& plugin_handle() const noexcept;
    const std::string& request_token() const noexcept;
    const std::string& metadata_delta_json() const noexcept;
    const std::string& metadata_settlement_json() const noexcept;
    const std::vector<std::uint32_t>& settled_hydrate_ids() const noexcept;
    const std::vector<std::uint32_t>& unknown_hydrate_ids() const noexcept;

    // Any-thread entry. The first slice is always enqueued so even a caller
    // already on the message thread yields before controller work. Call once.
    void start();

    // Message thread only. Called by the commit callback WHILE IT HOLDS the
    // engine's plugin mutex, inside the same critical section that commits
    // and erases the job: moves any late IDs into the hydration queue and
    // returns true when the commit must be deferred. Lock order is
    // plugin_mutex -> ids_mutex_, matching get_plugin_params coalescing.
    // Never throws.
    bool deferCommitForPendingIds();

private:
    friend class ParameterDiscoveryScheduler;

    enum class Phase { Catalog, Curate, Hydrate, Done };
    enum class Step { Options, Probe, Taper, Text, Done };
    enum class CatalogStep { Begin, Value, DefaultValue, Name, Info, Finalize };

    // Resumable per-parameter hydration state (message thread only): the
    // discrete option enumeration and the 101-point lying-discrete probe
    // advance incrementally across slices via sub_index.
    struct HydrationCursor {
        std::uint32_t id{};
        int descriptor_index{-1};
        Step step{Step::Options};
        int sub_index{};
        bool probe_aborted{};
        double taper_mid{};
        double taper_low{};
        double taper_high{};
        juce::StringArray probe_options;
        std::unordered_set<juce::String> probe_unique;
    };

    void run_slice() noexcept;
    ParameterDiscoveryPriority scheduler_priority() const noexcept;
    void post_next_slice();
    void post_delivery_retry();
    void run_catalog_slice(std::chrono::steady_clock::time_point slice_started);
    void run_curate_slice(std::chrono::steady_clock::time_point slice_started);
    void run_hydration_slice(std::chrono::steady_clock::time_point slice_started);
    void handoff_catalog_result(ParameterCatalogResult result);
    void handoff_metadata_result(ParameterMetadataResult result);
    void drain_worker_results();
    bool submit_metadata_work();
    CommitResult publish_catalog_result();
    bool advance_current(juce::AudioPluginInstance* plugin,
                         Steinberg::Vst::IEditController* controller,
                         const juce::Array<juce::AudioProcessorParameter*>& parameters,
                         const std::function<bool()>& record_call,
                         const std::function<bool()>& over_budget);
    void ensure_id_map();
    bool drain_pending_ids();
    bool add_to_queue(const std::vector<std::uint32_t>& ids);
    void finish_commit();
    void finish_error(const std::string& error);
    void abort(bool notify_invalidated = false);
    bool mark_finished() noexcept;
    void record_vendor_call(
        const char* phase,
        std::chrono::steady_clock::time_point started_at) noexcept;
    void release_controller() noexcept;

    std::string node_id_;
    PluginHandle plugin_;
    // The raw instance is never dereferenced without the handle above keeping
    // the HostedPlugin (and its instance unique_ptr, set at construction and
    // never cleared) alive for the job's lifetime.
    juce::AudioPluginInstance* instance_{};
    Mode mode_{Mode::Catalog};
    Callbacks callbacks_;
    std::weak_ptr<ParameterDiscoveryScheduler> scheduler_;
    std::shared_ptr<ParameterMetadataWorker> metadata_worker_;
    ParameterCatalogIdentity identity_;
    ParameterCapabilityValue capabilities_;
    std::string request_token_;
    ParameterMetadataCancellation metadata_cancellation_;

    // The metadata thread writes completed pure values here before waking the
    // existing message-thread scheduler. run_slice drains them into the
    // message-thread-only result fields below. No plugin/controller ownership
    // crosses this mutex or is released by a worker completion.
    std::mutex worker_result_mutex_;
    std::optional<ParameterCatalogResult> pending_catalog_result_;
    std::optional<ParameterMetadataResult> pending_metadata_result_;

    // Cross-thread: written by appendHydrateIds (engine control thread,
    // holding the engine's plugin mutex), drained by the message thread.
    std::atomic<bool> cancelled_{false};
    std::mutex ids_mutex_;
    std::vector<std::uint32_t> pending_ids_;
    std::unordered_set<std::uint32_t> admitted_manual_ids_;

    // Message-thread-only mutable state.
    Steinberg::OPtr<Steinberg::Vst::IEditController> controller_;
    bool controller_acquired_{};
    juce::Array<ParamDescriptor> descriptors_;
    std::vector<std::uint32_t> hydrated_ids_;
    // Requested IDs that were already hydrated when this job admitted them.
    // These are the explicit resync exception to the normal changed-only
    // metadata delta.
    std::vector<std::uint32_t> resync_ids_;
    std::vector<std::uint32_t> settlement_ids_;
    std::vector<std::uint32_t> unknown_ids_;
    std::unordered_set<std::uint32_t> settlement_id_set_;
    std::unordered_set<std::uint32_t> unknown_id_set_;
    std::vector<std::uint32_t> hydration_queue_;
    std::unordered_set<std::uint32_t> queued_ids_;
    std::unordered_map<std::uint32_t, int> id_to_index_;
    bool id_map_ready_{};
    bool have_current_{};
    HydrationCursor current_;
    Phase phase_{Phase::Catalog};
    int catalog_index_{};
    int catalog_count_{-1};
    CatalogStep catalog_step_{CatalogStep::Begin};
    ParamDescriptor catalog_descriptor_;
    std::size_t hydration_cursor_{};
    int delivery_retry_count_{};
    std::uint64_t slice_count_{};
    std::uint64_t vendor_call_count_{};
    std::uint64_t max_vendor_call_micros_{};
    bool waiting_for_worker_{};
    bool catalog_work_submitted_{};
    std::vector<ParameterCatalogValue> catalog_task_values_;
    std::size_t catalog_task_cursor_{};
    std::size_t catalog_result_cursor_{};
    bool catalog_published_{};
    bool metadata_work_submitted_{};
    std::optional<ParameterCatalogResult> catalog_result_;
    std::optional<ParameterMetadataResult> metadata_result_;
    std::atomic<bool> finished_{false};
};

// One engine-owned dispatcher for all controller work. It queues at most one
// callback in the shared, timer-paced graph/discovery budget. Queue entries
// are deduplicated by job address; FIFO order within priority classes plus a
// small aging threshold prevents both large catalogs and interactive hydration
// from starving other nodes.
class ParameterDiscoveryScheduler
    : public std::enable_shared_from_this<ParameterDiscoveryScheduler> {
public:
    explicit ParameterDiscoveryScheduler(std::shared_ptr<MessageThreadWorkQueue> work_queue)
        : work_queue_(std::move(work_queue)) {}
    ~ParameterDiscoveryScheduler();

    ParameterDiscoveryScheduler(const ParameterDiscoveryScheduler&) = delete;
    ParameterDiscoveryScheduler& operator=(const ParameterDiscoveryScheduler&) = delete;

    // Any thread. A stopped scheduler rejects new jobs and returns false.
    bool enqueue(const std::shared_ptr<ParameterDiscoveryJob>& job);
    // Any thread. Worker completions already represent delivery-priority pure
    // values, so this entry avoids reading the job's message-thread-only phase
    // while selecting a queue.
    bool enqueueWorkerResult(const std::shared_ptr<ParameterDiscoveryJob>& job);
    // Any thread. Stops admission and cancels/relinquishes queued jobs. A
    // callback already in the message queue becomes an inert no-op.
    void shutdown() noexcept;

#if defined(PATCHTRAY_NATIVE_TESTS)
    std::uint64_t posted_callbacks_for_test() const noexcept;
    std::size_t max_queue_depth_for_test() const noexcept;
    std::uint64_t max_turn_micros_for_test() const noexcept;
#endif

private:
    struct Item {
        std::shared_ptr<ParameterDiscoveryJob> job;
        std::uint64_t enqueued_at_dispatch{};
        std::chrono::steady_clock::time_point enqueued_at{};
    };

    static constexpr std::size_t kPriorityCount = 4;
    static constexpr std::uint64_t kAgingDispatches = 8;

    bool enqueueWithPriority(const std::shared_ptr<ParameterDiscoveryJob>& job,
                             ParameterDiscoveryPriority priority);
    bool post_locked();
    void run_one() noexcept;
    std::optional<Item> pop_next_locked();
    std::size_t queue_depth_locked() const noexcept;

    mutable std::mutex mutex_;
    std::shared_ptr<MessageThreadWorkQueue> work_queue_;
    std::array<std::deque<Item>, kPriorityCount> queues_;
    std::unordered_set<ParameterDiscoveryJob*> queued_;
    bool post_pending_{};
    bool dispatching_{};
    bool stopped_{};
    std::uint64_t dispatch_count_{};
#if defined(PATCHTRAY_NATIVE_TESTS)
    std::uint64_t posted_callbacks_{};
    std::size_t max_queue_depth_{};
    std::uint64_t max_turn_micros_{};
#endif
};

}  // namespace patchtray
