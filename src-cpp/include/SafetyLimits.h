#pragma once

#include <cstddef>
#include <cstdint>
#include <limits>
#include <string_view>

namespace patchtray::safety_limits {

inline constexpr std::size_t kMiB = 1024u * 1024u;

inline constexpr std::size_t kGraphJsonBytes = 16u * kMiB;
inline constexpr std::size_t kGraphNodes = 128;
inline constexpr std::size_t kAudioConnections = 512;
inline constexpr std::size_t kMidiConnections = 256;
inline constexpr std::size_t kGraphConnections = 512;
inline constexpr std::size_t kNodeIdBytes = 128;
inline constexpr std::size_t kPluginPathBytes = 4096;
inline constexpr std::size_t kMidiIdentifierBytes = 1024;
inline constexpr std::size_t kMidiNameBytes = 256;
inline constexpr std::size_t kMidiCatalogEntries = 256;
inline constexpr std::size_t kMidiInputNodes = 32;
inline constexpr std::size_t kMidiControlBindings = 128;
inline constexpr std::size_t kMidiControlSources = 32;
inline constexpr std::size_t kMidiControlTapPacketsPerSource = 1024;
inline constexpr std::size_t kMidiControlEdgeFifo = 64;
inline constexpr std::size_t kMidiControlAssignedParametersPerNode = 30;
inline constexpr std::size_t kQueuedMidiPacketsPerSource = 4096;
inline constexpr std::size_t kMidiEventsPerSourcePerBlock = 256;
inline constexpr std::size_t kMidiEventsPerBlock = 1024;
inline constexpr std::size_t kMidiChannels = 16;
inline constexpr std::size_t kMidiPanicEventsPerSource = kMidiChannels * 3;
inline constexpr std::size_t kMidiPluginOutputEventsPerBlock = 1024;
// JUCE MidiBuffer stores six bytes of metadata in addition to the short MIDI
// message payload. Reserve all callback storage before graph publication.
inline constexpr std::size_t kMidiBufferMetadataBytes = 6;
inline constexpr std::size_t kMidiBufferBytesPerShortEvent = 9;
// JUCE stores each event's total stride as a uint16 even though the payload
// length itself is also a uint16. Keep the declared payload maximum low enough
// that payload + metadata cannot wrap while JUCE searches for a following
// event. A plug-in that bypasses this host contract remains trusted in-process
// executable code; AudioPluginInstance exposes a concrete MidiBuffer&, so the
// host cannot intercept its internal addEvent calls.
inline constexpr std::size_t kMidiMaximumStoredEventBytes =
    std::numeric_limits<std::uint16_t>::max();
inline constexpr std::size_t kMidiMaximumMessageBytes =
    kMidiMaximumStoredEventBytes - kMidiBufferMetadataBytes;
// JUCE does not expose a fixed-capacity mode, so reserve one maximum-sized
// representation-safe rejected event in addition to the accepted short-message
// budget. This lets the host inspect and fail a native plug-in at the first
// over-budget/SysEx boundary without growing the host buffer on the callback.
inline constexpr std::size_t kMidiPluginRejectionGuardBytes =
    kMidiMaximumMessageBytes + kMidiBufferMetadataBytes;
inline constexpr std::size_t kMidiSourceBufferBytes =
    (kMidiEventsPerSourcePerBlock + kMidiPanicEventsPerSource) *
    kMidiBufferBytesPerShortEvent;
inline constexpr std::size_t midi_plugin_buffer_bytes(
    std::size_t source_route_count) noexcept {
    const auto bounded_routes = source_route_count < kMidiInputNodes
                                    ? source_route_count
                                    : kMidiInputNodes;
    // The callback drains at most kMidiEventsPerBlock across physical
    // sources, but the graph intentionally permits several MIDI nodes to
    // share one identifier. Each compiled route fans that shared source
    // buffer out independently, so duplicate-ID routes can replay the same
    // per-source block up to bounded_routes times.
    const auto routed_events = bounded_routes * kMidiEventsPerSourcePerBlock;
    return (routed_events + bounded_routes * kMidiPanicEventsPerSource +
            kMidiPanicEventsPerSource + kMidiPluginOutputEventsPerBlock) *
               kMidiBufferBytesPerShortEvent +
           kMidiPluginRejectionGuardBytes;
}
inline constexpr std::size_t kMidiPluginBufferBytes =
    midi_plugin_buffer_bytes(kMidiInputNodes);
inline constexpr std::size_t kMidiMaximumFanInEventsPerPluginBlock =
    kMidiInputNodes * kMidiEventsPerSourcePerBlock;
// The fixed-stream merge examines every route once per emitted event and once
// more to observe that all streams are exhausted. Raw destination appends are
// O(1) per event because graph publication reserves the complete buffer.
inline constexpr std::size_t kMidiMaximumFanInCursorInspectionsPerPluginBlock =
    (kMidiMaximumFanInEventsPerPluginBlock + 1) * kMidiInputNodes;
inline constexpr std::size_t kMidiStandalonePluginBufferBytes =
    kMidiPluginOutputEventsPerBlock * kMidiBufferBytesPerShortEvent +
    kMidiPluginRejectionGuardBytes;
// A deliberately loose upper bound (every graph node is a plug-in with the
// maximum MIDI fan-in) keeps the rejection guards' graph-wide cost explicit.
inline constexpr std::size_t kMidiPluginBuffersPerGraphBytes =
    kGraphNodes * kMidiPluginBufferBytes;
inline constexpr int kChannelsPerNode = 64;
// Separate DEVICE ceiling (general-device-io plan section 4.1 item 6): the
// maximum channels a device may report or activate per direction. Deliberately
// NOT kChannelsPerNode — that is a per-graph-node limit; capabilities, slot
// maps, and device meters use this one.
inline constexpr int kDeviceChannelsPerDirection = 64;

// V5: a directional device layout must hold 1..kDeviceChannelsPerDirection
// channels; zero or beyond-ceiling layouts are rejected.
inline bool device_direction_layout_valid(std::size_t channels) noexcept {
    return channels >= 1 &&
           channels <= static_cast<std::size_t>(kDeviceChannelsPerDirection);
}

// V5/V7: an absolute zero-based device channel index is addressable only
// below the device ceiling.
inline bool device_channel_index_valid(int index) noexcept {
    return index >= 0 && index < kDeviceChannelsPerDirection;
}
inline constexpr std::size_t kPluginStateBytes = 8u * kMiB;
inline constexpr std::size_t kGraphStateBytes = 32u * kMiB;
static_assert(kMidiPluginBuffersPerGraphBytes <= kGraphStateBytes);
inline constexpr std::size_t kRetiredGraphs = 8;

// Hostile or corrupt plug-in metadata must be bounded before catalog vectors,
// hydration queues, and discrete display strings are allocated. A VST3
// stepCount is one less than its option count, so kPluginDiscreteOptions also
// keeps every stepCount + 1 calculation representable.
inline constexpr std::size_t kPluginParameters = 4096;
inline constexpr std::size_t kPluginHydrateParamIds = 128;
inline constexpr std::size_t kPluginDiscreteOptions = 128;

inline constexpr std::size_t kQueuedCommands = 128;
inline constexpr std::size_t kQueuedCommandBytes = 32u * kMiB;
inline constexpr std::size_t kCommandPayloadBytes = 16u * kMiB;

inline constexpr std::size_t kQueuedEvents = 512;
inline constexpr std::size_t kQueuedEventBytes = 32u * kMiB;
inline constexpr std::size_t kEventPayloadBytes = 16u * kMiB;
inline constexpr std::size_t kAuthoritativeEventReserve = 64;
inline constexpr std::size_t kReplaceableEventSlots =
    kQueuedEvents - kAuthoritativeEventReserve;

inline constexpr std::size_t kParameterPollBudget = 64;

// Validates the canonical padded base64 form emitted by JUCE and computes its
// decoded byte size without allocating.  JUCE's decoder is intentionally
// permissive, so callers must run this check before decoding untrusted state.
inline bool canonical_base64_decoded_size(std::string_view text,
                                          std::size_t& decoded_size) noexcept {
    const auto value = [](unsigned char byte) noexcept {
        if (byte >= 'A' && byte <= 'Z') return static_cast<int>(byte - 'A');
        if (byte >= 'a' && byte <= 'z') return static_cast<int>(byte - 'a' + 26);
        if (byte >= '0' && byte <= '9') return static_cast<int>(byte - '0' + 52);
        if (byte == '+') return 62;
        if (byte == '/') return 63;
        return -1;
    };

    if (text.empty()) {
        decoded_size = 0;
        return true;
    }
    if ((text.size() % 4u) != 0u) {
        return false;
    }

    std::size_t padding = 0;
    if (text[text.size() - 1] == '=') ++padding;
    if (text[text.size() - 2] == '=') ++padding;
    for (std::size_t i = 0; i < text.size() - padding; ++i) {
        if (value(static_cast<unsigned char>(text[i])) < 0) return false;
    }
    for (std::size_t i = text.size() - padding; i < text.size(); ++i) {
        if (text[i] != '=') return false;
    }

    // Canonical padding leaves all unused low bits clear.
    if (padding == 2u &&
        (value(static_cast<unsigned char>(text[text.size() - 3])) & 0x0f) != 0) {
        return false;
    }
    if (padding == 1u &&
        (value(static_cast<unsigned char>(text[text.size() - 2])) & 0x03) != 0) {
        return false;
    }

    decoded_size = (text.size() / 4u) * 3u - padding;
    return true;
}

}  // namespace patchtray::safety_limits
