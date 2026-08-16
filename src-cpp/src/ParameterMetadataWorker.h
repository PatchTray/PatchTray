#pragma once

#include <atomic>
#include <cstddef>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace patchtray {

struct ParamDescriptor;

// Value-only identity used by every parameter metadata payload. Generation is
// rendered as a decimal JSON string so it remains exact in JavaScript;
// revision remains a JSON number and is therefore constrained to the exact
// JavaScript integer range by the serializers.
struct ParameterCatalogIdentity {
    std::string node_id;
    std::uint64_t plugin_generation{};
    std::uint64_t catalog_revision{};
};

// Copied kind-22 facts. No method on this value touches a hosted plug-in.
struct ParameterCapabilityValue {
    bool accepts_midi{};
    bool produces_midi{};
    bool is_midi_effect{};
    bool supports_mpe{};
    std::int32_t audio_inputs{};
    std::int32_t audio_outputs{};
};

// Standard-library copy of ParamDescriptor. The conversion helpers are the
// only JUCE-facing boundary; queued instances contain strings and primitives
// only and are safe to process on the metadata thread.
struct ParameterCatalogValue {
    std::uint32_t id{};
    std::string title;
    std::string short_title;
    std::string units;
    std::string unit_name;
    std::string current_value_plain;
    std::string plain_minimum;
    std::string plain_maximum;
    double default_value_normalized{};
    double current_value_normalized{};
    double mod_depth{};
    std::int32_t step_count{};
    std::uint32_t unit_id{};
    std::uint32_t flags{};
    std::string widget_type{"Knob"};
    std::string taper{"Linear"};
    std::vector<std::string> discrete_options;
    bool is_modulated{};
    bool is_curated{};
    bool is_hydrated{};

    ParameterCatalogValue() = default;
    explicit ParameterCatalogValue(const ParamDescriptor& descriptor);
    void applyTo(ParamDescriptor& descriptor) const;
};

struct ParameterValueSeed {
    double normalized{};
    std::string plain;
};

// Enrichment-owned fields only. Keeping title/default/curation fields out of
// this type makes it impossible for a metadata delta to replace catalog facts.
struct ParameterMetadataPatch {
    std::uint32_t id{};
    std::string widget_type{"Knob"};
    std::string taper{"Linear"};
    std::vector<std::string> discrete_options;
    std::string plain_minimum;
    std::string plain_maximum;
    bool is_hydrated{true};
    bool has_value_seed{};
    ParameterValueSeed value_seed;

    ParameterMetadataPatch() = default;
    explicit ParameterMetadataPatch(const ParamDescriptor& descriptor,
                                    bool include_value_seed = true);
};

struct ParameterEnrichmentSettlement {
    std::vector<std::uint32_t> settled_param_ids;
    std::vector<std::uint32_t> unknown_param_ids;
    std::vector<std::uint32_t> failed_param_ids;
    std::string error;
};

// Small lifecycle representation for kind 23. Metadata tasks use Settled /
// Enrichment; the generic serializer also covers discovering, error, and
// invalidated events without requiring JUCE JSON objects.
enum class ParameterLifecycleStatus : std::uint8_t {
    Discovering,
    Settled,
    Error,
    Invalidated,
};

enum class ParameterLifecyclePhase : std::uint8_t {
    Catalog,
    Enrichment,
};

struct ParameterLifecycleValue {
    ParameterCatalogIdentity identity;
    std::string request_token;
    ParameterLifecycleStatus status{ParameterLifecycleStatus::Discovering};
    ParameterLifecyclePhase phase{ParameterLifecyclePhase::Catalog};
    std::vector<std::uint32_t> settled_param_ids;
    std::vector<std::uint32_t> unknown_param_ids;
    std::vector<std::uint32_t> failed_param_ids;
    std::string error;
};

// Direct UTF-8 serializers for the kind 22 / 13 / 24 / 23 schemas. They
// escape strings without a UTF-16 intermediate, cap all protocol collections,
// replace invalid UTF-8 with U+FFFD, normalize non-finite numeric inputs, and
// throw std::invalid_argument / std::length_error for an invalid identity or
// an event that cannot fit the native payload limit.
std::string serializeParameterCapabilities(
    const ParameterCatalogIdentity& identity,
    const ParameterCapabilityValue& capabilities);

std::string serializeParameterCatalogSnapshot(
    const ParameterCatalogIdentity& identity,
    const std::vector<ParameterCatalogValue>& catalog);

std::string serializeParameterMetadataDelta(
    const ParameterCatalogIdentity& identity,
    const std::vector<ParameterMetadataPatch>& patches);

std::string serializeParameterLifecycle(
    const ParameterLifecycleValue& lifecycle);

class ParameterMetadataCancellation {
public:
    ParameterMetadataCancellation();

    void cancel() const noexcept;
    bool cancelled() const noexcept;

private:
    struct State;
    explicit ParameterMetadataCancellation(std::shared_ptr<State> state);

    std::shared_ptr<State> state_;
    friend class ParameterMetadataWorker;
};

struct ParameterCatalogTask {
    std::uint64_t request_id{};
    ParameterCatalogIdentity identity;
    ParameterCapabilityValue capabilities;
    std::vector<ParameterCatalogValue> catalog;
    ParameterMetadataCancellation cancellation;
};

struct ParameterMetadataTask {
    std::uint64_t request_id{};
    ParameterCatalogIdentity identity;
    std::string request_token;
    std::vector<ParameterMetadataPatch> patches;
    ParameterEnrichmentSettlement settlement;
    ParameterMetadataCancellation cancellation;
};

struct ParameterCatalogResult {
    std::uint64_t request_id{};
    ParameterCatalogIdentity identity;
    std::vector<ParameterCatalogValue> catalog;
    std::string capabilities_json;
    std::string snapshot_json;
    std::string error;

    bool succeeded() const noexcept { return error.empty(); }
};

struct ParameterMetadataResult {
    std::uint64_t request_id{};
    ParameterCatalogIdentity identity;
    std::string delta_json;
    std::string settlement_json;
    std::string error;

    bool succeeded() const noexcept { return error.empty(); }
};

// One bounded worker lane. Completion callbacks execute on the metadata thread
// and must only transfer the immutable result to the message-thread scheduler;
// they must not call plug-in/controller APIs. Shutdown rejects new work,
// cancels queued and active tokens, discards queued callbacks, and joins.
class ParameterMetadataWorker final {
public:
    using CatalogCompletion = std::function<void(ParameterCatalogResult)>;
    using MetadataCompletion = std::function<void(ParameterMetadataResult)>;

    // A zero capacity selects the native plug-in-node safety limit.
    explicit ParameterMetadataWorker(std::size_t queue_capacity = 0);
    ~ParameterMetadataWorker();

    ParameterMetadataWorker(const ParameterMetadataWorker&) = delete;
    ParameterMetadataWorker& operator=(const ParameterMetadataWorker&) = delete;

    bool enqueueCatalog(ParameterCatalogTask task, CatalogCompletion completion);
    bool enqueueMetadata(ParameterMetadataTask task, MetadataCompletion completion);

    void shutdown() noexcept;
    bool accepting() const noexcept;
    std::size_t pending() const noexcept;
    std::size_t capacity() const noexcept { return queue_capacity_; }

#if defined(PATCHTRAY_NATIVE_TESTS)
    // Deterministic shutdown-race seam. Install before enqueueing work; the
    // hook runs on the worker after an item becomes active and before any
    // serialization. Production builds contain no hook or branch.
    void setBeforeProcessForTest(std::function<void()> hook) {
        before_process_for_test_ = std::move(hook);
    }
#endif

private:
    struct WorkItem;

    bool enqueue(std::unique_ptr<WorkItem> item);
    void run() noexcept;

    const std::size_t queue_capacity_;
    mutable std::mutex mutex_;
    std::condition_variable condition_;
    std::deque<std::unique_ptr<WorkItem>> queue_;
    std::shared_ptr<ParameterMetadataCancellation::State> active_cancellation_;
    bool stopping_{};
    std::thread thread_;
#if defined(PATCHTRAY_NATIVE_TESTS)
    std::function<void()> before_process_for_test_;
#endif
};

}  // namespace patchtray
