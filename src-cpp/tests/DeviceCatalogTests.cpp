// Hardware-free tests for the general device catalog layer (general-device-io
// plan sections 3.1/3.2/5.1, section 4.1 items 1/4/5/6/13, Phase 1
// acceptance rows 2, 4, 5, 6, 7). Covers: backend/type mapping, per-backend
// request construction without name-based identity, callback ownership
// shapes (ASIO single callback vs split capture+render), the 64-per-direction
// device ceiling boundary (V5), command/event discriminant stability (pinned
// wire contract), JSON catalog/capabilities/state round-trips with escaped
// and non-ASCII names, and catalog-id parity with the documented Rust
// preimage scheme (src-tauri/src/audio_config.rs).
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on,
// so it receives the same include dirs and compile definitions as production
// sources. TestMain.cpp calls patchtray_run_device_catalog_tests().

#include <array>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <iostream>
#include <limits>
#include <memory>
#include <set>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>

#include <juce_core/juce_core.h>

// Access control is relaxed locally so the tests can name AudioEngine::Impl
// (a private nested declaration) — the same pattern NativeTests.cpp uses.
// The juce/std headers above are already fully included, so their include
// guards keep the macro from leaking into them.
#define private public
#include "AudioEngine.h"
#undef private

#include "JsonUtils.h"
#include "SafetyLimits.h"

// Access control is relaxed locally for the split-session surface inspection
// only (juce/callback headers are already included above, so their include
// guards keep the macro from leaking into them).
#include "AudioEngineCallback.h"
#define private public
#include "../src/engine/AudioEngineSplitDuplex.h"
#undef private

// DeviceOpenParams + Impl declaration (struct members are public by default).
#include "../src/engine/AudioEngineImpl.h"

// Win32 message-queue pump for wait_for_event below. Included AFTER every
// JUCE-pulling header and with WIN32_LEAN_AND_MEAN so rpcndr.h's "small"
// macro cannot break juce_PushNotifications.h's BadgeIconType enum.
#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

namespace patchtray {
// Part of our copy of JUCE's audio module (src/juce/WasapiEndpointIds.inl).
bool juce_wasapi_endpoint_ids(const juce::AudioIODeviceType& type,
                              bool want_input, juce::StringArray& ids);
}  // namespace patchtray

// Pure catalog-correlation helpers, defined with external linkage in
// src/engine/AudioEngineDevice.cpp.
namespace patchtray::engine_device {
std::unordered_map<std::string, juce::String> wasapi_creation_tokens(
    const juce::StringArray& names, const juce::StringArray& ids);
std::vector<DeviceDescriptor> independent_route_descriptors(
    const std::vector<EndpointIdentity>& endpoints,
    const std::vector<EndpointPair>& pairs,
    const std::unordered_map<std::string, juce::String>& capture_tokens,
    const std::unordered_map<std::string, juce::String>& render_tokens);
struct DirectSoundDevice {
    std::string guid;
    juce::String juce_name;
};
const DirectSoundDevice* find_direct_sound_device(
    const std::vector<DirectSoundDevice>& devices,
    const std::string& direct_sound_guid);
}  // namespace patchtray::engine_device

// JUCE's scan and createDevice() on fake Windows objects (JuceWasapiTests.cpp).
void patchtray_test_juce_wasapi_omitted_direction();
void patchtray_test_juce_wasapi_engine_devices();
void patchtray_test_juce_wasapi_colliding_numbers();
void patchtray_test_juce_wasapi_every_small_list();

namespace {

using patchtray::AudioEngine;
using patchtray::Command;
using patchtray::DeviceBackend;
using patchtray::AudioDeviceCapabilities;
using patchtray::DeviceDescriptor;
using patchtray::DeviceSessionState;
using patchtray::Event;

namespace limits = patchtray::safety_limits;

class TestFailure final : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

[[noreturn]] void fail(const char* expression, const char* file, int line,
                       const std::string& detail = {}) {
    std::ostringstream message;
    message << file << ':' << line << ": requirement failed: " << expression;
    if (!detail.empty()) message << " (" << detail << ')';
    throw TestFailure(message.str());
}

#define PT_REQUIRE(expression) \
    do { if (!(expression)) fail(#expression, __FILE__, __LINE__); } while (false)

#define PT_REQUIRE_DETAIL(expression, detail) \
    do { if (!(expression)) fail(#expression, __FILE__, __LINE__, (detail)); } while (false)

// --- Compile-time discriminant pinning (wire contract) ------------------------

static_assert(patchtray::EVENT_STATUS == 1);
static_assert(patchtray::EVENT_ACK == 2);
static_assert(patchtray::EVENT_TELEMETRY == 3);
static_assert(patchtray::EVENT_WINDOW == 4);
static_assert(patchtray::EVENT_ERROR == 5);
static_assert(patchtray::EVENT_DEVICES_LIST == 6);
static_assert(patchtray::EVENT_DEVICE_STATE == 7);
static_assert(patchtray::EVENT_PLUGIN_STATE == 8);
static_assert(patchtray::EVENT_LATENCY_CHANGED == 9);
// Event kind 10 is intentionally unused; 11 follows.
static_assert(patchtray::EVENT_GRAPH_STATE == 11);
static_assert(patchtray::EVENT_EDITOR_RESIZE == 12);
static_assert(patchtray::EVENT_PLUGIN_PARAMS == 13);
static_assert(patchtray::EVENT_PARAMETER_CHANGED == 14);
static_assert(patchtray::EVENT_METER_UPDATE == 15);
static_assert(patchtray::EVENT_DEVICE_CATALOG == 16);
static_assert(patchtray::EVENT_DEVICE_CAPABILITIES == 17);

static_assert(limits::kDeviceChannelsPerDirection == 64);

juce::var parse_json(const std::string& text) {
    return juce::JSON::parse(
        juce::String::fromUTF8(text.data(), static_cast<int>(text.size())));
}

// Pumps the JUCE message loop while draining engine events until `pred`
// matches (or the deadline passes). The engine's enumerate/probe/close paths
// marshal work to the message thread, so dispatch tests must pump. Uses the
// same manual Win32 queue pump as NativeTests.cpp (JUCE delivers callAsync
// work through the thread's message queue on Windows).
template <typename Pred>
bool wait_for_event(AudioEngine& engine, Pred&& pred, Event& found,
                    int timeout_ms = 15000) {
    const auto deadline =
        std::chrono::steady_clock::now() + std::chrono::milliseconds(timeout_ms);
    while (std::chrono::steady_clock::now() < deadline) {
        Event event;
        while (engine.poll_event(event)) {
            if (pred(event)) {
                found = std::move(event);
                return true;
            }
        }
#if defined(_WIN32)
        MSG message{};
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
#else
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
#endif
    }
    return false;
}

// --- 01: backend <-> exact JUCE type-name mapping -----------------------------
void test_01_backend_type_mapping() {
    const std::array<std::pair<DeviceBackend, const char*>, 5> expected{{
        {DeviceBackend::asio, "ASIO"},
        {DeviceBackend::wasapi_shared, "Windows Audio"},
        {DeviceBackend::wasapi_exclusive, "Windows Audio (Exclusive Mode)"},
        {DeviceBackend::wasapi_low_latency,
         "Windows Audio (Low Latency Mode)"},
        {DeviceBackend::direct_sound, "DirectSound"},
    }};
    const char* wire_names[5] = {"asio", "wasapi_shared", "wasapi_exclusive",
                                 "wasapi_low_latency", "direct_sound"};
    int index = 0;
    for (const auto& [backend, type_name] : expected) {
        PT_REQUIRE(std::string(patchtray::device_backend_juce_type_name(backend)) ==
                   type_name);
        PT_REQUIRE(std::string(patchtray::device_backend_wire_name(backend)) ==
                   wire_names[index]);
        PT_REQUIRE(patchtray::device_backend_from_juce_type_name(type_name) ==
                   backend);
        // Only ASIO owns a single-callback device; all others are split.
        PT_REQUIRE(patchtray::device_backend_is_split(backend) ==
                   (backend != DeviceBackend::asio));
        ++index;
    }
    // Unknown types — including Kernel Streaming — never map (V2).
    for (const char* unknown : {"Kernel Streaming", "WASAPI", "CoreAudio", "",
                                "asio", "windows audio"}) {
        PT_REQUIRE(patchtray::device_backend_from_juce_type_name(unknown) ==
                   DeviceBackend::unknown);
    }
    PT_REQUIRE(std::string(
                   patchtray::device_backend_wire_name(DeviceBackend::unknown))
                   .empty());
    PT_REQUIRE(!patchtray::device_backend_is_split(DeviceBackend::unknown));
}

// --- 02: per-backend request construction without name-based identity ---------
void test_02_open_params_all_backends() {
    using OpenParams = AudioEngine::Impl::DeviceOpenParams;

    // ASIO: identity is the exact driver name; endpoint/container identity
    // must stay empty.
    OpenParams asio;
    asio.backend = DeviceBackend::asio;
    asio.juce_type_name = patchtray::device_backend_juce_type_name(asio.backend);
    asio.display_name = "Voicemeeter Potato Insert Virtual ASIO";
    asio.sample_rate = 48000.0;
    asio.buffer_size = 256;
    PT_REQUIRE(!patchtray::device_backend_is_split(asio.backend));
    PT_REQUIRE(asio.input_endpoint_id.empty());
    PT_REQUIRE(asio.output_endpoint_id.empty());
    PT_REQUIRE(asio.container_id.empty());
    PT_REQUIRE(asio.capture_device_token.isEmpty());
    PT_REQUIRE(asio.render_device_token.isEmpty());

    // Split backends: identity is the endpoint ID pair + shared container;
    // JUCE creation tokens ride along for the open call but never pair.
    for (const DeviceBackend backend : {DeviceBackend::wasapi_shared,
                                        DeviceBackend::wasapi_exclusive,
                                        DeviceBackend::wasapi_low_latency,
                                        DeviceBackend::direct_sound}) {
        OpenParams params;
        params.backend = backend;
        params.juce_type_name =
            patchtray::device_backend_juce_type_name(backend);
        params.display_name = "Speakers (USB Audio Device)";
        params.input_endpoint_id =
            "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}";
        params.output_endpoint_id =
            "{0.0.1.00000000}.{22222222-2222-2222-2222-222222222222}";
        params.container_id = "{33333333-3333-3333-3333-333333333333}";
        params.capture_device_token = "Microphone (USB Audio Device)";
        params.render_device_token = "Speakers (USB Audio Device)";
        params.capability_revision = 7;
        PT_REQUIRE(patchtray::device_backend_is_split(params.backend));
        PT_REQUIRE(!params.input_endpoint_id.empty());
        PT_REQUIRE(!params.output_endpoint_id.empty());
        PT_REQUIRE(!params.container_id.empty());
        PT_REQUIRE(params.input_endpoint_id != params.output_endpoint_id);
        PT_REQUIRE(params.juce_type_name ==
                   patchtray::device_backend_juce_type_name(backend));
    }
}

// --- 03: split session surface (no real devices) ------------------------------
void test_03_callback_ownership_shapes() {
    // ASIO: one logical session owns exactly ONE processing callback (the
    // engine's audio_callback registered with the device manager). Endpoint-pair
    // backends own ONE full-duplex JUCE device inside SplitDuplexSession that
    // drives that same audio_callback directly (ASIO-style) — no second callback
    // and no bridge FIFO.
    PT_REQUIRE(!patchtray::device_backend_is_split(DeviceBackend::asio));

    patchtray::TelemetryFIFO<4096> telemetry_fifo;
    patchtray::IOMeterFIFO<128> io_meter_fifo;
    std::atomic<double> input_gain{1.0};
    std::atomic<double> output_gain{1.0};
    patchtray::AudioEngineCallback engine_callback(telemetry_fifo, io_meter_fifo, input_gain,
                                                   output_gain);
    patchtray::SplitDuplexSession session(engine_callback);

    // A fresh session is closed, not playing, and reports no format/masks.
    PT_REQUIRE(!session.is_open());
    PT_REQUIRE(!session.is_playing());
    PT_REQUIRE(session.sample_rate() == 0.0);
    PT_REQUIRE(session.block_frames() == 0);
    PT_REQUIRE(session.active_input_channels().countNumberOfSetBits() == 0);
    PT_REQUIRE(session.active_output_channels().countNumberOfSetBits() == 0);

    // Failed open (null device type) is safe and leaves nothing running.
    patchtray::SplitDuplexOpenParams open_params;
    PT_REQUIRE(open_params.device_type == nullptr);
    PT_REQUIRE(!session.open(open_params));
    PT_REQUIRE(!session.is_open());
    PT_REQUIRE(!session.is_playing());
    PT_REQUIRE(session.last_error().isNotEmpty());
    session.close();
    PT_REQUIRE(!session.is_open());
}

// --- 04: SafetyLimits device ceiling boundary (V5) ------------------------------
void test_04_device_channel_ceiling_boundary() {
    // Channel index 63 is the last valid absolute index.
    PT_REQUIRE(limits::device_channel_index_valid(0));
    PT_REQUIRE(limits::device_channel_index_valid(63));
    PT_REQUIRE(!limits::device_channel_index_valid(64));
    PT_REQUIRE(!limits::device_channel_index_valid(-1));
    PT_REQUIRE(!limits::device_channel_index_valid(65));
    // A directional layout of 1..64 channels is valid; 0 or 65+ is V5.
    PT_REQUIRE(limits::device_direction_layout_valid(1));
    PT_REQUIRE(limits::device_direction_layout_valid(64));
    PT_REQUIRE(!limits::device_direction_layout_valid(0));
    PT_REQUIRE(!limits::device_direction_layout_valid(65));
    // The device ceiling is a SEPARATE limit, not the per-node one.
    static_assert(std::is_same_v<decltype(limits::kDeviceChannelsPerDirection),
                                 const int>);
}

// --- 05: command dispatch proves old discriminants did not move -----------------
void test_05_command_dispatch_stability() {
    // Pinned command kinds (wire contract; mirrors Rust bridge constants).
    constexpr std::uint32_t kPing = 1;
    constexpr std::uint32_t kSetGain = 2;
    constexpr std::uint32_t kEnumerateDevices = 3;
    constexpr std::uint32_t kCloseDevice = 5;
    constexpr std::uint32_t kGetGraph = 15;
    constexpr std::uint32_t kProbeDevice = 18;
    constexpr std::uint32_t kApplyAudioSession = 19;

    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    PT_REQUIRE(engine.start());
    Event found;

    // kind 1 -> ping still pongs.
    PT_REQUIRE(engine.send_command(Command{kPing, 1, "hello"}));
    PT_REQUIRE(wait_for_event(engine,
                              [](const Event& e) {
                                  return e.kind == patchtray::EVENT_ACK &&
                                         e.message.find("pong: hello") !=
                                             std::string::npos;
                              },
                              found));

    // kind 2 -> set_gain still applies.
    PT_REQUIRE(engine.send_command(
        Command{kPing, 0, "flush"}));  // keep ids unique; payload irrelevant
    PT_REQUIRE(engine.send_command(Command{kSetGain, 2, "{\"input_gain_db\":-3.0}"}));
    PT_REQUIRE(wait_for_event(engine,
                              [](const Event& e) {
                                  return e.kind == patchtray::EVENT_ACK &&
                                         e.message.find("set_gain applied") !=
                                             std::string::npos;
                              },
                              found));

    // kind 3 -> enumerate now answers with EVENT_DEVICE_CATALOG (16).
    PT_REQUIRE(engine.send_command(Command{kEnumerateDevices, 3, {}}));
    PT_REQUIRE(wait_for_event(
        engine,
        [](const Event& e) { return e.kind == patchtray::EVENT_DEVICE_CATALOG; },
        found));
    {
        const auto root = parse_json(found.message);
        auto* object = root.getDynamicObject();
        PT_REQUIRE(object != nullptr);
        PT_REQUIRE(static_cast<std::int64_t>(object->getProperty("revision")) >= 1);
        PT_REQUIRE(object->getProperty("descriptors").isArray());
    }

    // kind 15 -> get_graph still emits EVENT_GRAPH_STATE (11).
    PT_REQUIRE(engine.send_command(Command{kGetGraph, 15, {}}));
    PT_REQUIRE(wait_for_event(
        engine,
        [](const Event& e) { return e.kind == patchtray::EVENT_GRAPH_STATE; },
        found));

    // kind 18 -> probe with a malformed payload reports a typed error.
    PT_REQUIRE(engine.send_command(Command{kProbeDevice, 18, "not json"}));
    PT_REQUIRE(wait_for_event(engine,
                              [](const Event& e) {
                                  return e.kind == patchtray::EVENT_ERROR &&
                                         e.message.find("probe_device") !=
                                             std::string::npos;
                              },
                              found));

    // kind 19 -> apply with an empty payload fails with a stable code in the
    // extended device state (kind 7).
    PT_REQUIRE(engine.send_command(Command{kApplyAudioSession, 19, "{}"}));
    PT_REQUIRE(wait_for_event(
        engine,
        [](const Event& e) { return e.kind == patchtray::EVENT_DEVICE_STATE; },
        found));
    {
        const auto root = parse_json(found.message);
        auto* object = root.getDynamicObject();
        PT_REQUIRE(object != nullptr);
        PT_REQUIRE(object->getProperty("status").toString() == "Error");
        PT_REQUIRE(object->getProperty("error_code").toString() ==
                   patchtray::device_error_code::kInvalidRequest);
    }

    // kind 5 -> close still emits a Stopped device state (kind 7).
    PT_REQUIRE(engine.send_command(Command{kCloseDevice, 5, {}}));
    PT_REQUIRE(wait_for_event(
        engine,
        [](const Event& e) {
            if (e.kind != patchtray::EVENT_DEVICE_STATE) return false;
            const auto root = parse_json(e.message);
            auto* object = root.getDynamicObject();
            return object != nullptr &&
                   object->getProperty("status").toString() == "Stopped";
        },
        found));

    engine.stop();
}

// --- 06: JSON catalog round-trip with hostile names ------------------------------
void test_06_catalog_json_roundtrip() {
    DeviceDescriptor asio;
    asio.backend = DeviceBackend::asio;
    asio.juce_type_name = "ASIO";
    // Quotes, backslashes, a control character, and non-ASCII (UTF-8).
    asio.display_name =
        "Quote \" backslash \\ tab\t nonascii \xC3\xA9\xE6\xBC\xA2\xF0\x9F\x8E\x9B";
    asio.input_endpoint_name = asio.display_name;
    asio.output_endpoint_name = asio.display_name;
    asio.duplex = true;
    asio.catalog_id = patchtray::asio_catalog_id(asio.display_name);

    DeviceDescriptor split;
    split.backend = DeviceBackend::wasapi_exclusive;
    split.juce_type_name = "Windows Audio (Exclusive Mode)";
    // U+201C/U+201D curly quotes; literal split so the hex escape cannot
    // consume the following 'A' (\x9CA would be a single multi-char literal).
    split.display_name = "Microphone (USB \xE2\x80\x9C" "Audio\xE2\x80\x9D)";
    split.input_endpoint_id = "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}";
    split.container_id = "";
    split.input_endpoint_name = "Mic \xE6\xBC\xA2";
    split.input_virtual_cable = true;
    split.duplex = false;
    split.unavailable_reason = "capture_only";
    split.catalog_id = patchtray::split_catalog_id(
        "wasapi_exclusive", split.juce_type_name, split.input_endpoint_id,
        split.output_endpoint_id, split.container_id);

    const std::string json =
        patchtray::device_catalog_json(42, {asio, split});
    const auto root = parse_json(json);
    auto* object = root.getDynamicObject();
    PT_REQUIRE(object != nullptr);
    PT_REQUIRE(static_cast<std::int64_t>(object->getProperty("revision")) == 42);
    const auto* rows = object->getProperty("descriptors").getArray();
    PT_REQUIRE(rows != nullptr);
    PT_REQUIRE(rows->size() == 2);

    const auto row0 = rows->getUnchecked(0);
    PT_REQUIRE(row0.getProperty("catalog_id", {}).toString().toStdString() ==
               asio.catalog_id);
    PT_REQUIRE(row0.getProperty("backend", {}).toString() == "asio");
    PT_REQUIRE(row0.getProperty("juce_type_name", {}).toString() == "ASIO");
    PT_REQUIRE(row0.getProperty("display_name", {}).toString().toStdString() ==
               asio.display_name);
    PT_REQUIRE(row0.getProperty("input_endpoint_id", {}).isVoid());
    PT_REQUIRE(row0.getProperty("output_endpoint_id", {}).isVoid());
    PT_REQUIRE(row0.getProperty("container_id", {}).isVoid());
    PT_REQUIRE(row0.getProperty("input_direct_sound_guid", {}).isVoid());
    PT_REQUIRE(static_cast<bool>(row0.getProperty("duplex", {})));
    PT_REQUIRE(row0.getProperty("unavailable_reason", {}).isVoid());
    for (const char* side : {"input_virtual_cable", "output_virtual_cable"}) {
        PT_REQUIRE(row0.getProperty(side, {}).isBool());
        PT_REQUIRE(!static_cast<bool>(row0.getProperty(side, {})));
    }

    const auto row1 = rows->getUnchecked(1);
    PT_REQUIRE(row1.getProperty("backend", {}).toString() == "wasapi_exclusive");
    PT_REQUIRE(row1.getProperty("display_name", {}).toString().toStdString() ==
               split.display_name);
    PT_REQUIRE(row1.getProperty("input_endpoint_id", {}).toString().toStdString() ==
               split.input_endpoint_id);
    PT_REQUIRE(row1.getProperty("output_endpoint_id", {}).isVoid());
    PT_REQUIRE(!static_cast<bool>(row1.getProperty("duplex", {})));
    PT_REQUIRE(row1.getProperty("unavailable_reason", {}).toString() ==
               "capture_only");
    PT_REQUIRE(static_cast<bool>(row1.getProperty("input_virtual_cable", {})));
    PT_REQUIRE(!static_cast<bool>(row1.getProperty("output_virtual_cable", {})));
    // Serialized JSON must itself be valid UTF-8 with no raw control chars.
    PT_REQUIRE(json.find('\t') == std::string::npos);
}

// --- 07: capabilities + extended device state JSON shapes ------------------------
void test_07_capabilities_and_state_json() {
    AudioDeviceCapabilities capabilities;
    capabilities.catalog_id = "sha256:abc";
    capabilities.capability_revision = 9;
    capabilities.input_channel_names = {"In \"1\" L", "In 1 R"};
    capabilities.output_channel_names = {"Out 1 L"};
    capabilities.sample_rates_hz = {44100, 48000};
    capabilities.buffer_sizes_samples = {128, 256};
    capabilities.default_sample_rate_hz = 48000;
    capabilities.default_buffer_size_samples = 0;  // serializes as null
    capabilities.has_control_panel = true;
    capabilities.vm_profile = "banana_insert";
    capabilities.layout_fingerprint = "sha256:def";
    const auto caps_root = parse_json(
        patchtray::device_capabilities_json(capabilities));
    auto* caps = caps_root.getDynamicObject();
    PT_REQUIRE(caps != nullptr);
    PT_REQUIRE(caps->getProperty("catalog_id").toString() == "sha256:abc");
    PT_REQUIRE(static_cast<std::int64_t>(
                   caps->getProperty("capability_revision")) == 9);
    PT_REQUIRE(caps->getProperty("input_channel_names").getArray()->size() == 2);
    PT_REQUIRE(caps->getProperty("input_channel_names")
                   .getArray()
                   ->getUnchecked(0)
                   .toString()
                   .toStdString() == "In \"1\" L");
    PT_REQUIRE(caps->getProperty("output_channel_names").getArray()->size() == 1);
    PT_REQUIRE(caps->getProperty("sample_rates_hz").getArray()->size() == 2);
    PT_REQUIRE(static_cast<std::int64_t>(
                   caps->getProperty("default_sample_rate_hz")) == 48000);
    PT_REQUIRE(caps->getProperty("default_buffer_size_samples").isVoid());
    PT_REQUIRE(static_cast<bool>(caps->getProperty("has_control_panel")));
    PT_REQUIRE(caps->getProperty("vm_profile").toString() == "banana_insert");
    PT_REQUIRE(caps->getProperty("vm_observability").toString() == "unavailable");
    PT_REQUIRE(caps->getProperty("layout_fingerprint").toString() == "sha256:def");

    // Legacy fields are unchanged; additive fields are present and typed. The
    // split_fifo_/split_bridge_ fields are legacy from the retired two-device +
    // FIFO design: new endpoint-pair sessions leave split=false and emit none of
    // them, but the serializer must still round-trip them when explicitly set so
    // the wire shape stays stable for older consumers.
    DeviceSessionState state;
    state.status = "Running";
    state.driver_name = "Speakers (USB)";
    state.sample_rate = 48000.0;
    state.buffer_size = 480;
    state.input_latency = 120;
    state.output_latency = 130;
    state.backend = DeviceBackend::wasapi_shared;
    state.juce_type_name = "Windows Audio";
    state.display_name = "Speakers (USB)";
    state.input_endpoint_id = "{in}";
    state.output_endpoint_id = "{out}";
    state.container_id = "{container}";
    state.session_generation = 7;
    state.active_input_channels = {0, 1};
    state.active_output_channels = {0, 1, 2, 3};
    state.retry_delay_ms = -1;
    state.split = true;
    state.split_fifo_fill_frames = 960;
    state.split_fifo_capacity_frames = 4096;
    state.split_bridge_xrun_count = 3;
    state.split_bridge_underflow_count = 2;
    state.split_bridge_overflow_count = 1;
    const auto state_root =
        parse_json(patchtray::device_state_json_ex(state));
    auto* object = state_root.getDynamicObject();
    PT_REQUIRE(object != nullptr);
    PT_REQUIRE(object->getProperty("status").toString() == "Running");
    PT_REQUIRE(object->getProperty("driver_name").toString() == "Speakers (USB)");
    PT_REQUIRE(static_cast<double>(object->getProperty("sample_rate")) == 48000.0);
    PT_REQUIRE(static_cast<int>(object->getProperty("buffer_size")) == 480);
    PT_REQUIRE(static_cast<int>(object->getProperty("input_latency")) == 120);
    PT_REQUIRE(static_cast<int>(object->getProperty("output_latency")) == 130);
    PT_REQUIRE(object->getProperty("backend").toString() == "wasapi_shared");
    PT_REQUIRE(object->getProperty("input_endpoint_id").toString() == "{in}");
    PT_REQUIRE(object->getProperty("container_id").toString() == "{container}");
    PT_REQUIRE(static_cast<std::int64_t>(
                   object->getProperty("session_generation")) == 7);
    PT_REQUIRE(object->getProperty("active_input_channels").getArray()->size() == 2);
    PT_REQUIRE(object->getProperty("active_output_channels").getArray()->size() == 4);
    PT_REQUIRE(object->getProperty("retry_delay_ms").isVoid());
    PT_REQUIRE(static_cast<bool>(object->getProperty("split")));
    PT_REQUIRE(static_cast<std::int64_t>(
                   object->getProperty("split_fifo_fill_frames")) == 960);
    PT_REQUIRE(static_cast<std::int64_t>(
                   object->getProperty("split_fifo_capacity_frames")) == 4096);
    PT_REQUIRE(static_cast<std::int64_t>(
                   object->getProperty("split_bridge_xrun_count")) == 3);

    // The legacy producer still emits the old shape.
    const auto legacy = parse_json(patchtray::device_state_json(
        "Stopped", "Driver X", 44100.0, 256, 1, 2, {}));
    auto* legacy_object = legacy.getDynamicObject();
    PT_REQUIRE(legacy_object != nullptr);
    PT_REQUIRE(legacy_object->getProperty("status").toString() == "Stopped");
    PT_REQUIRE(legacy_object->getProperty("driver_name").toString() == "Driver X");
    PT_REQUIRE(static_cast<double>(legacy_object->getProperty("sample_rate")) ==
               44100.0);
    PT_REQUIRE(legacy_object->getProperty("error_message").isVoid());

    // Non-finite numbers are rejected at the boundary.
    state.sample_rate = std::numeric_limits<double>::quiet_NaN();
    bool threw = false;
    try {
        (void)patchtray::device_state_json_ex(state);
    } catch (const std::invalid_argument&) {
        threw = true;
    }
    PT_REQUIRE(threw);
}

// --- 08: catalog-id parity with the documented Rust preimage scheme --------------
void test_08_catalog_id_parity() {
    // Expected values are pinned by the Rust-side scheme in
    // src-tauri/src/audio_config.rs: fields appended as "<len>:<field>\n",
    // SHA-256 over the UTF-8 preimage, "sha256:" + lowercase hex.
    PT_REQUIRE(patchtray::asio_catalog_id(
                   "Voicemeeter Potato Insert Virtual ASIO") ==
               "sha256:ab1fa8734fa0ee6996aa25d89d884197b56d693d2c3e3c16c1aed1d806344600");
    PT_REQUIRE(patchtray::split_catalog_id("wasapi_shared", "Windows Audio",
                                           "{in}", "{out}", "{container}") ==
               "sha256:edcba26debeca2eadfc2f61f7adf9b3295d929e83760a60e8b6792e9d14fec6a");
    // The split_descriptor fixture from the Rust tests.
    const std::string in_id =
        "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}";
    const std::string out_id =
        "{0.0.1.00000000}.{22222222-2222-2222-2222-222222222222}";
    const std::string container =
        "{33333333-3333-3333-3333-333333333333}";
    PT_REQUIRE(patchtray::split_catalog_id("wasapi_shared", "Windows Audio",
                                           in_id, out_id, container) ==
               "sha256:48224ca25269304edf6eb4910a99c056503026b627a8bbe568c93b5d7200cf2b");
    PT_REQUIRE(patchtray::split_catalog_id(
                   "wasapi_exclusive", "Windows Audio (Exclusive Mode)",
                   in_id, out_id, container) ==
               "sha256:637829a50c7c2fc58545b804478fd2d43335935b02f9e99b846a6351cc8e3617");
    PT_REQUIRE(patchtray::split_catalog_id("direct_sound", "DirectSound",
                                           in_id, out_id, container) ==
               "sha256:547f3da0ad1e12ccdfbe7b148142d9e4ee645a89a8d8b771a07629563ec4e9bb");
    // Determinism, prefix, and sensitivity to identity fields.
    PT_REQUIRE(patchtray::asio_catalog_id("Driver A") ==
               patchtray::asio_catalog_id("Driver A"));
    PT_REQUIRE(patchtray::asio_catalog_id("Driver A") !=
               patchtray::asio_catalog_id("Driver B"));
    const auto id = patchtray::asio_catalog_id("Driver A");
    PT_REQUIRE(id.rfind("sha256:", 0) == 0);
    PT_REQUIRE(id.size() == std::string("sha256:").size() + 64);
}

// --- 09: layout fingerprint determinism + normalization ----------------------------
void test_09_layout_fingerprint() {
    const auto base = patchtray::device_layout_fingerprint(
        {"In 1 L", "In 1 R"}, {"Out 1 L", "Out 1 R"});
    PT_REQUIRE(base.rfind("sha256:", 0) == 0);
    PT_REQUIRE(base == patchtray::device_layout_fingerprint(
                           {"In 1 L", "In 1 R"}, {"Out 1 L", "Out 1 R"}));
    // Trimming normalization: surrounding whitespace does not change it.
    PT_REQUIRE(base == patchtray::device_layout_fingerprint(
                           {" In 1 L ", "In 1 R"}, {"Out 1 L", " Out 1 R "}));
    // Directional counts and names participate.
    PT_REQUIRE(base != patchtray::device_layout_fingerprint(
                           {"In 1 L"}, {"Out 1 L", "Out 1 R"}));
    PT_REQUIRE(base != patchtray::device_layout_fingerprint(
                           {"In 1 L", "In 1 R"}, {"Out 1 L"}));
    PT_REQUIRE(base != patchtray::device_layout_fingerprint(
                           {"In 2 L", "In 1 R"}, {"Out 1 L", "Out 1 R"}));
}

// --- 10: VoiceMeeter Insert profile detection (section 3.6) -----------------------
void test_10_vm_profile_detection() {
    PT_REQUIRE(std::string(patchtray::vm_profile_for_asio_driver(
                   "Voicemeeter Insert Virtual ASIO")) == "banana_insert");
    PT_REQUIRE(std::string(patchtray::vm_profile_for_asio_driver(
                   "voicemeeter insert virtual asio")) == "banana_insert");
    PT_REQUIRE(std::string(patchtray::vm_profile_for_asio_driver(
                   "VOICEMEETER INSERT VIRTUAL ASIO")) == "banana_insert");
    PT_REQUIRE(std::string(patchtray::vm_profile_for_asio_driver(
                   "Voicemeeter Potato Insert Virtual ASIO")) == "potato_insert");
    PT_REQUIRE(std::string(patchtray::vm_profile_for_asio_driver(
                   "Voicemeeter POTATO Insert Virtual ASIO")) == "potato_insert");
    // Exact match only: prefixes/suffixes never match.
    for (const char* name : {"Voicemeeter Insert Virtual ASIO 2",
                             " Voicemeeter Insert Virtual ASIO",
                             "Voicemeeter AUX Insert Virtual ASIO",
                             "Some Other ASIO", ""}) {
        PT_REQUIRE(std::string(patchtray::vm_profile_for_asio_driver(name))
                       .empty());
    }
}

// --- Windows Audio names and the endpoints behind them ------------------------

struct ListedEndpoint {
    std::string id;
    juce::String name;
    bool readable = true;
};

// One direction of the device list of JUCE's WASAPI type, built the way
// WASAPIAudioIODeviceType::scan() does it in JUCE 8.0.14: endpoints that cannot
// be read are skipped, the default one goes to the front, and only then are
// repeated names numbered. JUCE as shipped can still repeat a name that way. Our
// copy does not (cases 20 and 21), but the mapping must be safe either way.
struct JuceList {
    explicit JuceList(const std::vector<ListedEndpoint>& endpoints,
                      const std::string& default_id = {}) {
        for (const auto& endpoint : endpoints) {
            if (!endpoint.readable) continue;
            const int index = endpoint.id == default_id ? 0 : -1;
            ids.insert(index, endpoint.id);
            names.insert(index, endpoint.name);
        }
        names.appendNumbersToDuplicates(false, false);
    }

    // The endpoint that createDevice() opens for a name: its first occurrence.
    std::string opened_by(const juce::String& name) const {
        return ids[names.indexOf(name)].toStdString();
    }

    juce::StringArray names;
    juce::StringArray ids;
};

std::unordered_map<std::string, juce::String> tokens_of(const JuceList& list) {
    return patchtray::engine_device::wasapi_creation_tokens(list.names,
                                                            list.ids);
}

void require_opens_itself(const JuceList& list, const std::string& id) {
    const auto tokens = tokens_of(list);
    const auto found = tokens.find(id);
    PT_REQUIRE_DETAIL(found != tokens.end(), id + " has no token");
    PT_REQUIRE_DETAIL(list.opened_by(found->second) == id,
                      id + " opens " + list.opened_by(found->second));
}

// --- 11: two identical outputs ---------------------------------------------------
void test_11_identical_outputs_stay_available() {
    const std::vector<ListedEndpoint> outputs{{"hdmi-a", "HDMI"},
                                              {"hdmi-b", "HDMI"},
                                              {"speakers", "Speakers"},
                                              {"headset", "Headset"}};
    // Every device is offered and opens itself, whichever one is the default.
    for (const char* default_id :
         {"", "hdmi-a", "hdmi-b", "speakers", "headset"}) {
        const JuceList list(outputs, default_id);
        PT_REQUIRE(tokens_of(list).size() == outputs.size());
        for (const auto& output : outputs) require_opens_itself(list, output.id);
    }

    // Why the names alone cannot tell: they are the same for either default,
    // while each of them opens the other device.
    const JuceList first(outputs, "hdmi-a");
    const JuceList second(outputs, "hdmi-b");
    PT_REQUIRE(first.names == second.names);
    PT_REQUIRE(tokens_of(first).at("hdmi-a") == "HDMI");
    PT_REQUIRE(tokens_of(first).at("hdmi-b") == "HDMI (2)");
    PT_REQUIRE(tokens_of(second).at("hdmi-a") == "HDMI (2)");
    PT_REQUIRE(tokens_of(second).at("hdmi-b") == "HDMI");

    // Each of them gets a route of its own.
    using patchtray::EndpointDirection;
    using patchtray::EndpointIdentity;
    std::vector<EndpointIdentity> endpoints;
    const auto add = [&endpoints](const std::string& id,
                                  EndpointDirection direction,
                                  const std::string& name) {
        EndpointIdentity endpoint;
        endpoint.endpoint_id = id;
        endpoint.direction = direction;
        endpoint.friendly_name = name;
        endpoints.push_back(std::move(endpoint));
    };
    add("mic", EndpointDirection::capture, "Mic");
    for (const auto& output : outputs) {
        add(output.id, EndpointDirection::render, output.name.toStdString());
    }
    const auto routes = patchtray::engine_device::independent_route_descriptors(
        endpoints, patchtray::pair_endpoints_by_container(endpoints),
        tokens_of(JuceList({{"mic", "Mic"}})), tokens_of(second));
    PT_REQUIRE(routes.size() == outputs.size());
    std::set<std::string> catalog_ids;
    for (const auto& route : routes) {
        PT_REQUIRE(second.opened_by(juce::String(route.output_endpoint_name)) ==
                   route.output_endpoint_id);
        catalog_ids.insert(route.catalog_id);
    }
    PT_REQUIRE(catalog_ids.size() == routes.size());
}

// --- 12: names that already look numbered ----------------------------------------
void test_12_numbered_names_never_open_another_device() {
    // The number JUCE adds to the last device repeats the first one's own name,
    // which createDevice() finds first. Only the last device is lost.
    const JuceList hidden({{"own", "HDMI (2)"}, {"a", "HDMI"}, {"b", "HDMI"}});
    PT_REQUIRE((hidden.names ==
                juce::StringArray{"HDMI (2)", "HDMI", "HDMI (2)"}));
    PT_REQUIRE(tokens_of(hidden).size() == 2);
    require_opens_itself(hidden, "own");
    require_opens_itself(hidden, "a");
    PT_REQUIRE(!tokens_of(hidden).contains("b"));

    // The other way round JUCE numbers it once more, and all three work.
    const JuceList cascade({{"a", "HDMI"}, {"b", "HDMI"}, {"own", "HDMI (2)"}});
    PT_REQUIRE((cascade.names ==
                juce::StringArray{"HDMI", "HDMI (2)", "HDMI (2) (2)"}));
    for (const char* id : {"a", "b", "own"}) require_opens_itself(cascade, id);

    // An empty name means "no device" to createDevice(), and an endpoint
    // without an ID cannot be identified. Neither affects the others.
    const JuceList nameless({{"x", ""}, {"", "Line"}, {"speakers", "Speakers"}});
    PT_REQUIRE(tokens_of(nameless).size() == 1);
    require_opens_itself(nameless, "speakers");

    // Lists that do not belong together are not used at all.
    PT_REQUIRE(patchtray::engine_device::wasapi_creation_tokens({"A", "B"}, {"a"})
                   .empty());
    PT_REQUIRE(patchtray::engine_device::wasapi_creation_tokens({}, {}).empty());
}

// --- 13: unreadable endpoints and changes between scans --------------------------
void test_13_unreadable_and_changed_endpoints() {
    // JUCE could not read one of the twins. The name "HDMI" now belongs to the
    // other one alone, and the unreadable one is not replaced by it.
    std::vector<ListedEndpoint> outputs{{"hdmi-a", "HDMI", false},
                                        {"hdmi-b", "HDMI"},
                                        {"speakers", "Speakers"}};
    for (const char* default_id : {"", "hdmi-a", "hdmi-b", "speakers"}) {
        const JuceList list(outputs, default_id);
        PT_REQUIRE(tokens_of(list).size() == 2);
        PT_REQUIRE(!tokens_of(list).contains("hdmi-a"));
        require_opens_itself(list, "hdmi-b");
        require_opens_itself(list, "speakers");
    }

    // A saved route follows its endpoint through every change: a new default, a
    // twin that arrives in front, another device that leaves.
    outputs = {{"hdmi-b", "HDMI"}, {"speakers", "Speakers"}};
    require_opens_itself(JuceList(outputs, "speakers"), "hdmi-b");
    outputs = {{"hdmi-a", "HDMI"}, {"hdmi-b", "HDMI"}, {"speakers", "Speakers"}};
    require_opens_itself(JuceList(outputs, "speakers"), "hdmi-b");
    require_opens_itself(JuceList(outputs, "hdmi-b"), "hdmi-b");
    outputs = {{"hdmi-a", "HDMI"}, {"hdmi-b", "HDMI"}};
    require_opens_itself(JuceList(outputs, "hdmi-a"), "hdmi-b");

    // Replaced by an identical device: same name, other endpoint, no token.
    outputs = {{"hdmi-c", "HDMI"}, {"speakers", "Speakers"}};
    PT_REQUIRE(!tokens_of(JuceList(outputs)).contains("hdmi-b"));
    require_opens_itself(JuceList(outputs), "speakers");
}

// --- 14: every list of up to four outputs ----------------------------------------
void test_14_every_small_device_list() {
    const std::array<juce::String, 4> names{"HDMI", "HDMI (2)", "HDMI (2) (2)",
                                            "Speakers"};
    int lists = 0;
    int left_out = 0;
    for (int count = 0; count <= 4; ++count) {
        // Four names, readable or not, for each endpoint.
        for (int code = 0; code < 1 << (3 * count); ++code) {
            std::vector<ListedEndpoint> outputs;
            for (int i = 0; i < count; ++i) {
                const int bits = code >> (3 * i);
                outputs.push_back({"id" + std::to_string(i),
                                   names[static_cast<std::size_t>(bits & 3)],
                                   (bits & 4) != 0});
            }
            for (int default_index = -1; default_index < count; ++default_index) {
                const JuceList list(outputs,
                                    "id" + std::to_string(default_index));
                const auto tokens = tokens_of(list);
                ++lists;
                for (const auto& output : outputs) {
                    const int position = list.ids.indexOf(output.id);
                    // Reachable: listed, and no earlier device has the name.
                    const bool reachable =
                        position >= 0 &&
                        list.names.indexOf(list.names[position]) == position;
                    PT_REQUIRE(tokens.contains(output.id) == reachable);
                    if (reachable) {
                        PT_REQUIRE(list.opened_by(tokens.at(output.id)) ==
                                   output.id);
                    } else if (position >= 0) {
                        ++left_out;
                    }
                }
            }
        }
    }
    PT_REQUIRE(lists == 1 + 8 * 2 + 64 * 3 + 512 * 4 + 4096 * 5);
    PT_REQUIRE(left_out > 0);
}

// --- 15: reading the endpoint IDs out of JUCE's type -----------------------------

// Has names only, like the device types of the other tests.
class NamesOnlyType : public juce::AudioIODeviceType {
public:
    NamesOnlyType() : juce::AudioIODeviceType("Windows Audio") {}
    void scanForDevices() override {}
    juce::StringArray getDeviceNames(bool input) const override {
        return input ? juce::StringArray{} : outputs;
    }
    int getDefaultDeviceIndex(bool) const override { return 0; }
    int getIndexOfDevice(juce::AudioIODevice*, bool) const override { return -1; }
    bool hasSeparateInputsAndOutputs() const override { return true; }
    juce::AudioIODevice* createDevice(const juce::String&,
                                      const juce::String&) override {
        return nullptr;
    }
    juce::StringArray outputs;
};

// The production function, compiled against a stand-in for JUCE's class. The
// real one can only be filled by a scan of the user's devices.
namespace stand_in {
namespace juce {
using ::juce::AudioIODeviceType;
using ::juce::ignoreUnused;
using ::juce::StringArray;
namespace WasapiClasses {
class WASAPIAudioIODeviceType final : public NamesOnlyType {
public:
    struct Devices {
        StringArray outputDeviceNames, outputDeviceIds;
        StringArray inputDeviceNames, inputDeviceIds;
    };
    Devices devices;
};
}  // namespace WasapiClasses
}  // namespace juce
#include "../src/juce/WasapiEndpointIds.inl"
}  // namespace stand_in

void test_15_endpoint_ids_of_juce_type() {
    juce::StringArray ids;
    {
        stand_in::juce::WasapiClasses::WASAPIAudioIODeviceType type;
        type.devices.outputDeviceIds = {"out-a", "out-b"};
        type.devices.inputDeviceIds = {"in-a"};
        using stand_in::patchtray::juce_wasapi_endpoint_ids;
        PT_REQUIRE(juce_wasapi_endpoint_ids(type, false, ids));
        PT_REQUIRE((ids == juce::StringArray{"out-a", "out-b"}));
        PT_REQUIRE(juce_wasapi_endpoint_ids(type, true, ids));
        PT_REQUIRE((ids == juce::StringArray{"in-a"}));
    }
    // JUCE's own types are recognised in every mode the engine uses. They are
    // not asked to scan, so they list nothing.
    for (const auto mode : {juce::WASAPIDeviceMode::shared,
                            juce::WASAPIDeviceMode::exclusive,
                            juce::WASAPIDeviceMode::sharedLowLatency}) {
        const std::unique_ptr<juce::AudioIODeviceType> type(
            juce::AudioIODeviceType::createAudioIODeviceType_WASAPI(mode));
        PT_REQUIRE(type != nullptr);
        for (const bool input : {false, true}) {
            ids = {"stale"};
            PT_REQUIRE(patchtray::juce_wasapi_endpoint_ids(*type, input, ids));
            PT_REQUIRE(ids.isEmpty());
        }
    }
    const NamesOnlyType other;
    PT_REQUIRE(!patchtray::juce_wasapi_endpoint_ids(other, false, ids));
}

// --- 16: a saved output in the engine --------------------------------------------
void test_16_saved_output_is_never_replaced() {
    AudioEngine engine{patchtray::AudioEngine::MessageThread::current_for_tests};
    auto& impl = *engine.impl_;
    NamesOnlyType type;
    std::vector<ListedEndpoint> present;
    impl.test_render_scan_hook = [&](juce::AudioIODeviceType*& used) {
        used = &type;
        patchtray::EndpointScanResult scan;
        scan.ok = true;
        for (const auto& output : present) {
            patchtray::EndpointIdentity endpoint;
            endpoint.endpoint_id = output.id;
            endpoint.direction = patchtray::EndpointDirection::render;
            endpoint.friendly_name = output.name.toStdString();
            scan.endpoints.push_back(std::move(endpoint));
        }
        return scan;
    };
    const auto refused_with = [&impl](const char* id) {
        const auto target = impl.resolve_shared_render_endpoint(id);
        PT_REQUIRE(!target.outcome.success);
        PT_REQUIRE(target.device_type == nullptr && target.render_token.isEmpty());
        return target.outcome.error_code;
    };
    const auto name_of = [&impl](const char* id) {
        const auto target = impl.resolve_shared_render_endpoint(id);
        PT_REQUIRE_DETAIL(target.outcome.success, target.outcome.error_message);
        return target.render_token;
    };
    using namespace patchtray::device_error_code;

    // This type cannot say which twin is which. Both are refused, and the
    // other device still opens.
    present = {{"hdmi-a", "HDMI"}, {"hdmi-b", "HDMI"}, {"speakers", "Speakers"}};
    type.outputs = {"HDMI", "HDMI (2)", "Speakers"};
    PT_REQUIRE(refused_with("hdmi-a") == kEndpointMappingChanged);
    PT_REQUIRE(refused_with("hdmi-b") == kEndpointMappingChanged);
    PT_REQUIRE(name_of("speakers") == "Speakers");

    // JUCE lists one device less, or one more, than the other scan.
    type.outputs = {"Speakers"};
    PT_REQUIRE(refused_with("hdmi-a") == kEndpointMappingChanged);
    PT_REQUIRE(name_of("speakers") == "Speakers");
    type.outputs = {"New", "Speakers", "HDMI", "HDMI (2)"};
    PT_REQUIRE(name_of("speakers") == "Speakers");

    // Unplugged: the remaining twin has the same name, but is not opened.
    present = {{"hdmi-b", "HDMI"}, {"speakers", "Speakers"}};
    type.outputs = {"HDMI", "Speakers"};
    PT_REQUIRE(refused_with("hdmi-a") == kDeviceNotFound);
    PT_REQUIRE(name_of("hdmi-b") == "HDMI");
    impl.test_render_scan_hook = nullptr;
}

// --- 17: DirectSound GUID correlation helper (pure) -------------------------------------
void test_17_direct_sound_lookup() {
    using patchtray::engine_device::DirectSoundDevice;
    using patchtray::engine_device::find_direct_sound_device;
    const std::vector<DirectSoundDevice> devices{
        {"{D5111111-2222-4333-8444-555566667777}", "Microphone"},
        {"{D5AAAAAA-BBBB-4CCC-8DDD-EEEEFFFF0000}", "Speakers (2)"},
    };
    const auto* mic = find_direct_sound_device(
        devices, "d5111111-2222-4333-8444-555566667777");  // case/braces normalize
    PT_REQUIRE(mic != nullptr);
    PT_REQUIRE(mic->juce_name == "Microphone");
    const auto* spk = find_direct_sound_device(
        devices, "  {D5AAAAAA-BBBB-4CCC-8DDD-EEEEFFFF0000} ");
    PT_REQUIRE(spk != nullptr);
    PT_REQUIRE(spk->juce_name == "Speakers (2)");
    PT_REQUIRE(find_direct_sound_device(
                   devices, "{FFFFFFFF-FFFF-4FFF-8FFF-FFFFFFFFFFFF}") == nullptr);
    PT_REQUIRE(find_direct_sound_device(devices, "") == nullptr);
    PT_REQUIRE(find_direct_sound_device(devices, "not a guid") == nullptr);
}

struct NamedTest {
    const char* name;
    void (*function)();
};

}  // namespace

int patchtray_run_device_catalog_tests() {
    const std::array<NamedTest, 21> tests{{
        {"01 backend <-> exact JUCE type-name mapping",
         test_01_backend_type_mapping},
        {"02 per-backend request construction without name identity",
         test_02_open_params_all_backends},
        {"03 session surface: ASIO callback vs one full-duplex split device",
         test_03_callback_ownership_shapes},
        {"04 device channel ceiling boundary (63 ok / 65 rejected, V5)",
         test_04_device_channel_ceiling_boundary},
        {"05 command dispatch proves old discriminants unmoved",
         test_05_command_dispatch_stability},
        {"06 catalog JSON round-trip with escaped/non-ASCII names",
         test_06_catalog_json_roundtrip},
        {"07 capabilities + extended device state JSON shapes",
         test_07_capabilities_and_state_json},
        {"08 catalog-id parity with the Rust preimage scheme",
         test_08_catalog_id_parity},
        {"09 layout fingerprint determinism + normalization",
         test_09_layout_fingerprint},
        {"10 VoiceMeeter Insert profile detection",
         test_10_vm_profile_detection},
        {"11 identical outputs are all offered and open themselves",
         test_11_identical_outputs_stay_available},
        {"12 numbered names never open another device",
         test_12_numbered_names_never_open_another_device},
        {"13 unreadable and changed endpoints affect no other device",
         test_13_unreadable_and_changed_endpoints},
        {"14 every list of up to four outputs maps exactly",
         test_14_every_small_device_list},
        {"15 endpoint IDs are read from JUCE's own device type",
         test_15_endpoint_ids_of_juce_type},
        {"16 a saved output is refused, never replaced",
         test_16_saved_output_is_never_replaced},
        {"17 DirectSound GUID correlation helper",
         test_17_direct_sound_lookup},
        {"18 JUCE leaves out a direction that was not requested",
         patchtray_test_juce_wasapi_omitted_direction},
        {"19 headphone copy and independent route open nothing else",
         patchtray_test_juce_wasapi_engine_devices},
        {"20 numbers that collide with a device's own name",
         patchtray_test_juce_wasapi_colliding_numbers},
        {"21 every small device list through JUCE's own scan",
         patchtray_test_juce_wasapi_every_small_list},
    }};

    int passed = 0;
    int failed = 0;
    for (const auto& test : tests) {
        std::cout << "[ RUN      ] " << test.name << '\n';
        try {
            test.function();
            ++passed;
            std::cout << "[       OK ] " << test.name << '\n';
        } catch (const TestFailure& error) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name << "\n  "
                      << error.what() << '\n';
        } catch (const std::exception& error) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name
                      << "\n  unexpected exception: " << error.what() << '\n';
        } catch (...) {
            ++failed;
            std::cout << "[  FAILED  ] " << test.name
                      << "\n  unexpected non-standard exception\n";
        }
    }
    std::cout << "[==========] " << tests.size() << " device catalog cases: "
              << passed << " passed, " << failed << " failed\n";
    return failed == 0 ? 0 : 1;
}
