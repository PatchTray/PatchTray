#pragma once

#include <cstdint>
#include <string>

namespace patchtray {

enum class MidiControlMessageKind : std::uint8_t {
    Cc,
    Note,
    PitchBend,
    ChannelPressure,
    ProgramChange,
};

enum class MidiControlMode : std::uint8_t {
    Absolute,
    RelativeTwosComplement,
    RelativeBinaryOffset,
};

enum class MidiControlBehavior : std::uint8_t {
    Toggle,
    Momentary,
    OnOnly,
    OffOnly,
};

enum class MidiControlTargetType : std::uint8_t {
    NodeParam,
    NodeAction,
};

enum class MidiRuntimeAction : std::uint8_t {
    Bypass,
    Mute,
};

struct CompiledMidiControlBinding {
    std::string id;
    bool enabled{true};
    std::string device_identifier;
    std::string device_name;
    std::uint8_t source_index{};
    // Zero is the compiled representation of an any-channel match.
    std::uint8_t channel{};
    MidiControlMessageKind message_kind{MidiControlMessageKind::Cc};
    std::int16_t message_number{-1};

    bool continuous{};
    MidiControlMode mode{MidiControlMode::Absolute};
    MidiControlBehavior behavior{MidiControlBehavior::Toggle};
    bool pickup{true};
    bool invert{};
    double minimum{};
    double maximum{1.0};
    double sensitivity{1.0};

    MidiControlTargetType target_type{MidiControlTargetType::NodeParam};
    std::string node_id;
    std::uint32_t param_id{};
    MidiRuntimeAction action{MidiRuntimeAction::Bypass};
};

struct MidiControlTargetState {
    bool available{};
    bool continuous{};
    double normalized_value{};
    bool boolean_value{};
    // Parameters only. Changes whenever something other than a MIDI control
    // sets the parameter. The control's own writes leave it as it is, also
    // while `normalized_value` lags behind them or shows them rounded.
    std::uint64_t change_revision{};
    std::string error_code;
};

}  // namespace patchtray
