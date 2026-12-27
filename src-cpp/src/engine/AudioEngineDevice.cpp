// General device layer: structured catalog over the five supported backends
// (general-device-io plan section 3.1), lazy capability probing (3.2),
// format negotiation revalidation (3.5), and the Phase 1 single-node
// open/apply flow for one logical device — one ASIO driver with one callback,
// or one same-container WASAPI/DirectSound endpoint pair that identifies two
// endpoints but owns ONE full-duplex JUCE device and ONE engine callback
// inside a SplitDuplexSession. An explicitly selected INDEPENDENT pair (WASAPI
// shared, different containers) uses the same session and transaction path; see
// classify_endpoint_route().
//
// THREADING: enumerate/probe/apply arrive on the control thread. COM scans
// (IMMDeviceEnumerator, DirectSound enumeration, JUCE scanForDevices) run
// only here and on the JUCE message thread — NEVER on an audio callback.
// Device open/close/probe-instantiation is marshalled to the message thread
// (COM thread affinity, same rule as the old ASIO-only path).

#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "MessageThreadHelpers.h"
#include "JsonUtils.h"
#include "WindowsEndpointIdentity.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <iterator>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>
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

using engine_detail::dbg_log;
using engine_detail::dbg_logf;
using engine_detail::safe_call_async;

// Defined in src/juce/WasapiEndpointIds.inl, inside our copy of JUCE's audio
// module.
bool juce_wasapi_endpoint_ids(const juce::AudioIODeviceType& type,
                              bool want_input, juce::StringArray& ids);

// --- Externally linkable helpers --------------------------------------------
// These live outside the anonymous namespace (same TU, no new files) so
// tests/DeviceCatalogTests.cpp can exercise the pure correlation logic
// without hardware. Everything else in this file stays anonymous.

namespace engine_device {

// Endpoint ID -> the name that makes JUCE's WASAPI type open that endpoint.
//
// `names` is getDeviceNames() of one direction and `ids` the endpoint ID behind
// each name, both from the table that createDevice() uses. The names alone are
// not enough: JUCE moves the default (eMultimedia) endpoint to the front and
// then numbers repeated names, so two identical outputs give the same two names
// in either order.
//
// createDevice() opens the first device with a matching name. A device whose
// name already appears earlier in the list could not be reached and is left out.
// Our copy of JUCE avoids such names (src/juce/WasapiDeviceNumbers.inl).
std::unordered_map<std::string, juce::String> wasapi_creation_tokens(
    const juce::StringArray& names, const juce::StringArray& ids) {
    std::unordered_map<std::string, juce::String> tokens;
    if (names.size() != ids.size()) return tokens;
    for (int i = 0; i < names.size(); ++i) {
        // An empty name means "no device" to createDevice().
        if (ids[i].isEmpty() || names[i].isEmpty() ||
            names.indexOf(names[i]) != i) {
            continue;
        }
        tokens.emplace(ids[i].toStdString(), names[i]);
    }
    return tokens;
}

// One DirectSound device from the replicated enumeration (see
// scan_direct_sound_devices below): canonical endpoint-GUID string plus the
// deduplicated JUCE creation token.
struct DirectSoundDevice {
    std::string guid;        // canonical GUID string (zero GUID never matches)
    juce::String juce_name;  // deduplicated creation token
};

const DirectSoundDevice* find_direct_sound_device(
    const std::vector<DirectSoundDevice>& devices,
    const std::string& direct_sound_guid) {
    const std::string wanted = normalize_guid_string(direct_sound_guid);
    if (wanted.empty()) {
        return nullptr;
    }
    for (const auto& device : devices) {
        if (device.guid == wanted) {
            return &device;
        }
    }
    return nullptr;
}

// One duplex descriptor for every capture/render combination that is not
// already a same-container pair. Endpoints without a resolved JUCE token are
// left out because they could not be opened by exact identity.
//
// Two ends of one known virtual cable also get a row, but not a duplex one: it says
// that this combination exists and why it cannot be chosen. It is also where the
// app learns the name of the other end.
std::vector<DeviceDescriptor> independent_route_descriptors(
    const std::vector<EndpointIdentity>& endpoints,
    const std::vector<EndpointPair>& pairs,
    const std::unordered_map<std::string, juce::String>& capture_tokens,
    const std::unordered_map<std::string, juce::String>& render_tokens) {
    const auto already_paired = [&pairs](const EndpointIdentity& capture,
                                         const EndpointIdentity& render) {
        return std::any_of(
            pairs.begin(), pairs.end(), [&](const EndpointPair& pair) {
                return pair.kind == PairKind::duplex &&
                       pair.capture.endpoint_id == capture.endpoint_id &&
                       pair.render.endpoint_id == render.endpoint_id;
            });
    };
    constexpr auto backend = DeviceBackend::wasapi_shared;
    std::vector<DeviceDescriptor> descriptors;
    for (const auto& capture : endpoints) {
        if (capture.direction != EndpointDirection::capture) continue;
        const auto capture_token = capture_tokens.find(capture.endpoint_id);
        if (capture_token == capture_tokens.end()) continue;
        for (const auto& render : endpoints) {
            if (render.direction != EndpointDirection::render) continue;
            const auto render_token = render_tokens.find(render.endpoint_id);
            if (render_token == render_tokens.end() ||
                already_paired(capture, render)) {
                continue;
            }
            DeviceDescriptor descriptor;
            descriptor.backend = backend;
            descriptor.juce_type_name = device_backend_juce_type_name(backend);
            descriptor.display_name =
                capture.friendly_name + " + " + render.friendly_name;
            descriptor.input_endpoint_id = capture.endpoint_id;
            descriptor.output_endpoint_id = render.endpoint_id;
            descriptor.container_id = independent_route_container_id(
                capture.endpoint_id, render.endpoint_id);
            descriptor.input_endpoint_name = capture_token->second.toStdString();
            descriptor.output_endpoint_name = render_token->second.toStdString();
            descriptor.input_virtual_cable = capture.virtual_cable;
            descriptor.output_virtual_cable = render.virtual_cable;
            descriptor.duplex = !is_virtual_cable_loop(capture, render);
            if (!descriptor.duplex) {
                descriptor.unavailable_reason =
                    device_error_code::kVirtualCableLoop;
            }
            descriptor.catalog_id = split_catalog_id(
                device_backend_wire_name(backend), descriptor.juce_type_name,
                descriptor.input_endpoint_id, descriptor.output_endpoint_id,
                descriptor.container_id);
            descriptors.push_back(std::move(descriptor));
        }
    }
    return descriptors;
}

}  // namespace engine_device

namespace {

constexpr auto kAsioTypeName = "ASIO";

// Retry delay hint (milliseconds) attached to recoverable device errors
// (device vanished / driver fault / in use). The frontend owns reconnect
// timing; native only reports the hint. -1 (JSON null) means "no retry".
constexpr int kRecoverableErrorRetryMs = 1000;

// How long an independent route may take to deliver its first input after both
// devices have started. Priming normally takes well under 100 ms, and JUCE
// abandons a capture stream that stays silent for one second.
constexpr std::chrono::milliseconds kInputStreamTimeout{1500};
constexpr int kInputCheckIntervalMs = 10;

std::string rate_text(double sample_rate) {
    const auto rounded = static_cast<long long>(std::llround(sample_rate));
    return std::abs(sample_rate - static_cast<double>(rounded)) < 0.05
               ? std::to_string(rounded)
               : juce::String(sample_rate, 1).toStdString();
}

// The part of the user's selection that a recovered session does not run at,
// such as "44100 Hz" or "44100 Hz / 256 samples". Empty when nothing is missing.
std::string missing_selection(double selected_rate, int selected_block,
                              double rate, int block) {
    std::string missing;
    if (selected_rate > 0.0 && std::abs(selected_rate - rate) > 0.5) {
        missing = rate_text(selected_rate) + " Hz";
    }
    if (selected_block > 0 && selected_block != block) {
        if (!missing.empty()) missing += " / ";
        missing += std::to_string(selected_block) + " samples";
    }
    return missing;
}

// --- SEH guard for device_manager.initialise() -----------------------------
// 0xc0000005 (STATUS_ACCESS_VIOLATION) is a structured exception, NOT a C++
// exception. Under /EHsc, catch(...) cannot catch it; only __try/__except can.
// JUCE does not SEH-protect the driver COM calls inside initialise()
// (asioObject->init/getChannels/createBuffers/setSampleRate), so a driver
// fault there is an unconditional process kill. This wrapper converts that
// fault into a logged, survivable error.
//
// MSVC C2712: a function containing __try/__except cannot own C++ objects
// with destructors. So call_initialise_impl owns the juce::String result and
// converts it to a std::string out-param; seh_initialise is a pure SEH frame
// holding only POD/pointers/references.
//
// Returns true on success (init_error_out populated), false on SEH fault
// (init_error_out set to a diagnostic string; the caller MUST treat the
// device as unusable and run post-fault recovery).

static bool call_initialise_impl(juce::AudioDeviceManager* dm,
                                 int max_inputs,
                                 int max_outputs,
                                 const juce::AudioDeviceManager::AudioDeviceSetup* setup,
                                 std::string& init_error_out) {
    // The device manager must never choose a device. Without these two calls,
    // selecting the ASIO type loads the default driver, and JUCE remembers that
    // one as the user's choice: when the open driver disappears, it opens the
    // remembered one, any other ASIO driver, or the default Windows devices in
    // its place. With zero channels and no remembered choice it has nothing to
    // open here, and later only the exact name from `setup`.
    dm->initialiseWithDefaultDevices(0, 0);
    dm->setCurrentAudioDeviceType(kAsioTypeName, false);
    const juce::String err = dm->initialise(max_inputs, max_outputs, nullptr, false,
                                            juce::String(), setup);
    init_error_out = err.toStdString();
    return true;  // reached the return statement => no SEH fault
}

static bool seh_initialise(juce::AudioDeviceManager* dm,
                           int max_inputs,
                           int max_outputs,
                           const juce::AudioDeviceManager::AudioDeviceSetup* setup,
                           std::string& init_error_out) noexcept {
    __try {
        return call_initialise_impl(dm, max_inputs, max_outputs, setup, init_error_out);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        char buf[256];
        // Backend-neutral diagnostics (section 4.1 item 5); the stable
        // error_code — not this prose — drives human copy (Rust side).
        std::snprintf(buf, sizeof(buf),
                      "audio driver faulted inside device initialise (SEH 0x%08lX). "
                      "The driver may need a manual reset.", static_cast<unsigned long>(code));
        init_error_out = buf;
        dbg_logf("seh_initialise: CAUGHT SEH 0x%08lX inside device_manager.initialise",
                 static_cast<unsigned long>(code));
        return false;
    }
}

// --- RAII guard to manage device_switch_in_progress --------------------------
struct SwitchInProgressGuard {
    std::atomic<bool>& flag;
    bool active;
    SwitchInProgressGuard(std::atomic<bool>& f, bool act) : flag(f), active(act) {
        if (active) {
            flag.store(true, std::memory_order_release);
        }
    }
    ~SwitchInProgressGuard() {
        if (active) {
            flag.store(false, std::memory_order_release);
        }
    }
    SwitchInProgressGuard(const SwitchInProgressGuard&) = delete;
    SwitchInProgressGuard& operator=(const SwitchInProgressGuard&) = delete;
};

// --- SEH guards for closeAudioDevice and createDevice probe -----------------

static void call_close_audio_device_impl(juce::AudioDeviceManager* dm) {
    dm->closeAudioDevice();
}

static bool seh_close_audio_device(juce::AudioDeviceManager* dm) noexcept {
    __try {
        call_close_audio_device_impl(dm);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        dbg_logf("seh_close_audio_device: CAUGHT SEH 0x%08lX inside closeAudioDevice()",
                 static_cast<unsigned long>(code));
        return false;
    }
}

// --- Full lazy probe (section 3.2) ------------------------------------------
// The stereo cap is gone (section 4.1 item 6): a probe reports the COMPLETE
// driver-reported channel name arrays (truncated only at the
// kDeviceChannelsPerDirection ceiling) plus rates, buffer sizes, defaults,
// and control-panel availability.

struct DeviceProbe {
    std::vector<std::string> input_names;
    std::vector<std::string> output_names;
    std::vector<double> sample_rates;
    std::vector<int> buffer_sizes;
    double current_sample_rate = 0.0;
    int default_buffer_size = 0;
    bool has_control_panel = false;
    bool success = false;
};

static void copy_channel_names(const juce::StringArray& names,
                               std::vector<std::string>& out) {
    const int count = juce::jmin(
        names.size(), patchtray::safety_limits::kDeviceChannelsPerDirection);
    out.reserve(static_cast<std::size_t>(count));
    for (int i = 0; i < count; ++i) {
        out.push_back(names[i].toStdString());
    }
}

// Collects the set bits of a device active-channel mask into absolute channel
// indices, bounded by the per-direction ceiling. Used to publish a duplex
// session's ACTUAL negotiated layout (the masks JUCE reports after open).
static std::vector<int> active_channel_indices(const juce::BigInteger& mask) {
    std::vector<int> indices;
    for (int channel = 0;
         channel < patchtray::safety_limits::kDeviceChannelsPerDirection;
         ++channel) {
        if (mask[channel]) {
            indices.push_back(channel);
        }
    }
    return indices;
}

static void inspect_probe_device_impl(juce::AudioIODevice* dev,
                                      DeviceProbe* result) {
    if (dev == nullptr || result == nullptr) return;
    copy_channel_names(dev->getInputChannelNames(), result->input_names);
    copy_channel_names(dev->getOutputChannelNames(), result->output_names);
    for (const double rate : dev->getAvailableSampleRates()) {
        result->sample_rates.push_back(rate);
    }
    for (const int size : dev->getAvailableBufferSizes()) {
        result->buffer_sizes.push_back(size);
    }
    result->current_sample_rate = dev->getCurrentSampleRate();
    result->default_buffer_size = dev->getDefaultBufferSize();
    result->has_control_panel = dev->hasControlPanel();
    result->success = true;
}

// Owns the created device across the SEH boundary: if
// inspect_probe_device_impl throws (e.g. bad_alloc in copy_channel_names /
// push_back), the __except handler must still free the AudioIODevice (buffers
// + COM refs) instead of leaking it. The raw pointer is deliberately declared
// BEFORE the __try — __try/__except forbids locals that require unwinding
// (C2712), so no unique_ptr or other RAII local may cross the boundary here.
static bool seh_probe_device(juce::AudioIODeviceType* type,
                             const juce::String* output_name,
                             const juce::String* input_name,
                             DeviceProbe* result) noexcept {
    juce::AudioIODevice* dev = nullptr;
    __try {
        dev = type->createDevice(*output_name, *input_name);
        if (dev != nullptr) {
            inspect_probe_device_impl(dev, result);
        }
        delete dev;
        dev = nullptr;
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        delete dev;  // free the partially-probed device on the fault path
        dbg_logf("seh_probe_device: CAUGHT SEH 0x%08lX inside type->createDevice()",
                 static_cast<unsigned long>(code));
        return false;
    }
}

static bool seh_inspect_probe_device(juce::AudioIODevice* device,
                                     DeviceProbe* result) noexcept {
    __try {
        inspect_probe_device_impl(device, result);
        return true;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        const DWORD code = GetExceptionCode();
        dbg_logf("seh_inspect_probe_device: CAUGHT SEH 0x%08lX while reading the open device",
                 static_cast<unsigned long>(code));
        return false;
    }
}

// --- WASAPI token resolution (uses engine_device::wasapi_creation_tokens) -----

#if PATCHTRAY_NATIVE_TESTS || PATCHTRAY_SESSION_FIXTURE
// TEST ONLY. The in-memory device types have names but no endpoint IDs. A name
// stands for an endpoint only if it occurs once on both sides.
juce::StringArray endpoint_ids_by_name(
    const juce::StringArray& names, bool want_input,
    const std::vector<EndpointIdentity>& endpoints) {
    juce::StringArray ids;
    for (const auto& name : names) {
        juce::StringArray matches;
        for (const auto& endpoint : endpoints) {
            if ((endpoint.direction == EndpointDirection::capture) ==
                    want_input &&
                name == juce::String::fromUTF8(endpoint.friendly_name.c_str())) {
                matches.add(endpoint.endpoint_id);
            }
        }
        const bool unique = matches.size() == 1 &&
                            std::count(names.begin(), names.end(), name) == 1;
        ids.add(unique ? matches[0] : juce::String());
    }
    return ids;
}
#endif

// Resolves endpoint_id -> current JUCE creation token for one WASAPI backend
// and direction, from the type's latest scan. An endpoint without a token is
// never opened: the catalog leaves it out and an apply or reconnect fails.
// `endpoints` is the whole helper scan (both directions).
std::unordered_map<std::string, juce::String> resolve_wasapi_tokens(
    juce::AudioIODeviceType* type,
    bool want_input,
    const std::vector<EndpointIdentity>& endpoints) {
    const auto names = type->getDeviceNames(want_input);
    juce::StringArray ids;
    if (!juce_wasapi_endpoint_ids(*type, want_input, ids)) {
#if PATCHTRAY_NATIVE_TESTS || PATCHTRAY_SESSION_FIXTURE
        ids = endpoint_ids_by_name(names, want_input, endpoints);
#endif
    }
    auto tokens = engine_device::wasapi_creation_tokens(names, ids);
    for (const auto& endpoint : endpoints) {
        if ((endpoint.direction == EndpointDirection::capture) != want_input ||
            tokens.contains(endpoint.endpoint_id)) {
            continue;
        }
        // Not in JUCE's list (it changed between the scans, or the endpoint
        // could not be read), or hidden there by an equal name.
        dbg_logf("resolve_wasapi_tokens: %s endpoint \"%s\" left out "
                 "(type=%s listed=%d)",
                 endpoint_direction_name(endpoint.direction),
                 endpoint.friendly_name.c_str(),
                 type->getTypeName().toRawUTF8(),
                 ids.contains(juce::String(endpoint.endpoint_id)) ? 1 : 0);
    }
    return tokens;
}

// --- DirectSound enumeration (control/message thread only) -------------------
// JUCE's DirectSound type hides the device GUIDs, so the deterministic
// Core Audio endpoint -> JUCE DirectSound device correlation (section 3.1,
// PKEY_AudioEndpoint_GUID) replicates JUCE's enumeration + dedup:
// desc.trim(), empty skipped, case-sensitive " (n)" suffixing from n=2
// (juce_DirectSound_windows.cpp:1079-1096). dsound.dll is loaded dynamically
// exactly like JUCE does; a missing DLL yields an empty scan, never a crash.

#if defined(_WIN32)

using LpdsEnumCallbackW = BOOL(WINAPI*)(LPGUID, LPCWSTR, LPCWSTR, LPVOID);
using DirectSoundEnumerateFn = HRESULT(WINAPI*)(LpdsEnumCallbackW, LPVOID);

struct DirectSoundScanContext {
    juce::StringArray names;
    std::vector<engine_device::DirectSoundDevice>* devices;
};

BOOL WINAPI direct_sound_enum_callback(LPGUID guid, LPCWSTR description,
                                       LPCWSTR /*module*/, LPVOID context) {
    auto* scan = static_cast<DirectSoundScanContext*>(context);
    juce::String desc = juce::String(description).trim();
    if (desc.isEmpty()) {
        return TRUE;  // JUCE skips empty descriptions (order unaffected)
    }
    GUID zeroed{};
    const GUID value = guid != nullptr ? *guid : zeroed;
    engine_device::DirectSoundDevice device;
    device.guid = guid_from_memory_bytes(
        reinterpret_cast<const std::uint8_t*>(&value), sizeof(value));
    // JUCE's exact dedup: case-sensitive contains, re-checking the suffixed
    // candidate, numbering from 2 per original description.
    const juce::String original = desc;
    int suffix = 2;
    while (scan->names.contains(desc)) {
        desc = original + " (" + juce::String(suffix++) + ")";
    }
    scan->names.add(desc);
    device.juce_name = desc;
    scan->devices->push_back(std::move(device));
    return TRUE;
}

void scan_direct_sound_direction(
    DirectSoundEnumerateFn enumerate,
    std::vector<engine_device::DirectSoundDevice>& devices) {
    if (enumerate == nullptr) {
        return;
    }
    DirectSoundScanContext context;
    context.devices = &devices;
    enumerate(&direct_sound_enum_callback, &context);
}

#endif  // defined(_WIN32)

struct DirectSoundScan {
    std::vector<engine_device::DirectSoundDevice> outputs;
    std::vector<engine_device::DirectSoundDevice> inputs;
};

DirectSoundScan scan_direct_sound_devices() {
    DirectSoundScan scan;
#if defined(_WIN32)
    const HMODULE dsound = LoadLibraryW(L"dsound.dll");
    if (dsound == nullptr) {
        dbg_log("scan_direct_sound_devices: dsound.dll unavailable");
        return scan;
    }
    const auto output_enum = reinterpret_cast<DirectSoundEnumerateFn>(
        reinterpret_cast<void*>(GetProcAddress(dsound, "DirectSoundEnumerateW")));
    const auto input_enum = reinterpret_cast<DirectSoundEnumerateFn>(
        reinterpret_cast<void*>(GetProcAddress(dsound, "DirectSoundCaptureEnumerateW")));
    scan_direct_sound_direction(output_enum, scan.outputs);
    scan_direct_sound_direction(input_enum, scan.inputs);
    FreeLibrary(dsound);
#endif
    return scan;
}

// --- Descriptor JSON parsing -------------------------------------------------

bool parse_backend_wire(const std::string& wire, DeviceBackend& out) {
    for (const DeviceBackend candidate :
         {DeviceBackend::asio, DeviceBackend::wasapi_shared,
          DeviceBackend::wasapi_exclusive,
          DeviceBackend::wasapi_low_latency,
          DeviceBackend::direct_sound}) {
        if (wire == device_backend_wire_name(candidate)) {
            out = candidate;
            return true;
        }
    }
    return false;
}

bool parse_descriptor_json(const juce::var& parsed, DeviceDescriptor& out) {
    auto* obj = parsed.getDynamicObject();
    if (obj == nullptr) {
        return false;
    }
    DeviceDescriptor descriptor;
    descriptor.backend = DeviceBackend::unknown;
    const auto backend_value = obj->getProperty("backend");
    if (!backend_value.isString() ||
        !parse_backend_wire(backend_value.toString().toStdString(),
                            descriptor.backend)) {
        return false;
    }
    descriptor.juce_type_name =
        json_string(parsed, "juce_type_name").toStdString();
    descriptor.display_name = json_string(parsed, "display_name").toStdString();
    descriptor.input_endpoint_id =
        json_string(parsed, "input_endpoint_id").toStdString();
    descriptor.output_endpoint_id =
        json_string(parsed, "output_endpoint_id").toStdString();
    descriptor.container_id =
        json_string(parsed, "container_id").toStdString();
    descriptor.input_endpoint_name =
        json_string(parsed, "input_endpoint_name").toStdString();
    descriptor.output_endpoint_name =
        json_string(parsed, "output_endpoint_name").toStdString();
    descriptor.input_direct_sound_guid =
        json_string(parsed, "input_direct_sound_guid").toStdString();
    descriptor.output_direct_sound_guid =
        json_string(parsed, "output_direct_sound_guid").toStdString();
    descriptor.duplex = json_bool(parsed, "duplex", false);
    descriptor.unavailable_reason =
        json_string(parsed, "unavailable_reason").toStdString();
    // The identity hash is recomputed from identity fields, never trusted.
    if (descriptor.backend == DeviceBackend::asio) {
        descriptor.catalog_id = asio_catalog_id(descriptor.display_name);
    } else {
        descriptor.catalog_id = split_catalog_id(
            device_backend_wire_name(descriptor.backend),
            descriptor.juce_type_name, descriptor.input_endpoint_id,
            descriptor.output_endpoint_id, descriptor.container_id);
    }
    out = std::move(descriptor);
    return true;
}

std::string capabilities_error_json(const std::string& catalog_id,
                                    std::uint64_t capability_revision,
                                    const char* error_code) {
    auto root = juce::var(new juce::DynamicObject());
    auto* object = root.getDynamicObject();
    object->setProperty("catalog_id",
                        juce::String::fromUTF8(catalog_id.data(),
                                               static_cast<int>(catalog_id.size())));
    object->setProperty("capability_revision",
                        static_cast<juce::int64>(capability_revision));
    object->setProperty("error", juce::String(error_code));
    return json_to_string(root);
}

std::vector<int> big_integer_to_channels(const juce::BigInteger& mask) {
    std::vector<int> channels;
    for (int i = 0; i <= mask.getHighestBit(); ++i) {
        if (mask[i]) {
            channels.push_back(i);
        }
    }
    return channels;
}

}  // namespace

// --- Exact-type lookup (spec section 3.1; section 4.1 item 1) ---------------

juce::AudioIODeviceType* AudioEngine::Impl::device_type_for_backend(
    DeviceBackend backend) {
    const char* wanted = device_backend_juce_type_name(backend);
    if (wanted == nullptr || *wanted == '\0') {
        return nullptr;
    }
    for (auto* type : device_manager.getAvailableDeviceTypes()) {
        if (type != nullptr && type->getTypeName().equalsIgnoreCase(wanted)) {
            if (std::find(observed_device_types.begin(), observed_device_types.end(), type) ==
                observed_device_types.end()) {
                type->addListener(this);
                observed_device_types.push_back(type);
            }
            return type;
        }
    }
    return nullptr;
}

void AudioEngine::Impl::prune_stale_cadence_cache_entries() {
    // Runs on the thread that bumped endpoint_topology_generation (JUCE's
    // device-list listener thread — never the audio callback thread). The
    // mutex arbitrates against the message-thread probe writers
    // (start_exclusive_cadence_probe_or_publish / its result_sink), and
    // result_sink drops stale-topology results BEFORE touching the map, so
    // erase-while-writing is safe.
    std::lock_guard<std::mutex> lock(exclusive_cadence_cache_mutex);
    const std::uint64_t topology =
        endpoint_topology_generation.load(std::memory_order_acquire);
    for (auto it = exclusive_cadence_cache.begin();
         it != exclusive_cadence_cache.end();) {
        if (it->second.topology_generation != topology) {
            // Same invalidation the clear-on-access paths apply, plus the
            // node itself is reclaimed (2-15 KB of probe history per entry).
            it = exclusive_cadence_cache.erase(it);
        } else {
            ++it;
        }
    }
}

void AudioEngine::Impl::audioDeviceListChanged() {
    device_list_changed.store(true, std::memory_order_release);
    dbg_logf("audioDeviceListChanged: topology change observed");
    // Legacy qualification compatibility: invalidate every empirical cadence
    // verdict on an endpoint topology change by bumping the generation —
    // entries from older generations are ignored, never trusted. A replug,
    // endpoint-list change, or likely driver reinstall requalifies formats;
    // a plain catalog rescan (catalog_revision) deliberately does not.
    endpoint_topology_generation.fetch_add(1, std::memory_order_acq_rel);
    // Reclaim outer-map entries from older generations NOW, on this thread,
    // instead of leaving them retained until their next access (entries never
    // accessed again — e.g. after an unplug — would otherwise keep their
    // probe history forever).
    prune_stale_cadence_cache_entries();
    // Cancel any in-flight cadence probe. The temporary session's close must
    // run on the JUCE message thread (COM affinity), so marshal when this
    // listener fires from another thread.
    const auto cancel_probe = [alive = this->alive, this] {
        if (!alive->load(std::memory_order_acquire)) return;
        if (exclusive_cadence_probe_job) {
            exclusive_cadence_probe_job->cancel();
            exclusive_cadence_probe_job.reset();
        }
        if (pending_exclusive_cadence_apply) {
            const auto pending = pending_exclusive_cadence_apply;
            if (pending->job) pending->job->cancel();
            pending_exclusive_cadence_apply.reset();
            fail_apply_with_rollback_on_message_thread(
                pending->transaction, pending->snapshot, pending->params,
                device_error_code::kDeviceNotFound,
                "endpoint topology changed during exclusive cadence "
                "qualification");
        }
    };
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        safe_call_async(mm, cancel_probe);
    } else {
        cancel_probe();
    }
    push_event(Event{EVENT_STATUS, 0, "audio device list changed"});
}

// --- Structured catalog enumeration (spec sections 3.1/3.2, 5.1) ------------

void AudioEngine::Impl::enumerate_devices() {
    // Control-thread entry: bump the process-local revision (invalidating
    // prior capability revisions, V27) and marshal the catalog build to the
    // message thread. All JUCE type scans and COM endpoint scans then run on
    // ONE thread, so enumerate can never race probe/open on JUCE's internal
    // scanned device lists. Fire-and-forget: a superseding enumerate makes
    // the queued build no-op.
    const std::uint64_t revision =
        catalog_revision.fetch_add(1, std::memory_order_acq_rel) + 1;
    dbg_logf("enumerate_devices: requested revision=%llu",
             static_cast<unsigned long long>(revision));
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        safe_call_async(mm, [alive = this->alive, this, revision] {
            if (!alive->load(std::memory_order_acquire)) return;
            if (catalog_revision.load(std::memory_order_acquire) != revision) {
                dbg_logf("enumerate_devices: superseded build (revision=%llu), no-op",
                         static_cast<unsigned long long>(revision));
                return;
            }
            enumerate_devices_on_message_thread(revision);
        });
    } else {
        enumerate_devices_on_message_thread(revision);
    }
}

void AudioEngine::Impl::enumerate_devices_on_message_thread(
    std::uint64_t revision) {
    std::vector<DeviceDescriptor> descriptors;

    // ASIO: one duplex descriptor per driver. scanForDevices reads the driver
    // list from the registry; it does NOT instantiate any driver (lazy
    // probing, section 3.2). Endpoint/container identity does not apply; the
    // exact driver name is the backend-native identity.
    if (auto* type = device_type_for_backend(DeviceBackend::asio)) {
        type->scanForDevices();
        for (const auto& name : type->getDeviceNames(false)) {
            DeviceDescriptor descriptor;
            descriptor.backend = DeviceBackend::asio;
            descriptor.juce_type_name = kAsioTypeName;
            descriptor.display_name = name.toStdString();
            descriptor.input_endpoint_name = descriptor.display_name;
            descriptor.output_endpoint_name = descriptor.display_name;
            descriptor.duplex = true;
            descriptor.catalog_id = asio_catalog_id(descriptor.display_name);
            descriptors.push_back(std::move(descriptor));
        }
    } else {
        dbg_log("enumerate_devices: ASIO device type unavailable");
    }

    // Split backends: ONE Core Audio scan feeds every WASAPI flavor and the
    // DirectSound correlation. Control thread only — never an audio callback.
    const EndpointScanResult scan = scan_active_endpoints();
    if (!scan.ok) {
        dbg_logf("enumerate_devices: endpoint scan failed: %s",
                 scan.error.c_str());
    }
    const auto pairs = pair_endpoints_by_container(scan.endpoints);

    const auto make_row = [](DeviceBackend backend, const EndpointPair& pair,
                             const juce::String& capture_token,
                             const juce::String& render_token) {
        DeviceDescriptor descriptor;
        descriptor.backend = backend;
        descriptor.juce_type_name = device_backend_juce_type_name(backend);
        descriptor.input_endpoint_id = pair.capture.endpoint_id;
        descriptor.output_endpoint_id = pair.render.endpoint_id;
        if (pair.kind == PairKind::duplex) {
            descriptor.container_id = pair.container_id;
            descriptor.display_name =
                !pair.render.friendly_name.empty()
                    ? pair.render.friendly_name
                    : pair.capture.friendly_name;
            descriptor.duplex = true;
        } else {
            descriptor.display_name = !pair.capture.endpoint_id.empty()
                                          ? pair.capture.friendly_name
                                          : pair.render.friendly_name;
            descriptor.duplex = false;
            descriptor.unavailable_reason =
                pair.kind == PairKind::capture_only ? "capture_only"
                                                    : "render_only";
        }
        descriptor.input_endpoint_name = capture_token.toStdString();
        descriptor.output_endpoint_name = render_token.toStdString();
        descriptor.input_virtual_cable = pair.capture.virtual_cable;
        descriptor.output_virtual_cable = pair.render.virtual_cable;
        if (backend == DeviceBackend::direct_sound) {
            descriptor.input_direct_sound_guid =
                pair.capture.direct_sound_guid;
            descriptor.output_direct_sound_guid =
                pair.render.direct_sound_guid;
        }
        descriptor.catalog_id = split_catalog_id(
            device_backend_wire_name(backend), descriptor.juce_type_name,
            descriptor.input_endpoint_id, descriptor.output_endpoint_id,
            descriptor.container_id);
        return descriptor;
    };

    // Emits the rows for one split backend, degrading a duplex pair whose
    // tokens only partially resolve to a directional row, and skipping rows
    // with no resolvable side.
    const auto emit_backend_rows =
        [&](DeviceBackend backend,
            const std::unordered_map<std::string, juce::String>& capture_tokens,
            const std::unordered_map<std::string, juce::String>& render_tokens) {
            const auto find_token =
                [](const std::unordered_map<std::string, juce::String>& tokens,
                   const std::string& endpoint_id) -> juce::String {
                if (endpoint_id.empty()) {
                    return {};
                }
                const auto it = tokens.find(endpoint_id);
                return it != tokens.end() ? it->second : juce::String();
            };
            for (const auto& pair : pairs) {
                const juce::String capture_token =
                    find_token(capture_tokens, pair.capture.endpoint_id);
                const juce::String render_token =
                    find_token(render_tokens, pair.render.endpoint_id);
                if (pair.kind == PairKind::duplex &&
                    (capture_token.isEmpty() || render_token.isEmpty())) {
                    EndpointPair degraded = pair;
                    if (capture_token.isNotEmpty()) {
                        degraded.kind = PairKind::capture_only;
                        degraded.render = EndpointIdentity{};
                        degraded.container_id = {};
                        descriptors.push_back(make_row(backend, degraded,
                                                       capture_token,
                                                       juce::String()));
                    } else if (render_token.isNotEmpty()) {
                        degraded.kind = PairKind::render_only;
                        degraded.capture = EndpointIdentity{};
                        degraded.container_id = {};
                        descriptors.push_back(make_row(backend, degraded,
                                                       juce::String(),
                                                       render_token));
                    }
                    continue;
                }
                if (pair.kind == PairKind::capture_only &&
                    capture_token.isEmpty()) {
                    continue;
                }
                if (pair.kind == PairKind::render_only &&
                    render_token.isEmpty()) {
                    continue;
                }
                descriptors.push_back(
                    make_row(backend, pair, capture_token, render_token));
            }
        };

    // Appended after every other row so existing consumers keep their order.
    std::vector<DeviceDescriptor> independent_routes;

    // WASAPI flavors share the same endpoints; each flavor owns its own JUCE
    // type scan (and, in principle, its own dedup numbering).
    for (const DeviceBackend backend : {DeviceBackend::wasapi_shared,
                                        DeviceBackend::wasapi_exclusive,
                                        DeviceBackend::wasapi_low_latency}) {
        auto* type = device_type_for_backend(backend);
        if (type == nullptr) {
            continue;
        }
        type->scanForDevices();
        const auto capture_tokens =
            resolve_wasapi_tokens(type, true, scan.endpoints);
        const auto render_tokens =
            resolve_wasapi_tokens(type, false, scan.endpoints);
        emit_backend_rows(backend, capture_tokens, render_tokens);
        if (backend == DeviceBackend::wasapi_shared) {
            independent_routes = engine_device::independent_route_descriptors(
                scan.endpoints, pairs, capture_tokens, render_tokens);
        }
    }

    // DirectSound: same container gate; endpoint correlation via
    // PKEY_AudioEndpoint_GUID against the replicated DirectSound enumeration.
    if (auto* type = device_type_for_backend(DeviceBackend::direct_sound)) {
        type->scanForDevices();
        const auto ds_scan = scan_direct_sound_devices();
        const auto juce_outputs = type->getDeviceNames(false);
        const auto juce_inputs = type->getDeviceNames(true);
        std::unordered_map<std::string, juce::String> capture_tokens;
        std::unordered_map<std::string, juce::String> render_tokens;
        for (const auto& endpoint : scan.endpoints) {
            if (endpoint.direct_sound_guid.empty()) {
                continue;
            }
            if (endpoint.direction == EndpointDirection::capture) {
                if (const auto* device = engine_device::find_direct_sound_device(
                        ds_scan.inputs, endpoint.direct_sound_guid)) {
                    // Replication-drift guard: never hand out a token JUCE
                    // would not resolve at createDevice time.
                    if (juce_inputs.contains(device->juce_name)) {
                        capture_tokens.emplace(endpoint.endpoint_id,
                                               device->juce_name);
                    }
                }
            } else {
                if (const auto* device = engine_device::find_direct_sound_device(
                        ds_scan.outputs, endpoint.direct_sound_guid)) {
                    if (juce_outputs.contains(device->juce_name)) {
                        render_tokens.emplace(endpoint.endpoint_id,
                                              device->juce_name);
                    }
                }
            }
        }
        emit_backend_rows(DeviceBackend::direct_sound, capture_tokens,
                          render_tokens);
    }

    dbg_logf("enumerate_devices: revision=%llu descriptors=%zu independent=%zu",
             static_cast<unsigned long long>(revision), descriptors.size(),
             independent_routes.size());
    descriptors.insert(descriptors.end(),
                       std::make_move_iterator(independent_routes.begin()),
                       std::make_move_iterator(independent_routes.end()));
    push_event(Event{EVENT_DEVICE_CATALOG, 0,
                     device_catalog_json(revision, descriptors)});
}

// --- Lazy capability probing (spec section 3.2) ------------------------------

void AudioEngine::Impl::probe_device(const std::string& payload) {
    DeviceDescriptor descriptor;
    const auto parsed = juce::JSON::parse(juce::String(payload));
    if (!parse_descriptor_json(parsed, descriptor)) {
        push_event(Event{EVENT_ERROR, 1,
                         std::string("probe_device failed: ") +
                             device_error_code::kInvalidRequest});
        return;
    }
    // Backend/type-name agreement (V2).
    if (descriptor.juce_type_name !=
        device_backend_juce_type_name(descriptor.backend)) {
        push_event(Event{EVENT_DEVICE_CAPABILITIES, 1,
                         capabilities_error_json(
                             descriptor.catalog_id,
                             catalog_revision.load(std::memory_order_acquire),
                             device_error_code::kUnsupportedBackend)});
        return;
    }
    dbg_logf("probe_device: catalog_id=%s backend=%s",
             descriptor.catalog_id.c_str(),
             device_backend_wire_name(descriptor.backend));

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    const std::uint64_t request_generation =
        probe_request_generation.fetch_add(1, std::memory_order_acq_rel) + 1;
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        safe_call_async(mm, [alive = this->alive, this, descriptor,
                             request_generation] {
            if (!alive->load(std::memory_order_acquire)) return;
            if (probe_request_generation.load(std::memory_order_acquire) !=
                request_generation) {
                dbg_logf("probe_device: superseded request for catalog_id=%s",
                         descriptor.catalog_id.c_str());
                return;
            }
            probe_device_on_message_thread(descriptor, request_generation);
        });
    } else {
        probe_device_on_message_thread(descriptor, request_generation);
    }
}

void AudioEngine::Impl::probe_device_on_message_thread(
    const DeviceDescriptor& descriptor, std::uint64_t request_generation) {
    if (probe_request_generation.load(std::memory_order_acquire) !=
        request_generation) {
        return;
    }
    // The capability revision is the catalog revision it was probed against;
    // a rescan bumps catalog_revision and invalidates it (V27).
    const std::uint64_t revision =
        catalog_revision.load(std::memory_order_acquire);
    AudioDeviceCapabilities capabilities;
    capabilities.catalog_id = descriptor.catalog_id;
    capabilities.capability_revision = revision;
    capabilities.vm_observability = "unavailable";

    const auto fail = [&](const char* code) {
        push_event(Event{EVENT_DEVICE_CAPABILITIES, 1,
                         capabilities_error_json(descriptor.catalog_id,
                                                 revision, code)});
    };

    auto* type = device_type_for_backend(descriptor.backend);
    if (type == nullptr) {
        fail(device_error_code::kUnsupportedBackend);
        return;
    }

    if (descriptor.backend == DeviceBackend::asio) {
        const juce::String driver_name = juce::String::fromUTF8(
            descriptor.display_name.data(),
            static_cast<int>(descriptor.display_name.size()));
        auto* open_device = device_manager.getCurrentAudioDevice();
        const bool exact_open_session =
            open_device != nullptr &&
            active_device_identity.backend == DeviceBackend::asio &&
            active_device_identity.display_name == descriptor.display_name;
        if (!exact_open_session) {
            type->scanForDevices();
        }
        if (!exact_open_session &&
            !type->getDeviceNames(false).contains(driver_name)) {
            fail(device_error_code::kDeviceNotFound);
            return;
        }
        DeviceProbe probe;
        bool probe_ok = false;
        if (exact_open_session) {
            // ASIO drivers are commonly process-global singletons. Creating a
            // second JUCE device for the exact driver already owned by this
            // engine can invalidate the live instance or fault on a driver
            // worker thread (outside our SEH frame). Read immutable capability
            // metadata from the already-open device instead.
            dbg_logf("probe_device: reusing open ASIO device for catalog_id=%s",
                     descriptor.catalog_id.c_str());
            probe_ok = seh_inspect_probe_device(open_device, &probe);
        } else {
            // Instantiate ONLY the requested driver, under the SEH guard. No
            // unrelated ASIO driver is opened (section 3.2).
            probe_ok = seh_probe_device(type, &driver_name, &driver_name, &probe);
        }
        if (!probe_ok || !probe.success) {
            fail(device_error_code::kProbeFailed);
            return;
        }
        capabilities.input_channel_names = std::move(probe.input_names);
        capabilities.output_channel_names = std::move(probe.output_names);
        for (const double rate : probe.sample_rates) {
            if (rate > 0.0 && std::isfinite(rate)) {
                capabilities.sample_rates_hz.push_back(
                    static_cast<std::uint32_t>(rate));
            }
        }
        for (const int size : probe.buffer_sizes) {
            if (size > 0) {
                capabilities.buffer_sizes_samples.push_back(
                    static_cast<std::uint32_t>(size));
            }
        }
        if (probe.current_sample_rate > 0.0 &&
            std::isfinite(probe.current_sample_rate)) {
            capabilities.default_sample_rate_hz =
                static_cast<std::uint32_t>(probe.current_sample_rate);
        }
        if (probe.default_buffer_size > 0) {
            capabilities.default_buffer_size_samples =
                static_cast<std::uint32_t>(probe.default_buffer_size);
        }
        capabilities.has_control_panel = probe.has_control_panel;
        capabilities.vm_profile =
            vm_profile_for_asio_driver(descriptor.display_name);
        capabilities.layout_fingerprint = device_layout_fingerprint(
            capabilities.input_channel_names,
            capabilities.output_channel_names);
        push_event(Event{EVENT_DEVICE_CAPABILITIES, 0,
                         device_capabilities_json(capabilities)});
        return;
    }

    // --- Split descriptor probe: resolve current tokens from a FRESH scan,
    // then instantiate only the requested endpoint(s). -----------------------
    const auto route = classify_endpoint_route(
        descriptor.backend, descriptor.input_endpoint_id,
        descriptor.output_endpoint_id, descriptor.container_id);
    if (route == EndpointRoute::invalid) {
        fail(device_error_code::kInvalidRequest);
        return;
    }
    const bool independent = route == EndpointRoute::independent;
    type->scanForDevices();
    const EndpointScanResult scan = scan_endpoints();
    if (!scan.ok) {
        fail(device_error_code::kProbeFailed);
        return;
    }
    const EndpointIdentity* capture_endpoint = nullptr;
    const EndpointIdentity* render_endpoint = nullptr;
    for (const auto& endpoint : scan.endpoints) {
        if (!descriptor.input_endpoint_id.empty() &&
            endpoint.endpoint_id == descriptor.input_endpoint_id) {
            capture_endpoint = &endpoint;
        }
        if (!descriptor.output_endpoint_id.empty() &&
            endpoint.endpoint_id == descriptor.output_endpoint_id) {
            render_endpoint = &endpoint;
        }
    }
    if ((!descriptor.input_endpoint_id.empty() &&
         capture_endpoint == nullptr) ||
        (!descriptor.output_endpoint_id.empty() &&
         render_endpoint == nullptr)) {
        fail(device_error_code::kDeviceNotFound);
        return;
    }
    if (capture_endpoint == nullptr && render_endpoint == nullptr) {
        fail(device_error_code::kInvalidRequest);
        return;
    }
    if (is_virtual_cable_loop(scan.endpoints, descriptor.input_endpoint_id,
                              descriptor.output_endpoint_id)) {
        fail(device_error_code::kVirtualCableLoop);
        return;
    }
    // Container gate (V4): a duplex probe requires equal non-empty
    // container IDs, matching the descriptor's recorded container. An
    // independent route is bound to its exact endpoint pair instead.
    if (!independent && capture_endpoint != nullptr &&
        render_endpoint != nullptr) {
        const std::string in_container =
            normalize_guid_string(capture_endpoint->container_id);
        const std::string out_container =
            normalize_guid_string(render_endpoint->container_id);
        if (in_container.empty() || in_container != out_container ||
            (!descriptor.container_id.empty() &&
             in_container !=
                 normalize_guid_string(descriptor.container_id))) {
            fail(device_error_code::kEndpointMappingChanged);
            return;
        }
    }

    juce::String capture_token;
    juce::String render_token;
    if (descriptor.backend == DeviceBackend::direct_sound) {
        const auto ds_scan = scan_direct_sound_devices();
        const auto juce_outputs = type->getDeviceNames(false);
        const auto juce_inputs = type->getDeviceNames(true);
        if (capture_endpoint != nullptr) {
            if (const auto* device = engine_device::find_direct_sound_device(
                    ds_scan.inputs, capture_endpoint->direct_sound_guid)) {
                if (juce_inputs.contains(device->juce_name)) {
                    capture_token = device->juce_name;
                }
            }
        }
        if (render_endpoint != nullptr) {
            if (const auto* device = engine_device::find_direct_sound_device(
                    ds_scan.outputs, render_endpoint->direct_sound_guid)) {
                if (juce_outputs.contains(device->juce_name)) {
                    render_token = device->juce_name;
                }
            }
        }
    } else {
        const auto capture_tokens =
            resolve_wasapi_tokens(type, true, scan.endpoints);
        const auto render_tokens =
            resolve_wasapi_tokens(type, false, scan.endpoints);
        if (capture_endpoint != nullptr) {
            const auto it = capture_tokens.find(capture_endpoint->endpoint_id);
            if (it != capture_tokens.end()) capture_token = it->second;
        }
        if (render_endpoint != nullptr) {
            const auto it = render_tokens.find(render_endpoint->endpoint_id);
            if (it != render_tokens.end()) render_token = it->second;
        }
    }
    if ((capture_endpoint != nullptr && capture_token.isEmpty()) ||
        (render_endpoint != nullptr && render_token.isEmpty())) {
        fail(device_error_code::kEndpointMappingChanged);
        return;
    }

    const juce::String no_device;
    const bool duplex =
        capture_endpoint != nullptr && render_endpoint != nullptr;
    // Probe ONE device. A duplex descriptor opens one full-duplex device that
    // owns both directions, so its advertised rates/buffers are probed in a
    // single combined createDevice — no manual intersection/union (JUCE resolves
    // the combined format and enforces exclusive buffer equality at open time).
    // A directional-only row still probes its single direction.
    // An independent route probes each direction on its own: rates and buffers
    // describe the output, which clocks the graph, and channels come from both.
    DeviceProbe probe;
    bool probe_ok = false;
    if (independent) {
        DeviceProbe capture_probe;
        probe_ok = seh_probe_device(type, &render_token, &no_device, &probe) &&
                   probe.success &&
                   seh_probe_device(type, &no_device, &capture_token,
                                    &capture_probe) &&
                   capture_probe.success;
        probe.input_names = std::move(capture_probe.input_names);
        std::erase_if(probe.sample_rates, [](double rate) {
            return rate < bridge_limits::kMinimumRate ||
                   rate > bridge_limits::kMaximumRate;
        });
    } else if (duplex) {
        probe_ok = seh_probe_device(type, &render_token, &capture_token,
                                    &probe) &&
                   probe.success;
    } else if (capture_endpoint != nullptr) {
        probe_ok = seh_probe_device(type, &no_device, &capture_token, &probe) &&
                   probe.success;
    } else {
        probe_ok = seh_probe_device(type, &render_token, &no_device, &probe) &&
                   probe.success;
    }
    if (!probe_ok) {
        fail(device_error_code::kProbeFailed);
        return;
    }

    if (capture_endpoint != nullptr) {
        capabilities.input_channel_names = std::move(probe.input_names);
    }
    if (render_endpoint != nullptr) {
        capabilities.output_channel_names = std::move(probe.output_names);
    }

    // Rates and buffer sizes come straight off the probed device, unfloored
    // (the same population the ASIO probe uses). Cadence is advisory only:
    // never open temporary streams, delay this response, or hide a format the
    // driver advertises. The user owns the latency/stability tradeoff.
    for (const double rate : probe.sample_rates) {
        if (rate > 0.0 && std::isfinite(rate)) {
            capabilities.sample_rates_hz.push_back(
                static_cast<std::uint32_t>(rate));
        }
    }
    for (const int size : probe.buffer_sizes) {
        if (size > 0) {
            capabilities.buffer_sizes_samples.push_back(
                static_cast<std::uint32_t>(size));
        }
    }
    if (probe.current_sample_rate > 0.0 &&
        std::isfinite(probe.current_sample_rate)) {
        capabilities.default_sample_rate_hz =
            static_cast<std::uint32_t>(probe.current_sample_rate);
    }
    if (probe.default_buffer_size > 0) {
        capabilities.default_buffer_size_samples =
            static_cast<std::uint32_t>(probe.default_buffer_size);
    }
    capabilities.layout_fingerprint = device_layout_fingerprint(
        capabilities.input_channel_names, capabilities.output_channel_names);

    push_event(Event{EVENT_DEVICE_CAPABILITIES, 0,
                     device_capabilities_json(capabilities)});
}

void AudioEngine::Impl::start_exclusive_cadence_probe_or_publish(
    const DeviceDescriptor& descriptor,
    const AudioDeviceCapabilities& capabilities, std::uint64_t revision,
    std::uint64_t request_generation, juce::AudioIODeviceType* type,
    const juce::String& capture_token, const juce::String& render_token) {
    const std::uint64_t topology =
        endpoint_topology_generation.load(std::memory_order_acquire);
    const bool session_running =
        audio_callback_registered.load(std::memory_order_acquire);

    // Seed the cache metadata for this endpoint pair (and drop verdicts from
    // an older topology generation).
    ExclusiveCadenceDeviceCache cache_snapshot;
    {
        std::lock_guard<std::mutex> lock(exclusive_cadence_cache_mutex);
        auto& cache = exclusive_cadence_cache[descriptor.catalog_id];
        if (cache.topology_generation != topology) {
            cache.formats.clear();
            cache.qualifications.clear();
            cache.control_baselines.clear();
            cache.topology_generation = topology;
        }
        cache.default_sample_rate_hz = capabilities.default_sample_rate_hz;
        cache.default_buffer_size_samples =
            capabilities.default_buffer_size_samples;
        cache_snapshot = cache;
    }

    // Never run active capability qualification while PatchTray owns a live
    // session: probing opens/closes the exclusive endpoint and would interrupt
    // the user's current stream. The full driver-advertised matrix remains
    // visible regardless of cached exact decisions.
    std::vector<ExclusiveCadenceFormatKey> candidates;
    if (!session_running) {
        // Keep the complete driver-advertised matrix. The candidate builder
        // skips fresh provisional observations and makes them eligible again
        // after the short freshness window; it never removes a buffer globally
        // because safety is exact rate/buffer/layout state.
        candidates = build_exclusive_cadence_candidates(
            capabilities.sample_rates_hz,
            capabilities.buffer_sizes_samples,
            capabilities.default_sample_rate_hz,
            capabilities.default_buffer_size_samples, cache_snapshot,
            std::chrono::steady_clock::now(), CadenceProbePolicy{});
    }
    if (candidates.empty()) {
        push_event(Event{EVENT_DEVICE_CAPABILITIES, 0,
                         device_capabilities_json(capabilities)});
        return;
    }

    std::vector<ExclusiveCadenceProbeTarget> targets;
    targets.reserve(candidates.size());
    for (const auto& key : candidates) {
        ExclusiveCadenceProbeTarget target;
        target.device_type = type;
        target.capture_device_name = capture_token;
        target.render_device_name = render_token;
        target.catalog_id = descriptor.catalog_id;
        target.topology_generation = topology;
        target.format = key;
        targets.push_back(std::move(target));
    }

    // A superseding probe cancels the previous job and closes its temporary
    // session once; the stale job publishes nothing after cancel().
    if (exclusive_cadence_probe_job) {
        exclusive_cadence_probe_job->cancel();
        exclusive_cadence_probe_job.reset();
    }

    auto result_sink = [alive = this->alive,
                        this](const CadenceProbeResult& result) {
        if (!alive->load(std::memory_order_acquire)) return;
        // Runs on the message thread (job timer/poll); the mutex only
        // arbitrates against the control thread's apply-time gate check.
        std::lock_guard<std::mutex> lock(exclusive_cadence_cache_mutex);
        if (result.topology_generation !=
            endpoint_topology_generation.load(std::memory_order_acquire)) {
            return;  // topology changed mid-probe: the verdict is stale
        }
        auto& cache = exclusive_cadence_cache[result.catalog_id];
        if (cache.topology_generation != result.topology_generation) {
            cache.formats.clear();
            cache.qualifications.clear();
            cache.control_baselines.clear();
            cache.topology_generation = result.topology_generation;
        }
        cache.formats[result.format] = result;  // provisional observation
        const ExclusiveCadenceQualificationKey key{result.format, 2, 2};
        CadenceQualificationRecord provisional;
        provisional.first_attempt = result;
        provisional.completed_at = result.completed_at;
        provisional.valid_until =
            result.completed_at + CadenceProbePolicy{}.provisional_freshness;
        provisional.status = result.verdict == CadenceProbeVerdict::safe
            ? CadenceQualificationStatus::provisional_safe
            : (result.verdict == CadenceProbeVerdict::unsafe_under_delivery ||
                       result.verdict ==
                           CadenceProbeVerdict::unsafe_over_delivery
                   ? CadenceQualificationStatus::provisional_cadence_unsafe
                   : CadenceQualificationStatus::untested);
        provisional.diagnostic = result.diagnostic;
        // A background capability scan is only a provisional observation. It
        // must not erase a still-live apply-time confirmation for the same
        // exact format/layout, otherwise an unrelated Settings refresh can
        // turn a cached safe/unsafe decision back into an immediate reprobe.
        const auto existing = cache.qualifications.find(key);
        const bool confirmed_and_live =
            existing != cache.qualifications.end() &&
            result.completed_at < existing->second.valid_until &&
            (existing->second.status ==
                 CadenceQualificationStatus::confirmed_safe ||
             existing->second.status ==
                 CadenceQualificationStatus::confirmed_cadence_unsafe ||
             existing->second.status ==
                 CadenceQualificationStatus::confirmed_xrun_unsafe ||
             existing->second.status ==
                 CadenceQualificationStatus::unsupported);
        if (!confirmed_and_live) {
            cache.qualifications[key] = std::move(provisional);
        }
    };

    auto completion = [alive = this->alive, this, capabilities, revision,
                       request_generation](bool budget_exhausted) {
        // Runs from the job, possibly inside its timerCallback(): the job
        // must NOT be deleted here. Stop-and-defer: the owner reset and the
        // delayed capabilities event happen in a later message-thread task.
        dbg_logf("probe_device: exclusive cadence qualification complete "
                 "budget_exhausted=%d",
                 budget_exhausted ? 1 : 0);
        auto* mm = juce::MessageManager::getInstanceWithoutCreating();
        if (mm == nullptr) return;
        safe_call_async(mm, [alive, this, capabilities, revision,
                             request_generation] {
            if (!alive->load(std::memory_order_acquire)) return;
            exclusive_cadence_probe_job.reset();  // deferred owner reset
            // A superseding probe request or a catalog rescan makes this
            // event stale: suppress it.
            if (probe_request_generation.load(std::memory_order_acquire) !=
                request_generation) {
                return;
            }
            if (catalog_revision.load(std::memory_order_acquire) != revision) {
                return;
            }
            push_event(Event{EVENT_DEVICE_CAPABILITIES, 0,
                             device_capabilities_json(capabilities)});
        });
    };

    dbg_logf("probe_device: starting exclusive cadence qualification "
             "catalog_id=%s candidates=%zu",
             descriptor.catalog_id.c_str(), targets.size());
    exclusive_cadence_probe_job = std::make_unique<ExclusiveCadenceProbeJob>(
        std::move(targets), CadenceProbePolicy{}, std::move(result_sink),
        std::move(completion));
    exclusive_cadence_probe_job->start();
    // EVENT_DEVICE_CAPABILITIES is delayed until the job completes or
    // reaches its budget.
}

// --- CMD_APPLY_AUDIO_SESSION (Phase 1 temporary single-node apply) -----------

void AudioEngine::Impl::apply_audio_session(std::uint64_t request_id,
                                            const std::string& payload,
                                            std::uint32_t max_plugin_nodes) {
    // WIN-11 (spec A6/A7.1): register the exactly-once transaction BEFORE any
    // validation so every failure path below — including an exception out of
    // this function caught by the control loop — completes the request. The
    // generation is stamped at allocation further down; validation failures
    // legitimately report generation zero.
    auto transaction = std::make_shared<ApplyTransaction>();
    transaction->request_id = request_id;
    if (register_in_flight_apply(transaction)) {
        ApplyResult result;
        result.status = ApplyResultStatus::failed;
        result.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        result.error_code = apply_result_code::kApplyCancelled;
        result.error_message =
            "apply cancelled before native transaction registration";
        complete_apply_once(transaction, std::move(result));
        return;
    }

    const auto parsed = juce::JSON::parse(juce::String(payload));
    auto* root = parsed.getDynamicObject();

    const auto fail = [&](const char* code, const juce::String& message) {
        DeviceSessionState state;
        state.status = "Error";
        state.error_code = code;
        state.error_message = message.toStdString();
        state.session_generation =
            session_generation.load(std::memory_order_acquire);
        push_event(Event{EVENT_DEVICE_STATE, 1, device_state_json_ex(state)});
        // Pre-post validation never tears the old session down, so no rollback
        // is attempted here: active_session_available simply reflects whether
        // the previous session is still open (spec A7.1).
        ApplyResult result;
        result.status = ApplyResultStatus::failed;
        result.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        result.error_code = code;
        result.error_message = message.toStdString();
        complete_apply_once(transaction, std::move(result));
    };

    if (root == nullptr) {
        fail(device_error_code::kInvalidRequest,
             "apply_audio_session: expected a JSON object");
        return;
    }
    const auto device_value = root->getProperty("device");
    auto* device = device_value.getDynamicObject();
    if (device == nullptr) {
        fail(device_error_code::kInvalidRequest,
             "apply_audio_session: missing \"device\" object");
        return;
    }

    DeviceOpenParams params;
    if (!parse_backend_wire(json_string(device_value, "backend").toStdString(),
                            params.backend)) {
        fail(device_error_code::kUnsupportedBackend,
             "apply_audio_session: unknown backend");
        return;
    }
    params.juce_type_name =
        json_string(device_value, "juce_type_name").toStdString();
    if (params.juce_type_name !=
        device_backend_juce_type_name(params.backend)) {
        fail(device_error_code::kUnsupportedBackend,
             "apply_audio_session: backend/type-name mismatch");
        return;
    }
    params.display_name =
        json_string(device_value, "display_name").toStdString();
    params.input_endpoint_id =
        json_string(device_value, "input_endpoint_id").toStdString();
    params.output_endpoint_id =
        json_string(device_value, "output_endpoint_id").toStdString();
    params.container_id =
        json_string(device_value, "container_id").toStdString();
    params.auto_reconnect = static_cast<bool>(device->getProperty("auto_reconnect"));

    if (params.backend == DeviceBackend::asio) {
        if (params.display_name.empty()) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: ASIO requires a driver name");
            return;
        }
        if (!params.input_endpoint_id.empty() ||
            !params.output_endpoint_id.empty() ||
            !params.container_id.empty()) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: ASIO configs must not carry endpoint "
                 "or container identity");
            return;
        }
    } else {
        if (params.input_endpoint_id.empty() ||
            params.output_endpoint_id.empty() ||
            params.container_id.empty()) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: split backends require endpoint IDs "
                 "and a container ID");
            return;
        }
    }
    const auto route = classify_endpoint_route(
        params.backend, params.input_endpoint_id, params.output_endpoint_id,
        params.container_id);
    if (route == EndpointRoute::invalid) {
        fail(device_error_code::kInvalidRequest,
             "apply_audio_session: the independent route ID does not match "
             "its endpoints");
        return;
    }

    // Optional extra buffering for independent routes (null = balanced).
    const auto profile_value = device->getProperty("latency_profile");
    if (!profile_value.isVoid()) {
        const auto profile = profile_value.toString();
        if (profile == "safe") {
            params.latency_profile = BridgeLatencyProfile::safe;
        } else if (profile != "balanced") {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: unknown latency_profile");
            return;
        }
        if (params.latency_profile != BridgeLatencyProfile::balanced &&
            route != EndpointRoute::independent) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: latency_profile applies only to "
                 "independent routes");
            return;
        }
    }

    // Requested format (null = backend default policy, section 3.5).
    const auto rate_value = device->getProperty("sample_rate_hz");
    if (rate_value.isInt() || rate_value.isInt64() || rate_value.isDouble()) {
        const double rate = static_cast<double>(rate_value);
        if (!std::isfinite(rate) || rate < 0.0 || rate > 768000.0) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: sample_rate_hz out of range");
            return;
        }
        params.sample_rate = rate;
    }
    const auto buffer_value = device->getProperty("buffer_size_samples");
    if (buffer_value.isInt() || buffer_value.isInt64() ||
        buffer_value.isDouble()) {
        const double buffer = static_cast<double>(buffer_value);
        if (!std::isfinite(buffer) || buffer < 0.0 || buffer > 65536.0) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: buffer_size_samples out of range");
            return;
        }
        params.buffer_size = static_cast<int>(buffer);
    }

    // V27: an asserted capability revision must match the current catalog
    // revision. Zero (JSON null) means "not asserted" and is accepted; the
    // open itself still revalidates identity against a fresh scan (3.2).
    const auto revision_value = root->getProperty("capability_revision");
    const bool revision_asserted =
        revision_value.isInt() || revision_value.isInt64();
    if (revision_asserted) {
        params.capability_revision = static_cast<std::uint64_t>(
            static_cast<juce::int64>(revision_value));
        const std::uint64_t current_revision =
            catalog_revision.load(std::memory_order_acquire);
        if (current_revision != 0 &&
            params.capability_revision != current_revision) {
            fail(device_error_code::kStaleCapabilityRevision,
                 "apply_audio_session: capability revision changed since the "
                 "last enumeration (V27)");
            return;
        }
    }

    const auto graph_value = root->getProperty("graph");
    auto* graph = graph_value.getDynamicObject();
    if (graph == nullptr) {
        fail(device_error_code::kInvalidRequest,
             "apply_audio_session: missing \"graph\" object");
        return;
    }
    // Set by src-core/controls.rs, which also removes any that came with the
    // request. The earlier shell passes graphs on unchecked, but it asserts a
    // revision with each of them, and then the marker does not count.
    const auto scope_name = graph->getProperty("apply_scope").toString();
    graph->removeProperty("apply_scope");
    auto scope = ApplyScope::unspecified;
    if (!revision_asserted && scope_name == "graph") {
        scope = ApplyScope::graph;
    } else if (params.backend == DeviceBackend::asio && !revision_asserted) {
        if (scope_name == "device") {
            scope = ApplyScope::device;
        } else if (scope_name.isNotEmpty()) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: unknown apply_scope");
            return;
        }
    }
    auto* nodes = graph->getProperty("nodes").getArray();
    if (nodes == nullptr) {
        fail(device_error_code::kInvalidRequest,
             "apply_audio_session: graph requires a nodes array");
        return;
    }
    const auto collect_binding = [&](const juce::var& node,
                                     std::vector<int>& destination) -> bool {
        auto* node_object = node.getDynamicObject();
        if (node_object == nullptr) return false;
        auto* binding_object =
            node_object->getProperty("device_binding").getDynamicObject();
        auto* channels = binding_object != nullptr
                             ? binding_object->getProperty("channels").getArray()
                             : node_object->getProperty("selectedChannels").getArray();
        if (channels == nullptr) {
            destination.push_back(0);
            destination.push_back(1);
            return true;
        }
        for (const auto& value : *channels) {
            if (!(value.isInt() || value.isInt64())) return false;
            const auto channel = static_cast<juce::int64>(value);
            if (channel < 0 ||
                channel >= safety_limits::kDeviceChannelsPerDirection) {
                return false;
            }
            destination.push_back(static_cast<int>(channel));
        }
        return !channels->isEmpty();
    };
    for (const auto& node : *nodes) {
        auto* node_object = node.getDynamicObject();
        if (node_object == nullptr) continue;
        const auto type = node_object->getProperty("type").toString();
        if (type == "input" && !collect_binding(node, params.input_channels)) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: invalid input device binding");
            return;
        }
        if (type == "output" && !collect_binding(node, params.output_channels)) {
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: invalid output device binding");
            return;
        }
    }
    std::sort(params.input_channels.begin(), params.input_channels.end());
    params.input_channels.erase(
        std::unique(params.input_channels.begin(), params.input_channels.end()),
        params.input_channels.end());
    std::sort(params.output_channels.begin(), params.output_channels.end());
    params.output_channels.erase(
        std::unique(params.output_channels.begin(), params.output_channels.end()),
        params.output_channels.end());
    if (params.input_channels.empty() || params.output_channels.empty()) {
        fail(device_error_code::kInvalidRequest,
             "A runnable graph needs at least one input node and one output node. (V15)");
        return;
    }
    const bool preserve_plugin_instances =
        root->getProperty("preserve_plugin_instances").isBool() &&
        static_cast<bool>(root->getProperty("preserve_plugin_instances"));

    dbg_logf("apply_audio_session: request_id=%llu backend=%s display=\"%s\" "
             "rate=%.1f buffer=%d revision=%llu",
             static_cast<unsigned long long>(request_id),
             device_backend_wire_name(params.backend),
             params.display_name.c_str(), params.sample_rate,
             params.buffer_size,
             static_cast<unsigned long long>(params.capability_revision));
    std::string graph_json;
    try {
        graph_json = json_to_string(graph_value);
    } catch (...) {
        fail(device_error_code::kInvalidRequest,
             "apply_audio_session: graph serialization failed");
        return;
    }

    // WIN-11 (spec A9): the old code assigned reconnect_device_identity to the
    // candidate HERE, before the native open. After a failed candidate apply
    // with a successful rollback that left the reconnect watchdog targeting
    // the failed device. The reconnect target now commits only at transaction
    // success, restores at successful rollback, and clears when no session
    // remains — see apply_audio_session_on_message_thread.

    // From here until complete_apply_once, the reconnect watchdog leaves the
    // session alone. The mute shares the lock with the new generation: work of
    // an older generation unmutes under the same lock, so it either comes first
    // and is muted here, or sees that it has been replaced.
    transaction->device_work = begin_device_work(applies_in_flight);
    std::uint64_t generation = 0;
    std::uint64_t live_stream = 0;
    bool was_live = false;
    {
        std::lock_guard<std::mutex> generation_lock(session_generation_mutex);
        generation =
            session_generation.fetch_add(1, std::memory_order_acq_rel) + 1;
        live_stream = audio_callback.start_generation();
        was_live = audio_callback.session_ready();
        audio_callback.set_session_ready(false);
    }
    transaction->session_generation = generation;
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        const bool posted = safe_call_async(mm, [alive = this->alive, this,
                             transaction, params = std::move(params),
                             graph_json = std::move(graph_json), max_plugin_nodes,
                             preserve_plugin_instances, generation,
                             scope]() mutable {
            // WIN-11 (spec A7.8): the transaction must complete even when the
            // message-thread work throws. safe_call_async's outer catch only
            // logs; without this boundary the Rust waiter would be orphaned.
            try {
                if (!alive->load(std::memory_order_acquire) ||
                    session_generation.load(std::memory_order_acquire) != generation) {
                    // WIN-11 (spec A7.3): the silent stale-lambda return became
                    // an explicit superseded completion. A newer generation (or
                    // shutdown) owns final state: this request must not restore
                    // or clear reconnect/session state, and its waiter must not
                    // hang.
                    complete_apply_superseded(transaction);
                    return;
                }
                apply_audio_session_on_message_thread(
                    transaction, std::move(params), std::move(graph_json),
                    max_plugin_nodes, preserve_plugin_instances, generation,
                    {}, scope);
            } catch (const std::exception& e) {
                complete_apply_after_exception(transaction, e.what());
            } catch (...) {
                complete_apply_after_exception(transaction, "unknown");
            }
        });
        if (!posted) {
            // WIN-11 (spec A7.2): the old session was never torn down (that
            // happens inside the lambda), so unmute it if it was live and
            // complete failed exactly once; fail() stamps
            // active_session_available from the still-registered state.
            if (was_live) make_session_live_if_current(generation, live_stream);
            fail(device_error_code::kInvalidRequest,
                 "apply_audio_session: failed to post transaction to the message thread");
        }
    } else {
        apply_audio_session_on_message_thread(
            std::move(transaction), std::move(params), std::move(graph_json),
            max_plugin_nodes, preserve_plugin_instances, generation, {}, scope);
    }
}

std::string AudioEngine::Impl::open_asio_layout() {
    auto* device =
        split_session ? nullptr : device_manager.getCurrentAudioDevice();
    DeviceProbe probe;
    if (device == nullptr || !seh_inspect_probe_device(device, &probe) ||
        !probe.success) {
        return {};
    }
    return device_layout_fingerprint(probe.input_names, probe.output_names);
}

// --- Exact-identity reconnect ------------------------------------------------

bool AudioEngine::Impl::operational_format_changed(
    double sample_rate, int block_size) const noexcept {
    const double previous_rate =
        operational_sample_rate.load(std::memory_order_acquire);
    const int previous_block =
        operational_buffer_size.load(std::memory_order_acquire);
    return previous_rate > 0.0 && previous_block > 0 &&
           (std::abs(previous_rate - sample_rate) > 0.5 ||
            previous_block != block_size);
}

void AudioEngine::Impl::remember_operational_format(
    double sample_rate, int block_size) noexcept {
    if (!std::isfinite(sample_rate) || sample_rate <= 0.0 || block_size <= 0) {
        return;
    }
    operational_sample_rate.store(sample_rate, std::memory_order_release);
    operational_buffer_size.store(block_size, std::memory_order_release);
}

void AudioEngine::Impl::emit_format_change_notice(
    double sample_rate, int block_size, std::uint64_t generation) {
    DeviceSessionState state;
    state.status = "Running";
    state.driver_name = active_device_identity.display_name;
    state.sample_rate = sample_rate;
    state.buffer_size = block_size;
    if (split_session) {
        state.input_latency = split_session->input_latency_samples();
        state.output_latency = split_session->output_latency_samples();
    } else if (auto* device = device_manager.getCurrentAudioDevice()) {
        state.input_latency = device->getInputLatencyInSamples();
        state.output_latency = device->getOutputLatencyInSamples();
    }
    state.backend = active_device_identity.backend;
    state.juce_type_name = active_device_identity.juce_type_name;
    state.display_name = active_device_identity.display_name;
    state.input_endpoint_id = active_device_identity.input_endpoint_id;
    state.output_endpoint_id = active_device_identity.output_endpoint_id;
    state.container_id = active_device_identity.container_id;
    state.active_input_channels = current_device_layout.active_input_channels;
    state.active_output_channels = current_device_layout.active_output_channels;
    state.error_code = device_error_code::kRuntimeFormatChanged;
    state.error_message =
        "Audio format changed. PatchTray muted audio while plugins "
        "reconfigure at " + rate_text(sample_rate) + " Hz / " +
        std::to_string(block_size) + " samples.";
    // Recovery could not use the format the user selected. Say so, because the
    // settings still show it. An ASIO driver was not asked for it, so nothing is
    // known about whether it is available.
    const auto missing =
        device_backend_is_split(active_device_identity.backend)
            ? missing_selection(active_device_identity.preferred_sample_rate,
                                active_device_identity.preferred_buffer_size,
                                sample_rate, block_size)
            : std::string();
    if (!missing.empty()) {
        state.error_message +=
            " The selected " + missing +
            " was not available when the device reconnected. Apply the audio "
            "settings again to retry it.";
    }
    state.session_generation = generation;
    push_event(Event{EVENT_DEVICE_STATE, 0, device_state_json_ex(state)});
}

void AudioEngine::Impl::finalize_callback_resume_on_message_thread(
    std::uint64_t expected_generation,
    std::uint64_t expected_callback_start_generation) {
    if (session_generation.load(std::memory_order_acquire) !=
            expected_generation ||
        audio_callback.start_generation() !=
            expected_callback_start_generation ||
        // An open that is still in progress finalizes its own session.
        device_switch_busy() || audio_callback.session_ready() ||
        !audio_callback_registered.load(std::memory_order_acquire) ||
        audio_callback.stopped_called()) {
        return;
    }

    auto* device = device_manager.getCurrentAudioDevice();
    // Split backends drive audio_callback from one full-duplex device owned by
    // split_session (never registered with device_manager); a null device_manager
    // device must not be read as "playing". Query the split transport directly.
    const auto transport_playing = [&]() -> bool {
        return split_session != nullptr ? split_session->is_playing()
                                        : manager_device_playing(device);
    };
    if (!transport_playing()) return;

    const double rate = audio_callback.sample_rate();
    const int block = audio_callback.buffer_size();
    if (!std::isfinite(rate) || rate <= 0.0 || block <= 0) return;

    dbg_logf("finalize_callback_resume: self-restarted callback sr=%.1f bs=%d gen=%llu",
             rate, block,
             static_cast<unsigned long long>(expected_generation));
    const bool format_changed = operational_format_changed(rate, block);
    rebuild_current_device_layout();
    reprepare_graph_in_place(rate, block);

    // Recheck after plugin preparation. A second driver stop or restart, or a
    // user-driven session transaction, must keep the graph muted and let normal
    // reconnect recovery handle the newest lifecycle.
    if (!transport_playing() ||
        !make_session_live_if_current(expected_generation,
                                      expected_callback_start_generation)) {
        dbg_log("finalize_callback_resume: lifecycle changed during reprepare; keeping session muted");
        return;
    }
    // An ASIO driver that recovered at another format may have gone back to the
    // selected one by itself.
    if (!split_session) {
        settle_preferred_format(active_device_identity, rate, block);
    }
    remember_operational_format(rate, block);

    DeviceSessionState state;
    state.status = "Running";
    state.driver_name = active_device_identity.display_name;
    state.sample_rate = rate;
    state.buffer_size = block;
    if (split_session) {
        state.input_latency = split_session->input_latency_samples();
        state.output_latency = split_session->output_latency_samples();
    } else {
        state.input_latency =
            device != nullptr ? device->getInputLatencyInSamples() : 0;
        state.output_latency =
            device != nullptr ? device->getOutputLatencyInSamples() : 0;
    }
    state.backend = active_device_identity.backend;
    state.juce_type_name = active_device_identity.juce_type_name;
    state.display_name = active_device_identity.display_name;
    state.input_endpoint_id = active_device_identity.input_endpoint_id;
    state.output_endpoint_id = active_device_identity.output_endpoint_id;
    state.container_id = active_device_identity.container_id;
    state.active_input_channels = current_device_layout.active_input_channels;
    state.active_output_channels = current_device_layout.active_output_channels;
    state.session_generation = expected_generation;
    push_event(Event{EVENT_DEVICE_STATE, 0, device_state_json_ex(state)});
    if (format_changed) {
        emit_format_change_notice(rate, block, expected_generation);
    }
    push_event(Event{EVENT_STATUS, 0,
                     "audio callback resumed at " +
                         juce::String(rate, 1).toStdString() + " Hz"});
    dbg_log("finalize_callback_resume: graph prepared and session ready");
}

void AudioEngine::Impl::post_callback_resume_finalize() {
    const auto generation =
        session_generation.load(std::memory_order_acquire);
    const auto callback_start_generation =
        audio_callback.start_generation();
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        const bool posted = safe_call_async(
            mm, [alive = this->alive, this, generation,
                 callback_start_generation] {
                if (!alive->load(std::memory_order_acquire)) return;
                finalize_callback_resume_on_message_thread(
                    generation, callback_start_generation);
            });
        if (!posted) {
            dbg_log("post_callback_resume_finalize: callAsync rejected; scheduler will retry");
        }
        return;
    }
    finalize_callback_resume_on_message_thread(
        generation, callback_start_generation);
}

void AudioEngine::Impl::finalize_reconnect_open_on_message_thread(
    std::uint64_t expected_generation) {
    // Read first: a restart during the work below changes it.
    const auto start_generation = audio_callback.start_generation();
    if (session_generation.load(std::memory_order_acquire) !=
            expected_generation ||
        !audio_callback_registered.load(std::memory_order_acquire) ||
        audio_callback.stopped_called()) {
        return;
    }

    rebuild_current_device_layout();
    const double rate = audio_callback.sample_rate();
    const int block = audio_callback.buffer_size();
    if (!std::isfinite(rate) || rate <= 0.0 || block <= 0) {
        return;
    }

    const bool format_changed = operational_format_changed(rate, block);
    reprepare_graph_in_place(rate, block);

    // Re-check after plug-in preparation. A newer stop/open generation must
    // remain muted; only the newest stable lifecycle may publish readiness.
    auto* device = split_session ? nullptr
                                 : device_manager.getCurrentAudioDevice();
    // Split transport health comes from the session's full-duplex device, not a
    // null device_manager device (which would otherwise read as "playing").
    const bool transport_playing = split_session != nullptr
        ? split_session->is_playing()
        : manager_device_playing(device);
    if (!transport_playing ||
        !make_session_live_if_current(expected_generation, start_generation)) {
        dbg_log("finalize_reconnect_open: lifecycle changed during reprepare; keeping session muted");
        return;
    }

    remember_operational_format(rate, block);
    if (format_changed) {
        emit_format_change_notice(rate, block, expected_generation);
    }
    dbg_log("finalize_reconnect_open: graph prepared and session ready");
}

AudioEngine::Impl::DeviceOpenParams
AudioEngine::Impl::recovery_open_params(DeviceOpenParams params) noexcept {
    // apply_audio_session is the strict configuration boundary and still
    // requires requested == actual. A reconnect is different: the driver may
    // have stopped precisely because its live rate or block size changed. If
    // the old configured values are carried into this path, the exact device
    // can open successfully at its new format only to be rejected and closed
    // forever. Keep identity/bindings/auto-reconnect intact while selecting
    // the driver's current format, which V26 validates and prepares in place.
    // The selected rate and buffer size survive as preferences that can never
    // fail the open. A split endpoint accepts a format per client and is asked
    // for them. An ASIO driver is not, because that would change its settings
    // for every client; settle_preferred_format() only compares.
    if (params.sample_rate > 0.0) {
        params.preferred_sample_rate = params.sample_rate;
    }
    if (params.buffer_size > 0) {
        params.preferred_buffer_size = params.buffer_size;
    }
    params.sample_rate = 0.0;
    params.buffer_size = 0;
    params.capability_revision = 0;
    params.reconnect_attempt = true;
    return params;
}

bool AudioEngine::Impl::settle_preferred_format(DeviceOpenParams& params,
                                                double actual_rate,
                                                int actual_block) noexcept {
    if (params.preferred_sample_rate > 0.0 &&
        actual_rate == params.preferred_sample_rate) {
        params.sample_rate = std::exchange(params.preferred_sample_rate, 0.0);
    }
    if (params.preferred_buffer_size > 0 &&
        actual_block == params.preferred_buffer_size) {
        params.buffer_size = std::exchange(params.preferred_buffer_size, 0);
    }
    return params.preferred_sample_rate <= 0.0 &&
           params.preferred_buffer_size <= 0;
}

void AudioEngine::Impl::hold_selected_format(DeviceOpenParams& params,
                                             double actual_rate,
                                             int actual_block) noexcept {
    if (params.sample_rate > 0.0 && params.sample_rate != actual_rate) {
        params.preferred_sample_rate = std::exchange(params.sample_rate, 0.0);
    }
    if (params.buffer_size > 0 && params.buffer_size != actual_block) {
        params.preferred_buffer_size = std::exchange(params.buffer_size, 0);
    }
}

void AudioEngine::Impl::post_device_open(DeviceOpenParams params) {
    // Drivers are COM in-process objects with thread affinity to the JUCE
    // message thread (Thread 0, where ScopedJuceInitialiser_GUI ran
    // OleInitialize). Calling initialise()/open() from the control thread
    // causes COM marshaling issues — the device may open but the callback
    // thread never starts firing. Marshal the entire open sequence to the
    // message thread.
    //
    // NON-BLOCKING (fire-and-forget): the control thread MUST NOT block on
    // the message thread. A session_generation token (captured at post time)
    // lets the lambda detect it is stale and no-op. Phase 2's generation-
    // aware graph transaction drops into open_device_on_message_thread; this
    // posting path is reserved for exact-identity reconnect attempts.
    params = recovery_open_params(std::move(params));
    dbg_logf("post_device_open: ENTER backend=%s device=\"%s\" "
             "in_ch=[%s] out_ch=[%s]",
             device_backend_wire_name(params.backend),
             params.display_name.c_str(),
             params.input_channels.empty() ? "default" : "specified",
             params.output_channels.empty() ? "default" : "specified");

    std::uint64_t gen = 0;
    {
        std::lock_guard<std::mutex> generation_lock(session_generation_mutex);
        if (apply_in_flight()) {
            dbg_log("post_device_open: an apply owns the device, not reopening");
            return;
        }
        gen = session_generation.fetch_add(1, std::memory_order_release) + 1;
    }

    // The token travels with the open until its session is finalized or given
    // up, so telemetry never judges or reopens a half-finished one.
    const auto reopen = [this, params = std::move(params), gen,
                         work = begin_device_work(recovery_opens_in_flight)] {
        resume_after_input_check(
            open_device_on_message_thread(params), params, gen, nullptr,
            [this, gen, work](DeviceOpenOutcome) {
                finalize_reconnect_open_on_message_thread(gen);
            });
    };
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        dbg_logf("post_device_open: marshalling to MSG thread via callAsync "
                 "(non-blocking, fire-and-forget) gen=%llu",
                 static_cast<unsigned long long>(gen));
        safe_call_async(mm, [alive = this->alive, this, reopen, gen] {
            if (!alive->load(std::memory_order_acquire)) return;
            const std::uint64_t current =
                session_generation.load(std::memory_order_acquire);
            if (current != gen) {
                dbg_logf("post_device_open: stale open lambda "
                         "(gen=%llu current=%llu), no-op",
                         static_cast<unsigned long long>(gen),
                         static_cast<unsigned long long>(current));
                return;
            }
            dbg_log("post_device_open: callAsync lambda EXECUTING on MSG thread");
            reopen();
            dbg_log("post_device_open: callAsync lambda DONE");
        });
    } else {
        dbg_log("post_device_open: executing directly (already on MSG thread or no MM)");
        reopen();
    }
    dbg_log("post_device_open: EXIT");
}

std::optional<AudioEngine::Impl::DeviceOpenOutcome>
AudioEngine::Impl::emit_reconnect_diagnostic(const DeviceOpenParams& params,
                                             const char* code,
                                             const juce::String& message,
                                             bool recoverable) {
    if (!(params.reconnect_attempt && recoverable)) return std::nullopt;
    // A bounced automatic reconnect attempt is not news the user can act on:
    // the interruption was already reported once, the exact identity is still
    // held, and the scheduler retries on its own backoff. Keep it as a
    // diagnostic instead of raising a fresh error for every attempt — a driver
    // that is still starting can easily bounce several, and a long endpoint scan
    // can overshoot its deadline and make a second retry immediately due.
    dbg_logf("emit_reconnect_diagnostic: code=%s recoverable=1 backend=%s "
             "msg=\"%s\" (diagnostic only, no EVENT_DEVICE_STATE)",
             code, device_backend_wire_name(params.backend),
             message.toStdString().c_str());
    push_event(Event{EVENT_STATUS, 0,
                     std::string("reconnect attempt failed (") + code +
                         "): " + message.toStdString() +
                         " | retrying exact device identity"});
    return DeviceOpenOutcome::failure(code, message.toStdString(), recoverable);
}

AudioEngine::Impl::DeviceOpenOutcome
AudioEngine::Impl::open_device_on_message_thread(
    const DeviceOpenParams& params, std::uint64_t request_id) {
    // The headphone copy belongs to the session that this open replaces.
    if (params.reconnect_attempt) {
        end_headphone_monitor(headphone_status::kDisconnected,
                              "the main audio route was interrupted");
    } else {
        end_headphone_monitor(headphone_status::kStopped,
                              "the main audio route was changed");
    }
    if (device_backend_is_split(params.backend)) {
        // Opened by exact endpoint ID, and never by the device manager. The open
        // below closes an ASIO device before it does anything else.
        audio_callback.set_required_device({}, {});
    }
#if PATCHTRAY_NATIVE_TESTS
    // Hardware-free transaction tests (WIN-11 spec A10): the hook replaces the
    // real JUCE device type scan / COM endpoint scan / driver open, while the
    // wrapper applies the same authoritative state transitions the production
    // path applies — active_device_identity and audio_callback_registered —
    // so the outer transaction observes identical state.
    if (test_open_hook) {
        auto outcome = test_open_hook(params, request_id);
        if (outcome.success) {
            active_device_identity = params;
            audio_callback_registered.store(true, std::memory_order_release);
        } else {
            // The real path tears the current session down before attempting
            // the open, so a failed open leaves nothing registered.
            active_device_identity = {};
            audio_callback_registered.store(false, std::memory_order_release);
        }
        return outcome;
    }
#endif
    if (device_backend_is_split(params.backend)) {
        return open_split_on_message_thread(params, request_id);
    }
    // ASIO path (backend == asio, or unknown from the legacy path).
    const juce::String requested_name = juce::String::fromUTF8(
        params.display_name.data(),
        static_cast<int>(params.display_name.size()));
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    const bool on_msg_thread = mm != nullptr && mm->isThisTheMessageThread();
    push_event(Event{EVENT_STATUS, 0,
        "open_device: on_message_thread=" + juce::String(on_msg_thread ? "true" : "false").toStdString()});
    dbg_logf("open_device_on_message_thread: ENTER request_id=%llu "
             "on_msg_thread=%d initialised=%d cb_registered=%d",
             static_cast<unsigned long long>(request_id),
             on_msg_thread ? 1 : 0, device_manager_initialised ? 1 : 0,
             audio_callback_registered.load(std::memory_order_acquire) ? 1 : 0);

    // Structured error helper: every failure emits the extended device state
    // with a stable error code (section 4.2 item 8) AND returns the precise
    // failure outcome (WIN-11 spec A2) so the session transaction — not the
    // open function — owns rollback ordering and exactly-once completion.
    const auto emit_error = [&](const char* code, const juce::String& message,
                                bool recoverable = false) -> DeviceOpenOutcome {
        // A bounced automatic reconnect attempt is diagnostic-only (see
        // emit_reconnect_diagnostic): the interruption was already reported and
        // the scheduler retries on its own backoff. Manual apply/open errors and
        // nonrecoverable errors fall through to the authoritative device-state
        // event below.
        if (const auto diagnostic =
                emit_reconnect_diagnostic(params, code, message, recoverable)) {
            return *diagnostic;
        }
        DeviceSessionState state;
        state.status = recoverable ? "Disconnected" : "Error";
        state.driver_name = params.display_name;
        state.backend = DeviceBackend::asio;
        state.juce_type_name = kAsioTypeName;
        state.display_name = params.display_name;
        state.error_code = code;
        state.error_message = message.toStdString();
        state.retry_delay_ms = recoverable ? kRecoverableErrorRetryMs : -1;
        state.session_generation =
            session_generation.load(std::memory_order_acquire);
        dbg_logf("open_device_on_message_thread: emit_error request_id=%llu "
                 "code=%s recoverable=%d msg=\"%s\"",
                 static_cast<unsigned long long>(request_id),
                 code, recoverable ? 1 : 0, message.toStdString().c_str());
        push_event(Event{EVENT_DEVICE_STATE, 1, device_state_json_ex(state)});
        return DeviceOpenOutcome::failure(code, message.toStdString(),
                                          recoverable);
    };

    const bool is_switching = device_manager_initialised;
    SwitchInProgressGuard switch_guard(device_switch_in_progress, is_switching);

    // A live split session is always fully torn down before an ASIO open (the two
    // never coexist: one logical session). The split session owns one full-duplex
    // device driving audio_callback directly, so closing it detaches that single
    // callback before the ASIO path registers it with device_manager.
    if (split_session) {
        dbg_log("open_device_on_message_thread: closing split session before ASIO open");
        split_session.reset();
        audio_callback_registered.store(false, std::memory_order_release);
        drain_retired_graphs(true);
    }

    // For the first open, close_device is a no-op (nothing to close).
    // For subsequent switches, just remove the callback before switching.
    // setAudioDeviceSetup will handle teardown/reopen internally.
    if (!device_manager_initialised) {
        dbg_log("open_device_on_message_thread: first open, calling close_device_on_message_thread(false)");
        close_device_on_message_thread(false);
    } else {
        bool removed_callback = false;
        {
            std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
            if (audio_callback_registered.load(std::memory_order_acquire)) {
                dbg_log("open_device_on_message_thread: removing audio callback before switch");
                device_manager.removeAudioCallback(&audio_callback);
                audio_callback_registered.store(false, std::memory_order_release);
                removed_callback = true;
            }
        }
        if (removed_callback) {
            drain_retired_graphs(true);
        }
    }

    auto* type = device_type_for_backend(DeviceBackend::asio);
    if (type == nullptr) {
        dbg_log("open_device_on_message_thread: ASIO device type is unavailable");
        return emit_error(device_error_code::kUnsupportedBackend,
                          "ASIO device type is unavailable");
    }

    // Identity revalidation (section 3.2): the driver must still exist in a
    // fresh scan at open time.
    type->scanForDevices();
    const auto names = type->getDeviceNames(false);
    if (!names.contains(requested_name)) {
        dbg_logf("open_device_on_message_thread: device \"%s\" not found in scan",
                 requested_name.toStdString().c_str());
        // The callback is detached, so a device that is still open serves
        // nobody. A rollback opens its own again.
        seh_close_audio_device(&device_manager);
        return emit_error(device_error_code::kDeviceNotFound,
                          "audio device was not found", true);
    }

    int max_inputs = 2;
    int max_outputs = 2;
    int raw_inputs = 0;
    int raw_outputs = 0;
    if (!is_switching) {
        DeviceProbe probe;
        if (seh_probe_device(type, &requested_name, &requested_name,
                             &probe) &&
            probe.success) {
            // The stereo cap is gone (section 4.1 item 6): default activation
            // covers the whole device up to the 64-per-direction ceiling, so
            // a Voicemeeter Insert driver opens all 22/34 channels.
            raw_inputs = static_cast<int>(probe.input_names.size());
            raw_outputs = static_cast<int>(probe.output_names.size());
            max_inputs = juce::jmin(
                raw_inputs, patchtray::safety_limits::kDeviceChannelsPerDirection);
            max_outputs = juce::jmin(
                raw_outputs, patchtray::safety_limits::kDeviceChannelsPerDirection);
            dbg_logf("open_device_on_message_thread: probe device inCh=%d outCh=%d -> cap in=%d out=%d",
                     raw_inputs, raw_outputs, max_inputs, max_outputs);
        } else {
            dbg_log("open_device_on_message_thread: probe failed or faulted, falling back to stereo");
        }
    }

    // Bounds revalidation (V5/V7): every requested absolute channel index
    // must be within the device ceiling and the probed channel count.
    const auto channels_valid = [&](const std::vector<int>& channels,
                                    int raw_count) {
        for (const int channel : channels) {
            if (!patchtray::safety_limits::device_channel_index_valid(channel)) {
                return false;
            }
            if (raw_count > 0 && channel >= raw_count) {
                return false;
            }
        }
        return true;
    };
    if (!channels_valid(params.input_channels, raw_inputs) ||
        !channels_valid(params.output_channels, raw_outputs)) {
        return emit_error(device_error_code::kInvalidRequest,
                          "requested channel index is out of range");
    }

    juce::AudioDeviceManager::AudioDeviceSetup setup;
    setup.inputDeviceName = requested_name;
    setup.outputDeviceName = requested_name;

    // --- Channel activation: use explicit masks if the frontend specified
    // channels, otherwise fall back to defaults. This is critical for
    // Voicemeeter Insert ASIO where the active inserts may be on channels
    // 2-3 (IN #2), not the default 0-1 (IN #1, which may have inserts
    // bypassed). Without explicit activation, JUCE activates channels 0-1
    // and the user's selected channels (2-3) never receive signal.
    const bool use_explicit_in = !params.input_channels.empty();
    const bool use_explicit_out = !params.output_channels.empty();
    setup.useDefaultInputChannels = !use_explicit_in;
    setup.useDefaultOutputChannels = !use_explicit_out;

    if (use_explicit_in) {
        for (int ch : params.input_channels) {
            setup.inputChannels.setBit(ch);
        }
        max_inputs = static_cast<int>(params.input_channels.size());
        juce::String ch_str;
        for (size_t i = 0; i < params.input_channels.size(); ++i) {
            if (i > 0) ch_str << ",";
            ch_str << juce::String(params.input_channels[i]);
        }
        dbg_logf("open_device_on_message_thread: explicit input channels: [%s] count=%d",
                 ch_str.toStdString().c_str(), max_inputs);
    }
    if (use_explicit_out) {
        for (int ch : params.output_channels) {
            setup.outputChannels.setBit(ch);
        }
        max_outputs = static_cast<int>(params.output_channels.size());
        juce::String ch_str;
        for (size_t i = 0; i < params.output_channels.size(); ++i) {
            if (i > 0) ch_str << ",";
            ch_str << juce::String(params.output_channels[i]);
        }
        dbg_logf("open_device_on_message_thread: explicit output channels: [%s] count=%d",
                 ch_str.toStdString().c_str(), max_outputs);
    }

    // Sample rate / buffer size policy:
    //  - Legacy open (no explicit format): leave sr/bs at 0 so JUCE picks
    //    the driver's defaults (unchanged legacy behavior).
    //  - apply_audio_session with an explicit format: request it and require
    //    actual == requested afterwards (section 3.5).
    //  - The channel bitmasks (setup.inputChannels / outputChannels) are
    //    ALWAYS preserved for the first-open initialise call.
    setup.sampleRate = params.sample_rate;
    setup.bufferSize = params.buffer_size;

    // Use initialise on the first open. For subsequent channel switches,
    // fully close the device (releasing the ASIO COM object) and re-run
    // initialise with the new channel masks. Many virtual/hardware ASIO
    // drivers cannot reconfigure input channel buffers on a live COM
    // object via setAudioDeviceSetup (fails with "Can't create i/o buffers"
    // on Voicemeeter Potato), so a full COM release + CoCreateInstance is
    // required.
    juce::String init_error;
    bool seh_faulted = false;
    if (!is_switching) {
        dbg_logf("open_device_on_message_thread: calling device_manager.initialise(in=%d out=%d)",
                 max_inputs, max_outputs);
        std::string err_std;
        seh_faulted = !seh_initialise(&device_manager, max_inputs, max_outputs, &setup, err_std);
        init_error = juce::String(err_std);
        if (!seh_faulted && init_error.isEmpty()) {
            device_manager_initialised = true;
        }
        dbg_logf("open_device_on_message_thread: initialise returned faulted=%d error=\"%s\"",
                 seh_faulted ? 1 : 0, init_error.toStdString().c_str());
    } else {
        dbg_log("open_device_on_message_thread: tearing down device before channel switch (full COM reload)");

        // Remove callback already done above. Close fully to release the ASIO COM object.
        // closeAudioDevice() destroys the ASIOAudioIODevice -> destructor calls removeCurrentDriver()
        // -> asioObject->Release() -> COM object freed. This is required because Voicemeeter
        // (and many virtual/hardware ASIO drivers) cannot reconfigure input channel buffers
        // on a live COM object via setAudioDeviceSetup (fails with "Can't create i/o buffers").
        const bool close_ok = seh_close_audio_device(&device_manager);
        device_manager_initialised = false;  // force the first-open initialise branch below
        if (!close_ok) {
            dbg_log("open_device_on_message_thread: closeAudioDevice FAULTED (SEH) during switch teardown");
            audio_callback_registered.store(false, std::memory_order_release);
            return emit_error(device_error_code::kDriverFault,
                              "audio driver crashed during close", true);
        }
        dbg_log("open_device_on_message_thread: closeAudioDevice done, COM released");

        // Give virtual ASIO driver helper threads time to exit before CoCreateInstance.
        // Voicemeeter spawns internal threads that need to settle after Release().
        juce::Thread::sleep(100);
        dbg_log("open_device_on_message_thread: post-close quiesce done, re-initialising with new channels");

        // Fresh initialise with new channel masks — forces CoCreateInstance + clean driver state.
        std::string err_std;
        seh_faulted = !seh_initialise(&device_manager, max_inputs, max_outputs, &setup, err_std);
        init_error = juce::String(err_std);
        if (!seh_faulted && init_error.isEmpty()) {
            device_manager_initialised = true;
        }
        dbg_logf("open_device_on_message_thread: re-initialise returned faulted=%d error=\"%s\"",
                 seh_faulted ? 1 : 0, init_error.toStdString().c_str());
    }

    if (seh_faulted || init_error.isNotEmpty()) {
        dbg_logf("open_device_on_message_thread: init %s, aborting",
                 seh_faulted ? "SEH FAULT" : "error");
        // Always fully clean up on ANY failure so the next open is recoverable.
        // close_device_on_message_thread(false) calls closeAudioDevice() (safe on broken
        // state), resets device_manager_initialised=false (so next open takes the clean
        // first-open initialise branch), and clears active_device_identity. This prevents
        // the "permanently broken device" state where a failed setAudioDeviceSetup left
        // device_manager_initialised=true and all subsequent opens hit the broken path.
        close_device_on_message_thread(false);
        if (seh_faulted) {
            return emit_error(device_error_code::kDriverFault, init_error, true);
        }
        // V16: ASIO open reports allocated/in-use/init failure; the
        // stable code is what Rust maps to human copy.
        return emit_error(device_error_code::kDeviceInUse, init_error, true);
    }

    // NOTE: Do NOT call setAudioDeviceSetup again after this point.
    // A previous "post-open fixup" that called setAudioDeviceSetup to
    // force input channels was stopping the device and causing the ASIO
    // callback to never fire (callback_count stayed at 0). The device is
    // now running — just register the callback.

    auto* device_before = device_manager.getCurrentAudioDevice();
    if (device_before == nullptr ||
        device_before->getTypeName() != kAsioTypeName ||
        device_before->getName() != requested_name) {
        dbg_log("open_device_on_message_thread: JUCE did not open the requested device");
        close_device_on_message_thread(false);
        return emit_error(device_error_code::kDeviceNotFound,
                          "the selected audio device did not open", true);
    }
    // Checked above for this open. The callback checks every later start,
    // including one that JUCE makes on its own.
    audio_callback.set_required_device(kAsioTypeName, requested_name);
    dbg_logf("open_device_on_message_thread: device_before addAudioCallback=%p isPlaying=%d",
             static_cast<void*>(device_before),
             (device_before != nullptr && device_before->isPlaying()) ? 1 : 0);

    {
        std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
        // Publish the conservative state before JUCE can invoke the callback.
        // Graph retirement must never interpret an in-progress registration as
        // proof that old raw pointers are safe to destroy.
        audio_callback_registered.store(true, std::memory_order_release);
        try {
            device_manager.addAudioCallback(&audio_callback);
        } catch (...) {
            // addAudioCallback has no transactional contract.  Prove
            // quiescence with a removal before publishing false; if removal
            // itself fails, keep the conservative true state.
            try {
                device_manager.removeAudioCallback(&audio_callback);
                audio_callback_registered.store(false, std::memory_order_release);
            } catch (...) {
                audio_callback_registered.store(true, std::memory_order_release);
            }
            throw;
        }
    }
    dbg_log("open_device_on_message_thread: added main audio callback");

    active_device_identity = params;

    auto* device = device_manager.getCurrentAudioDevice();
    // --- Diagnostic: compare device pointer before/after addAudioCallback (H5) ---
    if (device != device_before) {
        dbg_logf("WARNING: device pointer changed across addAudioCallback: "
                 "before=%p after=%p — callback may be on a stale device (H5)",
                 static_cast<void*>(device_before), static_cast<void*>(device));
    }

    double sr = device != nullptr ? device->getCurrentSampleRate()
                                  : audio_callback.sample_rate();
    const int bs = device != nullptr ? device->getCurrentBufferSizeSamples()
                                     : audio_callback.buffer_size();
    if (!std::isfinite(sr) || sr < 0.0) {
        sr = 0.0;
    }

    // Format revalidation (section 3.5): an explicitly requested rate/buffer
    // must be what the device actually opened at; JUCE silently substitutes
    // otherwise, so verify and fail with a stable code.
    if (device != nullptr &&
        ((params.sample_rate > 0.0 && sr != params.sample_rate) ||
         (params.buffer_size > 0 && bs != params.buffer_size))) {
        dbg_logf("open_device_on_message_thread: format mismatch "
                 "(want sr=%.1f bs=%d, got sr=%.1f bs=%d), closing",
                 params.sample_rate, params.buffer_size, sr, bs);
        close_device_on_message_thread(false);
        return emit_error(device_error_code::kFormatNotAccepted,
                          "device did not accept the requested sample rate or "
                          "buffer size");
    }
    // The driver came back at the format the user selected: the next edit asks
    // for exactly that and must not open the driver again.
    if (device != nullptr) {
        settle_preferred_format(active_device_identity, sr, bs);
    }

    // Diagnostic: log the actual active channel counts and whether the
    // device is still running after addAudioCallback.
    if (device != nullptr) {
        const auto in_bits = device->getActiveInputChannels();
        const auto out_bits = device->getActiveOutputChannels();
        const bool playing = device->isPlaying();
        dbg_logf("open_device_on_message_thread: device opened in=%d out=%d sr=%.1f bs=%d isPlaying=%d",
                 in_bits.countNumberOfSetBits(), out_bits.countNumberOfSetBits(), sr, bs,
                 playing ? 1 : 0);
        push_event(Event{EVENT_STATUS, 0,
            "device opened: " + requested_name.toStdString()
            + " | active inputs: " + juce::String(in_bits.countNumberOfSetBits()).toStdString()
            + " | active outputs: " + juce::String(out_bits.countNumberOfSetBits()).toStdString()
            + " | sr: " + juce::String(sr, 1).toStdString()
            + " | bs: " + juce::String(bs).toStdString()
            + " | isPlaying: " + juce::String(playing ? "true" : "false").toStdString()});
    }

    int input_latency = 0;
    int output_latency = 0;
    if (device != nullptr) {
        input_latency = device->getInputLatencyInSamples();
        output_latency = device->getOutputLatencyInSamples();
    }

    DeviceSessionState state;
    state.status = "Running";
    state.driver_name = params.display_name;
    state.sample_rate = sr;
    state.buffer_size = bs;
    state.input_latency = input_latency;
    state.output_latency = output_latency;
    state.backend = DeviceBackend::asio;
    state.juce_type_name = kAsioTypeName;
    state.display_name = params.display_name;
    state.session_generation =
        session_generation.load(std::memory_order_acquire);
    if (device != nullptr) {
        state.active_input_channels =
            big_integer_to_channels(device->getActiveInputChannels());
        state.active_output_channels =
            big_integer_to_channels(device->getActiveOutputChannels());
    }
    push_event(Event{EVENT_DEVICE_STATE, 0, device_state_json_ex(state)});
    dbg_log("open_device_on_message_thread: EXIT ok");
    return DeviceOpenOutcome::ok();
}

EndpointScanResult AudioEngine::Impl::scan_endpoints() {
#if PATCHTRAY_NATIVE_TESTS
    if (test_endpoint_scan_hook) return test_endpoint_scan_hook();
    // That hook opens devices which this computer does not have.
    if (test_open_hook) return {};
#endif
    return scan_active_endpoints();
}

bool AudioEngine::Impl::route_is_virtual_cable_loop(
    const DeviceOpenParams& params) {
    // An ASIO driver names no Windows endpoints, so nothing is known about it.
    if (!device_backend_is_split(params.backend)) return false;
    return is_virtual_cable_loop(scan_endpoints().endpoints,
                                 params.input_endpoint_id,
                                 params.output_endpoint_id);
}

AudioEngine::Impl::ResolvedSplitOpenTarget
AudioEngine::Impl::resolve_split_open_target(const DeviceOpenParams& params) {
    ResolvedSplitOpenTarget resolved;
    auto* type = device_type_for_backend(params.backend);
    if (type == nullptr) {
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kUnsupportedBackend,
            "audio backend type is unavailable", false);
        return resolved;
    }
    const auto route = classify_endpoint_route(
        params.backend, params.input_endpoint_id, params.output_endpoint_id,
        params.container_id);
    if (route == EndpointRoute::invalid) {
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kInvalidRequest,
            "the independent route ID does not match its endpoints", false);
        return resolved;
    }
    resolved.independent = route == EndpointRoute::independent;

    const EndpointScanResult scan = scan_endpoints();
    if (!scan.ok) {
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kDeviceNotFound,
            "Core Audio endpoint scan failed", true);
        return resolved;
    }
    // Every open comes through here, also a rollback and a reconnect.
    if (is_virtual_cable_loop(scan.endpoints, params.input_endpoint_id,
                              params.output_endpoint_id)) {
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kVirtualCableLoop, kVirtualCableLoopMessage,
            false);
        return resolved;
    }
    const EndpointIdentity* capture_endpoint = nullptr;
    const EndpointIdentity* render_endpoint = nullptr;
    for (const auto& endpoint : scan.endpoints) {
        if (endpoint.endpoint_id == params.input_endpoint_id) {
            capture_endpoint = &endpoint;
        }
        if (endpoint.endpoint_id == params.output_endpoint_id) {
            render_endpoint = &endpoint;
        }
    }
    if (capture_endpoint == nullptr || render_endpoint == nullptr) {
        // Independent devices come and go separately, so name the missing one.
        const char* message = "audio endpoints are no longer present";
        if (resolved.independent && capture_endpoint != nullptr) {
            message = "the selected output device is not connected";
        } else if (resolved.independent && render_endpoint != nullptr) {
            message = "the selected input device is not connected";
        }
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kDeviceNotFound, message, true);
        return resolved;
    }
    const std::string in_container =
        normalize_guid_string(capture_endpoint->container_id);
    const std::string out_container =
        normalize_guid_string(render_endpoint->container_id);
    if (!resolved.independent &&
        (in_container.empty() || in_container != out_container ||
         (!params.container_id.empty() &&
          in_container != normalize_guid_string(params.container_id)))) {
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kEndpointMappingChanged,
            "audio endpoints are no longer one same-container pair", false);
        return resolved;
    }

    type->scanForDevices();
    if (params.backend == DeviceBackend::direct_sound) {
        const auto ds_scan = scan_direct_sound_devices();
        const auto juce_outputs = type->getDeviceNames(false);
        const auto juce_inputs = type->getDeviceNames(true);
        if (const auto* device = engine_device::find_direct_sound_device(
                ds_scan.inputs, capture_endpoint->direct_sound_guid)) {
            if (juce_inputs.contains(device->juce_name)) {
                resolved.capture_token = device->juce_name;
            }
        }
        if (const auto* device = engine_device::find_direct_sound_device(
                ds_scan.outputs, render_endpoint->direct_sound_guid)) {
            if (juce_outputs.contains(device->juce_name)) {
                resolved.render_token = device->juce_name;
            }
        }
    } else {
        const auto capture_tokens =
            resolve_wasapi_tokens(type, true, scan.endpoints);
        const auto render_tokens =
            resolve_wasapi_tokens(type, false, scan.endpoints);
        const auto capture_it =
            capture_tokens.find(params.input_endpoint_id);
        if (capture_it != capture_tokens.end()) {
            resolved.capture_token = capture_it->second;
        }
        const auto render_it = render_tokens.find(params.output_endpoint_id);
        if (render_it != render_tokens.end()) {
            resolved.render_token = render_it->second;
        }
    }
    if (resolved.capture_token.isEmpty() || resolved.render_token.isEmpty()) {
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kEndpointMappingChanged,
            "audio endpoints changed since the last enumeration", false);
        return resolved;
    }

    const auto channel_count = [&](const std::vector<int>& channels,
                                   bool& ok) -> int {
        ok = true;
        if (channels.empty()) return 2;
        int highest = -1;
        for (const int channel : channels) {
            if (!patchtray::safety_limits::device_channel_index_valid(
                    channel)) {
                ok = false;
                return 0;
            }
            highest = std::max(highest, channel);
        }
        return highest + 1;
    };
    bool capture_channels_ok = false;
    bool render_channels_ok = false;
    resolved.capture_channels =
        channel_count(params.input_channels, capture_channels_ok);
    resolved.render_channels =
        channel_count(params.output_channels, render_channels_ok);
    if (!capture_channels_ok || !render_channels_ok) {
        resolved.outcome = DeviceOpenOutcome::failure(
            device_error_code::kInvalidRequest,
            "requested channel index is out of range", false);
        return resolved;
    }
    resolved.device_type = type;
    resolved.outcome = DeviceOpenOutcome::ok();
    return resolved;
}

AudioEngine::Impl::ResolvedSplitOpenTarget
AudioEngine::Impl::resolve_shared_render_endpoint(
    const std::string& endpoint_id, const std::string& main_input_id) {
    ResolvedSplitOpenTarget resolved;
    const auto fail = [&resolved](const char* code, const char* message,
                                  bool recoverable) {
        resolved.outcome = DeviceOpenOutcome::failure(code, message, recoverable);
        return resolved;
    };
    juce::AudioIODeviceType* type = nullptr;
    EndpointScanResult scan;
#if PATCHTRAY_NATIVE_TESTS
    if (test_render_scan_hook) {
        scan = test_render_scan_hook(type);
    } else
#endif
    {
        type = device_type_for_backend(DeviceBackend::wasapi_shared);
        scan = scan_active_endpoints();
    }
    if (type == nullptr || !scan.ok) {
        return fail(device_error_code::kDeviceNotFound,
                    "Windows audio devices could not be listed", false);
    }
    const bool present = std::any_of(
        scan.endpoints.begin(), scan.endpoints.end(), [&](const auto& endpoint) {
            return endpoint.direction == EndpointDirection::render &&
                   endpoint.endpoint_id == endpoint_id;
        });
    if (!present) {
        return fail(device_error_code::kDeviceNotFound,
                    "the headphone device is not connected", true);
    }
    if (is_virtual_cable_loop(scan.endpoints, main_input_id, endpoint_id)) {
        return fail(device_error_code::kVirtualCableLoop,
                    kVirtualCableLoopMessage, false);
    }
    type->scanForDevices();
    const auto tokens = resolve_wasapi_tokens(type, false, scan.endpoints);
    const auto found = tokens.find(endpoint_id);
    if (found == tokens.end() || found->second.isEmpty()) {
        return fail(device_error_code::kEndpointMappingChanged,
                    "Windows audio devices changed; try again", false);
    }
    resolved.device_type = type;
    resolved.render_token = found->second;
    resolved.outcome = DeviceOpenOutcome::ok();
    return resolved;
}

AudioEngine::Impl::DeviceOpenOutcome
AudioEngine::Impl::open_split_on_message_thread(DeviceOpenParams params,
                                                std::uint64_t request_id) {
    // Split backends identify two endpoints but own ONE full-duplex JUCE
    // device and ONE engine callback inside a SplitDuplexSession; JUCE
    // services both directions from that single callback. Nothing is
    // registered with device_manager. This is NOT a second logical session.
    dbg_logf("open_split_on_message_thread: ENTER request_id=%llu backend=%s",
             static_cast<unsigned long long>(request_id),
             device_backend_wire_name(params.backend));

    SwitchInProgressGuard switch_guard(device_switch_in_progress, true);

    // An apply/open command cancels any legacy in-flight capability cadence job
    // before opening the real session: the probe's temporary exclusive open
    // must not contend with the
    // production open, and active qualification never runs while PatchTray
    // owns a running session. Message thread, so the reset is safe.
    if (exclusive_cadence_probe_job) {
        exclusive_cadence_probe_job->cancel();
        exclusive_cadence_probe_job.reset();
    }

    // WIN-11 (spec A2): every failure returns the precise outcome so the
    // session transaction owns rollback ordering and exactly-once completion;
    // the EVENT_DEVICE_STATE publication remains for UI/diagnostics.
    const auto emit_error = [&](const char* code, const juce::String& message,
                                bool recoverable = false) -> DeviceOpenOutcome {
        return report_split_open_failure(params, request_id, code, message,
                                         recoverable);
    };
    split_open_state_pending = false;

    // --- Teardown of the current session (either backend kind) -------------
    {
        std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
        if (audio_callback_registered.load(std::memory_order_acquire)) {
            if (split_session) {
                dbg_log("open_split_on_message_thread: closing live split session");
                split_session.reset();
            } else {
                dbg_log("open_split_on_message_thread: removing ASIO callback before backend switch");
                try {
                    device_manager.removeAudioCallback(&audio_callback);
                } catch (...) {
                }
            }
            audio_callback_registered.store(false, std::memory_order_release);
        }
    }
    drain_retired_graphs(true);
    if (device_manager_initialised) {
        dbg_log("open_split_on_message_thread: closing ASIO device before backend switch");
        seh_close_audio_device(&device_manager);
        device_manager_initialised = false;
        juce::Thread::sleep(100);
    }
    active_device_identity = {};

    const ResolvedSplitOpenTarget resolved = resolve_split_open_target(params);
    if (!resolved.outcome.success) {
        return emit_error(resolved.outcome.error_code.c_str(),
                          juce::String(resolved.outcome.error_message),
                          resolved.outcome.recoverable);
    }

    SplitDuplexOpenParams open_params;
    open_params.device_type = resolved.device_type;
    open_params.capture_device_name = resolved.capture_token;
    open_params.render_device_name = resolved.render_token;
    open_params.capture_channels = resolved.capture_channels;
    open_params.render_channels = resolved.render_channels;
    open_params.sample_rate = params.sample_rate;
    const bool recovering = request_id == 0;
    open_params.preferred_sample_rate =
        recovering ? params.preferred_sample_rate : 0.0;
    open_params.preferred_buffer_size =
        recovering ? params.preferred_buffer_size : 0;
    open_params.buffer_size = params.buffer_size;
    open_params.independent = resolved.independent;
    open_params.latency_profile = params.latency_profile;

    auto session = std::make_unique<SplitDuplexSession>(audio_callback);
    if (!session->open(open_params)) {
        // Retrying cannot fix two formats that do not fit together.
        const bool rejected = session->route_format_rejected();
        return emit_error(rejected
                              ? device_error_code::kIndependentRouteUnsupported
                              : device_error_code::kDeviceOpenFailed,
                          session->last_error(), !rejected);
    }

    // Validate the ACTUAL negotiated format. The one full-duplex device owns
    // both directions; a missing direction means the pair is not really duplex,
    // and an explicit request the device did not honor is terminal — there is no
    // fallback to a different format or a two-device path.
    if (session->active_input_channels().countNumberOfSetBits() <= 0 ||
        session->active_output_channels().countNumberOfSetBits() <= 0) {
        dbg_log("open_split_on_message_thread: duplex device opened without "
                "both directions, closing");
        session->close();
        return emit_error(device_error_code::kNotDuplex,
                          "duplex device did not open both capture and render");
    }
    const double actual_rate = session->sample_rate();
    if (params.sample_rate > 0.0 && actual_rate != params.sample_rate) {
        dbg_logf("open_split_on_message_thread: rate mismatch "
                 "(actual=%.1f requested=%.1f), closing",
                 actual_rate, params.sample_rate);
        session->close();
        return emit_error(device_error_code::kSampleRateMismatch,
                          "duplex device did not open at the requested sample rate");
    }
    const int actual_block = session->block_frames();
    if (params.buffer_size > 0 && actual_block != params.buffer_size) {
        dbg_logf("open_split_on_message_thread: buffer mismatch "
                 "(actual=%d requested=%d), closing",
                 actual_block, params.buffer_size);
        session->close();
        return emit_error(device_error_code::kFormatNotAccepted,
                          "duplex device did not open at the requested buffer size");
    }

    if (!session->start()) {
        session->close();
        return emit_error(device_error_code::kDeviceOpenFailed,
                          session->last_error(), true);
    }
    if (!settle_preferred_format(params, actual_rate, actual_block) &&
        recovering) {
        const auto missing = missing_selection(params.preferred_sample_rate,
                                               params.preferred_buffer_size,
                                               actual_rate, actual_block);
        dbg_logf("open_split_on_message_thread: selected %s not used, "
                 "running at %.1f / %d",
                 missing.c_str(), actual_rate, actual_block);
        push_event(Event{EVENT_STATUS, 0,
                         "selected format " + missing +
                             " is not available on \"" + params.display_name +
                             "\" after reconnecting; running at " +
                             rate_text(actual_rate) + " Hz / " +
                             std::to_string(actual_block) +
                             " samples. The next reconnect tries it again"});
    }

    split_session = std::move(session);
    audio_callback_registered.store(true, std::memory_order_release);
    params.capture_device_token = resolved.capture_token;
    params.render_device_token = resolved.render_token;
    active_device_identity = std::move(params);
    split_open_state_pending = true;
    // An independent route is not proven to run until its input has delivered
    // audio; resume_after_input_check() publishes that one.
    if (!split_session->awaiting_input()) publish_split_open_state();
    dbg_log("open_split_on_message_thread: EXIT ok");
    return DeviceOpenOutcome::ok();
}

AudioEngine::Impl::DeviceOpenOutcome
AudioEngine::Impl::report_split_open_failure(const DeviceOpenParams& params,
                                             std::uint64_t request_id,
                                             const char* code,
                                             const juce::String& message,
                                             bool recoverable) {
    // Mirror the ASIO contract (open_device_on_message_thread): a bounced
    // automatic reconnect attempt is diagnostic EVENT_STATUS only, never a
    // fresh EVENT_DEVICE_STATE. Without this guard a long endpoint scan that
    // overshoots its reconnect deadline makes a second retry immediately
    // due, publishing a duplicate "audio endpoints are no longer present"
    // device-state error (WIN-12 automatic-reconnect regression).
    // Manual apply/open errors and nonrecoverable errors fall through and
    // still publish their authoritative device-state event below.
    if (const auto diagnostic =
            emit_reconnect_diagnostic(params, code, message, recoverable)) {
        return *diagnostic;
    }
    DeviceSessionState state;
    state.status = recoverable ? "Disconnected" : "Error";
    state.driver_name = params.display_name;
    state.backend = params.backend;
    state.juce_type_name = params.juce_type_name;
    state.display_name = params.display_name;
    state.input_endpoint_id = params.input_endpoint_id;
    state.output_endpoint_id = params.output_endpoint_id;
    state.container_id = params.container_id;
    state.error_code = code;
    state.error_message = message.toStdString();
    state.retry_delay_ms = recoverable ? kRecoverableErrorRetryMs : -1;
    state.session_generation =
        session_generation.load(std::memory_order_acquire);
    // Mirror every split-open failure into the native debug log; the
    // device-state event alone leaves these exits invisible post-hoc.
    dbg_logf("report_split_open_failure: request_id=%llu code=%s "
             "recoverable=%d msg=\"%s\"",
             static_cast<unsigned long long>(request_id), code,
             recoverable ? 1 : 0, message.toStdString().c_str());
    push_event(Event{EVENT_DEVICE_STATE, 1, device_state_json_ex(state)});
    return DeviceOpenOutcome::failure(code, message.toStdString(), recoverable);
}

void AudioEngine::Impl::publish_split_open_state() {
    if (!std::exchange(split_open_state_pending, false) || !split_session) {
        return;
    }
    DeviceSessionState state;
    state.status = "Running";
    state.driver_name = active_device_identity.display_name;
    state.sample_rate = split_session->sample_rate();
    state.buffer_size = split_session->block_frames();
    state.input_latency = split_session->input_latency_samples();
    state.output_latency = split_session->output_latency_samples();
    state.backend = active_device_identity.backend;
    state.juce_type_name = active_device_identity.juce_type_name;
    state.display_name = active_device_identity.display_name;
    state.input_endpoint_id = active_device_identity.input_endpoint_id;
    state.output_endpoint_id = active_device_identity.output_endpoint_id;
    // A route ID is not a GUID; publish it exactly as the catalog did.
    state.container_id =
        split_session->is_independent()
            ? active_device_identity.container_id
            : normalize_guid_string(active_device_identity.container_id);
    state.input_endpoint_name =
        active_device_identity.capture_device_token.toStdString();
    state.output_endpoint_name =
        active_device_identity.render_device_token.toStdString();
    state.session_generation =
        session_generation.load(std::memory_order_acquire);
    // Publish the session's ACTUAL negotiated masks, not the requested prefix.
    state.active_input_channels =
        active_channel_indices(split_session->active_input_channels());
    state.active_output_channels =
        active_channel_indices(split_session->active_output_channels());
    push_event(Event{EVENT_DEVICE_STATE, 0, device_state_json_ex(state)});
    push_event(Event{EVENT_STATUS, 0,
                     "duplex endpoint pair opened: " +
                         active_device_identity.display_name +
                         " | backend: " +
                         device_backend_wire_name(
                             active_device_identity.backend)});
}

// --- Proof that an independent input delivers audio --------------------------

void AudioEngine::Impl::resume_after_input_check(
    DeviceOpenOutcome opened, const DeviceOpenParams& params,
    std::uint64_t generation,
    const std::shared_ptr<ApplyTransaction>& transaction,
    std::function<void(DeviceOpenOutcome)> resume) {
    // An older check belongs to a session that this open has already replaced.
    // Its resume function sees the newer generation and only completes.
    if (pending_input_check) finish_input_check(DeviceOpenOutcome::ok());

    if (!opened.success || !split_session || !split_session->awaiting_input()) {
        // Audio may have arrived since the open returned.
        if (opened.success) publish_split_open_state();
        resume(std::move(opened));
        return;
    }
    auto check = std::make_unique<PendingInputCheck>();
    check->generation = generation;
    check->deadline = std::chrono::steady_clock::now() + kInputStreamTimeout;
    check->transaction = transaction;
    check->params = params;
    check->resume = std::move(resume);
    pending_input_check = std::move(check);
    input_check_timer.start(kInputCheckIntervalMs);
}

void AudioEngine::Impl::service_input_check(
    std::chrono::steady_clock::time_point now) {
    if (!pending_input_check) {
        input_check_timer.stop();
        return;
    }
    const auto& check = *pending_input_check;
    const bool cancelled =
        check.transaction &&
        (check.transaction->completed.load(std::memory_order_acquire) ||
         check.transaction->cancel_requested.load(std::memory_order_acquire));
    if (cancelled || session_generation.load(std::memory_order_acquire) !=
                         check.generation) {
        // The resume function makes the same two checks and does not go live.
        finish_input_check(DeviceOpenOutcome::ok());
        return;
    }
    if (split_session && !split_session->awaiting_input()) {
        publish_split_open_state();
        finish_input_check(DeviceOpenOutcome::ok());
        return;
    }
    if (split_session && now < check.deadline) return;

    close_device_on_message_thread(false);
    finish_input_check(report_split_open_failure(
        check.params, check.transaction ? check.transaction->request_id : 0,
        device_error_code::kInputStreamStalled,
        "the input device started but delivered no audio", true));
}

void AudioEngine::Impl::finish_input_check(DeviceOpenOutcome outcome) {
    // Detached first, so that nothing the resume function does can find it.
    const auto check = std::move(pending_input_check);
    input_check_timer.stop();
    if (!check) return;
    try {
        check->resume(std::move(outcome));
    } catch (const std::exception& e) {
        complete_apply_after_exception(check->transaction, e.what());
    } catch (...) {
        complete_apply_after_exception(check->transaction, "unknown");
    }
}

// --- WIN-11 reconnect-target transaction rules (spec A9) ---------------------
// The runtime watchdog (AudioEngineTelemetry.cpp) consumes
// reconnect_device_identity; Rust session_request never drives native
// reconnect. Commit happens only at transaction success and after a successful
// rollback; failure with no remaining session clears; supersession leaves the
// state untouched because the newer generation owns it.

void AudioEngine::Impl::commit_reconnect_target(
    const DeviceOpenParams& active_identity) noexcept {
    DeviceOpenParams next = active_identity;
    const std::lock_guard<std::mutex> lock(reconnect_mutex);
    std::swap(reconnect_device_identity, next);
    // A freshly committed/restored session is healthy: reset the scheduler to
    // an unarmed baseline so a later interruption starts recovery from the
    // shortest backoff instead of inheriting stale arming state.
    reconnect_armed = false;
    reconnect_backoff_index = 0;
    reconnect_at = {};
    reconnect_stable_since = {};
    reconnect_resume_finalize_at = {};
    reconnect_callback_start_generation = 0;
    reconnect_cause_voicemeeter = false;
    voicemeeter_resume_callback_baseline = 0;
}

AudioEngine::Impl::DeviceWorkToken AudioEngine::Impl::begin_device_work(
    std::atomic<int>& counter) {
    counter.fetch_add(1, std::memory_order_acq_rel);
    // If this allocation fails, the constructor runs the deleter itself.
    return DeviceWorkToken(
        static_cast<void*>(&counter), [alive = this->alive](void* held) {
            // A message can outlive the engine, and with it the counter.
            if (!alive->load(std::memory_order_acquire)) return;
            static_cast<std::atomic<int>*>(held)->fetch_sub(
                1, std::memory_order_acq_rel);
        });
}

bool AudioEngine::Impl::make_session_live_if_current(
    std::uint64_t expected_generation, std::uint64_t start_generation) {
    // New generations are accepted, and muted, under this lock.
    const std::lock_guard<std::mutex> lock(session_generation_mutex);
    return session_generation.load(std::memory_order_acquire) ==
               expected_generation &&
           audio_callback_registered.load(std::memory_order_acquire) &&
           audio_callback.make_session_live(start_generation);
}

void AudioEngine::Impl::clear_reconnect_target() noexcept {
    // Default DeviceOpenParams: backend unknown, auto_reconnect false. The
    // watchdog treats that as no session, so it never reports or recovers one
    // that was closed on purpose.
    commit_reconnect_target(DeviceOpenParams{});
}

void AudioEngine::Impl::close_device(bool emit_state) {
    // Marshal to the JUCE message thread if possible. During shutdown
    // (called from control_loop exit), the message manager may already be
    // gone — in that case execute directly to avoid a dangling-reference crash.
    //
    // NON-BLOCKING (fire-and-forget): the control thread MUST NOT block on
    // the message thread. We post the close work and return immediately. A
    // session_generation token (captured at post time) lets the lambda
    // detect it is stale (a newer open/close was initiated before it ran)
    // and no-op — this prevents a delayed close lambda from tearing down a
    // device that a subsequent open re-established.
    dbg_logf("close_device: ENTER emit_state=%d cb_registered=%d",
             emit_state ? 1 : 0,
             audio_callback_registered.load(std::memory_order_acquire) ? 1 : 0);

    // Bump the session generation; the captured value is what the lambda
    // compares against to detect staleness. Under the same lock, mute at once
    // instead of when the message thread gets to the close, and drop the
    // reconnect target so that an apply finishing right now cannot restore it.
    std::uint64_t gen = 0;
    {
        std::lock_guard<std::mutex> generation_lock(session_generation_mutex);
        gen = session_generation.fetch_add(1, std::memory_order_release) + 1;
        audio_callback.set_session_ready(false);
        clear_reconnect_target();
    }
    silence_headphone_monitor();

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && !mm->isThisTheMessageThread()) {
        dbg_logf("close_device: marshalling to MSG thread via callAsync "
                 "(non-blocking, fire-and-forget) gen=%llu",
                 static_cast<unsigned long long>(gen));
        safe_call_async(mm, [alive = this->alive, this, emit_state, gen] {
            if (!alive->load(std::memory_order_acquire)) return;
            const std::uint64_t current = session_generation.load(std::memory_order_acquire);
            if (current != gen) {
                dbg_logf("close_device: stale close lambda (gen=%llu current=%llu), no-op",
                         static_cast<unsigned long long>(gen),
                         static_cast<unsigned long long>(current));
                return;
            }
            dbg_log("close_device: callAsync lambda EXECUTING on MSG thread");
            close_device_on_message_thread(emit_state);
            dbg_log("close_device: callAsync lambda DONE");
        });
    } else {
        // Already on the message thread, or no message manager (shutdown).
        dbg_log("close_device: executing directly (already on MSG thread or no MM)");
        close_device_on_message_thread(emit_state);
    }
    dbg_log("close_device: EXIT");
}

void AudioEngine::Impl::close_device_on_message_thread(bool emit_state) {
    audio_callback.set_session_ready(false);
    end_headphone_monitor(headphone_status::kStopped,
                          "the main audio route was stopped");
    split_open_state_pending = false;
    dbg_logf("close_device_on_message_thread: ENTER cb_registered=%d split=%d",
             audio_callback_registered.load(std::memory_order_acquire) ? 1 : 0,
             split_session != nullptr ? 1 : 0);

    // Split session close: the session owns one full-duplex device driving
    // audio_callback; reset() hides it from telemetry, then stops and closes
    // that single device synchronously, so no callback can still reference any
    // retired graph generation after it returns.
    if (split_session) {
        split_session.reset();
        audio_callback_registered.store(false, std::memory_order_release);
        drain_retired_graphs(true);
        device_manager_initialised = false;
        const auto previous = std::move(active_device_identity);
        active_device_identity = {};
        if (emit_state) {
            DeviceSessionState state;
            state.status = "Stopped";
            state.driver_name = previous.display_name;
            state.backend = previous.backend;
            state.juce_type_name = previous.juce_type_name;
            state.display_name = previous.display_name;
            state.input_endpoint_id = previous.input_endpoint_id;
            state.output_endpoint_id = previous.output_endpoint_id;
            state.container_id = previous.container_id;
            state.session_generation =
                session_generation.load(std::memory_order_acquire);
            push_event(Event{EVENT_DEVICE_STATE, 0,
                             device_state_json_ex(state)});
        }
        dbg_log("close_device_on_message_thread: EXIT (split closed)");
        return;
    }

    {
        std::lock_guard<std::mutex> callback_lock(audio_callback_mutex);
        if (audio_callback_registered.load(std::memory_order_acquire)) {
            dbg_log("close_device_on_message_thread: removeAudioCallback(audio_callback)");
            device_manager.removeAudioCallback(&audio_callback);
            audio_callback_registered.store(false, std::memory_order_release);
        }
    }
    // removeAudioCallback is synchronous: after it returns, no callback can
    // still reference any retired graph generation.
    drain_retired_graphs(true);
    dbg_log("close_device_on_message_thread: calling closeAudioDevice");
    const bool close_ok = seh_close_audio_device(&device_manager);
    const auto emit_structured = [&](const char* status,
                                     const DeviceOpenParams& identity,
                                     const char* code,
                                     const juce::String& message) {
        DeviceSessionState state;
        state.status = status;
        state.driver_name = identity.display_name;
        state.backend = DeviceBackend::asio;
        state.juce_type_name = identity.juce_type_name.empty()
                                 ? kAsioTypeName
                                 : identity.juce_type_name;
        state.display_name = identity.display_name;
        state.error_code = code != nullptr ? code : "";
        state.error_message = message.toStdString();
        state.retry_delay_ms = code != nullptr ? kRecoverableErrorRetryMs : -1;
        state.session_generation =
            session_generation.load(std::memory_order_acquire);
        push_event(Event{EVENT_DEVICE_STATE, code != nullptr ? 1 : 0,
                         device_state_json_ex(state)});
    };
    if (!close_ok) {
        dbg_log("close_device_on_message_thread: closeAudioDevice FAULTED (SEH)");
        device_manager_initialised = false;
        audio_callback_registered.store(false, std::memory_order_release);
        device_switch_in_progress.store(false, std::memory_order_release);
        const auto previous = std::move(active_device_identity);
        active_device_identity = {};
        if (emit_state) {
            emit_structured("Error", previous,
                            device_error_code::kDriverFault,
                            "audio driver crashed during close");
        }
        dbg_log("close_device_on_message_thread: EXIT (faulted)");
        return;
    }
    dbg_log("close_device_on_message_thread: closeAudioDevice returned");
    // H4: reset the initialised flag so the NEXT open takes the first-open
    // branch (clean initialise with defaults) rather than the re-initialise
    // branch that reads a now-stale getAudioDeviceSetup() (sampleRate=0/
    // bufferSize=0 after the device is closed).
    device_manager_initialised = false;
    const auto previous = std::move(active_device_identity);
    active_device_identity = {};
    if (emit_state) {
        emit_structured("Stopped", previous, nullptr, {});
    }
    dbg_log("close_device_on_message_thread: EXIT");
}
}  // namespace patchtray
