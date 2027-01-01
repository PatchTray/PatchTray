#include "MidiControlEngine.h"

#include "AudioEngine.h"

#include <juce_core/juce_core.h>

#include <algorithm>
#include <cmath>
#include <limits>
#include <optional>
#include <unordered_set>
#include <utility>

namespace patchtray {
namespace {

juce::String jstr(const std::string& value) {
    return juce::String::fromUTF8(value.data(), static_cast<int>(value.size()));
}

juce::var make_object() {
    return juce::var(new juce::DynamicObject());
}

bool numeric(const juce::var& value) noexcept {
    return value.isInt() || value.isInt64() || value.isDouble();
}

bool bounded_string(const juce::var& value, std::string& output,
                    std::size_t maximum_bytes, bool allow_empty = false) {
    if (!value.isString()) return false;
    output = value.toString().toStdString();
    return (allow_empty || !output.empty()) && output.size() <= maximum_bytes;
}

std::optional<MidiControlMessageKind> parse_message_kind(
    const juce::var& value) {
    if (!value.isString()) return std::nullopt;
    const auto text = value.toString();
    if (text == "cc") return MidiControlMessageKind::Cc;
    if (text == "note") return MidiControlMessageKind::Note;
    if (text == "pitch_bend") return MidiControlMessageKind::PitchBend;
    if (text == "channel_pressure") {
        return MidiControlMessageKind::ChannelPressure;
    }
    if (text == "program_change") return MidiControlMessageKind::ProgramChange;
    return std::nullopt;
}

const char* message_kind_name(MidiControlMessageKind kind) noexcept {
    switch (kind) {
        case MidiControlMessageKind::Cc: return "cc";
        case MidiControlMessageKind::Note: return "note";
        case MidiControlMessageKind::PitchBend: return "pitch_bend";
        case MidiControlMessageKind::ChannelPressure:
            return "channel_pressure";
        case MidiControlMessageKind::ProgramChange: return "program_change";
    }
    return "cc";
}

bool same_target(const CompiledMidiControlBinding& lhs,
                 const CompiledMidiControlBinding& rhs) noexcept {
    if (lhs.target_type != rhs.target_type || lhs.node_id != rhs.node_id) {
        return false;
    }
    return lhs.target_type == MidiControlTargetType::NodeParam
               ? lhs.param_id == rhs.param_id
               : lhs.action == rhs.action;
}

bool overlapping_source(const CompiledMidiControlBinding& lhs,
                        const CompiledMidiControlBinding& rhs) noexcept {
    return lhs.device_identifier == rhs.device_identifier &&
           lhs.message_kind == rhs.message_kind &&
           lhs.message_number == rhs.message_number &&
           (lhs.channel == 0 || rhs.channel == 0 || lhs.channel == rhs.channel);
}

struct DecodedMessage {
    MidiControlMessageKind kind{MidiControlMessageKind::Cc};
    std::int16_t number{-1};
    std::uint8_t channel{1};
    int value{};
    bool press{};
    bool release{};
};

std::optional<DecodedMessage> decode_message(const MidiPacket& packet) noexcept {
    if (packet.size < 2) return std::nullopt;
    const auto status = packet.data[0];
    if ((status & 0x80u) == 0 || status >= 0xf0u) return std::nullopt;
    DecodedMessage decoded;
    decoded.channel = static_cast<std::uint8_t>((status & 0x0fu) + 1u);
    switch (status & 0xf0u) {
        case 0x80u:
            if (packet.size < 3) return std::nullopt;
            decoded.kind = MidiControlMessageKind::Note;
            decoded.number = packet.data[1];
            decoded.value = packet.data[2];
            decoded.release = true;
            return decoded;
        case 0x90u:
            if (packet.size < 3) return std::nullopt;
            decoded.kind = MidiControlMessageKind::Note;
            decoded.number = packet.data[1];
            decoded.value = packet.data[2];
            decoded.press = decoded.value > 0;
            decoded.release = decoded.value == 0;
            return decoded;
        case 0xb0u:
            if (packet.size < 3) return std::nullopt;
            decoded.kind = MidiControlMessageKind::Cc;
            decoded.number = packet.data[1];
            decoded.value = packet.data[2];
            return decoded;
        case 0xc0u:
            decoded.kind = MidiControlMessageKind::ProgramChange;
            decoded.number = packet.data[1];
            decoded.value = packet.data[1];
            decoded.press = true;
            return decoded;
        case 0xd0u:
            decoded.kind = MidiControlMessageKind::ChannelPressure;
            decoded.value = packet.data[1];
            return decoded;
        case 0xe0u:
            if (packet.size < 3) return std::nullopt;
            decoded.kind = MidiControlMessageKind::PitchBend;
            decoded.value = static_cast<int>(packet.data[1]) |
                            (static_cast<int>(packet.data[2]) << 7);
            decoded.value -= 8192;
            return decoded;
        default:
            return std::nullopt;
    }
}

double normalized_absolute(const DecodedMessage& message) noexcept {
    if (message.kind == MidiControlMessageKind::PitchBend) {
        return std::clamp((static_cast<double>(message.value) + 8192.0) /
                              16383.0,
                          0.0, 1.0);
    }
    return std::clamp(static_cast<double>(message.value) / 127.0, 0.0, 1.0);
}

int relative_delta(MidiControlMode mode, int value) noexcept {
    value &= 0x7f;
    if (mode == MidiControlMode::RelativeTwosComplement) {
        return value <= 0x3f ? value : value - 128;
    }
    return value - 0x40;
}

bool parse_token(const std::string& payload, std::uint64_t& token) {
    const auto parsed = juce::JSON::parse(jstr(payload));
    const auto* object = parsed.getDynamicObject();
    if (object == nullptr) return false;
    const auto value = object->getProperty("token");
    if (!(value.isInt() || value.isInt64())) return false;
    const auto signed_value = static_cast<juce::int64>(value);
    if (signed_value <= 0) return false;
    token = static_cast<std::uint64_t>(signed_value);
    return true;
}

}  // namespace

MidiControlEngine::MidiControlEngine() {
    table_.store(std::make_shared<const BindingTable>(),
                 std::memory_order_release);
}

void MidiControlEngine::apply_bindings(const std::string& payload,
                                       MidiDeviceRegistry& registry,
                                       MidiControlSink& sink) {
    const auto parsed = juce::JSON::parse(jstr(payload));
    const auto* root = parsed.getDynamicObject();
    const auto bindings_value = root == nullptr
                                    ? juce::var()
                                    : root->getProperty("bindings");
    const auto* bindings = bindings_value.getArray();
    if (bindings == nullptr) {
        auto event = make_object();
        event.getDynamicObject()->setProperty("error_code",
                                              "BIND_INVALID_ROOT");
        sink.emit_midi_control_event(EVENT_MIDI_CONTROL_STATE,
                                     juce::JSON::toString(event, true)
                                         .toStdString());
        return;
    }
    if (static_cast<std::size_t>(bindings->size()) >
        safety_limits::kMidiControlBindings) {
        auto event = make_object();
        event.getDynamicObject()->setProperty("error_code",
                                              "BIND_LIMIT_REACHED");
        sink.emit_midi_control_event(EVENT_MIDI_CONTROL_STATE,
                                     juce::JSON::toString(event, true)
                                         .toStdString());
        return;
    }

    auto next = std::make_shared<BindingTable>();
    next->bindings.reserve(static_cast<std::size_t>(bindings->size()));
    next->rejected.reserve(static_cast<std::size_t>(bindings->size()));
    std::unordered_set<std::string> ids;

    for (const auto& value : *bindings) {
        CompiledMidiControlBinding binding;
        std::string error = "BIND_INVALID_RECORD";
        const auto* object = value.getDynamicObject();
        bool valid = object != nullptr;
        if (valid) {
            valid = bounded_string(object->getProperty("id"), binding.id, 64);
        }
        if (valid && !ids.insert(binding.id).second) valid = false;
        const auto enabled = valid ? object->getProperty("enabled") : juce::var();
        if (valid && !enabled.isVoid()) {
            if (!enabled.isBool()) {
                valid = false;
            } else {
                binding.enabled = static_cast<bool>(enabled);
            }
        }

        const auto* source = valid
                                 ? object->getProperty("source")
                                       .getDynamicObject()
                                 : nullptr;
        if (valid && source == nullptr) valid = false;
        if (valid) {
            valid = bounded_string(source->getProperty("device_identifier"),
                                   binding.device_identifier,
                                   safety_limits::kMidiIdentifierBytes);
        }
        if (valid) {
            const auto protocol = source->getProperty("protocol");
            valid = protocol.isString() && protocol.toString() == "midi1";
        }
        if (valid && !source->getProperty("device_name").isVoid()) {
            valid = bounded_string(source->getProperty("device_name"),
                                   binding.device_name,
                                   safety_limits::kMidiNameBytes, true);
        }

        const auto* match = valid
                                ? object->getProperty("match")
                                      .getDynamicObject()
                                : nullptr;
        if (valid && match == nullptr) valid = false;
        if (valid) {
            const auto channel = match->getProperty("channel");
            if (channel.isVoid()) {
                binding.channel = 0;
            } else if (channel.isInt() || channel.isInt64()) {
                const auto number = static_cast<int>(channel);
                if (number < 1 || number > 16) {
                    valid = false;
                    error = "BIND_BAD_RANGE";
                } else {
                    binding.channel = static_cast<std::uint8_t>(number);
                }
            } else {
                valid = false;
            }
        }
        const auto* message = valid
                                  ? match->getProperty("message")
                                        .getDynamicObject()
                                  : nullptr;
        if (valid && message == nullptr) valid = false;
        if (valid) {
            const auto kind = parse_message_kind(message->getProperty("kind"));
            if (!kind) {
                valid = false;
            } else {
                binding.message_kind = *kind;
                const bool requires_number =
                    *kind == MidiControlMessageKind::Cc ||
                    *kind == MidiControlMessageKind::Note ||
                    *kind == MidiControlMessageKind::ProgramChange;
                const auto number = message->getProperty("number");
                if (requires_number) {
                    if (!(number.isInt() || number.isInt64()) ||
                        static_cast<int>(number) < 0 ||
                        static_cast<int>(number) > 127) {
                        valid = false;
                        error = "BIND_BAD_RANGE";
                    } else {
                        binding.message_number =
                            static_cast<std::int16_t>(static_cast<int>(number));
                    }
                } else if (!number.isVoid()) {
                    valid = false;
                }
            }
        }

        const auto* target = valid
                                 ? object->getProperty("target")
                                       .getDynamicObject()
                                 : nullptr;
        if (valid && target == nullptr) valid = false;
        if (valid) {
            const auto target_type = target->getProperty("type");
            valid = target_type.isString() &&
                    bounded_string(target->getProperty("node_id"),
                                   binding.node_id,
                                   safety_limits::kNodeIdBytes);
            if (valid && target_type.toString() == "node_param") {
                binding.target_type = MidiControlTargetType::NodeParam;
                const auto param = target->getProperty("param_id");
                if (!(param.isInt() || param.isInt64()) ||
                    static_cast<juce::int64>(param) < 0 ||
                    static_cast<std::uint64_t>(
                        static_cast<juce::int64>(param)) >
                        std::numeric_limits<std::uint32_t>::max()) {
                    valid = false;
                } else {
                    binding.param_id = static_cast<std::uint32_t>(
                        static_cast<juce::int64>(param));
                }
            } else if (valid && target_type.toString() == "node_action") {
                binding.target_type = MidiControlTargetType::NodeAction;
                const auto action = target->getProperty("action");
                if (!action.isString() ||
                    (action.toString() != "bypass" &&
                     action.toString() != "mute")) {
                    valid = false;
                    error = "BIND_ACTION_UNSUPPORTED";
                } else {
                    binding.action = action.toString() == "bypass"
                                         ? MidiRuntimeAction::Bypass
                                         : MidiRuntimeAction::Mute;
                }
            } else {
                valid = false;
            }
        }

        const auto* transform = valid
                                    ? object->getProperty("transform")
                                          .getDynamicObject()
                                    : nullptr;
        if (valid && transform == nullptr) valid = false;
        if (valid) {
            const auto behavior = transform->getProperty("behavior");
            binding.continuous = behavior.isVoid();
            if (!behavior.isVoid()) {
                if (!behavior.isString()) {
                    valid = false;
                } else if (behavior.toString() == "toggle") {
                    binding.behavior = MidiControlBehavior::Toggle;
                } else if (behavior.toString() == "momentary") {
                    binding.behavior = MidiControlBehavior::Momentary;
                } else if (behavior.toString() == "on_only") {
                    binding.behavior = MidiControlBehavior::OnOnly;
                } else if (behavior.toString() == "off_only") {
                    binding.behavior = MidiControlBehavior::OffOnly;
                } else {
                    valid = false;
                }
                for (const auto* key : {"mode", "pickup", "invert", "min",
                                        "max", "sensitivity"}) {
                    if (!transform->getProperty(key).isVoid()) valid = false;
                }
            } else {
                const auto mode = transform->getProperty("mode");
                if (!mode.isString() || mode.toString() == "absolute") {
                    binding.mode = MidiControlMode::Absolute;
                } else if (mode.toString() == "relative_twos_complement") {
                    binding.mode = MidiControlMode::RelativeTwosComplement;
                } else if (mode.toString() == "relative_binary_offset") {
                    binding.mode = MidiControlMode::RelativeBinaryOffset;
                } else {
                    valid = false;
                }
                const auto pickup = transform->getProperty("pickup");
                const auto invert = transform->getProperty("invert");
                if (!pickup.isVoid()) {
                    if (!pickup.isBool()) valid = false;
                    else binding.pickup = static_cast<bool>(pickup);
                }
                if (!invert.isVoid()) {
                    if (!invert.isBool()) valid = false;
                    else binding.invert = static_cast<bool>(invert);
                }
                for (const auto* key : {"min", "max", "sensitivity"}) {
                    if (!numeric(transform->getProperty(key))) valid = false;
                }
                if (valid) {
                    binding.minimum = static_cast<double>(
                        transform->getProperty("min"));
                    binding.maximum = static_cast<double>(
                        transform->getProperty("max"));
                    binding.sensitivity = static_cast<double>(
                        transform->getProperty("sensitivity"));
                    if (!std::isfinite(binding.minimum) ||
                        !std::isfinite(binding.maximum) ||
                        !std::isfinite(binding.sensitivity) ||
                        binding.minimum < 0.0 ||
                        binding.minimum >= binding.maximum ||
                        binding.maximum > 1.0 ||
                        binding.sensitivity < 0.01 ||
                        binding.sensitivity > 4.0) {
                        valid = false;
                        error = "BIND_BAD_RANGE";
                    }
                }
            }
        }

        if (valid) {
            const bool continuous_source =
                binding.message_kind == MidiControlMessageKind::Cc ||
                binding.message_kind == MidiControlMessageKind::PitchBend ||
                binding.message_kind == MidiControlMessageKind::ChannelPressure;
            const bool discrete_source =
                binding.message_kind == MidiControlMessageKind::Cc ||
                binding.message_kind == MidiControlMessageKind::Note ||
                binding.message_kind == MidiControlMessageKind::ProgramChange;
            if ((binding.continuous && !continuous_source) ||
                (!binding.continuous && !discrete_source) ||
                (binding.target_type == MidiControlTargetType::NodeAction &&
                 binding.continuous) ||
                (binding.mode != MidiControlMode::Absolute &&
                 binding.message_kind != MidiControlMessageKind::Cc) ||
                (binding.behavior == MidiControlBehavior::Momentary &&
                 binding.message_kind == MidiControlMessageKind::ProgramChange)) {
                valid = false;
                error = "BIND_SOURCE_MISMATCH";
            }
        }
        if (valid) {
            for (const auto& existing : next->bindings) {
                if (overlapping_source(existing, binding)) {
                    error = "BIND_DUPLICATE_SOURCE";
                    valid = false;
                    break;
                }
                if (same_target(existing, binding)) {
                    error = "BIND_DUPLICATE_TARGET";
                    valid = false;
                    break;
                }
            }
        }

        if (valid) {
            next->bindings.push_back(std::move(binding));
        } else {
            next->rejected.emplace_back(std::move(binding.id),
                                        std::move(error));
        }
    }

    // Intern source identity once per distinct device. The 32-source union is
    // much smaller than the 128-binding table and identifiers may be 1 KiB;
    // retaining four duplicate strings per controller would consume most of
    // the feature's 1 MiB budget.
    next->sources.reserve(std::min<std::size_t>(
        next->bindings.size(), safety_limits::kMidiControlSources));
    for (auto& binding : next->bindings) {
        auto source = std::find_if(
            next->sources.begin(), next->sources.end(),
            [&binding](const auto& value) {
                return value.identifier == binding.device_identifier;
            });
        if (source == next->sources.end()) {
            next->sources.push_back({binding.device_identifier,
                                     binding.device_name, {}});
            source = std::prev(next->sources.end());
        }
        binding.source_index = static_cast<std::uint8_t>(
            std::distance(next->sources.begin(), source));
        std::string{}.swap(binding.device_identifier);
        std::string{}.swap(binding.device_name);
    }

    auto immutable = std::const_pointer_cast<const BindingTable>(next);
    // An application sends a document's bindings once its graph is live.
    bindings_retired_.store(false, std::memory_order_release);
    table_.store(immutable, std::memory_order_release);
    runtime_table_.reset();
    runtime_.fill({});
    edge_count_ = 0;

    const auto requests = binding_source_requests(*next);
    source_capacity_ok_ = registry.set_control_required_sources(requests);
    if (!source_capacity_ok_) registry.clear_control_required_sources();
    registry.discard_control_taps();
    last_auxiliary_drop_revision_ = registry.auxiliary_drop_revision();
    control_sources_ = registry.control_sources();
    emit_binding_state(sink, immutable,
                       source_capacity_ok_ ? nullptr : "BIND_LIMIT_REACHED");
}

std::vector<MidiSourceRequest> MidiControlEngine::binding_source_requests(
    const BindingTable& table) const {
    std::vector<MidiSourceRequest> requests;
    requests.reserve(table.sources.size());
    std::array<bool, safety_limits::kMidiControlBindings> seen{};
    for (const auto& binding : table.bindings) {
        if (!binding.enabled || binding.source_index >= table.sources.size() ||
            seen[binding.source_index]) {
            continue;
        }
        seen[binding.source_index] = true;
        requests.push_back(table.sources[binding.source_index]);
    }
    return requests;
}

void MidiControlEngine::emit_binding_state(
    MidiControlSink& sink, const std::shared_ptr<const BindingTable>& table,
    const char* source_error) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("binding_count",
                        static_cast<juce::int64>(table->bindings.size() +
                                                 table->rejected.size()));
    object->setProperty("active", !table->bindings.empty() &&
                                      source_error == nullptr);
    if (source_error != nullptr) {
        object->setProperty("error_code", source_error);
    }
    juce::Array<juce::var> statuses;
    for (const auto& binding : table->bindings) {
        auto item = make_object();
        auto* status = item.getDynamicObject();
        status->setProperty("id", jstr(binding.id));
        const auto target = sink.resolve_midi_control_target(binding);
        const bool compatible = target.available &&
                                target.continuous == binding.continuous;
        status->setProperty("active", binding.enabled && compatible &&
                                          source_error == nullptr);
        if (!target.available) {
            status->setProperty(
                "error_code",
                target.error_code.empty() ? "BIND_UNKNOWN_NODE"
                                          : jstr(target.error_code));
        } else if (!compatible) {
            status->setProperty("error_code", "BIND_SOURCE_MISMATCH");
        }
        statuses.add(std::move(item));
    }
    for (const auto& [id, error] : table->rejected) {
        auto item = make_object();
        auto* status = item.getDynamicObject();
        status->setProperty("id", jstr(id));
        status->setProperty("active", false);
        status->setProperty("error_code", jstr(error));
        statuses.add(std::move(item));
    }
    object->setProperty("bindings", statuses);
    sink.emit_midi_control_event(EVENT_MIDI_CONTROL_STATE,
                                 juce::JSON::toString(root, true).toStdString());
}

std::vector<MidiSourceRequest> MidiControlEngine::learn_source_requests(
    MidiDeviceRegistry& registry) const {
    const auto catalog = registry.catalog_inputs();
    std::vector<MidiSourceRequest> requests;
    if (learn_all_available_) {
        requests.reserve(catalog.size());
        for (const auto& source : catalog) {
            requests.push_back({source.identifier, source.name, {}});
        }
        return requests;
    }
    requests.reserve(selected_learn_identifiers_.size());
    for (const auto& identifier : selected_learn_identifiers_) {
        const auto found = std::find_if(
            catalog.begin(), catalog.end(), [&identifier](const auto& value) {
                return value.identifier == identifier;
            });
        requests.push_back({identifier,
                            found == catalog.end() ? std::string{}
                                                   : found->name,
                            {}});
    }
    return requests;
}

bool MidiControlEngine::install_learn_sources(MidiDeviceRegistry& registry,
                                              MidiControlSink& sink) {
    const auto requests = learn_source_requests(registry);
    if (!registry.set_learn_required_sources(requests)) {
        registry.clear_learn_required_sources();
        emit_session(sink, "error", "BIND_LIMIT_REACHED");
        learn_active_ = false;
        learn_confirming_ = false;
        return false;
    }
    registry.discard_control_taps();
    last_auxiliary_drop_revision_ = registry.auxiliary_drop_revision();
    control_sources_ = registry.control_sources();
    return true;
}

std::uint64_t MidiControlEngine::start_learn(
    const std::string& payload, MidiDeviceRegistry& registry,
    MidiControlSink& sink, Clock::time_point now) {
    if (learn_active_) {
        emit_session(sink, "cancelled");
        end_learn(registry);
    }
    learn_token_ = next_learn_token_++;
    if (learn_token_ == 0) learn_token_ = next_learn_token_++;
    learn_active_ = true;
    learn_confirming_ = false;
    candidate_ = {};
    learn_last_activity_ = now;
    learn_all_available_ = true;
    selected_learn_identifiers_.clear();

    const auto parsed = juce::JSON::parse(jstr(payload));
    const auto* object = parsed.getDynamicObject();
    if (object == nullptr) {
        emit_session(sink, "error", "BIND_INVALID_RECORD");
        learn_active_ = false;
        return learn_token_;
    }
    const auto selected = object->getProperty("source_identifiers");
    if (!selected.isVoid()) {
        const auto* identifiers = selected.getArray();
        if (identifiers == nullptr || identifiers->isEmpty() ||
            static_cast<std::size_t>(identifiers->size()) >
                safety_limits::kMidiControlSources) {
            emit_session(sink, "error", "BIND_INVALID_RECORD");
            learn_active_ = false;
            return learn_token_;
        }
        learn_all_available_ = false;
        std::unordered_set<std::string> seen;
        for (const auto& identifier_value : *identifiers) {
            std::string identifier;
            if (!bounded_string(identifier_value, identifier,
                                safety_limits::kMidiIdentifierBytes) ||
                !seen.insert(identifier).second) {
                emit_session(sink, "error", "BIND_INVALID_RECORD");
                learn_active_ = false;
                return learn_token_;
            }
            selected_learn_identifiers_.push_back(std::move(identifier));
        }
    }
    if (install_learn_sources(registry, sink)) {
        emit_session(sink, "capturing_source");
    }
    return learn_token_;
}

void MidiControlEngine::emit_session(MidiControlSink& sink, const char* state,
                                     const char* error_code) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("token", static_cast<juce::int64>(learn_token_));
    object->setProperty("state", state);
    if (error_code != nullptr) object->setProperty("error_code", error_code);
    sink.emit_midi_control_event(EVENT_MIDI_LEARN_SESSION,
                                 juce::JSON::toString(root, true).toStdString());
}

void MidiControlEngine::emit_candidate(MidiControlSink& sink, bool settled) {
    if (!candidate_.valid) return;
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("token", static_cast<juce::int64>(learn_token_));
    object->setProperty("device_identifier", jstr(candidate_.device_identifier));
    object->setProperty("device_name", jstr(candidate_.device_name));
    object->setProperty("protocol", "midi1");
    object->setProperty("channel", static_cast<int>(candidate_.channel));
    auto message = make_object();
    message.getDynamicObject()->setProperty(
        "kind", message_kind_name(candidate_.kind));
    if (candidate_.number >= 0) {
        message.getDynamicObject()->setProperty("number",
                                                candidate_.number);
    }
    object->setProperty("message", message);
    object->setProperty("settled", settled);
    sink.emit_midi_control_event(EVENT_MIDI_LEARN_CANDIDATE,
                                 juce::JSON::toString(root, true).toStdString());
}

void MidiControlEngine::end_learn(MidiDeviceRegistry& registry) {
    registry.discard_control_taps();
    registry.clear_learn_required_sources();
    learn_active_ = false;
    learn_confirming_ = false;
    candidate_ = {};
    selected_learn_identifiers_.clear();
    last_auxiliary_drop_revision_ = registry.auxiliary_drop_revision();
    control_sources_ = registry.control_sources();
}

void MidiControlEngine::cancel_learn(const std::string& payload,
                                     MidiDeviceRegistry& registry,
                                     MidiControlSink& sink) {
    std::uint64_t token = 0;
    if (!parse_token(payload, token) || !learn_active_ || token != learn_token_) {
        return;
    }
    emit_session(sink, "cancelled");
    end_learn(registry);
}

void MidiControlEngine::retry_learn(const std::string& payload,
                                    MidiDeviceRegistry& registry,
                                    MidiControlSink& sink,
                                    Clock::time_point now) {
    std::uint64_t token = 0;
    if (!parse_token(payload, token) || !learn_active_ || token != learn_token_) {
        return;
    }
    learn_confirming_ = false;
    candidate_ = {};
    learn_last_activity_ = now;
    registry.discard_control_taps();
    emit_session(sink, "capturing_source");
}

void MidiControlEngine::refresh_sources(MidiDeviceRegistry& registry,
                                        MidiControlSink& sink) {
    const auto table = table_.load(std::memory_order_acquire);
    const bool previous_capacity = source_capacity_ok_;
    source_capacity_ok_ = registry.set_control_required_sources(
        binding_source_requests(*table));
    if (!source_capacity_ok_) registry.clear_control_required_sources();
    if (previous_capacity != source_capacity_ok_) {
        emit_binding_state(sink, table,
                           source_capacity_ok_ ? nullptr
                                               : "BIND_LIMIT_REACHED");
    }
    if (learn_active_ &&
        !registry.set_learn_required_sources(learn_source_requests(registry))) {
        emit_session(sink, "error", "BIND_LIMIT_REACHED");
        end_learn(registry);
    }
    last_auxiliary_drop_revision_ = registry.auxiliary_drop_revision();
    control_sources_ = registry.control_sources();
}

void MidiControlEngine::process(MidiDeviceRegistry& registry,
                                MidiControlSink& sink,
                                Clock::time_point now) {
    const auto table = table_.load(std::memory_order_acquire);
    if (runtime_table_ != table) {
        runtime_table_ = table;
        runtime_.fill({});
        edge_count_ = 0;
    }

    // Graph/page assignments and parameter catalogs publish independently of
    // the binding table. Revalidate once after either changes so an initially
    // unavailable target becomes active without reapplying its binding. The
    // reset also makes pickup acquire against the replacement target's value.
    if (targets_dirty_.exchange(false, std::memory_order_acq_rel)) {
        runtime_.fill({});
        edge_count_ = 0;
        // Retired bindings no longer have a target to report on.
        if (!bindings_retired()) {
            emit_binding_state(sink, table,
                               source_capacity_ok_ ? nullptr
                                                   : "BIND_LIMIT_REACHED");
        }
    }

    // Graph applies own only the route subset. The registry increments this
    // generation if a route update must release auxiliary sets for capacity;
    // the cheap scalar check avoids allocations on every 33 ms tick.
    if (registry.auxiliary_drop_revision() !=
        last_auxiliary_drop_revision_) {
        refresh_sources(registry, sink);
    }
    const auto& sources = control_sources_;
    std::uint64_t tap_overflow = 0;
    for (const auto& source : sources) {
        tap_overflow += source.handle->control_overflow_count();
    }

    std::array<bool, safety_limits::kMidiControlBindings> latest_valid{};
    std::array<double, safety_limits::kMidiControlBindings> latest_value{};
    std::array<double, safety_limits::kMidiControlBindings> latest_step{};
    std::array<bool, safety_limits::kMidiControlBindings> resolution_valid{};
    std::array<MidiControlTargetState,
               safety_limits::kMidiControlBindings>
        resolutions{};
    std::uint64_t tick_dispatches = 0;
    std::uint64_t tick_matched_count = 0;
    std::uint64_t tick_pickup_wait_count = 0;
    const CompiledMidiControlBinding* latest_matched_binding = nullptr;
    const CompiledMidiControlBinding* latest_pickup_wait_binding = nullptr;
    double latest_pickup_controller_norm = 0.0;
    double latest_pickup_target_norm = 0.0;
    bool candidate_changed_this_tick = false;

    for (const auto& source : sources) {
        MidiPacket packet;
        while (source.handle->control_peek(packet)) {
            source.handle->control_pop();
            const auto message = decode_message(packet);
            if (!message) continue;

            if (learn_active_) {
                if (!source.learn_required || learn_confirming_) continue;
                learn_last_activity_ = now;
                const bool distinct = !candidate_.valid ||
                    candidate_.device_identifier != source.identifier ||
                    candidate_.kind != message->kind ||
                    candidate_.number != message->number ||
                    candidate_.channel != message->channel;
                if (distinct) {
                    candidate_.valid = true;
                    candidate_.device_identifier = source.identifier;
                    candidate_.device_name = source.name;
                    candidate_.kind = message->kind;
                    candidate_.number = message->number;
                    candidate_.channel = message->channel;
                    candidate_.changed_at = now;
                    candidate_changed_this_tick = true;
                }
                continue;
            }

            if (!source.binding_required) continue;
            for (std::size_t index = 0; index < table->bindings.size(); ++index) {
                const auto& binding = table->bindings[index];
                if (binding.source_index >= table->sources.size()) continue;
                if (!binding.enabled ||
                    table->sources[binding.source_index].identifier !=
                        source.identifier ||
                    binding.message_kind != message->kind ||
                    binding.message_number != message->number ||
                    (binding.channel != 0 &&
                     binding.channel != message->channel)) {
                    continue;
                }
                ++tick_matched_count;
                latest_matched_binding = &binding;
                if (!resolution_valid[index]) {
                    resolutions[index] =
                        sink.resolve_midi_control_target(binding);
                    resolution_valid[index] = true;
                }
                auto& target = resolutions[index];
                if (!target.available ||
                    target.continuous != binding.continuous) {
                    continue;
                }
                auto& state = runtime_[index];
                state.follow(target);
                if (binding.continuous) {
                    double output = 0.0;
                    if (binding.mode == MidiControlMode::Absolute) {
                        auto normalized = normalized_absolute(*message);
                        if (binding.invert) normalized = 1.0 - normalized;
                        output = binding.minimum +
                                 normalized *
                                     (binding.maximum - binding.minimum);
                        // Kept up to date after pickup too. If something else
                        // moves the parameter, the control can cross its new
                        // value with the very next message.
                        const bool has_previous = state.has_pickup_previous;
                        const double previous = state.pickup_previous;
                        state.pickup_previous = output;
                        state.has_pickup_previous = true;
                        if (binding.pickup && !state.pickup_acquired) {
                            constexpr double deadband = 2.0 / 127.0;
                            // The control cannot leave its range. It takes over
                            // a value outside at the end nearest to that.
                            const double goal =
                                std::clamp(target.normalized_value,
                                           binding.minimum, binding.maximum);
                            const bool near =
                                std::abs(output - goal) <= deadband;
                            const bool crossed = has_previous &&
                                ((previous <= goal && output >= goal) ||
                                 (previous >= goal && output <= goal));
                            if (!near && !crossed) {
                                ++tick_pickup_wait_count;
                                latest_pickup_wait_binding = &binding;
                                latest_pickup_controller_norm =
                                    std::isfinite(output)
                                        ? std::clamp(output, 0.0, 1.0)
                                        : 0.0;
                                latest_pickup_target_norm =
                                    std::isfinite(target.normalized_value)
                                        ? std::clamp(target.normalized_value,
                                                     0.0, 1.0)
                                        : 0.0;
                                continue;
                            }
                            state.pickup_acquired = true;
                        }
                    } else {
                        if (!state.has_current) {
                            state.current = std::clamp(target.normalized_value,
                                                       binding.minimum,
                                                       binding.maximum);
                            state.has_current = true;
                        }
                        auto delta = relative_delta(binding.mode,
                                                    message->value);
                        if (binding.invert) delta = -delta;
                        const double start = state.current;
                        state.current = std::clamp(
                            state.current +
                                static_cast<double>(delta) *
                                    binding.sensitivity / 100.0,
                            binding.minimum, binding.maximum);
                        latest_step[index] += state.current - start;
                        output = state.current;
                    }
                    latest_valid[index] = true;
                    latest_value[index] = output;
                    state.current = output;
                    state.has_current = true;
                    continue;
                }

                const auto enqueue = [&](bool value) {
                    if (edge_count_ >= edge_fifo_.size()) {
                        ++edge_overflow_count_;
                        return;
                    }
                    edge_fifo_[edge_count_++] = EdgeDispatch{index, value};
                };
                bool rising = false;
                bool release = false;
                if (message->kind == MidiControlMessageKind::Cc) {
                    if (message->value < 32) {
                        release = !state.edge_armed;
                        state.edge_armed = true;
                    } else if (message->value >= 64 && state.edge_armed) {
                        rising = true;
                        state.edge_armed = false;
                    }
                } else if (message->kind == MidiControlMessageKind::Note) {
                    if (message->release) {
                        release = !state.edge_armed;
                        state.edge_armed = true;
                    } else if (message->press && state.edge_armed) {
                        rising = true;
                        state.edge_armed = false;
                    }
                } else {
                    rising = true;
                }

                if (binding.behavior == MidiControlBehavior::Momentary) {
                    if (rising) enqueue(true);
                    if (release) enqueue(false);
                } else if (rising) {
                    if (binding.behavior == MidiControlBehavior::OnOnly) {
                        enqueue(true);
                    } else if (binding.behavior == MidiControlBehavior::OffOnly) {
                        enqueue(false);
                    } else if (binding.target_type ==
                               MidiControlTargetType::NodeAction) {
                        // The application switches the same node, so every
                        // tick starts from the state it is in. Further presses
                        // in this tick follow on from the one queued here.
                        target.boolean_value = !target.boolean_value;
                        enqueue(target.boolean_value);
                    } else {
                        // A parameter's value is read back later, so between
                        // ticks it may not show the last press yet. follow()
                        // has dropped the state if something else set it.
                        if (!state.toggle_initialized) {
                            state.toggle_value =
                                target.normalized_value >=
                                (binding.minimum + binding.maximum) / 2.0;
                            state.toggle_initialized = true;
                        }
                        state.toggle_value = !state.toggle_value;
                        enqueue(state.toggle_value);
                    }
                }
            }
        }
    }

    if (learn_active_) {
        if (candidate_changed_this_tick) emit_candidate(sink, false);
        if (!learn_confirming_ && candidate_.valid &&
            now - candidate_.changed_at >= std::chrono::milliseconds(400)) {
            learn_confirming_ = true;
            emit_candidate(sink, true);
            emit_session(sink, "confirming");
        }
        if (now - learn_last_activity_ >= std::chrono::seconds(60)) {
            emit_session(sink, "expired");
            end_learn(registry);
        }
    } else {
        for (std::size_t index = 0; index < table->bindings.size(); ++index) {
            if (!latest_valid[index]) continue;
            const auto& binding = table->bindings[index];
            if (binding.mode == MidiControlMode::Absolute) {
                sink.dispatch_midi_control_parameter(binding,
                                                     latest_value[index]);
            } else {
                sink.dispatch_midi_control_step(binding, latest_value[index],
                                                latest_step[index]);
            }
            ++tick_dispatches;
        }
        for (std::size_t edge = 0; edge < edge_count_; ++edge) {
            const auto& dispatch = edge_fifo_[edge];
            const auto& binding = table->bindings[dispatch.binding_index];
            if (binding.target_type == MidiControlTargetType::NodeParam) {
                sink.dispatch_midi_control_parameter(
                    binding, dispatch.value ? binding.maximum
                                            : binding.minimum);
            } else {
                sink.dispatch_midi_runtime_control(binding, dispatch.value);
            }
            ++tick_dispatches;
        }
        edge_count_ = 0;
    }

    if (tick_dispatches > 0 || tick_pickup_wait_count > 0 ||
        tap_overflow != last_reported_tap_overflow_) {
        dispatched_count_ += tick_dispatches;
        auto activity = make_object();
        auto* object = activity.getDynamicObject();
        object->setProperty("dispatch_count",
                            static_cast<juce::int64>(tick_dispatches));
        object->setProperty("total_dispatch_count",
                            static_cast<juce::int64>(dispatched_count_));
        object->setProperty("matched_count",
                            static_cast<juce::int64>(tick_matched_count));
        object->setProperty("pickup_wait_count",
                            static_cast<juce::int64>(tick_pickup_wait_count));
        const auto* activity_binding = latest_pickup_wait_binding != nullptr
                                           ? latest_pickup_wait_binding
                                           : latest_matched_binding;
        if (activity_binding != nullptr) {
            object->setProperty("binding_id", jstr(activity_binding->id));
        }
        if (latest_pickup_wait_binding != nullptr) {
            object->setProperty("controller_norm",
                                latest_pickup_controller_norm);
            object->setProperty("target_norm", latest_pickup_target_norm);
        }
        object->setProperty("tap_overflow_count",
                            static_cast<juce::int64>(tap_overflow));
        object->setProperty("edge_overflow_count",
                            static_cast<juce::int64>(edge_overflow_count_));
        sink.emit_midi_control_event(
            EVENT_MIDI_CONTROL_ACTIVITY,
            juce::JSON::toString(activity, true).toStdString());
        last_reported_tap_overflow_ = tap_overflow;
    }
}

void MidiControlEngine::shutdown(MidiDeviceRegistry& registry) noexcept {
    learn_active_ = false;
    learn_confirming_ = false;
    registry.clear_learn_required_sources();
    registry.clear_control_required_sources();
    control_sources_.clear();
}

}  // namespace patchtray
