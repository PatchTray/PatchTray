#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "JsonUtils.h"
#include "MessageThreadHelpers.h"
#include "QueuedParameters.h"
#include <pluginterfaces/vst/ivstcomponent.h>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <initializer_list>
#include <limits>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <type_traits>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::dbg_logf;
using engine_detail::dbg_thread_tag;
using engine_detail::safe_call_async;
using engine_detail::safe_call_async_blocking;

namespace {

struct ValidatedNode {
    NodeState node;
    bool has_state{};
    juce::MemoryBlock decoded_state;
};

class GraphApplySuperseded final : public std::exception {
public:
    const char* what() const noexcept override {
        return "a newer apply transaction owns the final session state";
    }
};

class GraphApplyCancelled final : public std::exception {
public:
    const char* what() const noexcept override {
        return "the apply transaction was cancelled before publication";
    }
};

// See apply_result_code::kRemovedPluginMuted.
class RemovedPluginMuted final : public std::runtime_error {
public:
    explicit RemovedPluginMuted(std::string id)
        : std::runtime_error("a removed plug-in was muted before publication"),
          node_id(std::move(id)) {}
    std::string node_id;
};

class AtomicFlagReset final {
public:
    explicit AtomicFlagReset(std::atomic<bool>& flag) noexcept : flag_(flag) {}

    AtomicFlagReset(const AtomicFlagReset&) = delete;
    AtomicFlagReset& operator=(const AtomicFlagReset&) = delete;

    ~AtomicFlagReset() noexcept { reset(); }

    void reset() noexcept {
        if (active_) {
            flag_.store(false, std::memory_order_release);
            active_ = false;
        }
    }

private:
    std::atomic<bool>& flag_;
    bool active_{true};
};

std::size_t utf8_bytes(const juce::String& value) {
    return static_cast<std::size_t>(value.getNumBytesAsUTF8());
}

bool contains_unescaped_json_nul(const std::string& text) {
    for (std::size_t i = 0; i + 5 < text.size(); ++i) {
        if (text[i] != '\\' || text[i + 1] != 'u' ||
            text.compare(i + 2, 4, "0000") != 0) {
            continue;
        }
        std::size_t preceding_backslashes = 0;
        for (std::size_t cursor = i; cursor > 0 && text[cursor - 1] == '\\'; --cursor) {
            ++preceding_backslashes;
        }
        if ((preceding_backslashes % 2) == 0) {
            return true;
        }
    }
    return false;
}

juce::var property(const juce::var& object, const char* name) {
    auto* dynamic = object.getDynamicObject();
    if (dynamic == nullptr) {
        throw std::runtime_error("expected an object");
    }
    return dynamic->getProperty(name);
}

juce::String string_property(const juce::var& object, const char* name,
                             bool required = false) {
    const auto value = property(object, name);
    if (value.isVoid()) {
        if (required) {
            throw std::runtime_error(std::string("missing string property: ") + name);
        }
        return {};
    }
    if (!value.isString()) {
        throw std::runtime_error(std::string(name) + " must be a string");
    }
    return value.toString();
}

int int_property(const juce::var& object, const char* name, int fallback) {
    const auto value = property(object, name);
    if (value.isVoid()) {
        return fallback;
    }
    if (!(value.isInt() || value.isInt64() || value.isDouble())) {
        throw std::runtime_error(std::string(name) + " must be an integer");
    }
    const double number = static_cast<double>(value);
    if (!std::isfinite(number) || std::trunc(number) != number ||
        number < static_cast<double>(std::numeric_limits<int>::min()) ||
        number > static_cast<double>(std::numeric_limits<int>::max())) {
        throw std::runtime_error(std::string(name) + " must be a finite integer");
    }
    return static_cast<int>(number);
}

double double_property(const juce::var& object, const char* name, double fallback) {
    const auto value = property(object, name);
    if (value.isVoid()) {
        return fallback;
    }
    if (!(value.isInt() || value.isInt64() || value.isDouble())) {
        throw std::runtime_error(std::string(name) + " must be a number");
    }
    const double number = static_cast<double>(value);
    if (!std::isfinite(number)) {
        throw std::runtime_error(std::string(name) + " must be finite");
    }
    return number;
}

bool bool_property(const juce::var& object, const char* name, bool fallback) {
    const auto value = property(object, name);
    if (value.isVoid()) {
        return fallback;
    }
    if (!value.isBool()) {
        throw std::runtime_error(std::string(name) + " must be a boolean");
    }
    return static_cast<bool>(value);
}

void collect_assigned_param_ids(const juce::var& node_value,
                                NodeState& node) noexcept {
    const auto add = [&node](const juce::var& value, bool zero_is_empty) {
        if (!(value.isInt() || value.isInt64())) return;
        const auto parsed = static_cast<juce::int64>(value);
        if (parsed < 0 || (zero_is_empty && parsed == 0) ||
            static_cast<std::uint64_t>(parsed) >
                std::numeric_limits<std::uint32_t>::max()) {
            return;
        }
        const auto id = static_cast<std::uint32_t>(parsed);
        const auto end = node.assigned_param_ids.begin() +
                         node.assigned_param_count;
        if (std::find(node.assigned_param_ids.begin(), end, id) != end ||
            node.assigned_param_count >= node.assigned_param_ids.size()) {
            return;
        }
        node.assigned_param_ids[node.assigned_param_count++] = id;
    };

    const auto pages_value = property(node_value, "paramPages");
    if (const auto* pages = pages_value.getArray()) {
        const auto page_count = std::min<std::size_t>(
            static_cast<std::size_t>(pages->size()), 5u);
        for (std::size_t page = 0; page < page_count; ++page) {
            const auto* slots = pages->getReference(static_cast<int>(page))
                                    .getArray();
            if (slots == nullptr) continue;
            const auto slot_count = std::min<std::size_t>(
                static_cast<std::size_t>(slots->size()), 6u);
            for (std::size_t slot = 0; slot < slot_count; ++slot) {
                add(slots->getReference(static_cast<int>(slot)), false);
            }
        }
        return;
    }

    const auto legacy_value = property(node_value, "paramGrid");
    if (const auto* slots = legacy_value.getArray()) {
        const auto slot_count = std::min<std::size_t>(
            static_cast<std::size_t>(slots->size()), 6u);
        for (std::size_t slot = 0; slot < slot_count; ++slot) {
            add(slots->getReference(static_cast<int>(slot)), true);
        }
    }
}

NodeKind parse_node_kind(const juce::String& type) {
    if (type == "input") return NodeKind::Input;
    if (type == "midi_input") return NodeKind::MidiInput;
    if (type == "plugin") return NodeKind::Plugin;
    if (type == "output") return NodeKind::Output;
    throw std::runtime_error("unsupported node type: " + type.toStdString());
}

void require_only_properties(
    const juce::var& value,
    std::initializer_list<std::string_view> allowed,
    const char* error_message) {
    const auto* object = value.getDynamicObject();
    if (object == nullptr) throw std::runtime_error("expected an object");
    const auto& properties = object->getProperties();
    for (int index = 0; index < properties.size(); ++index) {
        const auto name = properties.getName(index).toString().toStdString();
        const bool known = std::any_of(
            allowed.begin(), allowed.end(), [&name](std::string_view candidate) {
                return candidate == name;
            });
        if (!known) throw std::runtime_error(error_message);
    }
}

MidiBinding parse_midi_binding(const juce::var& node_value) {
    const auto value = property(node_value, "midi_binding");
    if (!value.isObject()) {
        throw std::runtime_error(
            "midi_input node requires a midi_binding object");
    }
    require_only_properties(
        value, {"identifier", "name", "protocol"},
        "[MIDI-04] MIDI binding contains an unsupported field");
    MidiBinding binding;
    binding.identifier = string_property(value, "identifier", true).toStdString();
    binding.name = string_property(value, "name", true).toStdString();
    binding.protocol = string_property(value, "protocol", true).toStdString();
    if (binding.identifier.empty()) {
        throw std::runtime_error("midi_binding.identifier must not be empty");
    }
    if (binding.name.empty()) {
        throw std::runtime_error("midi_binding.name must not be empty");
    }
    if (binding.identifier.size() > safety_limits::kMidiIdentifierBytes) {
        throw std::runtime_error("midi_binding.identifier exceeds 1024 UTF-8 bytes");
    }
    if (binding.name.size() > safety_limits::kMidiNameBytes) {
        throw std::runtime_error("midi_binding.name exceeds 256 UTF-8 bytes");
    }
    if (binding.protocol != "midi1") {
        throw std::runtime_error("only the midi1 protocol is supported");
    }
    return binding;
}

std::uint16_t parse_midi_channel_mask(const juce::var& connection_value) {
    const auto filter = property(connection_value, "filter");
    if (filter.isVoid()) return 0xffffu;
    if (!filter.isObject()) {
        throw std::runtime_error("[MIDI-04] MIDI filter must be an object");
    }
    require_only_properties(
        filter, {"channels"},
        "[MIDI-04] MIDI filter contains an unsupported field");
    const auto channels_value = property(filter, "channels");
    if (channels_value.isVoid()) return 0xffffu;
    const auto* channels = channels_value.getArray();
    if (channels == nullptr) {
        throw std::runtime_error(
            "[MIDI-04] MIDI filter channels must be an array");
    }
    if (channels->isEmpty()) return 0xffffu;
    std::uint16_t mask = 0;
    for (const auto& value : *channels) {
        if (!(value.isInt() || value.isInt64())) {
            throw std::runtime_error(
                "[MIDI-04] MIDI filter channels must be integers from 1 to 16");
        }
        const auto channel = static_cast<int>(value);
        if (channel < 1 || channel > 16) {
            throw std::runtime_error(
                "[MIDI-04] MIDI filter channel is outside 1..16");
        }
        const auto bit = static_cast<std::uint16_t>(1u << (channel - 1));
        if ((mask & bit) != 0) {
            throw std::runtime_error(
                "[MIDI-04] MIDI filter contains a duplicate channel");
        }
        mask = static_cast<std::uint16_t>(mask | bit);
    }
    return mask;
}

DeviceBinding parse_device_binding(const juce::var& node_value,
                                   NodeKind kind,
                                   int legacy_width) {
    DeviceBinding binding;
    const auto canonical = property(node_value, "device_binding");
    if (auto* object = canonical.getDynamicObject()) {
        const auto mode = object->getProperty("mode");
        if (!mode.isString()) {
            throw std::runtime_error("device_binding.mode must be mono or stereo");
        }
        const auto mode_text = mode.toString();
        if (mode_text == "mono") {
            binding.mode = DeviceBindingMode::Mono;
        } else if (mode_text == "stereo") {
            binding.mode = DeviceBindingMode::Stereo;
        } else {
            throw std::runtime_error("device_binding.mode must be mono or stereo");
        }
        auto* channels = object->getProperty("channels").getArray();
        if (channels == nullptr) {
            throw std::runtime_error("Every I/O node must have a valid device channel binding. (V31)");
        }
        for (const auto& value : *channels) {
            if (!(value.isInt() || value.isInt64())) {
                throw std::runtime_error("device_binding channels must be integers");
            }
            const auto channel = static_cast<juce::int64>(value);
            if (channel < 0 || channel >= safety_limits::kDeviceChannelsPerDirection) {
                throw std::runtime_error("device_binding channel is outside 0..63 (V7)");
            }
            binding.channels.push_back(static_cast<int>(channel));
        }
    } else {
        // Phase 0 migration fallback. Preserve the absolute indices exactly;
        // missing legacy selection retains the historical [0,1] binding.
        const auto port_type = property(node_value, "portType");
        binding.mode = port_type.isString() && port_type.toString() == "mono"
                           ? DeviceBindingMode::Mono
                           : DeviceBindingMode::Stereo;
        if (auto* channels = property(node_value, "selectedChannels").getArray()) {
            for (const auto& value : *channels) {
                if (!(value.isInt() || value.isInt64())) {
                    throw std::runtime_error("selectedChannels must contain integers");
                }
                const auto channel = static_cast<juce::int64>(value);
                if (channel < 0 || channel >= safety_limits::kDeviceChannelsPerDirection) {
                    throw std::runtime_error("selectedChannels contains an out-of-range channel (V7)");
                }
                binding.channels.push_back(static_cast<int>(channel));
            }
        } else {
            if (binding.mode == DeviceBindingMode::Mono || legacy_width == 1) {
                binding.mode = DeviceBindingMode::Mono;
                binding.channels = {0};
            } else {
                binding.channels = {0, 1};
            }
        }
    }

    const bool mono_ok = binding.mode == DeviceBindingMode::Mono &&
                         binding.channels.size() == 1;
    const bool stereo_ok = binding.mode == DeviceBindingMode::Stereo &&
                           binding.channels.size() == 2 &&
                           binding.channels[0] >= 0 &&
                           binding.channels[0] % 2 == 0 &&
                           binding.channels[1] == binding.channels[0] + 1;
    if (!mono_ok && !stereo_ok) {
        throw std::runtime_error(
            "Choose one channel for mono or one adjacent L/R pair for stereo. (V6)");
    }
    std::unordered_set<int> unique;
    for (const int channel : binding.channels) {
        if (!unique.insert(channel).second) {
            throw std::runtime_error("device_binding contains a duplicate channel (V7)");
        }
    }
    (void)kind;
    return binding;
}

int compiled_callback_slot(const std::vector<int>& absolute_to_slot,
                           int absolute_channel) {
    if (absolute_to_slot.empty()) {
        // Graphs remain editable while stopped. A runnable session always
        // supplies a concrete layout before publication.
        return absolute_channel;
    }
    if (absolute_channel < 0 ||
        absolute_channel >= static_cast<int>(absolute_to_slot.size()) ||
        absolute_to_slot[static_cast<std::size_t>(absolute_channel)] < 0) {
        throw std::runtime_error(
            "I/O node is bound to a channel that the device did not activate. Reopen the device or choose another channel. (V8)");
    }
    return absolute_to_slot[static_cast<std::size_t>(absolute_channel)];
}

juce::var make_object() {
    return juce::var(new juce::DynamicObject());
}

int saturated_latency_sum(int incoming, int own) noexcept {
    incoming = std::max(0, incoming);
    own = std::max(0, own);
    if (incoming > std::numeric_limits<int>::max() - own) {
        return std::numeric_limits<int>::max();
    }
    return incoming + own;
}

std::string latency_json(const GraphSnapshot& graph, double sample_rate) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("latency_samples", graph.total_latency_samples);
    object->setProperty("sample_rate", sample_rate);

    juce::Array<juce::var> plugins;
    for (std::size_t i = 0; i < graph.nodes.size(); ++i) {
        const auto& node = graph.nodes[i];
        if (node.kind != NodeKind::Plugin) {
            continue;
        }
        auto plugin = make_object();
        auto* plugin_object = plugin.getDynamicObject();
        plugin_object->setProperty("node_id", node.id);
        const auto latency = graph.plugin_handles[i]
            ? std::max(0, graph.plugin_handles[i]->latency_samples.load(
                              std::memory_order_acquire))
            : 0;
        plugin_object->setProperty("latency_samples", latency);
        plugins.add(std::move(plugin));
    }
    object->setProperty("plugins", juce::var(std::move(plugins)));
    return json_to_string(root);
}

std::vector<std::string> midi_route_signature(const GraphSnapshot& graph,
                                               std::size_t target) {
    std::vector<std::string> signature;
    if (target >= graph.incoming_midi_routes.size()) return signature;
    signature.reserve(graph.incoming_midi_routes[target].size());
    for (const auto& route : graph.incoming_midi_routes[target]) {
        if (route.source_node >= graph.nodes.size()) continue;
        signature.push_back(
            graph.nodes[route.source_node].id.toStdString() + "\n" +
            std::to_string(route.channel_mask));
    }
    std::sort(signature.begin(), signature.end());
    return signature;
}

// Shared by the graph continuation and the synchronous compatibility callers.
// Each step contains at most one vendor call; ownership survives a yield or an
// exception without publishing a partly configured processor.
class PluginCreation final {
public:
    PluginCreation(juce::AudioPluginFormatManager& formats, std::mutex& factory_mutex,
                   const juce::String& path,
                   int inputs, int outputs, double sample_rate, int block_size,
                   std::optional<juce::PluginDescription> description)
        : formats_(formats), factory_mutex_(factory_mutex),
          sample_rate_(sample_rate), block_size_(block_size),
          hosted_(std::make_shared<HostedPlugin>()) {
        hosted_->path = path;
        hosted_->num_inputs = inputs;
        hosted_->num_outputs = outputs;
        if (description) {
            descriptions_.add(new juce::PluginDescription(std::move(*description)));
        }
    }

    const char* stage_name() const noexcept {
        switch (step_) {
            case Step::describe: return "describe_plugin";
            case Step::create: return "create_plugin";
            case Step::accepts_midi: return "plugin_accepts_midi";
            case Step::produces_midi: return "plugin_produces_midi";
            case Step::midi_effect: return "plugin_midi_effect";
            case Step::mpe: return "plugin_mpe";
            case Step::configure: return "configure_plugin";
            case Step::prepare: return "prepare_plugin";
            case Step::activate: return "activate_plugin";
            case Step::voice: return "voice_routing";
            case Step::finished: return "plugin_created";
        }
        return "unknown";
    }

    bool run_step() {
#if !defined(NDEBUG)
        const auto started = std::chrono::steady_clock::now();
        const auto* stage = stage_name();
#endif
        // Never retain the factory mutex across a continuation boundary.
        std::lock_guard<std::mutex> factory_lock(factory_mutex_);
        switch (step_) {
            case Step::describe: {
                if (!descriptions_.isEmpty()) {
                    step_ = Step::create;
                    break;
                }
                const auto formats = formats_.getFormats();
                if (format_index_ < formats.size()) {
                    if (auto* format = formats[format_index_++]) {
                        format->findAllTypesForFile(descriptions_, hosted_->path);
                    }
                }
                if (format_index_ >= formats.size()) {
                    if (descriptions_.isEmpty()) {
                        error = "No VST3 plugin found at path";
                        step_ = Step::finished;
                    } else {
                        step_ = Step::create;
                    }
                }
                break;
            }
            case Step::create:
                hosted_->instance = formats_.createPluginInstance(
                    *descriptions_[0], sample_rate_, block_size_, error);
                if (hosted_->instance) hosted_->description = *descriptions_[0];
                step_ = hosted_->instance ? Step::accepts_midi : Step::finished;
                break;
            case Step::accepts_midi:
                hosted_->accepts_midi = hosted_->instance->acceptsMidi();
                step_ = Step::produces_midi;
                break;
            case Step::produces_midi:
                hosted_->produces_midi = hosted_->instance->producesMidi();
                step_ = Step::midi_effect;
                break;
            case Step::midi_effect:
                hosted_->is_midi_effect = hosted_->instance->isMidiEffect();
                step_ = Step::mpe;
                break;
            case Step::mpe:
                hosted_->supports_mpe = hosted_->instance->supportsMPE();
                step_ = Step::configure;
                break;
            case Step::configure:
                hosted_->instance->setPlayConfigDetails(
                    std::max(1, hosted_->num_inputs),
                    std::max(1, hosted_->num_outputs), sample_rate_, block_size_);
                step_ = Step::prepare;
                break;
            case Step::prepare:
                hosted_->instance->prepareToPlay(sample_rate_, block_size_);
                hosted_->prepared_sample_rate.store(sample_rate_, std::memory_order_release);
                hosted_->prepared_block_size.store(block_size_, std::memory_order_release);
                step_ = Step::activate;
                break;
            case Step::activate:
                hosted_->instance->suspendProcessing(false);
                step_ = hosted_->description->name == "PatchTray Voice" ? Step::voice : Step::finished;
                break;
            case Step::voice:
                // The name only limits probing. An effect must implement the private
                // interface to opt into delayed bypass and setup-only mode changes.
                if (auto* client = hosted_->instance->getVST3Client()) {
                    if (auto* component = client->getIComponentPtr()) {
                        void* routing = nullptr;
                        if (component->queryInterface(voice::IVoiceRouting::iid, &routing) == Steinberg::kResultOk) {
                            hosted_->voice_routing = static_cast<voice::IVoiceRouting*>(routing);
                            hosted_->latency_samples.store(hosted_->instance->getLatencySamples(),
                                                           std::memory_order_release);
                        }
                    }
                }
                step_ = Step::finished;
                break;
            case Step::finished:
                return true;
        }
#if !defined(NDEBUG)
        dbg_logf("plugin-create timing path=%s stage=%s duration_ms=%.3f",
                 hosted_->path.toRawUTF8(), stage,
                 std::chrono::duration<double, std::milli>(
                     std::chrono::steady_clock::now() - started).count());
#endif
        return step_ == Step::finished;
    }

    PluginHandle take_result() {
        return hosted_->instance ? std::move(hosted_) : PluginHandle{};
    }

    juce::String error;

private:
    enum class Step {
        describe, create, accepts_midi, produces_midi, midi_effect, mpe,
        configure, prepare, activate, voice, finished,
    };
    juce::AudioPluginFormatManager& formats_;
    std::mutex& factory_mutex_;
    double sample_rate_;
    int block_size_;
    PluginHandle hosted_;
    juce::OwnedArray<juce::PluginDescription> descriptions_;
    int format_index_{};
    Step step_{Step::describe};
};

}  // namespace

class GraphBuildJob final : public std::enable_shared_from_this<GraphBuildJob> {
public:
    using Completion = std::function<void(GraphApplyOutcome)>;

    GraphBuildJob(AudioEngine::Impl& engine, std::string graph_json,
                  std::uint32_t max_plugin_nodes,
                  std::uint64_t expected_session_generation,
                  bool preserve_plugin_instances,
                  std::shared_ptr<AudioEngine::Impl::ApplyTransaction> transaction,
                  std::vector<MidiSourceRequest> previous_midi_requests,
                  Completion completion,
                  std::optional<AudioEngine::Impl::StreamFormat> stream)
        : engine_(&engine), alive_(engine.alive), stream_(stream),
          graph_json_(std::move(graph_json)),
          max_plugin_nodes_(max_plugin_nodes),
          expected_session_generation_(expected_session_generation),
          preserve_plugin_instances_(preserve_plugin_instances),
          transaction_(std::move(transaction)), completion_(std::move(completion)),
          previous_midi_requests_(std::move(previous_midi_requests)) {}

    void start() { post_next(); }

    void cancel() noexcept {
        cancelled_.store(true, std::memory_order_release);
    }

    const std::vector<MidiSourceRequest>& rollback_midi_requests() const noexcept {
        return previous_midi_requests_;
    }

    void checkpoint() const {
        if (!alive_->load(std::memory_order_acquire)) {
            throw GraphApplyCancelled{};
        }
        if (transaction_ && transaction_->cancel_requested.load(
                                std::memory_order_acquire)) {
            throw GraphApplyCancelled{};
        }
        if (engine_->session_generation.load(std::memory_order_acquire) !=
            expected_session_generation_) {
            throw GraphApplySuperseded{};
        }
        if (cancelled_.load(std::memory_order_acquire)) {
            throw GraphApplyCancelled{};
        }
    }

    // A live edit of the open document, rather than another document.
    bool preserves_plugin_instances() const noexcept {
        return preserve_plugin_instances_;
    }

    void mark_published(std::uint64_t graph_generation) noexcept {
        published_graph_generation_ = graph_generation;
        if (transaction_) {
            transaction_->publication_committed.store(true,
                                                       std::memory_order_release);
        }
    }

    bool old_plugin_reset_plan_ready() const noexcept {
        return old_plugin_reset_plan_ready_;
    }

    void retain_validated_state(
        std::vector<ValidatedNode> validated_nodes,
        std::vector<Connection> validated_connections,
        std::vector<std::size_t> topological_order,
        std::vector<MidiSourceRequest> candidate_midi_requests,
        std::unordered_set<std::string> midi_target_ids) {
        validated_nodes_ = std::move(validated_nodes);
        validated_connections_ = std::move(validated_connections);
        topological_order_ = std::move(topological_order);
        candidate_midi_requests_ = std::move(candidate_midi_requests);
        midi_target_ids_ = std::move(midi_target_ids);
        validation_succeeded_ = true;
    }

private:
    enum class Stage : std::uint32_t {
        validate = 1,
        midi_union,
        select_node,
        create_plugin,
        restore_state,
        reset_plugin,
        insert_node,
        prepare_old_resets,
        reset_old_plugin,
        finalize_candidate,
        finished,
        prepare_reused_plugin,
    };

    static const char* stage_name(Stage stage) noexcept {
        switch (stage) {
            case Stage::validate: return "validate";
            case Stage::midi_union: return "midi_union";
            case Stage::select_node: return "select_node";
            case Stage::create_plugin: return "create_plugin";
            case Stage::restore_state: return "restore_state";
            case Stage::reset_plugin: return "reset_plugin";
            case Stage::insert_node: return "insert_node";
            case Stage::prepare_old_resets: return "prepare_old_resets";
            case Stage::reset_old_plugin: return "reset_old_plugin";
            case Stage::finalize_candidate: return "finalize_candidate";
            case Stage::finished: return "finished";
            case Stage::prepare_reused_plugin: return "prepare_reused_plugin";
        }
        return "unknown";
    }

    void report_progress(Stage stage) {
        const auto* name = stage == Stage::create_plugin
            ? (current_creation_ ? current_creation_->stage_name() : "describe_plugin")
            : stage_name(stage);
        std::uint64_t sequence = 0;
        if (transaction_) {
            transaction_->progress_stage.store(static_cast<std::uint32_t>(stage),
                                                std::memory_order_release);
            sequence = transaction_->progress_sequence.fetch_add(
                1, std::memory_order_acq_rel) + 1;
        }
        const auto request_id = transaction_ ? transaction_->request_id : 0;
        // Keep diagnostics useful without turning a maximum-size graph into
        // hundreds of non-replaceable status events. The transaction atomics
        // still advance on every quantum for the watchdog handshake.
        if (sequence == 1 || (sequence % 8) == 0 ||
            stage == Stage::finalize_candidate) {
            engine_->push_event(Event{
                EVENT_STATUS, 0,
                "apply progress: request=" + std::to_string(request_id) +
                    " generation=" +
                    std::to_string(expected_session_generation_) + " stage=" +
                    name});
        }
#if PATCHTRAY_NATIVE_TESTS
        if (engine_->graph_build_stage_for_test) {
            engine_->graph_build_stage_for_test(request_id, name);
        }
#endif
    }

    void post_next() {
        auto self = shared_from_this();
        if (!engine_->plugin_work_queue->post(
                [self = std::move(self)] { self->run_next(); })) {
            finish_failure(apply_result_code::kGraphApplyFailed,
                           "failed to schedule graph construction continuation");
        }
    }

    template <typename F>
    decltype(auto) checked_vendor_call(F&& call) {
        checkpoint();
        if constexpr (std::is_void_v<std::invoke_result_t<F>>) {
            std::forward<F>(call)();
            checkpoint();
        } else {
            auto result = std::forward<F>(call)();
            checkpoint();
            return result;
        }
    }

    bool restore_current_state_step() {
        if (!current_handle_ || !current_handle_->instance) {
            throw std::runtime_error("plugin instance is unavailable");
        }
        auto* instance = current_handle_->instance.get();
        const auto& validated = validated_nodes_.at(current_validated_index_);
        const double sample_rate = current_handle_->prepared_sample_rate.load(
            std::memory_order_acquire);
        const int block_size = current_handle_->prepared_block_size.load(
            std::memory_order_acquire);
        if (sample_rate <= 0.0 || block_size <= 0) {
            throw std::runtime_error("plugin has no prepared audio format");
        }

        switch (restore_step_) {
            case RestoreStep::suspend:
                checked_vendor_call(
                    [&] { instance->suspendProcessing(true); });
                restore_step_ = RestoreStep::release;
                return false;
            case RestoreStep::release:
                checked_vendor_call([&] { instance->releaseResources(); });
                restore_step_ = RestoreStep::state;
                return false;
            case RestoreStep::state:
                checked_vendor_call([&] {
                    instance->setStateInformation(
                        validated.decoded_state.getData(),
                        static_cast<int>(validated.decoded_state.getSize()));
                });
                restore_step_ = RestoreStep::configure;
                return false;
            case RestoreStep::configure:
                checked_vendor_call([&] {
                    instance->setPlayConfigDetails(
                        std::max(1, current_handle_->num_inputs),
                        std::max(1, current_handle_->num_outputs), sample_rate,
                        block_size);
                });
                restore_step_ = RestoreStep::prepare;
                return false;
            case RestoreStep::prepare:
                checked_vendor_call(
                    [&] { instance->prepareToPlay(sample_rate, block_size); });
                if (current_handle_->voice_routing)
                    current_handle_->latency_samples.store(instance->getLatencySamples(),
                                                           std::memory_order_release);
                current_handle_->prepared_sample_rate.store(
                    sample_rate, std::memory_order_release);
                current_handle_->prepared_block_size.store(
                    block_size, std::memory_order_release);
                current_state_restored_ = true;
                restore_step_ = RestoreStep::suspend;
                return true;
        }
        return false;
    }

    void select_current_node() {
        if (node_cursor_ >= topological_order_.size()) {
            stage_ = Stage::prepare_old_resets;
            post_next();
            return;
        }

        current_validated_index_ = topological_order_[node_cursor_++];
        const auto& validated = validated_nodes_.at(current_validated_index_);
        if (validated.node.kind != NodeKind::Plugin) {
            post_next();
            return;
        }

        current_key_ = validated.node.id.toStdString();
        current_handle_.reset();
        current_state_restored_ = false;
        current_reset_required_ = false;
        current_reset_done_ = false;
        restore_step_ = RestoreStep::suspend;

        // An explicit document load starts from the saved state or the
        // plug-in's factory defaults. A missing blob cannot authorize reuse
        // of an unrelated live instance carrying the same node id.
        bool prepare_required = false;
        if (preserve_plugin_instances_) {
            std::lock_guard<std::mutex> lock(engine_->plugin_mutex);
            const auto existing = engine_->plugin_cache.find(current_key_);
            if (existing != engine_->plugin_cache.end() &&
                existing->second.plugin &&
                existing->second.plugin->path == validated.node.path &&
                existing->second.plugin->num_inputs ==
                    validated.node.num_inputs &&
                existing->second.plugin->num_outputs ==
                    validated.node.num_outputs) {
                current_handle_ = existing->second.plugin;
                prepare_required =
                    stream_ && AudioEngine::Impl::needs_preparing(
                                   *current_handle_, *stream_);
                // Preparing includes a reset, and a suspended instance is not in
                // a state to be reset.
                if (!prepare_required &&
                    !current_handle_->instance->isSuspended() &&
                    !validated.node.bypassed && engine_->active_graph) {
                    const auto old_node =
                        engine_->active_graph->node_index.find(current_key_);
                    current_reset_required_ =
                        old_node != engine_->active_graph->node_index.end() &&
                        old_node->second < engine_->active_graph->nodes.size() &&
                        engine_->active_graph->nodes[old_node->second].bypassed &&
                        !engine_->active_graph->nodes[old_node->second].delayed_voice();
                }
            }
        }

        stage_ = !current_handle_         ? Stage::create_plugin
                 : prepare_required       ? Stage::prepare_reused_plugin
                 : current_reset_required_ ? Stage::reset_plugin
                                           : Stage::insert_node;
        post_next();
    }

    // One instance per turn, and complete within it: a build that is replaced
    // here leaves every plug-in ready for one format or the other. A plug-in
    // that fails is reused all the same and is out of the signal path.
    void prepare_reused_plugin() {
        checked_vendor_call([&] {
            std::lock_guard<std::mutex> lock(engine_->plugin_mutex);
            engine_->prepare_plugin_locked(current_handle_, *stream_);
        });
        stage_ = Stage::insert_node;
        post_next();
    }

    std::vector<std::string> candidate_midi_signature(
        const std::string& target_id) const {
        std::vector<std::string> signature;
        for (const auto& connection : validated_connections_) {
            if (connection.kind != ConnectionKind::Midi ||
                connection.target_node_id_str != target_id) {
                continue;
            }
            signature.push_back(connection.source_node_id_str + "\n" +
                                std::to_string(connection.midi_channel_mask));
        }
        std::sort(signature.begin(), signature.end());
        return signature;
    }

    void prepare_old_plugin_resets() {
        checkpoint();
        bool has_active_midi_routes = false;
        {
            std::lock_guard<std::mutex> lock(engine_->plugin_mutex);
            has_active_midi_routes = engine_->active_graph && std::any_of(
                engine_->active_graph->incoming_midi_routes.begin(),
                engine_->active_graph->incoming_midi_routes.end(),
                [](const auto& routes) { return !routes.empty(); });
        }
        if (has_active_midi_routes &&
            engine_->audio_callback_registered.load(std::memory_order_acquire)) {
            if (engine_->audio_callback.session_ready()) {
                throw std::runtime_error(
                    "MIDI graph replacement requires a muted audio callback");
            }
            if (!engine_->audio_callback.wait_until_quiescent(
                    std::chrono::milliseconds(2000))) {
                throw std::runtime_error(
                    "MIDI graph replacement timed out waiting for the audio callback");
            }
        }
        checkpoint();

        old_plugin_resets_.clear();
        old_plugin_reset_cursor_ = 0;
        {
            std::lock_guard<std::mutex> lock(engine_->plugin_mutex);
            if (engine_->active_graph) {
                for (std::size_t old_index = 0;
                     old_index < engine_->active_graph->nodes.size();
                     ++old_index) {
                    const auto& old_node =
                        engine_->active_graph->nodes[old_index];
                    if (old_node.kind != NodeKind::Plugin ||
                        old_index >=
                            engine_->active_graph->incoming_midi_routes.size() ||
                        engine_->active_graph->incoming_midi_routes[old_index]
                            .empty() ||
                        old_index >=
                            engine_->active_graph->plugin_handles.size()) {
                        continue;
                    }

                    const auto key = old_node.id.toStdString();
                    const auto candidate = std::find_if(
                        validated_nodes_.begin(), validated_nodes_.end(),
                        [&key](const ValidatedNode& value) {
                            return value.node.id.toStdString() == key;
                        });
                    bool reset_required = candidate == validated_nodes_.end();
                    if (!reset_required) {
                        const auto prepared = prepared_plugins_.find(key);
                        const auto next_handle =
                            prepared == prepared_plugins_.end()
                                ? PluginHandle{}
                                : prepared->second.plugin;
                        reset_required = candidate->node.kind != NodeKind::Plugin ||
                            candidate->node.bypassed || candidate->node.muted ||
                            next_handle !=
                                engine_->active_graph->plugin_handles[old_index] ||
                            candidate_midi_signature(key) !=
                                midi_route_signature(*engine_->active_graph,
                                                     old_index);
                    }
                    auto handle =
                        engine_->active_graph->plugin_handles[old_index];
                    if (reset_required && handle && handle->instance) {
                        old_plugin_resets_.push_back(
                            OldPluginResetTarget{key, std::move(handle)});
                    }
                }
            }
        }

        old_plugin_reset_plan_ready_ = true;
        stage_ = Stage::finalize_candidate;
        post_next();
    }

    void reset_next_old_plugin() {
        if (old_plugin_reset_cursor_ >= old_plugin_resets_.size()) {
            auto outcome = std::move(*postpublication_outcome_);
            postpublication_outcome_.reset();
            finish(std::move(outcome));
            return;
        }

        const auto& target = old_plugin_resets_[old_plugin_reset_cursor_++];
        {
            std::lock_guard<std::mutex> lock(engine_->plugin_mutex);
            // This cleanup belongs to the graph published by this job. A newer
            // publication may reuse one of the retained handles before its
            // queued reset turn runs. In that case the newer graph owns the
            // processor's live state and the stale cleanup must not touch it.
            // Detached handles remain safe to reset: the retained target owns
            // their lifetime, and they cannot be reached by the current audio
            // snapshot.
            const bool newer_graph_is_active =
                engine_->active_graph &&
                engine_->active_graph->generation !=
                    published_graph_generation_;
            const bool owned_by_newer_graph =
                newer_graph_is_active &&
                std::find(engine_->active_graph->plugin_handles.begin(),
                          engine_->active_graph->plugin_handles.end(),
                          target.handle) !=
                    engine_->active_graph->plugin_handles.end();
            if (!owned_by_newer_graph && target.handle &&
                target.handle->instance) {
                try {
                    target.handle->instance->reset();
                } catch (...) {
                    if (engine_->active_graph) {
                        const auto node =
                            engine_->active_graph->node_index.find(
                                target.node_id);
                        if (node != engine_->active_graph->node_index.end() &&
                            node->second <
                                engine_->active_graph->plugin_handles.size() &&
                            engine_->active_graph->plugin_handles[node->second] ==
                                target.handle) {
                            engine_->active_graph->nodes[node->second]
                                .failed.store(true,
                                              std::memory_order_release);
                        }
                    }
                }
            }
        }
        if (old_plugin_reset_cursor_ >= old_plugin_resets_.size()) {
            auto outcome = std::move(*postpublication_outcome_);
            postpublication_outcome_.reset();
            finish(std::move(outcome));
            return;
        }
        post_next();
    }

    void create_current_plugin() {
        const auto& node = validated_nodes_.at(current_validated_index_).node;
        if (!current_creation_) {
            const double sample_rate = engine_->audio_callback.sample_rate() > 0.0
                ? engine_->audio_callback.sample_rate() : 48000.0;
            const int block_size = engine_->audio_callback.buffer_size() > 0
                ? engine_->audio_callback.buffer_size() : 512;
            auto description = engine_->live_plugin_description(node.path);
            if (!description) {
                for (const auto& [_, entry] : prepared_plugins_) {
                    if (entry.plugin && entry.plugin->path == node.path && entry.plugin->description) {
                        description = entry.plugin->description;
                        break;
                    }
                }
            }
            current_creation_ = std::make_unique<PluginCreation>(
                engine_->plugin_format_manager, engine_->plugin_factory_mutex,
                node.path, node.num_inputs, node.num_outputs,
                sample_rate, block_size, std::move(description));
        }
        if (!checked_vendor_call([&] { return current_creation_->run_step(); })) {
            post_next();
            return;
        }
        current_handle_ = current_creation_->take_result();
        if (!current_handle_) {
            throw std::runtime_error(
                "plugin node failed: " + current_key_ + " - " +
                current_creation_->error.toStdString());
        }
        current_creation_.reset();
        // Match the synchronous lifecycle: a newly created default-state
        // instance is already prepared and active. Only restored state (or a
        // reused instance being re-enabled, selected above) requires reset.
        stage_ = validated_nodes_.at(current_validated_index_).has_state
            ? Stage::restore_state : Stage::insert_node;
        post_next();
    }

    void reset_current_plugin() {
        if (!current_handle_ || !current_handle_->instance) {
            throw std::runtime_error("plugin instance is unavailable");
        }
        if (!current_reset_done_) {
            checked_vendor_call([&] { current_handle_->instance->reset(); });
            current_reset_done_ = true;
            if (current_state_restored_) {
                post_next();
                return;
            }
        }
        if (current_state_restored_) {
            checked_vendor_call(
                [&] { current_handle_->instance->suspendProcessing(false); });
        }
        current_reset_done_ = false;
        stage_ = Stage::insert_node;
        post_next();
    }

    void insert_current_plugin() {
        const auto& node = validated_nodes_.at(current_validated_index_).node;
        if (midi_target_ids_.contains(current_key_) &&
            !current_handle_->accepts_midi) {
            throw std::runtime_error(
                "[MIDI-03] Plugin does not accept MIDI input: " + current_key_);
        }
        prepared_plugins_.insert_or_assign(
            current_key_, PluginCacheEntry{current_handle_});
        current_handle_.reset();
        current_key_.clear();
        stage_ = Stage::select_node;
        post_next();
    }

    void finish_candidate() {
        checkpoint();
        engine_->set_graph_internal(
            graph_json_, max_plugin_nodes_, expected_session_generation_,
            &prepared_plugins_, nullptr, this);

        GraphApplyOutcome outcome;
        outcome.succeeded = engine_->last_graph_apply_succeeded;
        outcome.superseded = engine_->last_graph_apply_superseded;
        outcome.cancelled =
            engine_->last_graph_error_code == apply_result_code::kApplyCancelled;
        outcome.error_code = engine_->last_graph_error_code;
        outcome.error_message = engine_->last_graph_error_message;
        if (outcome.succeeded && !old_plugin_resets_.empty()) {
            postpublication_outcome_.emplace(std::move(outcome));
            stage_ = Stage::reset_old_plugin;
            post_next();
            return;
        }
        finish(std::move(outcome));
    }

    void run_next() noexcept {
        if (stage_ == Stage::reset_old_plugin &&
            postpublication_outcome_.has_value()) {
            try {
                // Publication already committed. Cleanup is best effort and
                // may never turn the applied transaction into a rollback.
                report_progress(stage_);
                reset_next_old_plugin();
            } catch (...) {
                auto outcome = std::move(*postpublication_outcome_);
                postpublication_outcome_.reset();
                finish(std::move(outcome));
            }
            return;
        }
        try {
            checkpoint();
            report_progress(stage_);
            checkpoint();
            switch (stage_) {
                case Stage::validate:
                    engine_->set_graph_internal(
                        graph_json_, max_plugin_nodes_,
                        expected_session_generation_, nullptr, this, nullptr);
                    if (!validation_succeeded_) {
                        GraphApplyOutcome outcome;
                        outcome.superseded =
                            engine_->last_graph_apply_superseded;
                        outcome.cancelled = engine_->last_graph_error_code ==
                            apply_result_code::kApplyCancelled;
                        outcome.error_code = engine_->last_graph_error_code;
                        outcome.error_message = engine_->last_graph_error_message;
                        finish(std::move(outcome));
                        return;
                    }
                    stage_ = Stage::midi_union;
                    post_next();
                    return;
                case Stage::midi_union: {
                    auto required = previous_midi_requests_;
                    for (const auto& request : candidate_midi_requests_) {
                        const auto existing = std::find_if(
                            required.begin(), required.end(),
                            [&request](const auto& value) {
                                return value.identifier == request.identifier;
                            });
                        if (existing == required.end()) required.push_back(request);
                    }
                    checkpoint();
                    engine_->midi_registry.set_required_sources(required);
                    checkpoint();
                    midi_registry_reconciled_ = true;
                    stage_ = Stage::select_node;
                    post_next();
                    return;
                }
                case Stage::select_node:
                    select_current_node();
                    return;
                case Stage::create_plugin:
                    create_current_plugin();
                    return;
                case Stage::restore_state:
                    if (restore_current_state_step()) {
                        stage_ = Stage::reset_plugin;
                    }
                    post_next();
                    return;
                case Stage::reset_plugin:
                    reset_current_plugin();
                    return;
                case Stage::prepare_reused_plugin:
                    prepare_reused_plugin();
                    return;
                case Stage::insert_node:
                    insert_current_plugin();
                    return;
                case Stage::prepare_old_resets:
                    prepare_old_plugin_resets();
                    return;
                case Stage::reset_old_plugin:
                    reset_next_old_plugin();
                    return;
                case Stage::finalize_candidate:
                    finish_candidate();
                    return;
                case Stage::finished:
                    return;
            }
        } catch (const GraphApplySuperseded& error) {
            GraphApplyOutcome outcome;
            outcome.superseded = true;
            outcome.error_code = apply_result_code::kApplySuperseded;
            outcome.error_message = error.what();
            finish(std::move(outcome));
        } catch (const GraphApplyCancelled& error) {
            GraphApplyOutcome outcome;
            outcome.cancelled = true;
            outcome.error_code = apply_result_code::kApplyCancelled;
            outcome.error_message = error.what();
            finish(std::move(outcome));
        } catch (const std::exception& error) {
            finish_failure({}, error.what());
        } catch (...) {
            finish_failure({}, "unknown graph error");
        }
    }

    void finish_failure(std::string error_code, std::string error_message) {
        GraphApplyOutcome outcome;
        outcome.error_code = std::move(error_code);
        outcome.error_message = std::move(error_message);
        finish(std::move(outcome));
    }

    void finish(GraphApplyOutcome outcome) {
        if (stage_ == Stage::finished) return;
        stage_ = Stage::finished;
        if (!outcome.succeeded && midi_registry_reconciled_ &&
            alive_->load(std::memory_order_acquire)) {
            try {
                engine_->midi_registry.set_required_sources(
                    previous_midi_requests_);
            } catch (...) {
            }
        }
        if (alive_->load(std::memory_order_acquire) &&
            engine_->active_graph_build_job.get() == this) {
            engine_->active_graph_build_job.reset();
        }
        if (completion_ && alive_->load(std::memory_order_acquire)) {
            auto completion = std::move(completion_);
            completion(std::move(outcome));
        }
    }

    AudioEngine::Impl* engine_{};
    std::shared_ptr<std::atomic_bool> alive_;
    std::optional<AudioEngine::Impl::StreamFormat> stream_;
    std::string graph_json_;
    std::uint32_t max_plugin_nodes_{};
    std::uint64_t expected_session_generation_{};
    bool preserve_plugin_instances_{};
    std::shared_ptr<AudioEngine::Impl::ApplyTransaction> transaction_;
    Completion completion_;
    std::atomic<bool> cancelled_{false};
    Stage stage_{Stage::validate};
    bool validation_succeeded_{};
    bool midi_registry_reconciled_{};
    std::vector<ValidatedNode> validated_nodes_;
    std::vector<Connection> validated_connections_;
    std::vector<std::size_t> topological_order_;
    std::vector<MidiSourceRequest> previous_midi_requests_;
    std::vector<MidiSourceRequest> candidate_midi_requests_;
    std::unordered_set<std::string> midi_target_ids_;
    std::unordered_map<std::string, PluginCacheEntry> prepared_plugins_;
    std::size_t node_cursor_{};
    std::size_t current_validated_index_{};
    enum class RestoreStep {
        suspend,
        release,
        state,
        configure,
        prepare,
    };
    struct OldPluginResetTarget {
        std::string node_id;
        PluginHandle handle;
    };
    std::string current_key_;
    PluginHandle current_handle_;
    std::unique_ptr<PluginCreation> current_creation_;
    bool current_state_restored_{};
    bool current_reset_required_{};
    bool current_reset_done_{};
    RestoreStep restore_step_{RestoreStep::suspend};
    std::vector<OldPluginResetTarget> old_plugin_resets_;
    std::size_t old_plugin_reset_cursor_{};
    bool old_plugin_reset_plan_ready_{};
    std::uint64_t published_graph_generation_{};
    std::optional<GraphApplyOutcome> postpublication_outcome_;
};

std::optional<juce::PluginDescription> AudioEngine::Impl::live_plugin_description(
    const juce::String& path) {
    // Re-probing a loaded VST3 creates and destroys temporary components, which
    // can invalidate vendor callbacks belonging to the still-live processor.
    // Reuse only metadata tied to a currently owned instance of that module.
    std::lock_guard<std::mutex> lock(plugin_mutex);
    if (active_plugin && active_plugin->path == path && active_plugin->description) {
        return active_plugin->description;
    }
    for (const auto& [_, entry] : plugin_cache) {
        if (entry.plugin && entry.plugin->path == path && entry.plugin->description) {
            return entry.plugin->description;
        }
    }
    return std::nullopt;
}

PluginHandle AudioEngine::Impl::create_plugin_instance(const juce::String& path,
                                                        int num_inputs,
                                                        int num_outputs,
                                                        double sample_rate,
                                                        int block_size,
                                                        juce::String& error,
                                                        const std::function<void()>& checkpoint) {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr || !mm->isThisTheMessageThread()) {
        throw std::runtime_error("plugin creation requires the JUCE message thread");
    }
    PluginCreation creation(plugin_format_manager, plugin_factory_mutex,
                            path, num_inputs, num_outputs, sample_rate, block_size,
                            live_plugin_description(path));
    bool complete = false;
    while (!complete) {
        if (checkpoint) checkpoint();
        complete = creation.run_step();
        if (checkpoint) checkpoint();
    }
    error = creation.error;
    return creation.take_result();
}

void AudioEngine::Impl::set_graph(
    const std::string& graph_json, std::uint32_t max_plugin_nodes,
    std::optional<std::uint64_t> expected_session_generation) {
    set_graph_internal(graph_json, max_plugin_nodes,
                       expected_session_generation, nullptr, nullptr, nullptr);
}

void AudioEngine::Impl::set_graph_internal(
    const std::string& graph_json, std::uint32_t max_plugin_nodes,
    std::optional<std::uint64_t> expected_session_generation,
    const std::unordered_map<std::string, PluginCacheEntry>* prepared_plugins,
    GraphBuildJob* validation_target, GraphBuildJob* continuation_job) {
#if !defined(NDEBUG)
    const auto graph_apply_started = std::chrono::steady_clock::now();
#endif
    last_graph_apply_succeeded = false;
    last_graph_apply_superseded = false;
    last_graph_error_code.clear();
    last_graph_error_message.clear();
    bool graph_published = false;
    bool midi_registry_reconciled = false;
    const auto previous_midi_requests = midi_registry.required_sources();
    const auto require_current_session_generation = [
        this, &expected_session_generation, continuation_job] {
        if (continuation_job != nullptr) continuation_job->checkpoint();
        if (expected_session_generation &&
            session_generation.load(std::memory_order_acquire) !=
                *expected_session_generation) {
            throw GraphApplySuperseded{};
        }
    };
    try {
        if (graph_json.size() > safety_limits::kGraphJsonBytes) {
            throw std::runtime_error("graph JSON exceeds 16 MiB");
        }
        if (graph_json.find('\0') != std::string::npos) {
            throw std::runtime_error("graph JSON contains an embedded NUL byte");
        }
        if (contains_unescaped_json_nul(graph_json)) {
            throw std::runtime_error("graph JSON contains an embedded U+0000 value");
        }

        auto text = juce::String::fromUTF8(
            graph_json.data(), static_cast<int>(graph_json.size()));
        auto parsed = juce::JSON::parse(text);
        if (!parsed.isObject()) {
            throw std::runtime_error("graph root must be an object");
        }
        const int schema_version = int_property(parsed, "schema_version", 1);
        if (schema_version < 1 || schema_version > 3) {
            throw std::runtime_error("unsupported graph schema_version");
        }

        auto nodes_value = property(parsed, "nodes");
        auto connections_value = property(parsed, "connections");
        auto* nodes_array = nodes_value.getArray();
        auto* connections_array = connections_value.getArray();
        if (nodes_array == nullptr || connections_array == nullptr) {
            throw std::runtime_error("graph requires nodes and connections arrays");
        }
        if (static_cast<std::size_t>(nodes_array->size()) > safety_limits::kGraphNodes) {
            throw std::runtime_error("graph node limit exceeded");
        }
        if (static_cast<std::size_t>(connections_array->size()) >
            safety_limits::kGraphConnections) {
            throw std::runtime_error("graph connection limit exceeded");
        }

        // The plug-ins that a live edit removes and that were not muted when it
        // was made. src-rune/app/audio.rs adds this to the request, never to a
        // document, and it means nothing for another document.
        std::vector<std::string> removed_unmuted;
        const auto* const apply_job =
            continuation_job != nullptr ? continuation_job : validation_target;
        if (apply_job != nullptr && apply_job->preserves_plugin_instances()) {
            const auto listed = property(parsed, "removed_unmuted");
            const auto* const ids = listed.getArray();
            if (!listed.isVoid() &&
                (ids == nullptr || static_cast<std::size_t>(ids->size()) >
                                       safety_limits::kGraphNodes)) {
                throw std::runtime_error("invalid removed_unmuted list");
            }
            if (ids != nullptr) {
                for (const auto& id : *ids) {
                    if (!id.isString()) {
                        throw std::runtime_error("invalid removed_unmuted list");
                    }
                    removed_unmuted.push_back(id.toString().toStdString());
                }
            }
        }

        std::vector<ValidatedNode> validated_nodes;
        validated_nodes.reserve(static_cast<std::size_t>(nodes_array->size()));
        std::unordered_map<std::string, std::size_t> validated_index;
        validated_index.reserve(static_cast<std::size_t>(nodes_array->size()));
        std::size_t total_state_bytes = 0;
        std::size_t plugin_node_count = 0;
        std::size_t midi_input_node_count = 0;

        for (const auto& node_value : *nodes_array) {
            if (!node_value.isObject()) {
                throw std::runtime_error("every graph node must be an object");
            }
            ValidatedNode validated;
            auto& node = validated.node;
            node.id = string_property(node_value, "id", true);
            node.type = string_property(node_value, "type", true);
            node.kind = parse_node_kind(node.type);
            node.path = string_property(node_value, "path", false);
            node.x = double_property(node_value, "x", 0.0);
            node.y = double_property(node_value, "y", 0.0);
            node.bypassed = bool_property(node_value, "bypassed", false);
            node.muted = bool_property(node_value, "muted", false);
            node.bypass_active.store(node.bypassed,
                                     std::memory_order_relaxed);
            node.mute_active.store(node.muted, std::memory_order_relaxed);
            collect_assigned_param_ids(node_value, node);

            // Preserve the long-standing structural validation order: an
            // unnamed node is invalid before any type-specific binding fields
            // are interpreted.
            if (node.id.isEmpty()) {
                throw std::runtime_error("node id must not be empty");
            }

            const int default_inputs =
                node.kind == NodeKind::Input || node.kind == NodeKind::MidiInput
                    ? 0
                    : 2;
            const int default_outputs =
                node.kind == NodeKind::Output || node.kind == NodeKind::MidiInput
                    ? 0
                    : 2;
            node.num_inputs = int_property(node_value, "num_inputs", default_inputs);
            node.num_outputs = int_property(node_value, "num_outputs", default_outputs);

            if (utf8_bytes(node.id) > safety_limits::kNodeIdBytes) {
                throw std::runtime_error("node id exceeds 128 UTF-8 bytes");
            }
            if (utf8_bytes(node.path) > safety_limits::kPluginPathBytes) {
                throw std::runtime_error("plugin path exceeds 4096 UTF-8 bytes");
            }
            if (node.kind == NodeKind::Plugin && node.path.isEmpty()) {
                throw std::runtime_error("plugin node requires a path");
            }
            if (node.num_inputs < 0 || node.num_outputs < 0 ||
                node.num_inputs > safety_limits::kChannelsPerNode ||
                node.num_outputs > safety_limits::kChannelsPerNode) {
                throw std::runtime_error("node channel count is outside 0..64");
            }

            if (node.kind == NodeKind::Input || node.kind == NodeKind::Output) {
                const bool canonical_binding =
                    property(node_value, "device_binding").isObject();
                const int legacy_width = node.kind == NodeKind::Input
                                             ? node.num_outputs : node.num_inputs;
                node.device_binding = parse_device_binding(
                    node_value, node.kind, legacy_width);
                const int width = static_cast<int>(node.device_binding.channels.size());
                if (canonical_binding && node.kind == NodeKind::Input) {
                    if (node.num_inputs != 0 || node.num_outputs != width) {
                        throw std::runtime_error(
                            "input node width must match device_binding (V6)");
                    }
                } else if (canonical_binding &&
                           (node.num_inputs != width || node.num_outputs != 0)) {
                    throw std::runtime_error(
                        "output node width must match device_binding (V6)");
                }
            } else if (!property(node_value, "device_binding").isVoid()) {
                throw std::runtime_error("only input/output nodes may contain device_binding");
            }

            if (node.kind == NodeKind::MidiInput) {
                if (node.num_inputs != 0 || node.num_outputs != 0) {
                    throw std::runtime_error(
                        "midi_input nodes must have zero audio channels");
                }
                if (node.path.isNotEmpty()) {
                    throw std::runtime_error("midi_input nodes cannot contain a plugin path");
                }
                node.midi_binding = parse_midi_binding(node_value);
            } else if (!property(node_value, "midi_binding").isVoid()) {
                throw std::runtime_error(
                    "only midi_input nodes may contain midi_binding");
            }

            if (node.id.isEmpty()) {
                throw std::runtime_error("node id must not be empty");
            }
            if (utf8_bytes(node.id) > safety_limits::kNodeIdBytes) {
                throw std::runtime_error("node id exceeds 128 UTF-8 bytes");
            }
            if (utf8_bytes(node.path) > safety_limits::kPluginPathBytes) {
                throw std::runtime_error("plugin path exceeds 4096 UTF-8 bytes");
            }
            if (node.kind == NodeKind::Plugin && node.path.isEmpty()) {
                throw std::runtime_error("plugin node requires a path");
            }
            if (node.num_inputs < 0 || node.num_outputs < 0 ||
                node.num_inputs > safety_limits::kChannelsPerNode ||
                node.num_outputs > safety_limits::kChannelsPerNode) {
                throw std::runtime_error("node channel count is outside 0..64");
            }

            const auto key = node.id.toStdString();
            if (validated_index.contains(key)) {
                throw std::runtime_error("duplicate node id: " + key);
            }

            const auto state_value = property(node_value, "state");
            if (!state_value.isVoid()) {
                if (!state_value.isString()) {
                    throw std::runtime_error("plugin state must be a base64 string");
                }
                node.state = state_value.toString();
                // Existing presets may hold an empty state string. Like an
                // absent one, it means the document has no saved state: a new
                // instance starts at the plug-in's defaults, and only a live
                // edit may keep the running instance.
                validated.has_state = node.state.isNotEmpty();
                if (validated.has_state && node.kind != NodeKind::Plugin) {
                    throw std::runtime_error("only plugin nodes may contain state");
                }
                if (validated.has_state) {
                    // Zero-copy view into the refcounted encoded string; the
                    // view stays valid while node.state is alive (released
                    // below, after the decode).
                    const std::string_view encoded_state(node.state.toRawUTF8());
                    std::size_t decoded_size = 0;
                    if (!safety_limits::canonical_base64_decoded_size(
                            encoded_state, decoded_size)) {
                        throw std::runtime_error("invalid base64 state for node: " + key);
                    }
                    if (decoded_size > safety_limits::kPluginStateBytes) {
                        throw std::runtime_error("decoded plugin state exceeds 8 MiB: " + key);
                    }
                    if (total_state_bytes > safety_limits::kGraphStateBytes - decoded_size) {
                        throw std::runtime_error("decoded graph state exceeds 32 MiB");
                    }
                    validated.decoded_state.setSize(decoded_size);
                    std::size_t written = 0;
                    if (!base64_decode_utf8(
                            encoded_state, validated.decoded_state.getData(),
                            validated.decoded_state.getSize(), written)) {
                        throw std::runtime_error("invalid base64 state for node: " + key);
                    }
                    const auto state_size = validated.decoded_state.getSize();
                    if (state_size != decoded_size) {
                        throw std::runtime_error("invalid base64 state for node: " + key);
                    }
                    total_state_bytes += state_size;
                    // The decoded block now owns the state; drop the
                    // refcounted encoded copy immediately so the per-node
                    // base64 strings die with this loop instead of riding
                    // through the instantiation phase (~89 MB at 8 MiB/node).
                    // validated.has_state/decoded_state drive reuse/restore.
                    node.state = {};
                }
            }

            if (node.kind == NodeKind::Plugin) {
                ++plugin_node_count;
            } else if (node.kind == NodeKind::MidiInput) {
                ++midi_input_node_count;
            }

            validated_index.emplace(key, validated_nodes.size());
            validated_nodes.push_back(std::move(validated));
        }

        std::unordered_map<int, std::string> output_owners;
        std::unordered_map<std::string, MidiSourceRequest> midi_request_map;
        std::size_t input_nodes = 0;
        std::size_t output_nodes = 0;
        for (const auto& validated : validated_nodes) {
            const auto& node = validated.node;
            if (node.kind == NodeKind::Input) {
                ++input_nodes; // duplicate input bindings are explicitly allowed (V10)
            } else if (node.kind == NodeKind::MidiInput) {
                auto [iterator, inserted] = midi_request_map.emplace(
                    node.midi_binding.identifier,
                    MidiSourceRequest{node.midi_binding.identifier,
                                      node.midi_binding.name, {}});
                iterator->second.node_ids.push_back(node.id.toStdString());
            } else if (node.kind == NodeKind::Output) {
                ++output_nodes;
                for (const int channel : node.device_binding.channels) {
                    const auto [it, inserted] = output_owners.emplace(
                        channel, node.id.toStdString());
                    if (!inserted) {
                        throw std::runtime_error(
                            "Output channel " + std::to_string(channel + 1) +
                            " is already owned by \"" + it->second +
                            "\". Sum signals before a single output node. (V9)");
                    }
                }
            }
        }
        // Runnable-session validation requires at least one of each direction
        // (V15). APPLY_AUDIO_SESSION enforces it before this compiler is entered.
        (void)input_nodes;
        (void)output_nodes;
        if (midi_input_node_count > safety_limits::kMidiInputNodes) {
            throw std::runtime_error("MIDI input node limit exceeded");
        }

        // The entitlement limit is re-checked here, on the far side of the FFI
        // boundary, so a graph that reached the engine without authorization
        // cannot host plug-ins even if the Rust-side check were bypassed. The
        // native safety cap still applies independently of entitlement.
        const auto authorized_plugin_nodes = std::min<std::size_t>(
            static_cast<std::size_t>(max_plugin_nodes), safety_limits::kGraphNodes);
        if (plugin_node_count > authorized_plugin_nodes) {
            throw std::runtime_error("authorized plugin node limit exceeded");
        }

        std::vector<Connection> validated_connections;
        validated_connections.reserve(static_cast<std::size_t>(connections_array->size()));
        std::vector<std::vector<std::size_t>> adjacency(validated_nodes.size());
        std::vector<std::size_t> indegree(validated_nodes.size(), 0);
        std::unordered_set<std::string> connection_keys;
        std::unordered_set<std::string> midi_target_ids;
        std::size_t audio_connection_count = 0;
        std::size_t midi_connection_count = 0;

        for (const auto& connection_value : *connections_array) {
            if (!connection_value.isObject()) {
                throw std::runtime_error("every graph connection must be an object");
            }
            Connection connection;
            const auto kind_value = property(connection_value, "kind");
            if (kind_value.isVoid()) {
                if (schema_version >= 3) {
                    throw std::runtime_error(
                        "[MIDI-04] schema v3 connections require a kind");
                }
                connection.kind = ConnectionKind::Audio;
            } else if (!kind_value.isString()) {
                throw std::runtime_error("connection kind must be audio or midi");
            } else if (kind_value.toString() == "audio") {
                connection.kind = ConnectionKind::Audio;
            } else if (kind_value.toString() == "midi") {
                connection.kind = ConnectionKind::Midi;
            } else {
                throw std::runtime_error("connection kind must be audio or midi");
            }
            connection.source_node_id = string_property(connection_value, "source", true);
            connection.target_node_id = string_property(connection_value, "target", true);
            if (connection.source_node_id.isEmpty() ||
                connection.target_node_id.isEmpty()) {
                throw std::runtime_error("connection endpoints must not be empty");
            }
            if (utf8_bytes(connection.source_node_id) > safety_limits::kNodeIdBytes ||
                utf8_bytes(connection.target_node_id) > safety_limits::kNodeIdBytes) {
                throw std::runtime_error("connection endpoint exceeds 128 UTF-8 bytes");
            }
            connection.source_node_id_str = connection.source_node_id.toStdString();
            connection.target_node_id_str = connection.target_node_id.toStdString();

            const auto source_it = validated_index.find(connection.source_node_id_str);
            const auto target_it = validated_index.find(connection.target_node_id_str);
            if (source_it == validated_index.end() || target_it == validated_index.end()) {
                throw std::runtime_error("connection references an unknown node");
            }
            const auto& source = validated_nodes[source_it->second].node;
            const auto& target = validated_nodes[target_it->second].node;

            std::string connection_key;
            if (connection.kind == ConnectionKind::Audio) {
                require_only_properties(
                    connection_value,
                    {"kind", "source", "source_channel", "target",
                     "target_channel"},
                    "audio connection contains an unsupported field");
                ++audio_connection_count;
                if (audio_connection_count > safety_limits::kAudioConnections) {
                    throw std::runtime_error("audio connection limit exceeded");
                }
                if (!property(connection_value, "filter").isVoid()) {
                    throw std::runtime_error("audio connections cannot contain a MIDI filter");
                }
                connection.source_channel =
                    int_property(connection_value, "source_channel", -1);
                connection.target_channel =
                    int_property(connection_value, "target_channel", -1);
                if (source.kind == NodeKind::Output) {
                    throw std::runtime_error(
                        "audio connection cannot originate from an output");
                }
                if (source.kind == NodeKind::MidiInput) {
                    throw std::runtime_error(
                        "audio connection cannot originate from a MIDI input");
                }
                if (target.kind == NodeKind::Input) {
                    throw std::runtime_error(
                        "audio connection cannot target an input");
                }
                if (target.kind == NodeKind::MidiInput) {
                    throw std::runtime_error(
                        "audio connection cannot target a MIDI input");
                }
                if (connection.source_channel < 0 ||
                    connection.source_channel >= source.num_outputs) {
                    throw std::runtime_error(
                        "connection source channel is out of range");
                }
                if (connection.target_channel < 0 ||
                    connection.target_channel >= target.num_inputs) {
                    throw std::runtime_error(
                        "connection target channel is out of range");
                }
                connection_key = "audio\n" + connection.source_node_id_str + "\n" +
                    std::to_string(connection.source_channel) + "\n" +
                    connection.target_node_id_str + "\n" +
                    std::to_string(connection.target_channel);
            } else {
                require_only_properties(
                    connection_value,
                    {"kind", "source", "target", "filter"},
                    "[MIDI-04] MIDI route contains an unsupported field");
                ++midi_connection_count;
                if (midi_connection_count > safety_limits::kMidiConnections) {
                    throw std::runtime_error("[MIDI-04] MIDI route limit exceeded");
                }
                if (!property(connection_value, "source_channel").isVoid() ||
                    !property(connection_value, "target_channel").isVoid()) {
                    throw std::runtime_error(
                        "[MIDI-04] MIDI routes cannot contain audio channel fields");
                }
                if (source.kind != NodeKind::MidiInput) {
                    throw std::runtime_error(
                        "[MIDI-04] MIDI routes must originate from a MIDI input");
                }
                if (target.kind != NodeKind::Plugin) {
                    throw std::runtime_error(
                        "[MIDI-03] MIDI routes must target a plugin");
                }
                connection.midi_channel_mask =
                    parse_midi_channel_mask(connection_value);
                connection_key = "midi\n" + connection.source_node_id_str + "\n" +
                                 connection.target_node_id_str;
                midi_target_ids.insert(connection.target_node_id_str);
            }
            if (!connection_keys.insert(connection_key).second) {
                throw std::runtime_error(connection.kind == ConnectionKind::Midi
                    ? "[MIDI-04] This MIDI route already exists"
                    : "This channel connection already exists and would duplicate the signal. (V24)");
            }

            adjacency[source_it->second].push_back(target_it->second);
            ++indegree[target_it->second];
            validated_connections.push_back(std::move(connection));
        }

        // Free the parsed request DOM before the instantiation phase. Both
        // validation loops (nodes + connections) have consumed it, and the
        // candidate graph — plugin instances, decoded state blocks, and
        // 4096-frame buffers — must not stack on top of the multi-MB DOM and
        // its encoded base64 strings (~100-150 MB peak). The raw array
        // pointers are dead here by construction.
        text = juce::String();
        parsed = juce::var();
        nodes_value = juce::var();
        connections_value = juce::var();
        nodes_array = nullptr;
        connections_array = nullptr;

        std::vector<std::size_t> topo_queue;
        topo_queue.reserve(validated_nodes.size());
        for (std::size_t i = 0; i < indegree.size(); ++i) {
            if (indegree[i] == 0) {
                topo_queue.push_back(i);
            }
        }
        std::vector<std::size_t> topological_order;
        topological_order.reserve(validated_nodes.size());
        for (std::size_t cursor = 0; cursor < topo_queue.size(); ++cursor) {
            const auto current = topo_queue[cursor];
            topological_order.push_back(current);
            for (const auto next : adjacency[current]) {
                if (--indegree[next] == 0) {
                    topo_queue.push_back(next);
                }
            }
        }
        if (topological_order.size() != validated_nodes.size()) {
            throw std::runtime_error("graph contains a cycle");
        }

        std::vector<MidiSourceRequest> candidate_midi_requests;
        candidate_midi_requests.reserve(midi_request_map.size());
        for (auto& [_, request] : midi_request_map) {
            candidate_midi_requests.push_back(std::move(request));
        }
        std::sort(candidate_midi_requests.begin(), candidate_midi_requests.end(),
                  [](const auto& lhs, const auto& rhs) {
                      return lhs.identifier < rhs.identifier;
                  });

        if (validation_target != nullptr) {
            require_current_session_generation();
            validation_target->retain_validated_state(
                std::move(validated_nodes), std::move(validated_connections),
                std::move(topological_order),
                std::move(candidate_midi_requests),
                std::move(midi_target_ids));
            return;
        }

        // Keep current sources alive until the candidate has been completely
        // compiled. This preserves the active graph if plugin capability or
        // allocation validation rejects the candidate.
        auto required_during_compile = previous_midi_requests;
        for (const auto& request : candidate_midi_requests) {
            const auto existing = std::find_if(
                required_during_compile.begin(), required_during_compile.end(),
                [&request](const auto& value) {
                    return value.identifier == request.identifier;
                });
            if (existing == required_during_compile.end()) {
                required_during_compile.push_back(request);
            }
        }
        midi_registry.set_required_sources(required_during_compile);
        midi_registry_reconciled = true;

        const bool callback_active =
            audio_callback_registered.load(std::memory_order_acquire);
        drain_retired_graphs(!callback_active);
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (callback_active && active_graph &&
                retired_graphs.size() >= safety_limits::kRetiredGraphs) {
                throw std::runtime_error(
                    "retired graph limit reached; wait for the audio callback to advance");
            }
        }

        const double sample_rate = audio_callback.sample_rate() > 0.0
            ? audio_callback.sample_rate() : 48000.0;
        // The graph owns enough scratch capacity to tolerate a larger callback,
        // but a plug-in must be prepared with the device's actual callback size.
        // Passing the 4096-sample safety capacity to VST3 processors while ASIO
        // delivers 256-sample blocks can select the wrong internal buffering and
        // produces periodic discontinuities in otherwise low-CPU graphs.
        const int callback_block_size = audio_callback.buffer_size() > 0
            ? audio_callback.buffer_size() : 512;
        const int graph_buffer_capacity = std::max(callback_block_size, 4096);

        auto candidate = std::make_unique<GraphSnapshot>();
        candidate->max_block_size = graph_buffer_capacity;
        candidate->nodes.reserve(validated_nodes.size());
        candidate->plugin_handles.reserve(validated_nodes.size());
        candidate->output_buffers.reserve(validated_nodes.size());
        candidate->input_buffers.reserve(validated_nodes.size());
        candidate->midi_work_buffers.reserve(validated_nodes.size());
        candidate->midi_source_index_by_node.reserve(validated_nodes.size());
        candidate->node_index.reserve(validated_nodes.size());
        candidate->connections = validated_connections;
        candidate->device_layout_generation = current_device_layout.generation;

        std::unordered_map<std::string, PluginCacheEntry> candidate_cache;
        candidate_cache.reserve(validated_nodes.size());
        std::unordered_map<std::string, std::size_t> midi_source_indices;
        midi_source_indices.reserve(candidate_midi_requests.size());

        for (const auto source_index : topological_order) {
            const auto& validated = validated_nodes[source_index];
            auto node = validated.node;
            PluginHandle handle;
            bool reset_after_bypass = false;
            bool lifecycle_prepared = false;
            if (node.kind == NodeKind::Plugin) {
                const auto key = node.id.toStdString();
                if (prepared_plugins != nullptr) {
                    const auto prepared = prepared_plugins->find(key);
                    if (prepared == prepared_plugins->end() ||
                        !prepared->second.plugin ||
                        prepared->second.plugin->path != node.path ||
                        prepared->second.plugin->num_inputs != node.num_inputs ||
                        prepared->second.plugin->num_outputs != node.num_outputs) {
                        throw std::runtime_error(
                            "prepared plugin lifecycle is missing for node: " + key);
                    }
                    handle = prepared->second.plugin;
                    lifecycle_prepared = true;
                }
                if (!handle && preserve_existing_plugin_instances_for_apply) {
                    std::lock_guard<std::mutex> lock(plugin_mutex);
                    const auto existing = plugin_cache.find(key);
                    if (existing != plugin_cache.end() && existing->second.plugin &&
                        existing->second.plugin->path == node.path &&
                        existing->second.plugin->num_inputs == node.num_inputs &&
                        existing->second.plugin->num_outputs == node.num_outputs) {
                        handle = existing->second.plugin;
                        if (!node.bypassed && active_graph) {
                            const auto old_node = active_graph->node_index.find(key);
                            reset_after_bypass =
                                old_node != active_graph->node_index.end() &&
                                old_node->second < active_graph->nodes.size() &&
                                active_graph->nodes[old_node->second].bypassed &&
                                !active_graph->nodes[old_node->second].delayed_voice();
                        }
                    }
                }

                if (!handle) {
                    // A newer apply can arrive on the control thread while an
                    // older candidate is being compiled on the message thread.
                    // Avoid entering any additional third-party code once this
                    // candidate has lost publication authority.
                    require_current_session_generation();
                    juce::String error;
                    handle = create_plugin_instance(node.path, node.num_inputs, node.num_outputs,
                                                    sample_rate, callback_block_size, error);
                    if (!handle) {
                        throw std::runtime_error(
                            "plugin node failed: " + key + " - " + error.toStdString());
                    }
                    if (validated.has_state) {
                        require_current_session_generation();
                        restore_unpublished_plugin_state(
                            handle, validated.decoded_state);
                    }
                }

                // Hard bypass deliberately does not advance a plug-in's tail.
                // Re-entering processBlock with stale delay/reverb memory can
                // produce a persistent discontinuity in some VST3s. The old
                // graph still bypasses this instance, so reset it before the
                // enabled replacement snapshot is published.
                if (reset_after_bypass && !lifecycle_prepared) {
                    require_current_session_generation();
                    dbg_logf("set_graph: resetting re-enabled plugin path=%s",
                             handle->path.toStdString().c_str());
                    handle->instance->reset();
                    require_current_session_generation();
                }

                node.plugin = handle->instance.get();
                node.voice_routing = handle->voice_routing.get();
                // A suspended instance could not be prepared for the stream. The
                // callback skips it in this graph too, so this graph says so.
                node.failed.store(handle->instance->isSuspended(),
                                  std::memory_order_release);
                node.accepts_midi = handle->accepts_midi;
                node.produces_midi = handle->produces_midi;
                node.is_midi_effect = handle->is_midi_effect;
                node.supports_mpe = handle->supports_mpe;
                if (midi_target_ids.contains(key) && !node.accepts_midi) {
                    throw std::runtime_error(
                        "[MIDI-03] Plugin does not accept MIDI input: " + key);
                }
                candidate_cache.emplace(key, PluginCacheEntry{handle});
            }

            // The live snapshot exports state directly from the processor; it
            // does not retain a second encoded copy of the request payload.
            node.state = {};

            candidate->node_index.emplace(node.id.toStdString(), candidate->nodes.size());
            int midi_source_index = -1;
            if (node.kind == NodeKind::MidiInput) {
                auto source = midi_registry.source_for(node.midi_binding.identifier);
                if (!source) {
                    throw std::runtime_error(
                        "MIDI source registry failed to resolve exact identifier");
                }
                node.midi_source = source;
                const auto [iterator, inserted] = midi_source_indices.emplace(
                    node.midi_binding.identifier, candidate->midi_sources.size());
                if (inserted) {
                    candidate->midi_sources.push_back(std::move(source));
                    auto source_buffer = std::make_unique<juce::MidiBuffer>();
                    source_buffer->ensureSize(static_cast<int>(
                        safety_limits::kMidiSourceBufferBytes));
                    candidate->midi_source_buffers.push_back(
                        std::move(source_buffer));
                }
                midi_source_index = static_cast<int>(iterator->second);
            }
            int output_channels = std::max(1, node.num_outputs);
            if (node.kind == NodeKind::Output) {
                output_channels = std::max(1, node.num_inputs);
            }
            if (node.kind == NodeKind::Plugin && node.plugin != nullptr) {
                require_current_session_generation();
                const int actual_inputs =
                    node.plugin->getTotalNumInputChannels();
                require_current_session_generation();
                const int actual_outputs =
                    node.plugin->getTotalNumOutputChannels();
                require_current_session_generation();
                output_channels = std::max({output_channels, node.num_inputs,
                    actual_inputs, actual_outputs, 1});
            }
            candidate->input_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(
                std::max(1, node.num_inputs), graph_buffer_capacity));
            candidate->output_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(
                output_channels, graph_buffer_capacity));
            std::unique_ptr<juce::MidiBuffer> midi_work;
            if (node.kind == NodeKind::Plugin) {
                midi_work = std::make_unique<juce::MidiBuffer>();
            }
            candidate->midi_work_buffers.push_back(std::move(midi_work));
            candidate->midi_source_index_by_node.push_back(midi_source_index);
            candidate->plugin_handles.push_back(std::move(handle));
            candidate->nodes.push_back(std::move(node));
        }

        candidate->incoming_routes.resize(candidate->nodes.size());
        candidate->incoming_midi_routes.resize(candidate->nodes.size());
        candidate->compiled_input_slots.resize(candidate->nodes.size());
        for (const auto& connection : candidate->connections) {
            const auto source = candidate->node_index.at(connection.source_node_id_str);
            const auto target = candidate->node_index.at(connection.target_node_id_str);
            if (connection.kind == ConnectionKind::Audio) {
                const CompiledRoute route{source, connection.source_channel,
                                          connection.target_channel};
                candidate->incoming_routes[target].push_back(route);
            } else {
                const auto source_index =
                    candidate->midi_source_index_by_node[source];
                if (source_index < 0) {
                    throw std::runtime_error(
                        "[MIDI-04] MIDI route source did not compile");
                }
                candidate->incoming_midi_routes[target].push_back(
                    CompiledMidiRoute{
                        source, static_cast<std::size_t>(source_index),
                        connection.midi_channel_mask});
            }
        }
        for (std::size_t i = 0; i < candidate->nodes.size(); ++i) {
            if (candidate->nodes[i].kind != NodeKind::Plugin ||
                candidate->midi_work_buffers[i] == nullptr) {
                continue;
            }
            candidate->midi_work_buffers[i]->ensureSize(
                safety_limits::midi_plugin_buffer_bytes(
                    candidate->incoming_midi_routes[i].size()));
        }
        for (std::size_t i = 0; i < candidate->nodes.size(); ++i) {
            const auto& node = candidate->nodes[i];
            if (node.kind == NodeKind::Input) {
                auto& slots = candidate->compiled_input_slots[i];
                slots.reserve(node.device_binding.channels.size());
                for (const int absolute : node.device_binding.channels) {
                    slots.push_back(compiled_callback_slot(
                        current_device_layout.input_absolute_to_callback_slot,
                        absolute));
                }
            } else if (node.kind == NodeKind::Output) {
                for (std::size_t local = 0;
                     local < node.device_binding.channels.size(); ++local) {
                    candidate->compiled_device_outputs.push_back(
                        CompiledDeviceOutput{
                            i, static_cast<int>(local),
                            compiled_callback_slot(
                                current_device_layout.output_absolute_to_callback_slot,
                                node.device_binding.channels[local])});
                }
            }
        }

        std::vector<int> path_latency(candidate->nodes.size(), 0);
        for (std::size_t i = 0; i < candidate->nodes.size(); ++i) {
            int incoming = 0;
            for (const auto& route : candidate->incoming_routes[i]) {
                incoming = std::max(incoming, path_latency[route.source_node]);
            }
            const int own_latency = candidate->plugin_handles[i]
                ? std::max(0, candidate->plugin_handles[i]->latency_samples.load(
                                  std::memory_order_acquire))
                : 0;
            path_latency[i] = saturated_latency_sum(incoming, own_latency);
            if (candidate->nodes[i].kind == NodeKind::Output) {
                candidate->total_latency_samples =
                    std::max(candidate->total_latency_samples, path_latency[i]);
            }
        }

        // Allocate every post-commit payload and close request before entering
        // the no-throw publication section.
        auto initial_latency_json = latency_json(*candidate, sample_rate);
        const int candidate_total_latency = candidate->total_latency_samples;
        std::unordered_map<std::string, int> candidate_plugin_latencies;
        candidate_plugin_latencies.reserve(candidate->nodes.size());
        for (std::size_t i = 0; i < candidate->nodes.size(); ++i) {
            if (candidate->nodes[i].kind == NodeKind::Plugin) {
                const auto latency = candidate->plugin_handles[i]
                    ? std::max(0, candidate->plugin_handles[i]->latency_samples.load(
                                      std::memory_order_acquire))
                    : 0;
                candidate_plugin_latencies.emplace(
                    candidate->nodes[i].id.toStdString(), latency);
            }
        }
        std::vector<EditorCloseRequest> editor_closes;
        // Async graph applies precompute the reset set, publish atomically,
        // then reset the retained old MIDI processors one per posted UI
        // quantum while the session remains muted. Standalone synchronous
        // publication retains the legacy inline reset path below.
        if (continuation_job != nullptr &&
            !continuation_job->old_plugin_reset_plan_ready()) {
            throw std::runtime_error(
                "old plugin reset phase did not complete before publication");
        }
        // Do not perform live-graph side effects after a newer apply has taken
        // authority.
        require_current_session_generation();
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (continuation_job == nullptr && active_graph) {
                const bool has_active_midi_routes = std::any_of(
                    active_graph->incoming_midi_routes.begin(),
                    active_graph->incoming_midi_routes.end(),
                    [](const auto& routes) { return !routes.empty(); });
                if (has_active_midi_routes &&
                    audio_callback_registered.load(std::memory_order_acquire)) {
                    if (audio_callback.session_ready()) {
                        throw std::runtime_error(
                            "MIDI graph replacement requires a muted audio callback");
                    }
                    if (!audio_callback.wait_until_quiescent(
                            std::chrono::milliseconds(2000))) {
                        throw std::runtime_error(
                            "MIDI graph replacement timed out waiting for the audio callback");
                    }
                }
                for (std::size_t old_index = 0;
                     old_index < active_graph->nodes.size(); ++old_index) {
                    const auto& old_node = active_graph->nodes[old_index];
                    if (old_node.kind != NodeKind::Plugin ||
                        old_index >= active_graph->incoming_midi_routes.size() ||
                        active_graph->incoming_midi_routes[old_index].empty()) {
                        continue;
                    }
                    const auto candidate_index = candidate->node_index.find(
                        old_node.id.toStdString());
                    bool reset_required = candidate_index == candidate->node_index.end();
                    if (!reset_required) {
                        const auto next_index = candidate_index->second;
                        reset_required = candidate->nodes[next_index].bypassed ||
                            candidate->nodes[next_index].muted ||
                            candidate->plugin_handles[next_index] !=
                                active_graph->plugin_handles[old_index] ||
                            midi_route_signature(*active_graph, old_index) !=
                                midi_route_signature(*candidate, next_index);
                    }
                    if (reset_required && active_graph->plugin_handles[old_index] &&
                        active_graph->plugin_handles[old_index]->instance) {
                        try {
                            active_graph->plugin_handles[old_index]->instance->reset();
                        } catch (...) {
                            active_graph->nodes[old_index].failed.store(
                                true, std::memory_order_release);
                        }
                    }
                }
            }
            editor_closes.reserve(plugin_cache.size());
            for (const auto& [key, old_entry] : plugin_cache) {
                const auto replacement = candidate_cache.find(key);
                if (old_entry.plugin &&
                    (replacement == candidate_cache.end() ||
                     replacement->second.plugin != old_entry.plugin)) {
                    editor_closes.push_back(EditorCloseRequest{key, old_entry.plugin});
                }
            }
        }

        if (next_graph_generation == 0 ||
            next_graph_generation == std::numeric_limits<std::uint64_t>::max()) {
            throw std::runtime_error("graph generation counter exhausted");
        }
        const auto generation = next_graph_generation;
        candidate->generation = generation;

#if PATCHTRAY_NATIVE_TESTS
        if (before_graph_publication_for_test) {
            before_graph_publication_for_test();
        }
#endif

        std::unique_ptr<GraphSnapshot> immediately_safe_graph;
        {
            // This is the authoritative cancellation/publication boundary.
            // Generation allocation takes the same mutex, so a newer apply can
            // linearize either before this check (candidate is discarded) or
            // after the complete active_graph swap, never between them.
            std::unique_lock<std::mutex> generation_lock(
                session_generation_mutex, std::defer_lock);
            if (expected_session_generation) {
                generation_lock.lock();
                require_current_session_generation();
            }
            // Lock order is callback-registration -> plugin ownership (the
            // same order used by standalone publication).  A false callback
            // flag is proof of quiescence only while an asynchronous device
            // open is excluded from registering a callback.
            std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
            std::lock_guard<std::mutex> lock(plugin_mutex);
            const bool active_now =
                audio_callback_registered.load(std::memory_order_acquire);
            if (active_graph) {
                // Every switch is made under this lock. A mute is either seen
                // here, whether it came before or after this apply was accepted,
                // or it no longer finds the plug-in.
                for (const auto& id : removed_unmuted) {
                    const auto live = active_graph->node_index.find(id);
                    if (live != active_graph->node_index.end() &&
                        live->second < active_graph->nodes.size() &&
                        active_graph->nodes[live->second].muted) {
                        throw RemovedPluginMuted{id};
                    }
                }
                if (active_now) {
                    if (retired_graphs.size() >= safety_limits::kRetiredGraphs) {
                        throw std::runtime_error(
                            "retired graph limit reached before publication");
                    }
                    retired_graphs.push_back(
                        RetiredGraph{generation, std::move(active_graph)});
                } else {
                    immediately_safe_graph = std::move(active_graph);
                }
            }
            // Invalidate queued parameter/latency work while holding the same
            // mutex it uses for its final exact-handle check.  No stale poll
            // can update a reused handle between publication and invalidation.
            param_poll_generation.fetch_add(1, std::memory_order_acq_rel);
            // Switches made since this apply was accepted are missing from its
            // graph. Another document always opens as it was saved.
            if (expected_session_generation && continuation_job != nullptr &&
                continuation_job->preserves_plugin_instances()) {
                keep_runtime_switches_locked(*candidate,
                                             *expected_session_generation);
            }
            // Until here, the MIDI bindings of the document that is replaced
            // went on working, as they still do if the apply fails.
            if (continuation_job != nullptr &&
                !continuation_job->preserves_plugin_instances()) {
                midi_control.retire_bindings();
            }
            active_graph = std::move(candidate);
            plugin_cache.swap(candidate_cache);
            refresh_all_closed_editor_parameter_indices_locked();
            midi_control.mark_targets_dirty();
            dbg_logf("set_graph: thread=%s old_cache_entries_dropping=%zu",
                     dbg_thread_tag(), candidate_cache.size());
            audio_callback.set_graph_snapshot(active_graph.get());
            ++next_graph_generation;
            graph_published = true;
            if (continuation_job != nullptr) {
                continuation_job->mark_published(generation);
            }
            // Provenance for correlating a publish with a later audio phase:
            // one line per publication carrying the graph's shape and the
            // session_ready state at the moment it went live.
            dbg_logf("graph published: generation=%llu nodes=%zu connections=%zu "
                     "session_ready=%d",
                     static_cast<unsigned long long>(generation),
                     active_graph->nodes.size(), active_graph->connections.size(),
                     audio_callback.session_ready() ? 1 : 0);
#if !defined(NDEBUG)
            dbg_logf(
                "graph-apply timing generation=%llu nodes=%zu total_ms=%.3f",
                static_cast<unsigned long long>(generation),
                active_graph->nodes.size(),
                std::chrono::duration<double, std::milli>(
                    std::chrono::steady_clock::now() - graph_apply_started)
                    .count());
#endif
            last_graph_apply_succeeded = true;
        }

        // Recheck on the maintenance thread after publication.  A reusable
        // handle's cached latency may have changed while the candidate was
        // being built; the comparison below suppresses an unchanged event.
        latency_dirty.store(true, std::memory_order_release);

        // `candidate_cache` now owns the pre-publication handles. A same-ID
        // graph replacement (preset/undo/path change) must invalidate the old
        // catalog just like an explicit reload; otherwise the frontend can
        // retain descriptors and hydrated-ID knowledge for a different
        // processor indefinitely. Reused handles keep their cached catalog.
        for (const auto& [key, old_entry] : candidate_cache) {
            if (!old_entry.plugin) continue;
            PluginHandle current;
            {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                const auto replacement = plugin_cache.find(key);
                if (replacement != plugin_cache.end()) {
                    current = replacement->second.plugin;
                }
            }
            const auto node_id = juce::String::fromUTF8(
                key.data(), static_cast<int>(key.size()));
            if (!current) {
                std::lock_guard<std::mutex> lock(plugin_mutex);
                const auto job = param_discovery_jobs.find(key);
                if (job != param_discovery_jobs.end()) {
                    job->second->cancel();
                    param_discovery_jobs.erase(job);
                }
                publish_plugin_param_invalidation_locked(node_id,
                                                          old_entry.plugin);
            } else if (current != old_entry.plugin) {
                refresh_plugin_params_after_replacement(node_id,
                                                        old_entry.plugin);
            }
        }

        try {
            close_editors_for_nodes(std::move(editor_closes));
        } catch (...) {
            // EditorEntry still owns every old processor; a failed close post
            // is a UI cleanup issue, never a processor-lifetime issue.
        }
        // H1: move terminal ownership of every replaced plugin object off the
        // control thread. Posted after close_editors_for_nodes so queued
        // editor teardown runs first (FIFO).
        engine_detail::PluginDisposalBag disposal_bag;
        if (immediately_safe_graph) {
            disposal_bag.graphs.push_back(std::move(immediately_safe_graph));
        }
        for (auto& [key, old_entry] : candidate_cache) {
            if (old_entry.plugin) {
                disposal_bag.handles.push_back(std::move(old_entry.plugin));
            }
        }
        candidate_cache.clear();
        engine_detail::dispose_plugins_on_message_thread(std::move(disposal_bag));
        if (push_event(Event{EVENT_LATENCY_CHANGED, candidate_total_latency,
                             std::move(initial_latency_json)})) {
            last_total_latency_samples = candidate_total_latency;
            last_plugin_latency_samples.swap(candidate_plugin_latencies);
            last_latency_samples = candidate_total_latency;
        } else {
            // An authoritative event may still be rejected when its reserve is
            // exhausted.  Leave the comparison baseline unchanged so the
            // maintenance pass retries the current latency snapshot.
            latency_dirty.store(true, std::memory_order_release);
        }
        // Faults of the graph just replaced end here, before the app is told
        // that the new one is live.
        publish_plugin_faults();
        push_event(Event{EVENT_ACK, 0, "graph snapshot applied"});
        midi_registry.set_required_sources(candidate_midi_requests);
        publish_midi_catalog_and_states();
    } catch (const GraphApplyCancelled& error) {
        last_graph_error_code = apply_result_code::kApplyCancelled;
        last_graph_error_message = error.what();
        if (midi_registry_reconciled) {
            try {
                midi_registry.set_required_sources(previous_midi_requests);
            } catch (...) {
            }
        }
        dbg_logf("set_graph: candidate cancelled before publication: %s",
                 error.what());
    } catch (const GraphApplySuperseded& error) {
        last_graph_apply_superseded = true;
        last_graph_error_code = apply_result_code::kApplySuperseded;
        last_graph_error_message = error.what();
        if (midi_registry_reconciled) {
            try {
                midi_registry.set_required_sources(previous_midi_requests);
            } catch (...) {
            }
        }
        dbg_logf("set_graph: candidate superseded before publication: %s",
                 error.what());
    } catch (const RemovedPluginMuted& error) {
        // No error event: the host corrects its patch when it gets the result.
        last_graph_error_code =
            std::string{apply_result_code::kRemovedPluginMuted} + ":" +
            error.node_id;
        last_graph_error_message = error.what();
        if (midi_registry_reconciled) {
            try {
                midi_registry.set_required_sources(previous_midi_requests);
            } catch (...) {
            }
        }
        dbg_logf("set_graph: candidate refused before publication: %s",
                 error.what());
    } catch (const std::exception& error) {
        const std::string message = error.what();
        if (!graph_published) {
            last_graph_error_message = message;
            if (message.find("[MIDI-03]") != std::string::npos) {
                last_graph_error_code = "MIDI-03";
            } else if (message.find("[MIDI-04]") != std::string::npos) {
                last_graph_error_code = "MIDI-04";
            }
            if (midi_registry_reconciled) {
                try {
                    midi_registry.set_required_sources(previous_midi_requests);
                } catch (...) {
                }
            }
        }
        try {
            push_event(Event{EVENT_ERROR, 1,
                std::string(graph_published ? "SetGraph notification failed: "
                                            : "SetGraph rejected: ") + message});
        } catch (...) {
        }
    } catch (...) {
        if (!graph_published) {
            last_graph_error_message = "unknown graph error";
            if (midi_registry_reconciled) {
                try {
                    midi_registry.set_required_sources(previous_midi_requests);
                } catch (...) {
                }
            }
        }
        try {
            push_event(Event{EVENT_ERROR, 1, graph_published
                ? "SetGraph notification failed: unknown error"
                : "SetGraph rejected: unknown error"});
        } catch (...) {
        }
    }
}

void AudioEngine::Impl::set_graph_async(
    std::string graph_json, std::uint32_t max_plugin_nodes,
    std::uint64_t expected_session_generation,
    bool preserve_plugin_instances,
    std::shared_ptr<ApplyTransaction> transaction,
    std::function<void(GraphApplyOutcome)> completion,
    std::optional<StreamFormat> stream) {
    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    jassert(message_manager != nullptr &&
            message_manager->isThisTheMessageThread());

    auto previous_midi_requests = midi_registry.required_sources();
    if (active_graph_build_job) {
        // The registry may currently hold the old job's temporary
        // old+candidate union. A replacement job must inherit the stable
        // rollback baseline, otherwise a superseded candidate's sources can
        // leak into the next successful graph.
        previous_midi_requests =
            active_graph_build_job->rollback_midi_requests();
        active_graph_build_job->cancel();
    }
    auto job = std::make_shared<GraphBuildJob>(
        *this, std::move(graph_json), max_plugin_nodes,
        expected_session_generation, preserve_plugin_instances,
        std::move(transaction), std::move(previous_midi_requests),
        std::move(completion), stream);
    active_graph_build_job = job;
    job->start();
}

void AudioEngine::Impl::get_graph() {
    graph_capture_pending.store(true, std::memory_order_release);
    AtomicFlagReset capture_pending_reset(graph_capture_pending);
    param_poll_generation.fetch_add(1, std::memory_order_acq_rel);

    auto build_graph_json = [this]() -> std::string {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        auto root = make_object();
        auto* root_object = root.getDynamicObject();
        root_object->setProperty("schema_version", 3);
        juce::Array<juce::var> nodes;
        juce::Array<juce::var> connections;
        std::size_t total_state_bytes = 0;

        if (active_graph) {
            engine_detail::deliver_queued_parameters(
                audio_callback,
                audio_callback_registered.load(std::memory_order_acquire),
                active_graph->nodes);
            for (std::size_t i = 0; i < active_graph->nodes.size(); ++i) {
                const auto& node = active_graph->nodes[i];
                auto node_value = make_object();
                auto* node_object = node_value.getDynamicObject();
                node_object->setProperty("id", node.id);
                node_object->setProperty("type", node.type);
                node_object->setProperty("path", node.path);
                node_object->setProperty("bypassed", node.bypassed);
                node_object->setProperty("muted", node.muted);
                node_object->setProperty("num_inputs", node.num_inputs);
                node_object->setProperty("num_outputs", node.num_outputs);
                node_object->setProperty("x", node.x);
                node_object->setProperty("y", node.y);

                if (node.kind == NodeKind::Input || node.kind == NodeKind::Output) {
                    auto binding = make_object();
                    auto* binding_object = binding.getDynamicObject();
                    binding_object->setProperty(
                        "mode", node.device_binding.mode == DeviceBindingMode::Mono
                                    ? "mono" : "stereo");
                    juce::Array<juce::var> channels;
                    for (const int channel : node.device_binding.channels) {
                        channels.add(channel);
                    }
                    binding_object->setProperty("channels", juce::var(std::move(channels)));
                    node_object->setProperty("device_binding", std::move(binding));
                } else if (node.kind == NodeKind::MidiInput) {
                    auto binding = make_object();
                    auto* binding_object = binding.getDynamicObject();
                    binding_object->setProperty(
                        "identifier",
                        juce::String::fromUTF8(node.midi_binding.identifier.data(),
                            static_cast<int>(node.midi_binding.identifier.size())));
                    binding_object->setProperty(
                        "name", juce::String::fromUTF8(node.midi_binding.name.data(),
                            static_cast<int>(node.midi_binding.name.size())));
                    binding_object->setProperty("protocol", "midi1");
                    node_object->setProperty("midi_binding", std::move(binding));
                }

                const auto& handle = active_graph->plugin_handles[i];
                if (handle && handle->instance) {
                    juce::MemoryBlock state;
                    handle->instance->getStateInformation(state);
                    if (state.getSize() > safety_limits::kPluginStateBytes ||
                        total_state_bytes > safety_limits::kGraphStateBytes - state.getSize()) {
                        throw std::runtime_error("captured plugin state exceeds native limits");
                    }
                    total_state_bytes += state.getSize();
                    // Direct UTF-8 base64 (no 16-bit intermediate String);
                    // byte-identical output to juce::Base64::toBase64.
                    node_object->setProperty(
                        "state",
                        juce::String(base64_encode_utf8(state.getData(),
                                                        state.getSize())));
                }
                nodes.add(std::move(node_value));
            }

            for (const auto& connection : active_graph->connections) {
                auto connection_value = make_object();
                auto* connection_object = connection_value.getDynamicObject();
                connection_object->setProperty(
                    "kind", connection.kind == ConnectionKind::Audio
                                ? "audio" : "midi");
                connection_object->setProperty("source", connection.source_node_id);
                connection_object->setProperty("target", connection.target_node_id);
                if (connection.kind == ConnectionKind::Audio) {
                    connection_object->setProperty(
                        "source_channel", connection.source_channel);
                    connection_object->setProperty(
                        "target_channel", connection.target_channel);
                } else if (connection.midi_channel_mask != 0xffffu) {
                    auto filter = make_object();
                    juce::Array<juce::var> channels;
                    for (int channel = 1; channel <= 16; ++channel) {
                        if ((connection.midi_channel_mask &
                             static_cast<std::uint16_t>(1u << (channel - 1))) != 0) {
                            channels.add(channel);
                        }
                    }
                    filter.getDynamicObject()->setProperty(
                        "channels", juce::var(std::move(channels)));
                    connection_object->setProperty("filter", std::move(filter));
                }
                connections.add(std::move(connection_value));
            }
        }

        root_object->setProperty("nodes", juce::var(std::move(nodes)));
        root_object->setProperty("connections", juce::var(std::move(connections)));
        root_object->setProperty("latency_samples",
                                 active_graph ? active_graph->total_latency_samples : 0);
        auto serialized = json_to_string(root);
        if (serialized.size() > safety_limits::kEventPayloadBytes) {
            throw std::runtime_error("captured graph exceeds 16 MiB event limit");
        }
        return serialized;
    };

    std::string graph_json_out;
    std::string capture_error;
    auto* message_manager = juce::MessageManager::getInstanceWithoutCreating();
    if (message_manager == nullptr) {
        capture_error = "MessageManager is unavailable";
    } else if (message_manager->isThisTheMessageThread()) {
        try {
            graph_json_out = build_graph_json();
        } catch (const std::exception& error) {
            capture_error = error.what();
        }
    } else {
        auto result = std::make_shared<std::string>();
        auto error = std::make_shared<std::string>();
        auto done = std::make_shared<juce::WaitableEvent>();
        auto completed = std::make_shared<std::atomic<bool>>(false);
        const bool posted = safe_call_async_blocking(message_manager,
            [alive = this->alive, build_graph_json, result, error] {
                if (!alive->load(std::memory_order_acquire)) return;
                try {
                    *result = build_graph_json();
                } catch (const std::exception& exception) {
                    *error = exception.what();
                } catch (...) {
                    *error = "unknown graph capture error";
                }
            }, done, completed);

        const bool signaled = posted && done->wait(3000);
        if (!posted) {
            capture_error = "failed to post graph capture to the message thread";
        } else if (!signaled && !completed->load(std::memory_order_acquire)) {
            capture_error = "graph capture timed out";
        } else {
            // The shared_ptr's pointee is dead after the move; the capture
            // result buffer's 16 MiB capacity is reclaimed immediately.
            graph_json_out = std::move(*result);
            capture_error = *error;
        }
    }

    // Capture is finished before any event-queue allocation can fail.  Never
    // leave recurring maintenance disabled because notification delivery ran
    // out of memory.
    capture_pending_reset.reset();

    if (!capture_error.empty()) {
        dbg_log("get_graph failed: " + capture_error);
        push_event(Event{EVENT_ERROR, 1, "get_graph failed: " + capture_error});
        graph_json_out = "{}";
    }
    push_event(Event{EVENT_GRAPH_STATE, capture_error.empty() ? 0 : 1,
                     std::move(graph_json_out)});
}

void AudioEngine::Impl::publish_midi_catalog_and_states() {
    push_event(Event{EVENT_MIDI_INPUT_CATALOG, 0,
                     midi_registry.catalog_json()});
    push_event(Event{EVENT_MIDI_SOURCE_STATE, 0,
                     midi_registry.source_states_json()});
}

void AudioEngine::Impl::publish_midi_activity() {
    if (!midi_registry.has_required_sources()) return;
    push_event(Event{EVENT_MIDI_ACTIVITY, 0, midi_registry.activity_json()});
}

void AudioEngine::Impl::midi_panic(const std::string& payload) {
    auto parsed = juce::JSON::parse(juce::String::fromUTF8(
        payload.data(), static_cast<int>(payload.size())));
    auto* target = parsed.getDynamicObject();
    if (target == nullptr) {
        throw std::runtime_error("midi_panic target must be an object");
    }
    const auto nested = target->getProperty("target");
    if (nested.isObject()) target = nested.getDynamicObject();
    const auto kind_value = target->getProperty("kind");
    if (!kind_value.isString()) {
        throw std::runtime_error("midi_panic target.kind is required");
    }
    const auto kind = kind_value.toString();
    const auto node_id = target->getProperty("node_id").toString().toStdString();
    const auto identifier =
        target->getProperty("identifier").toString().toStdString();
    if (kind != "all" && kind != "plugin" && kind != "source") {
        throw std::runtime_error("midi_panic target.kind is invalid");
    }

    bool matched = kind == "all";
    std::lock_guard<std::mutex> lock(plugin_mutex);
    if (active_graph) {
        if (kind == "all" || kind == "source") {
            for (auto& node : active_graph->nodes) {
                if (node.kind != NodeKind::MidiInput || !node.midi_source) continue;
                if (kind == "all" ||
                    node.midi_binding.identifier == identifier ||
                    node.id.toStdString() == node_id) {
                    node.midi_source->request_panic();
                    matched = true;
                }
            }
        }
        if (kind == "plugin") {
            for (std::size_t index = 0; index < active_graph->nodes.size(); ++index) {
                auto& node = active_graph->nodes[index];
                if (node.kind != NodeKind::Plugin) continue;
                if (node.id.toStdString() == node_id) {
                    if (((node.bypassed && !node.delayed_voice()) || node.muted ||
                         node.failed.load(std::memory_order_acquire)) &&
                        node.plugin != nullptr) {
                        node.plugin->reset();
                    } else {
                        node.midi_panic_required.store(
                            true, std::memory_order_release);
                    }
                    matched = true;
                }
            }
        }
    }
    if (!matched) {
        throw std::runtime_error("midi_panic target was not found");
    }
    push_event(Event{EVENT_ACK, 0, "MIDI panic scheduled"});
}

void AudioEngine::Impl::re_evaluate_latency() {
    if (!latency_dirty.exchange(false, std::memory_order_acq_rel)) {
        return;
    }

    try {
        std::optional<Event> event;
        std::unordered_map<std::string, int> per_plugin;
        int total = 0;
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (!active_graph) {
                return;
            }

            per_plugin.reserve(active_graph->nodes.size());
            std::vector<int> path_latency(active_graph->nodes.size(), 0);
            for (std::size_t i = 0; i < active_graph->nodes.size(); ++i) {
                int incoming = 0;
                for (const auto& route : active_graph->incoming_routes[i]) {
                    incoming = std::max(incoming, path_latency[route.source_node]);
                }
                const int own_latency = active_graph->plugin_handles[i]
                    ? std::max(0, active_graph->plugin_handles[i]->latency_samples.load(
                                      std::memory_order_acquire))
                    : 0;
                if (active_graph->nodes[i].kind == NodeKind::Plugin) {
                    per_plugin.emplace(active_graph->nodes[i].id.toStdString(),
                                       own_latency);
                }
                path_latency[i] = saturated_latency_sum(incoming, own_latency);
                if (active_graph->nodes[i].kind == NodeKind::Output) {
                    total = std::max(total, path_latency[i]);
                }
            }
            active_graph->total_latency_samples = total;

            if (total != last_total_latency_samples ||
                per_plugin != last_plugin_latency_samples) {
                const double sample_rate = audio_callback.sample_rate() > 0.0
                    ? audio_callback.sample_rate()
                    : 48000.0;
                event = Event{EVENT_LATENCY_CHANGED, total,
                              latency_json(*active_graph, sample_rate)};
            }
        }

        if (event) {
            if (push_event(std::move(*event))) {
                // Suppress repeats only after the event has actually entered
                // the bounded queue.  A rejected event must be retried.
                last_total_latency_samples = total;
                last_plugin_latency_samples = std::move(per_plugin);
                last_latency_samples = total;
            } else {
                latency_dirty.store(true, std::memory_order_release);
            }
        }
    } catch (const std::exception& error) {
        latency_dirty.store(true, std::memory_order_release);
        dbg_log("latency re-evaluation deferred after failure: " +
                std::string(error.what()));
    } catch (...) {
        latency_dirty.store(true, std::memory_order_release);
        dbg_log("latency re-evaluation deferred after unknown failure");
    }
}

}  // namespace patchtray
