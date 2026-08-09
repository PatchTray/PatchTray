#pragma once

#include <atomic>
#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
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
#include "ParameterTypes.h"

namespace patchtray {

// Two-stage parameter catalog discovery (Phase 7, cached catalog).
//
// Stage 1 (basic): a cheap metadata pass over every accepted parameter that
// preserves exact plugin/index order and stable IDs. Production async
// discovery rejects counts above safety_limits::kPluginParameters; synchronous
// compatibility helpers truncate to that bound. It collects current/default
// normalized values, title/shortTitle/units, stepCount/unitId/flags, and the
// metadata-derived widgetType/taper. It NEVER calls probeLyingDiscrete,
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
//     isModulated, modDepth, isCurated, isHydrated }, ... ] }
// Every existing field is always present; non-hydrated descriptors use safe
// basic defaults (empty discreteOptions/currentValuePlain, metadata-derived
// taper/widget).
juce::String serializeParamDescriptors(const juce::String& nodeId,
                                       const juce::Array<ParamDescriptor>& descriptors);

// ---------------------------------------------------------------------------
// Asynchronous, cooperatively sliced parameter discovery.
//
// Production discovery never runs discoverParameters/hydrateParameterDescriptors
// inside a single message-loop turn. ParameterDiscoveryJob is a message-thread
// state machine that performs the SAME Stage 1/2/3 work in bounded slices:
// every slice stops after kDiscoverySliceOpsCap plugin/controller operations
// and/or kDiscoverySliceBudgetMs of wall time (whichever comes first — the
// hybrid boundary is enforced BETWEEN operations, so a single slow plugin call
// can never extend a turn by more than itself) and re-posts the next slice
// through MessageManager::callAsync. The JUCE/Tauri/WebView message loop keeps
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
inline constexpr int kDiscoverySliceOpsCap = 64;
inline constexpr int kDiscoverySliceBudgetMs = 8;
// Terminal event delivery is retried on separate message-loop turns so a
// temporarily saturated event queue can drain without duplicating half of an
// authoritative capabilities/params pair. The bound prevents a broken event
// consumer from keeping a discovery job alive forever; exhaustion is surfaced
// through the engine's small typed-failure fallback channel.
inline constexpr int kDiscoveryDeliveryRetryLimit = 16;
inline constexpr int kDiscoveryDeliveryRetryDelayMs = 10;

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
    };

    ParameterDiscoveryJob(std::string node_id, PluginHandle plugin,
                          juce::AudioPluginInstance* instance, Mode mode,
                          std::vector<std::uint32_t> initial_hydrate_ids,
                          juce::Array<ParamDescriptor> cached_descriptors,
                          Callbacks callbacks);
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

    // Message-thread entry: runs the first slice (inline when already on the
    // message thread, otherwise posted). Call exactly once.
    void start();

    // Message thread only. Called by the commit callback WHILE IT HOLDS the
    // engine's plugin mutex, inside the same critical section that commits
    // and erases the job: moves any late IDs into the hydration queue and
    // returns true when the commit must be deferred. Lock order is
    // plugin_mutex -> ids_mutex_, matching get_plugin_params coalescing.
    // Never throws.
    bool deferCommitForPendingIds();

private:
    enum class Phase { Catalog, Curate, Hydrate, Done };
    enum class Step { Options, Probe, Taper, Text, Done };

    // Resumable per-parameter hydration state (message thread only): the
    // discrete option enumeration and the 101-point lying-discrete probe
    // advance incrementally across slices via sub_index.
    struct HydrationCursor {
        std::uint32_t id{};
        int descriptor_index{-1};
        Step step{Step::Options};
        int sub_index{};
        bool probe_aborted{};
        juce::StringArray probe_options;
        std::unordered_set<juce::String> probe_unique;
    };

    void run_slice() noexcept;
    void post_next_slice();
    void post_delivery_retry();
    void run_catalog_slice();
    void run_curate_slice();
    void run_hydration_slice();
    bool advance_current(juce::AudioPluginInstance* plugin,
                         Steinberg::Vst::IEditController* controller,
                         const juce::Array<juce::AudioProcessorParameter*>& parameters,
                         int& ops,
                         const std::function<bool()>& over_budget);
    void ensure_id_map();
    bool drain_pending_ids();
    bool add_to_queue(const std::vector<std::uint32_t>& ids);
    void finish_commit();
    void finish_error(const std::string& error);
    void abort(bool notify_invalidated = false);
    bool mark_finished() noexcept;
    void release_controller() noexcept;

    std::string node_id_;
    PluginHandle plugin_;
    // The raw instance is never dereferenced without the handle above keeping
    // the HostedPlugin (and its instance unique_ptr, set at construction and
    // never cleared) alive for the job's lifetime.
    juce::AudioPluginInstance* instance_{};
    Mode mode_{Mode::Catalog};
    Callbacks callbacks_;

    // Cross-thread: written by appendHydrateIds (engine control thread,
    // holding the engine's plugin mutex), drained by the message thread.
    std::atomic<bool> cancelled_{false};
    std::mutex ids_mutex_;
    std::vector<std::uint32_t> pending_ids_;
    std::unordered_set<std::uint32_t> admitted_manual_ids_;

    // Message-thread-only mutable state.
    Steinberg::OPtr<Steinberg::Vst::IEditController> controller_;
    juce::Array<ParamDescriptor> descriptors_;
    std::vector<std::uint32_t> hydrated_ids_;
    std::vector<std::uint32_t> hydration_queue_;
    std::unordered_set<std::uint32_t> queued_ids_;
    std::unordered_map<std::uint32_t, int> id_to_index_;
    bool id_map_ready_{};
    bool have_current_{};
    HydrationCursor current_;
    Phase phase_{Phase::Catalog};
    int catalog_index_{};
    int catalog_count_{-1};
    std::size_t hydration_cursor_{};
    int delivery_retry_count_{};
    std::atomic<bool> finished_{false};
};

}  // namespace patchtray
