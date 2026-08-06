#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "JsonUtils.h"
#include "MessageThreadHelpers.h"

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <limits>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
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
using engine_detail::safe_call_async_blocking;

namespace {

struct ValidatedNode {
    NodeState node;
    bool has_state{};
    juce::MemoryBlock decoded_state;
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

NodeKind parse_node_kind(const juce::String& type) {
    if (type == "input") return NodeKind::Input;
    if (type == "plugin") return NodeKind::Plugin;
    if (type == "output") return NodeKind::Output;
    throw std::runtime_error("unsupported node type: " + type.toStdString());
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

}  // namespace

PluginHandle AudioEngine::Impl::create_plugin_instance(const juce::String& path,
                                                        int num_inputs,
                                                        int num_outputs,
                                                        double sample_rate,
                                                        int block_size,
                                                        juce::String& error) {
    std::lock_guard<std::mutex> factory_lock(plugin_factory_mutex);
    juce::OwnedArray<juce::PluginDescription> descriptions;
    for (auto* format : plugin_format_manager.getFormats()) {
        if (format != nullptr) {
            format->findAllTypesForFile(descriptions, path);
        }
    }
    if (descriptions.isEmpty()) {
        error = "No VST3 plugin found at path";
        return {};
    }

    // Establish the no-throw cleanup owner before any operation that can
    // prepare or activate the processor.  If configuration throws, the
    // HostedPlugin destructor still performs the single suspend/release path.
    auto hosted = std::make_shared<HostedPlugin>();
    hosted->path = path;
    hosted->num_inputs = num_inputs;
    hosted->num_outputs = num_outputs;
    dbg_logf("create_plugin_instance: thread=%s path=%s", dbg_thread_tag(),
             path.toStdString().c_str());
    hosted->instance = plugin_format_manager.createPluginInstance(
        *descriptions[0], sample_rate, block_size, error);
    if (!hosted->instance) {
        return {};
    }

    hosted->instance->setPlayConfigDetails(
        std::max(1, num_inputs), std::max(1, num_outputs), sample_rate, block_size);
    hosted->instance->prepareToPlay(sample_rate, block_size);
    hosted->prepared_sample_rate.store(sample_rate, std::memory_order_release);
    hosted->prepared_block_size.store(block_size, std::memory_order_release);
    hosted->instance->suspendProcessing(false);
    return hosted;
}

void AudioEngine::Impl::set_graph(const std::string& graph_json,
                                  std::uint32_t max_plugin_nodes) {
    last_graph_apply_succeeded = false;
    bool graph_published = false;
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

        std::vector<ValidatedNode> validated_nodes;
        validated_nodes.reserve(static_cast<std::size_t>(nodes_array->size()));
        std::unordered_map<std::string, std::size_t> validated_index;
        validated_index.reserve(static_cast<std::size_t>(nodes_array->size()));
        std::size_t total_state_bytes = 0;
        std::size_t plugin_node_count = 0;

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

            // Preserve the long-standing structural validation order: an
            // unnamed node is invalid before any type-specific binding fields
            // are interpreted.
            if (node.id.isEmpty()) {
                throw std::runtime_error("node id must not be empty");
            }

            const int default_inputs = node.kind == NodeKind::Input ? 0 : 2;
            const int default_outputs = node.kind == NodeKind::Output ? 0 : 2;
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
                // Preserve compatibility with existing presets: an empty state
                // string means no explicit state and therefore permits reuse.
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
            }

            validated_index.emplace(key, validated_nodes.size());
            validated_nodes.push_back(std::move(validated));
        }

        std::unordered_map<int, std::string> output_owners;
        std::size_t input_nodes = 0;
        std::size_t output_nodes = 0;
        for (const auto& validated : validated_nodes) {
            const auto& node = validated.node;
            if (node.kind == NodeKind::Input) {
                ++input_nodes; // duplicate input bindings are explicitly allowed (V10)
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

        for (const auto& connection_value : *connections_array) {
            if (!connection_value.isObject()) {
                throw std::runtime_error("every graph connection must be an object");
            }
            Connection connection;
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
            connection.source_channel = int_property(connection_value, "source_channel", 0);
            connection.target_channel = int_property(connection_value, "target_channel", 0);

            const auto source_it = validated_index.find(connection.source_node_id_str);
            const auto target_it = validated_index.find(connection.target_node_id_str);
            if (source_it == validated_index.end() || target_it == validated_index.end()) {
                throw std::runtime_error("connection references an unknown node");
            }
            const auto& source = validated_nodes[source_it->second].node;
            const auto& target = validated_nodes[target_it->second].node;
            if (source.kind == NodeKind::Output) {
                throw std::runtime_error("connections cannot originate from an output node");
            }
            if (target.kind == NodeKind::Input) {
                throw std::runtime_error("connections cannot target an input node");
            }
            if (connection.source_channel < 0 ||
                connection.source_channel >= source.num_outputs) {
                throw std::runtime_error("connection source channel is out of range");
            }
            if (connection.target_channel < 0 ||
                connection.target_channel >= target.num_inputs) {
                throw std::runtime_error("connection target channel is out of range");
            }

            const auto connection_key = connection.source_node_id_str + "\n" +
                std::to_string(connection.source_channel) + "\n" +
                connection.target_node_id_str + "\n" +
                std::to_string(connection.target_channel);
            if (!connection_keys.insert(connection_key).second) {
                throw std::runtime_error(
                    "This channel connection already exists and would duplicate the signal. (V24)");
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
        candidate->node_index.reserve(validated_nodes.size());
        candidate->connections = validated_connections;
        candidate->device_layout_generation = current_device_layout.generation;

        std::unordered_map<std::string, PluginCacheEntry> candidate_cache;
        candidate_cache.reserve(validated_nodes.size());

        for (const auto source_index : topological_order) {
            const auto& validated = validated_nodes[source_index];
            auto node = validated.node;
            PluginHandle handle;
            bool reset_after_bypass = false;
            if (node.kind == NodeKind::Plugin) {
                const auto key = node.id.toStdString();
                if (!validated.has_state ||
                    preserve_existing_plugin_instances_for_apply) {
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
                                active_graph->nodes[old_node->second].bypassed;
                        }
                    }
                }

                if (!handle) {
                    juce::String error;
                    handle = create_plugin_instance(node.path, node.num_inputs, node.num_outputs,
                                                    sample_rate, callback_block_size, error);
                    if (!handle) {
                        throw std::runtime_error(
                            "plugin node failed: " + key + " - " + error.toStdString());
                    }
                    if (validated.has_state) {
                        restore_unpublished_plugin_state(
                            handle, validated.decoded_state);
                    }
                }

                // Hard bypass deliberately does not advance a plug-in's tail.
                // Re-entering processBlock with stale delay/reverb memory can
                // produce a persistent discontinuity in some VST3s. The old
                // graph still bypasses this instance, so reset it before the
                // enabled replacement snapshot is published.
                if (reset_after_bypass) {
                    dbg_logf("set_graph: resetting re-enabled plugin path=%s",
                             handle->path.toStdString().c_str());
                    handle->instance->reset();
                }

                node.plugin = handle->instance.get();
                candidate_cache.emplace(key, PluginCacheEntry{handle});
            }

            // The live snapshot exports state directly from the processor; it
            // does not retain a second encoded copy of the request payload.
            node.state = {};

            candidate->node_index.emplace(node.id.toStdString(), candidate->nodes.size());
            int output_channels = std::max(1, node.num_outputs);
            if (node.kind == NodeKind::Output) {
                output_channels = std::max(1, node.num_inputs);
            }
            if (node.kind == NodeKind::Plugin && node.plugin != nullptr) {
                output_channels = std::max({output_channels, node.num_inputs,
                    node.plugin->getTotalNumInputChannels(),
                    node.plugin->getTotalNumOutputChannels(), 1});
            }
            candidate->input_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(
                std::max(1, node.num_inputs), graph_buffer_capacity));
            candidate->output_buffers.push_back(std::make_unique<juce::AudioBuffer<float>>(
                output_channels, graph_buffer_capacity));
            candidate->plugin_handles.push_back(std::move(handle));
            candidate->nodes.push_back(std::move(node));
        }

        candidate->incoming_routes.resize(candidate->nodes.size());
        candidate->compiled_input_slots.resize(candidate->nodes.size());
        for (const auto& connection : candidate->connections) {
            const auto source = candidate->node_index.at(connection.source_node_id_str);
            const auto target = candidate->node_index.at(connection.target_node_id_str);
            const CompiledRoute route{source, connection.source_channel,
                                      connection.target_channel};
            candidate->incoming_routes[target].push_back(route);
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
        {
            std::lock_guard<std::mutex> lock(plugin_mutex);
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

        std::unique_ptr<GraphSnapshot> immediately_safe_graph;
        {
            // Lock order is callback-registration -> plugin ownership (the
            // same order used by standalone publication).  A false callback
            // flag is proof of quiescence only while an asynchronous device
            // open is excluded from registering a callback.
            std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
            std::lock_guard<std::mutex> lock(plugin_mutex);
            const bool active_now =
                audio_callback_registered.load(std::memory_order_acquire);
            if (active_graph) {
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
            active_graph = std::move(candidate);
            plugin_cache.swap(candidate_cache);
            dbg_logf("set_graph: thread=%s old_cache_entries_dropping=%zu",
                     dbg_thread_tag(), candidate_cache.size());
            audio_callback.set_graph_snapshot(active_graph.get());
            ++next_graph_generation;
            graph_published = true;
            // Provenance for correlating a publish with a later audio phase:
            // one line per publication carrying the graph's shape and the
            // session_ready state at the moment it went live.
            dbg_logf("graph published: generation=%llu nodes=%zu connections=%zu "
                     "session_ready=%d",
                     static_cast<unsigned long long>(generation),
                     active_graph->nodes.size(), active_graph->connections.size(),
                     audio_callback.session_ready() ? 1 : 0);
            last_graph_apply_succeeded = true;
        }

        // Recheck on the maintenance thread after publication.  A reusable
        // handle's cached latency may have changed while the candidate was
        // being built; the comparison below suppresses an unchanged event.
        latency_dirty.store(true, std::memory_order_release);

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
        push_event(Event{EVENT_ACK, 0, "graph snapshot applied"});
    } catch (const std::exception& error) {
        try {
            push_event(Event{EVENT_ERROR, 1,
                std::string(graph_published ? "SetGraph notification failed: "
                                            : "SetGraph rejected: ") + error.what()});
        } catch (...) {
        }
    } catch (...) {
        try {
            push_event(Event{EVENT_ERROR, 1, graph_published
                ? "SetGraph notification failed: unknown error"
                : "SetGraph rejected: unknown error"});
        } catch (...) {
        }
    }
}

void AudioEngine::Impl::get_graph() {
    graph_capture_pending.store(true, std::memory_order_release);
    AtomicFlagReset capture_pending_reset(graph_capture_pending);
    param_poll_generation.fetch_add(1, std::memory_order_acq_rel);

    auto build_graph_json = [this]() -> std::string {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        auto root = make_object();
        auto* root_object = root.getDynamicObject();
        juce::Array<juce::var> nodes;
        juce::Array<juce::var> connections;
        std::size_t total_state_bytes = 0;

        if (active_graph) {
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
                connection_object->setProperty("source", connection.source_node_id);
                connection_object->setProperty("source_channel", connection.source_channel);
                connection_object->setProperty("target", connection.target_node_id);
                connection_object->setProperty("target_channel", connection.target_channel);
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
