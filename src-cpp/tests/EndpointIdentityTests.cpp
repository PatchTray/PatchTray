// Fixture/property-store tests for the Windows endpoint identity helper
// (general-device-io plan section 3.1, Phase 1 acceptance row 1). Everything
// except the final live-enumeration smoke check runs on synthetic fixtures —
// no audio hardware is required. The smoke check skips silently on machines
// without active endpoints (e.g. CI) and on non-Windows platforms.
//
// Compiled into the patchtray_engine target when PATCHTRAY_BUILD_TESTS is on,
// so it receives the same include dirs and compile definitions as production
// sources. TestMain.cpp calls patchtray_run_endpoint_identity_tests().

#include <array>
#include <cstdint>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <cfgmgr32.h>
#endif

#include "WindowsEndpointIdentity.h"

namespace {

using patchtray::EndpointDirection;
using patchtray::EndpointIdentity;
using patchtray::EndpointPair;
using patchtray::EndpointScanResult;
using patchtray::PairKind;

class TestFailure final : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

// Thrown by checks that can only run against live hardware; the runner
// reports them as skipped, never failed.
class TestSkip final : public std::runtime_error {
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

EndpointIdentity make_endpoint(const std::string& id,
                               EndpointDirection direction,
                               const std::string& name,
                               const std::string& container,
                               const std::string& ds_guid = "",
                               const std::string& device_parent = "",
                               int mix_format_channels = 0) {
    EndpointIdentity endpoint;
    endpoint.endpoint_id = id;
    endpoint.direction = direction;
    endpoint.friendly_name = name;
    endpoint.container_id = container;
    endpoint.direct_sound_guid = ds_guid;
    endpoint.device_parent = device_parent;
    endpoint.mix_format_channels = mix_format_channels;
    return endpoint;
}

// Counts rows of each kind; optionally verifies every duplex row carries the
// expected container and equal non-empty parents on both sides.
struct PairTally {
    std::size_t duplex = 0;
    std::size_t capture_only = 0;
    std::size_t render_only = 0;
};

PairTally tally(const std::vector<EndpointPair>& pairs) {
    PairTally out;
    for (const auto& pair : pairs) {
        switch (pair.kind) {
            case PairKind::duplex: ++out.duplex; break;
            case PairKind::capture_only: ++out.capture_only; break;
            case PairKind::render_only: ++out.render_only; break;
        }
    }
    return out;
}

// True when some duplex row pairs the given capture endpoint id with the given
// render endpoint id.
bool has_duplex(const std::vector<EndpointPair>& pairs,
                const std::string& capture_id, const std::string& render_id) {
    for (const auto& pair : pairs) {
        if (pair.kind == PairKind::duplex &&
            pair.capture.endpoint_id == capture_id &&
            pair.render.endpoint_id == render_id) {
            return true;
        }
    }
    return false;
}

// True when the named endpoint appears only in a directional (non-duplex) row.
bool is_directional(const std::vector<EndpointPair>& pairs,
                    const std::string& endpoint_id) {
    for (const auto& pair : pairs) {
        if (pair.kind == PairKind::duplex) {
            if (pair.capture.endpoint_id == endpoint_id ||
                pair.render.endpoint_id == endpoint_id) {
                return false;
            }
        }
    }
    for (const auto& pair : pairs) {
        if (pair.kind == PairKind::capture_only &&
            pair.capture.endpoint_id == endpoint_id) {
            return true;
        }
        if (pair.kind == PairKind::render_only &&
            pair.render.endpoint_id == endpoint_id) {
            return true;
        }
    }
    return false;
}

// --- 01: VT_CLSID byte fixtures parse to canonical GUID strings --------------
// These byte arrays are exactly what a VT_CLSID PROPVARIANT carries in puuid
// (Data1/Data2/Data3 little-endian, Data4 raw): the production property-store
// read funnels them through guid_from_memory_bytes unchanged.
void test_01_vt_clsid_fixtures() {
    // PKEY_Device_ContainerId fmtid {8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}.
    constexpr std::array<std::uint8_t, 16> container_key{{
        0x06, 0xD2, 0x7E, 0x8C, 0x8A, 0x3F, 0x27, 0x48,
        0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C,
    }};
    PT_REQUIRE(patchtray::guid_from_memory_bytes(container_key.data(),
                                                 container_key.size()) ==
               "{8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}");

    // PKEY_AudioEndpoint_GUID fmtid {1DA5D803-D492-4EDD-8C23-E0C0FFEE7F0E}.
    constexpr std::array<std::uint8_t, 16> endpoint_key{{
        0x03, 0xD8, 0xA5, 0x1D, 0x92, 0xD4, 0xDD, 0x4E,
        0x8C, 0x23, 0xE0, 0xC0, 0xFF, 0xEE, 0x7F, 0x0E,
    }};
    PT_REQUIRE(patchtray::guid_from_memory_bytes(endpoint_key.data(),
                                                 endpoint_key.size()) ==
               "{1DA5D803-D492-4EDD-8C23-E0C0FFEE7F0E}");

    constexpr std::array<std::uint8_t, 16> zero_guid{};
    PT_REQUIRE(patchtray::guid_from_memory_bytes(zero_guid.data(),
                                                 zero_guid.size()) ==
               "{00000000-0000-0000-0000-000000000000}");

    // Anything that is not exactly 16 bytes is rejected.
    constexpr std::array<std::uint8_t, 15> short_guid{};
    PT_REQUIRE(patchtray::guid_from_memory_bytes(short_guid.data(),
                                                 short_guid.size()).empty());
    constexpr std::array<std::uint8_t, 17> long_guid{};
    PT_REQUIRE(patchtray::guid_from_memory_bytes(long_guid.data(),
                                                 long_guid.size()).empty());
    PT_REQUIRE(patchtray::guid_from_memory_bytes(nullptr, 16).empty());
}

// --- 02: GUID text normalization ---------------------------------------------
void test_02_guid_text_normalization() {
    const std::string canonical = "{8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}";
    PT_REQUIRE(patchtray::normalize_guid_string(canonical) == canonical);
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "{8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c}") == canonical);
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C") == canonical);
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "  {8c7Ed206-3F8a-4827-B3Ab-Ae9E1FaEfC6c}\t") == canonical);

    // Malformed inputs never normalize.
    PT_REQUIRE(patchtray::normalize_guid_string("").empty());
    PT_REQUIRE(patchtray::normalize_guid_string("   ").empty());
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "{8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C").empty());
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}").empty());
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "{8C7ED2063F8A4827B3ABAE9E1FAEFC6C}").empty());   // no hyphens
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "{8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6CG}").empty());
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "{8C7ED20G-3F8A-4827-B3AB-AE9E1FAEFC6C}").empty());  // bad hex
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "{8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6}").empty());   // short
}

// --- 03: USB-style shared container produces one duplex row -------------------
void test_03_usb_style_duplex_pair() {
    const std::string usb = "{A51D3C00-9E5F-4C3A-8A2B-1F2E3D4C5B6A}";
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{0.1.0}#{usb-mic}", EndpointDirection::capture,
                      "Microphone (USB Audio CODEC)", usb,
                      "{D5000000-0000-4000-8000-000000000001}"),
        make_endpoint("{0.0.0}#{usb-spk}", EndpointDirection::render,
                      "Speakers (USB Audio CODEC)", usb,
                      "{D5000000-0000-4000-8000-000000000002}"),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 1);
    const EndpointPair& pair = pairs.front();
    PT_REQUIRE(pair.kind == PairKind::duplex);
    PT_REQUIRE(pair.container_id == usb);
    PT_REQUIRE(pair.capture.endpoint_id == "{0.1.0}#{usb-mic}");
    PT_REQUIRE(pair.render.endpoint_id == "{0.0.0}#{usb-spk}");
    PT_REQUIRE(patchtray::unavailable_reason_for(pair.kind) == nullptr);
}

// --- 04: HDA-style onboard pair feeds the section 5.1 identity fields --------
void test_04_hda_style_pair_fields() {
    const std::string hda = "{B0A1D3C0-1111-4222-8333-444455556666}";
    const std::string mic_ds = "{D5111111-2222-4333-8444-555566667777}";
    const std::string spk_ds = "{D5AAAAAA-BBBB-4CCC-8DDD-EEEEFFFF0000}";
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{0.1.0}#{hda-mic}", EndpointDirection::capture,
                      "Microphone (Realtek(R) Audio)", hda, mic_ds),
        make_endpoint("{0.0.0}#{hda-spk}", EndpointDirection::render,
                      "Speakers (Realtek(R) Audio)", hda, spk_ds),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 1);
    const EndpointPair& pair = pairs.front();
    PT_REQUIRE(pair.kind == PairKind::duplex);
    // input/output_endpoint_id, container_id, input/output_direct_sound_guid.
    PT_REQUIRE(pair.capture.endpoint_id == "{0.1.0}#{hda-mic}");
    PT_REQUIRE(pair.render.endpoint_id == "{0.0.0}#{hda-spk}");
    PT_REQUIRE(pair.container_id == hda);
    PT_REQUIRE(pair.capture.direct_sound_guid == mic_ds);
    PT_REQUIRE(pair.render.direct_sound_guid == spk_ds);
    // Friendly names ride along as presentation only.
    PT_REQUIRE(pair.capture.friendly_name == "Microphone (Realtek(R) Audio)");
    PT_REQUIRE(pair.render.friendly_name == "Speakers (Realtek(R) Audio)");
}

// --- 05: Bluetooth-style MAC-derived shared container pairs -------------------
void test_05_bluetooth_style_pair() {
    // HFP capture and A2DP render endpoints of one headset share a
    // MAC-derived container ID.
    const std::string bt = "{02F4A1B2-C3D4-4E5F-8671-9A0B1C2D3E4F}";
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{0.1.0}#{bt-hfp}", EndpointDirection::capture,
                      "Headset (WH-1000XM4 Hands-Free AG Audio)", bt),
        make_endpoint("{0.0.0}#{bt-a2dp}", EndpointDirection::render,
                      "Headphones (WH-1000XM4 Stereo)", bt),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 1);
    PT_REQUIRE(pairs.front().kind == PairKind::duplex);
    PT_REQUIRE(pairs.front().container_id == bt);
}

// --- 06: Virtual drivers never pair with physical hardware --------------------
void test_06_virtual_driver_container_isolation() {
    const std::string usb = "{A51D3C00-9E5F-4C3A-8A2B-1F2E3D4C5B6A}";
    const std::string cable = "{CAB1E000-0000-4000-8000-000000000001}";
    const std::string vaio = "{0A100000-0000-4000-8000-000000000002}";
    const std::vector<EndpointIdentity> endpoints{
        // Physical USB pair.
        make_endpoint("{0.1.0}#{usb-mic}", EndpointDirection::capture,
                      "Microphone (USB Audio CODEC)", usb),
        make_endpoint("{0.0.0}#{usb-spk}", EndpointDirection::render,
                      "Speakers (USB Audio CODEC)", usb),
        // VB-Cable: its capture endpoint's container is cable-private.
        make_endpoint("{0.1.0}#{cable-out}", EndpointDirection::capture,
                      "CABLE Output (VB-Audio Virtual Cable)", cable),
        // VoiceMeeter VAIO: its render endpoint's container is vaio-private.
        make_endpoint("{0.0.0}#{vaio-in}", EndpointDirection::render,
                      "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)", vaio),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 3);
    // Exactly one duplex row: the physical USB pair.
    std::size_t duplex_count = 0;
    std::size_t capture_only = 0;
    std::size_t render_only = 0;
    for (const auto& pair : pairs) {
        switch (pair.kind) {
            case PairKind::duplex:
                ++duplex_count;
                PT_REQUIRE(pair.capture.endpoint_id == "{0.1.0}#{usb-mic}");
                PT_REQUIRE(pair.render.endpoint_id == "{0.0.0}#{usb-spk}");
                break;
            case PairKind::capture_only:
                ++capture_only;
                PT_REQUIRE(pair.capture.endpoint_id == "{0.1.0}#{cable-out}");
                break;
            case PairKind::render_only:
                ++render_only;
                PT_REQUIRE(pair.render.endpoint_id == "{0.0.0}#{vaio-in}");
                break;
        }
    }
    PT_REQUIRE(duplex_count == 1);
    PT_REQUIRE(capture_only == 1);
    PT_REQUIRE(render_only == 1);
}

// --- 07: Duplicate friendly names never affect pairing (name-blindness) -------
void test_07_duplicate_names_are_pairing_blind() {
    // Two reinstall-prefixed devices with byte-identical display names. The
    // ONLY correct pairing is by container identity, not by name or order.
    const std::string first = "{DEADBEEF-0001-4000-8000-00000000000A}";
    const std::string second = "{DEADBEEF-0002-4000-8000-00000000000B}";
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{0.1.0}#{mic-A}", EndpointDirection::capture,
                      "Microphone (2- USB Audio Device)", first),
        make_endpoint("{0.1.0}#{mic-B}", EndpointDirection::capture,
                      "Microphone (2- USB Audio Device)", second),
        make_endpoint("{0.0.0}#{spk-B}", EndpointDirection::render,
                      "Speakers (2- USB Audio Device)", second),
        make_endpoint("{0.0.0}#{spk-A}", EndpointDirection::render,
                      "Speakers (2- USB Audio Device)", first),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 2);
    // Capture encounter order is preserved: mic-A pairs with spk-A even
    // though spk-B appears first in the render list.
    PT_REQUIRE(pairs[0].kind == PairKind::duplex);
    PT_REQUIRE(pairs[0].capture.endpoint_id == "{0.1.0}#{mic-A}");
    PT_REQUIRE(pairs[0].render.endpoint_id == "{0.0.0}#{spk-A}");
    PT_REQUIRE(pairs[0].container_id == first);
    PT_REQUIRE(pairs[1].kind == PairKind::duplex);
    PT_REQUIRE(pairs[1].capture.endpoint_id == "{0.1.0}#{mic-B}");
    PT_REQUIRE(pairs[1].render.endpoint_id == "{0.0.0}#{spk-B}");
    PT_REQUIRE(pairs[1].container_id == second);
}

// --- 08: Directional rows and the empty-container rule ------------------------
void test_08_directional_rows_and_empty_container() {
    const std::string lonely = "{10DE1F00-0000-4000-8000-000000000001}";
    const std::string solo = "{101DE1F0-0000-4000-8000-000000000001}";
    const std::string real = "{A51D3C00-9E5F-4C3A-8A2B-1F2E3D4C5B6A}";
    const std::vector<EndpointIdentity> endpoints{
        // A capture endpoint with no container-mate: capture_only row.
        make_endpoint("{0.1.0}#{solo-mic}", EndpointDirection::capture,
                      "Line In (Generic)", solo),
        // Both empty: empty container IDs never pair, even with each other.
        make_endpoint("{0.1.0}#{nocont-cap}", EndpointDirection::capture,
                      "Mystery In", ""),
        make_endpoint("{0.0.0}#{nocont-ren}", EndpointDirection::render,
                      "Mystery Out", ""),
        // One side with a real container, the other empty: still no pair.
        make_endpoint("{0.1.0}#{half-cap}", EndpointDirection::capture,
                      "Half In", real),
        make_endpoint("{0.0.0}#{half-ren}", EndpointDirection::render,
                      "Half Out", ""),
        // A render endpoint with no container-mate: render_only row.
        make_endpoint("{0.0.0}#{solo-spk}", EndpointDirection::render,
                      "Line Out (Generic)", lonely),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 6);
    for (const auto& pair : pairs) {
        PT_REQUIRE(pair.kind != PairKind::duplex);
        PT_REQUIRE(pair.container_id.empty());
        const char* reason = patchtray::unavailable_reason_for(pair.kind);
        PT_REQUIRE(reason != nullptr);
        if (pair.kind == PairKind::capture_only) {
            PT_REQUIRE(std::string(reason) == "capture_only");
            PT_REQUIRE(!pair.capture.endpoint_id.empty());
            PT_REQUIRE(pair.render.endpoint_id.empty());
        } else {
            PT_REQUIRE(std::string(reason) == "render_only");
            PT_REQUIRE(pair.render.endpoint_id.empty() == false);
            PT_REQUIRE(pair.capture.endpoint_id.empty());
        }
    }
    // Capture rows precede leftover render rows.
    PT_REQUIRE(pairs[0].capture.endpoint_id == "{0.1.0}#{solo-mic}");
    PT_REQUIRE(pairs[1].capture.endpoint_id == "{0.1.0}#{nocont-cap}");
    PT_REQUIRE(pairs[2].capture.endpoint_id == "{0.1.0}#{half-cap}");
    PT_REQUIRE(pairs[3].render.endpoint_id == "{0.0.0}#{nocont-ren}");
    PT_REQUIRE(pairs[4].render.endpoint_id == "{0.0.0}#{half-ren}");
    PT_REQUIRE(pairs[5].render.endpoint_id == "{0.0.0}#{solo-spk}");
}

// --- 09: Greedy first-match within one shared container -----------------------
void test_09_greedy_match_within_shared_container() {
    const std::string shared = "{54A3ED00-0000-4000-8000-000000000001}";
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{0.1.0}#{cap-1}", EndpointDirection::capture,
                      "Input 1", shared),
        make_endpoint("{0.1.0}#{cap-2}", EndpointDirection::capture,
                      "Input 2", shared),
        make_endpoint("{0.0.0}#{ren-1}", EndpointDirection::render,
                      "Output 1", shared),
        make_endpoint("{0.0.0}#{ren-2}", EndpointDirection::render,
                      "Output 2", shared),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 2);
    PT_REQUIRE(pairs[0].kind == PairKind::duplex);
    PT_REQUIRE(pairs[0].capture.endpoint_id == "{0.1.0}#{cap-1}");
    PT_REQUIRE(pairs[0].render.endpoint_id == "{0.0.0}#{ren-1}");
    PT_REQUIRE(pairs[1].kind == PairKind::duplex);
    PT_REQUIRE(pairs[1].capture.endpoint_id == "{0.1.0}#{cap-2}");
    PT_REQUIRE(pairs[1].render.endpoint_id == "{0.0.0}#{ren-2}");

    // Surplus endpoints in a shared container surface as directional rows.
    const std::vector<EndpointIdentity> surplus{
        make_endpoint("{0.1.0}#{cap-1}", EndpointDirection::capture,
                      "Input 1", shared),
        make_endpoint("{0.1.0}#{cap-2}", EndpointDirection::capture,
                      "Input 2", shared),
        make_endpoint("{0.0.0}#{ren-1}", EndpointDirection::render,
                      "Output 1", shared),
    };
    const auto surplus_pairs = patchtray::pair_endpoints_by_container(surplus);
    PT_REQUIRE(surplus_pairs.size() == 2);
    PT_REQUIRE(surplus_pairs[0].kind == PairKind::duplex);
    PT_REQUIRE(surplus_pairs[1].kind == PairKind::capture_only);
    PT_REQUIRE(surplus_pairs[1].capture.endpoint_id == "{0.1.0}#{cap-2}");
}

// --- 10: DirectSound GUID correlation -----------------------------------------
void test_10_direct_sound_guid_correlation() {
    const std::string container = "{A51D3C00-9E5F-4C3A-8A2B-1F2E3D4C5B6A}";
    const std::string mic_ds = "{D5111111-2222-4333-8444-555566667777}";
    const std::string spk_ds = "{D5AAAAAA-BBBB-4CCC-8DDD-EEEEFFFF0000}";
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{0.1.0}#{mic}", EndpointDirection::capture,
                      "Microphone", container, mic_ds),
        make_endpoint("{0.0.0}#{spk}", EndpointDirection::render,
                      "Speakers", container, spk_ds),
        // An endpoint without the property is simply never a match.
        make_endpoint("{0.0.0}#{other}", EndpointDirection::render,
                      "Other", "{07DE3000-0000-4000-8000-000000000001}"),
    };
    // The query form does not matter: case, braces, and whitespace normalize.
    const auto* mic = patchtray::find_endpoint_by_direct_sound_guid(
        endpoints, "d5111111-2222-4333-8444-555566667777");
    PT_REQUIRE(mic != nullptr);
    PT_REQUIRE(mic->endpoint_id == "{0.1.0}#{mic}");
    const auto* spk = patchtray::find_endpoint_by_direct_sound_guid(
        endpoints, "  {d5aaaaaa-bbbb-4ccc-8ddd-eeeeffff0000} ");
    PT_REQUIRE(spk != nullptr);
    PT_REQUIRE(spk->endpoint_id == "{0.0.0}#{spk}");
    // Unmatched and empty queries return nullptr.
    PT_REQUIRE(patchtray::find_endpoint_by_direct_sound_guid(
                   endpoints, "{FFFFFFFF-FFFF-4FFF-8FFF-FFFFFFFFFFFF}") == nullptr);
    PT_REQUIRE(patchtray::find_endpoint_by_direct_sound_guid(endpoints, "") ==
               nullptr);
    PT_REQUIRE(patchtray::find_endpoint_by_direct_sound_guid(
                   endpoints, "not a guid") == nullptr);
}

// --- 11: Byte fixture <-> text normalization round-trip ------------------------
void test_11_guid_round_trip() {
    constexpr std::array<std::uint8_t, 16> bytes{{
        0x06, 0xD2, 0x7E, 0x8C, 0x8A, 0x3F, 0x27, 0x48,
        0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C,
    }};
    const std::string text =
        patchtray::guid_from_memory_bytes(bytes.data(), bytes.size());
    PT_REQUIRE(patchtray::normalize_guid_string(text) == text);
    // A lowercase unbraced rendering normalizes back to the same canonical
    // string the byte parser produced.
    PT_REQUIRE(patchtray::normalize_guid_string(
                   "8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c") == text);
}

// --- 12: Live enumeration smoke check (skips silently without hardware) --------
void test_12_live_enumeration_smoke() {
    const EndpointScanResult scan = patchtray::scan_active_endpoints();
    if (!scan.ok) {
        // Non-Windows stub, or COM unavailable on this machine.
        throw TestSkip("scan unavailable: " + scan.error);
    }
    if (scan.endpoints.empty()) {
        // CI machines commonly have no active audio endpoints; that is a
        // valid scan result, not a failure.
        throw TestSkip("no active audio endpoints on this machine");
    }
    for (const auto& endpoint : scan.endpoints) {
        PT_REQUIRE_DETAIL(!endpoint.endpoint_id.empty(),
                          "endpoint missing IMMDevice ID");
        // Whatever the property store yielded must already be canonical (or
        // absent), because the scan normalizes at read time.
        PT_REQUIRE_DETAIL(patchtray::normalize_guid_string(
                              endpoint.container_id) == endpoint.container_id,
                          "non-canonical container id: " + endpoint.container_id);
        PT_REQUIRE_DETAIL(patchtray::normalize_guid_string(
                              endpoint.direct_sound_guid) ==
                              endpoint.direct_sound_guid,
                          "non-canonical endpoint guid: " +
                              endpoint.direct_sound_guid);
    }
    // Pairing real hardware must obey the container gate: every duplex row
    // has equal non-empty container IDs on both sides, and each duplex row
    // accounts for exactly two endpoints (one capture + one render).
    const auto pairs = patchtray::pair_endpoints_by_container(scan.endpoints);
    std::size_t duplex_count = 0;
    for (const auto& pair : pairs) {
        if (pair.kind == PairKind::duplex) {
            ++duplex_count;
            PT_REQUIRE(!pair.container_id.empty());
            PT_REQUIRE(pair.capture.container_id == pair.container_id);
            PT_REQUIRE(pair.render.container_id == pair.container_id);
        }
    }
    PT_REQUIRE(pairs.size() + duplex_count == scan.endpoints.size());
    std::cout << "  (live scan: " << scan.endpoints.size() << " endpoints, "
              << pairs.size() << " catalog rows)\n";
}

// --- 13: Full live-rig integration (ground truth 2026-07-30) -----------------
// Models the confirmed rig: one real-container device (Scarlett) plus every
// virtual driver sharing the generic software container, discriminated by
// parent devnode. VB-Cable is 1:2 and known by its hardware ID, so its three ends
// stay apart (that ID is from driver databases; the rig recorded only the rest).
// VAC and the Steam mic are 1:1, Steam Speakers is render-only, and VoiceMeeter is
// an 8x9 shared-parent bus that must stay entirely directional.
void test_13_real_rig_integration() {
    const std::string generic = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";
    const std::string scarlett = "{19E877CD-53F4-11F1-8B95-F8FE5E81B8AB}";
    const std::string focusrite_parent =
        "FocusriteUSB\\Audio&Adapter\\1&2c3f869&2&";
    const std::string cable_parent = "ROOT\\MEDIA\\0002";
    const std::string vac_parent =
        "ROOT\\{83ED7F0E-2028-4956-B0B4-39C76FDAEF1D}\\0000";
    const std::string steam_mic_parent = "ROOT\\SteamStreamingMicrophone\\0000";
    const std::string steam_spk_parent = "ROOT\\SteamStreamingSpeakers\\0000";
    const std::string vm_parent = "ROOT\\MEDIA\\0000";

    std::vector<EndpointIdentity> rig{
        // Scarlett: NON-generic container -> pairs on container equality
        // alone; the shared Focusrite parent is not consulted.
        make_endpoint("{sc-cap}", EndpointDirection::capture,
                      "Analogue 1 + 2 (Focusrite Scarlett)", scarlett, "",
                      focusrite_parent, 2),
        make_endpoint("{sc-ren}", EndpointDirection::render,
                      "Speakers (Focusrite Scarlett)", scarlett, "",
                      focusrite_parent, 2),
        // VB-Cable (generic, parent ROOT\MEDIA\0002): one 2ch capture, a 2ch
        // render and a 16ch render. Both renders feed the one capture.
        make_endpoint("{cable-out}", EndpointDirection::capture,
                      "CABLE Output (VB-Audio Virtual Cable)", generic, "",
                      cable_parent, 2),
        make_endpoint("{cable-in}", EndpointDirection::render,
                      "CABLE Input (VB-Audio Virtual Cable)", generic, "",
                      cable_parent, 2),
        make_endpoint("{cable-in-16}", EndpointDirection::render,
                      "CABLE In 16ch (VB-Audio Virtual Cable)", generic, "",
                      cable_parent, 16),
        // VAC (generic, own parent): clean 1:1.
        make_endpoint("{vac-cap}", EndpointDirection::capture,
                      "Line 1 (Virtual Audio Cable)", generic, "", vac_parent,
                      2),
        make_endpoint("{vac-ren}", EndpointDirection::render,
                      "Line 1 (Virtual Audio Cable)", generic, "", vac_parent,
                      2),
        // Steam Streaming Microphone (generic, own parent): 1:1.
        make_endpoint("{steam-mic-cap}", EndpointDirection::capture,
                      "Microphone (Steam Streaming Microphone)", generic, "",
                      steam_mic_parent, 2),
        make_endpoint("{steam-mic-ren}", EndpointDirection::render,
                      "Speakers (Steam Streaming Microphone)", generic, "",
                      steam_mic_parent, 2),
        // Steam Streaming Speakers (generic, own parent): render-only.
        make_endpoint("{steam-spk-ren}", EndpointDirection::render,
                      "Speakers (Steam Streaming Speakers)", generic, "",
                      steam_spk_parent, 2),
    };
    // VoiceMeeter (generic): ALL 17 endpoints share parent ROOT\MEDIA\0000 ->
    // 8 capture x 9 render -> N:M -> every one directional.
    const char* vm_caps[] = {"A1", "A2", "A3", "A4", "A5", "B1", "B2", "B3"};
    for (const char* suffix : vm_caps) {
        rig.push_back(make_endpoint(
            std::string("{vm-cap-") + suffix + "}", EndpointDirection::capture,
            std::string("Voicemeeter Out ") + suffix + " (VoiceMeeter VAIO)",
            generic, "", vm_parent, 2));
    }
    const char* vm_rens[] = {"Input", "AUX",   "VAIO3", "In1", "In2",
                             "In3",   "In4",   "In5",   "In6"};
    for (const char* suffix : vm_rens) {
        rig.push_back(make_endpoint(
            std::string("{vm-ren-") + suffix + "}", EndpointDirection::render,
            std::string("Voicemeeter ") + suffix + " (VoiceMeeter VAIO)",
            generic, "", vm_parent, 2));
    }
    for (auto& endpoint : rig) {
        endpoint.virtual_cable = endpoint.device_parent == cable_parent &&
                                 patchtray::is_virtual_cable({"VBAudioVACWDM"});
    }

    const auto check_rig = [&](const std::vector<EndpointIdentity>& endpoints) {
        const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
        // 27 endpoints -> 3 duplex rows (6 endpoints) + 21 directional rows.
        PT_REQUIRE(pairs.size() == 24);
        const PairTally t = tally(pairs);
        PT_REQUIRE(t.duplex == 3);
        PT_REQUIRE(t.capture_only == 9);  // the 8 VoiceMeeter captures + CABLE
        PT_REQUIRE(t.render_only == 12);  // 9 VM + 2 CABLE + Steam Speakers

        // Exactly the three expected duplex pairs; the count above rules out
        // cross-parent pairs (e.g. a VM capture with a VAC render).
        PT_REQUIRE(has_duplex(pairs, "{sc-cap}", "{sc-ren}"));
        PT_REQUIRE(has_duplex(pairs, "{vac-cap}", "{vac-ren}"));
        PT_REQUIRE(has_duplex(pairs, "{steam-mic-cap}", "{steam-mic-ren}"));

        // The only loops of the rig are the two ways through the cable.
        for (const auto& capture : endpoints) {
            for (const auto& render : endpoints) {
                PT_REQUIRE(patchtray::is_virtual_cable_loop(
                               endpoints, capture.endpoint_id,
                               render.endpoint_id) ==
                           (capture.endpoint_id == "{cable-out}" &&
                            (render.endpoint_id == "{cable-in}" ||
                             render.endpoint_id == "{cable-in-16}")));
            }
        }

        // Directional survivors.
        PT_REQUIRE(is_directional(pairs, "{cable-out}"));
        PT_REQUIRE(is_directional(pairs, "{cable-in}"));
        PT_REQUIRE(is_directional(pairs, "{cable-in-16}"));
        PT_REQUIRE(is_directional(pairs, "{steam-spk-ren}"));
        for (const char* suffix : vm_caps) {
            PT_REQUIRE(is_directional(pairs,
                                      std::string("{vm-cap-") + suffix + "}"));
        }
        for (const char* suffix : vm_rens) {
            PT_REQUIRE(is_directional(pairs,
                                      std::string("{vm-ren-") + suffix + "}"));
        }

        // Every generic-container duplex row pairs equal, non-empty parents.
        for (const auto& pair : pairs) {
            if (pair.kind != PairKind::duplex) {
                continue;
            }
            if (pair.container_id == generic) {
                PT_REQUIRE(!pair.capture.device_parent.empty());
                PT_REQUIRE(pair.capture.device_parent ==
                           pair.render.device_parent);
            }
        }
    };

    check_rig(rig);
    // The rule is encounter-order independent.
    check_rig({rig.rbegin(), rig.rend()});
}

// --- 14: Generic 1:N / N:1 pairs on a unique channel-count match -------------
void test_14_generic_one_to_many_channel_match() {
    const std::string generic = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";
    const std::string parent = "ROOT\\MEDIA\\0002";
    // 1 capture (2ch) + 2 renders (2ch, 16ch): exactly one render matches. The
    // shape of VB-Cable, on a device whose hardware ID is not known.
    const std::vector<EndpointIdentity> one_to_many{
        make_endpoint("{cap}", EndpointDirection::capture, "Virtual Out",
                      generic, "", parent, 2),
        make_endpoint("{ren-2}", EndpointDirection::render, "Virtual In",
                      generic, "", parent, 2),
        make_endpoint("{ren-16}", EndpointDirection::render, "Virtual In 16ch",
                      generic, "", parent, 16),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(one_to_many);
    PT_REQUIRE(pairs.size() == 2);
    PT_REQUIRE(has_duplex(pairs, "{cap}", "{ren-2}"));
    PT_REQUIRE(is_directional(pairs, "{ren-16}"));

    // Symmetric N:1 — 2 captures (2ch, 16ch) + 1 render (2ch).
    const std::vector<EndpointIdentity> many_to_one{
        make_endpoint("{cap-2}", EndpointDirection::capture, "In 2ch", generic,
                      "", parent, 2),
        make_endpoint("{cap-16}", EndpointDirection::capture, "In 16ch",
                      generic, "", parent, 16),
        make_endpoint("{ren}", EndpointDirection::render, "Out", generic, "",
                      parent, 2),
    };
    const auto m_pairs = patchtray::pair_endpoints_by_container(many_to_one);
    PT_REQUIRE(m_pairs.size() == 2);
    PT_REQUIRE(has_duplex(m_pairs, "{cap-2}", "{ren}"));
    PT_REQUIRE(is_directional(m_pairs, "{cap-16}"));
}

// --- 15: Generic 1:N with ambiguous channel counts stays directional ---------
void test_15_generic_one_to_many_ambiguous_channels() {
    const std::string generic = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";
    const std::string parent = "ROOT\\MEDIA\\0002";
    // 1 capture + 2 renders that BOTH share the capture's channel count: two
    // matches -> ambiguous -> all directional.
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{cap}", EndpointDirection::capture, "In", generic, "",
                      parent, 2),
        make_endpoint("{ren-a}", EndpointDirection::render, "Out A", generic,
                      "", parent, 2),
        make_endpoint("{ren-b}", EndpointDirection::render, "Out B", generic,
                      "", parent, 2),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 3);
    PT_REQUIRE(tally(pairs).duplex == 0);
    PT_REQUIRE(is_directional(pairs, "{cap}"));
    PT_REQUIRE(is_directional(pairs, "{ren-a}"));
    PT_REQUIRE(is_directional(pairs, "{ren-b}"));

    // Unknown channel count (0) on the lone capture also yields no match.
    const std::vector<EndpointIdentity> unknown{
        make_endpoint("{cap}", EndpointDirection::capture, "In", generic, "",
                      parent, 0),
        make_endpoint("{ren-a}", EndpointDirection::render, "Out A", generic,
                      "", parent, 2),
        make_endpoint("{ren-b}", EndpointDirection::render, "Out B", generic,
                      "", parent, 2),
    };
    const auto u_pairs = patchtray::pair_endpoints_by_container(unknown);
    PT_REQUIRE(tally(u_pairs).duplex == 0);
}

// --- 16: Generic N:M parent group is entirely directional --------------------
void test_16_generic_many_to_many_all_directional() {
    const std::string generic = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";
    const std::string parent = "ROOT\\MEDIA\\0000";
    std::vector<EndpointIdentity> endpoints;
    for (int i = 0; i < 8; ++i) {
        endpoints.push_back(make_endpoint(
            "{vm-cap-" + std::to_string(i) + "}", EndpointDirection::capture,
            "Voicemeeter Out", generic, "", parent, 2));
    }
    for (int i = 0; i < 9; ++i) {
        endpoints.push_back(make_endpoint(
            "{vm-ren-" + std::to_string(i) + "}", EndpointDirection::render,
            "Voicemeeter In", generic, "", parent, 2));
    }
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 17);
    const PairTally t = tally(pairs);
    PT_REQUIRE(t.duplex == 0);
    PT_REQUIRE(t.capture_only == 8);
    PT_REQUIRE(t.render_only == 9);
}

// --- 17: Non-generic containers pair regardless of differing parents ---------
void test_17_non_generic_container_ignores_parents() {
    // Under a REAL container, differing parent devnodes still pair (Bluetooth
    // A2DP render + HFP capture share one MAC-derived container but sit on
    // different parent nodes).
    const std::string bt = "{02F4A1B2-C3D4-4E5F-8671-9A0B1C2D3E4F}";
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{bt-cap}", EndpointDirection::capture,
                      "Headset (WH-1000XM4 Hands-Free)", bt, "",
                      "BTHENUM\\Dev_A2DP\\0000", 1),
        make_endpoint("{bt-ren}", EndpointDirection::render,
                      "Headphones (WH-1000XM4 Stereo)", bt, "",
                      "BTHENUM\\Dev_HFP\\0001", 2),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
    PT_REQUIRE(pairs.size() == 1);
    PT_REQUIRE(has_duplex(pairs, "{bt-cap}", "{bt-ren}"));
    // Parents differ yet the pair formed: container equality alone governs.
    PT_REQUIRE(pairs.front().capture.device_parent !=
               pairs.front().render.device_parent);
}

// --- 18: Empty/failed parent under the generic container never pairs ---------
void test_18_generic_empty_parent_never_pairs() {
    const std::string generic = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";
    // Simulated parent-read failure: both endpoints report "" (exactly what
    // the live rig produced before the devnode walk). Even a would-be 1:1
    // never pairs.
    const std::vector<EndpointIdentity> both_empty{
        make_endpoint("{cap}", EndpointDirection::capture, "Mystery In",
                      generic),
        make_endpoint("{ren}", EndpointDirection::render, "Mystery Out",
                      generic),
    };
    const auto pairs = patchtray::pair_endpoints_by_container(both_empty);
    PT_REQUIRE(pairs.size() == 2);
    PT_REQUIRE(tally(pairs).duplex == 0);
    PT_REQUIRE(pairs[0].kind == PairKind::capture_only);
    PT_REQUIRE(pairs[1].kind == PairKind::render_only);

    // One side with a parent, the other empty: still no pair — the empty side
    // belongs to no group.
    const std::vector<EndpointIdentity> one_sided{
        make_endpoint("{cap}", EndpointDirection::capture, "In", generic, "",
                      "ROOT\\SOMEDRIVER\\0000", 2),
        make_endpoint("{ren}", EndpointDirection::render, "Out", generic, "",
                      "", 2),
    };
    const auto o_pairs = patchtray::pair_endpoints_by_container(one_sided);
    PT_REQUIRE(tally(o_pairs).duplex == 0);
    PT_REQUIRE(is_directional(o_pairs, "{cap}"));
    PT_REQUIRE(is_directional(o_pairs, "{ren}"));
}

// --- 19-27: virtual cables that are known by their hardware ID -----------------

const std::string kGenericContainer = "{00000000-0000-0000-FFFF-FFFFFFFFFFFF}";

// An end of a cable as the scan reports it: known by the hardware ID of its
// parent, in the container of all software devices.
EndpointIdentity make_cable_end(const std::string& id,
                                EndpointDirection direction,
                                const std::string& name,
                                const std::string& parent = "ROOT\\MEDIA\\0000") {
    auto endpoint =
        make_endpoint(id, direction, name, kGenericContainer, "", parent, 2);
    endpoint.virtual_cable = patchtray::is_virtual_cable({"VBAudioVACWDM"});
    return endpoint;
}

void test_19_a_cable_is_known_by_its_hardware_id_only() {
    using patchtray::is_virtual_cable;
    // One line here for each line of the table.
    for (const std::string id : {"VBAudioVACWDM"}) {
        std::string lower = id;
        std::string upper = id;
        for (char& c : lower) c = c >= 'A' && c <= 'Z' ? static_cast<char>(c + 32) : c;
        for (char& c : upper) c = c >= 'a' && c <= 'z' ? static_cast<char>(c - 32) : c;
        for (const auto& same : {id, lower, upper}) {
            PT_REQUIRE_DETAIL(is_virtual_cable({same}), same);
        }
        // Windows may list more IDs, in any order.
        PT_REQUIRE_DETAIL(is_virtual_cable({"ROOT\\Something", id}), id);
        for (const auto& other :
             {id + "2", id.substr(0, id.size() - 1), id.substr(1), " " + id,
              id + " ", "ROOT\\" + id, id + "\\0000"}) {
            PT_REQUIRE_DETAIL(!is_virtual_cable({other}), other);
        }
    }
    PT_REQUIRE(!is_virtual_cable({}));
    // Names are never read, nor is PatchTray's own parked driver looked for.
    for (const std::string id :
         {"", "CABLE Output", "CABLE Input (VB-Audio Virtual Cable)",
          "VB-Audio Virtual Cable", "ROOT\\MEDIA\\0002",
          "ROOT\\PatchTrayMicrophone"}) {
        PT_REQUIRE_DETAIL(!is_virtual_cable({id}), id);
    }
}

void test_20_the_two_ends_never_pair() {
    // A cable that is not in the table is one device for both directions, as each
    // of the others here was before.
    const auto line_in = make_endpoint(
        "{line-cap}", EndpointDirection::capture, "Line 1 (Virtual Audio Cable)",
        kGenericContainer, "", "ROOT\\MEDIA\\0001", 2);
    const auto line_out = make_endpoint(
        "{line-ren}", EndpointDirection::render, "Line 1 (Virtual Audio Cable)",
        kGenericContainer, "", "ROOT\\MEDIA\\0001", 2);
    struct Names {
        const char* recording;
        const char* playback;
    };
    for (const Names names :
         {Names{"CABLE Output (VB-Audio Virtual Cable)",
                "CABLE Input (VB-Audio Virtual Cable)"},
          // The same driver under the name of another vendor.
          Names{"Virtual Mic (Some Brand)", "Virtual Speaker (Some Brand)"},
          Names{"\xE3\x83\x9E\xE3\x82\xA4\xE3\x82\xAF", "\xE3\x83\xA9\xE3\x82\xA4\xE3\x83\xB3"},
          Names{"Line 1 (Virtual Audio Cable)", "Line 1 (Virtual Audio Cable)"},
          Names{"", ""}}) {
        const auto recording = make_cable_end(
            "{cable-out}", EndpointDirection::capture, names.recording);
        const auto playback = make_cable_end(
            "{cable-in}", EndpointDirection::render, names.playback);
        for (const auto& endpoints : std::vector<std::vector<EndpointIdentity>>{
                 {recording, playback},
                 {playback, recording},
                 {recording, line_in, playback, line_out}}) {
            const auto pairs = patchtray::pair_endpoints_by_container(endpoints);
            PT_REQUIRE(is_directional(pairs, "{cable-out}"));
            PT_REQUIRE(is_directional(pairs, "{cable-in}"));
            const bool with_line = endpoints.size() == 4;
            PT_REQUIRE(tally(pairs).duplex == (with_line ? 1u : 0u));
            PT_REQUIRE(has_duplex(pairs, "{line-cap}", "{line-ren}") == with_line);
            for (const auto& pair : pairs) {
                PT_REQUIRE(pair.capture.virtual_cable ==
                           (pair.capture.endpoint_id == "{cable-out}"));
                PT_REQUIRE(pair.render.virtual_cable ==
                           (pair.render.endpoint_id == "{cable-in}"));
            }
        }
    }
    // Neither does a container of its own make them one device, nor a render
    // endpoint that shares it.
    auto recording =
        make_cable_end("{cable-out}", EndpointDirection::capture, "CABLE Output");
    auto playback =
        make_cable_end("{cable-in}", EndpointDirection::render, "CABLE Input");
    recording.container_id = playback.container_id =
        "{12121212-3434-5656-7878-909090909090}";
    PT_REQUIRE(tally(patchtray::pair_endpoints_by_container({recording, playback}))
                   .duplex == 0);
    playback.virtual_cable = false;
    PT_REQUIRE(tally(patchtray::pair_endpoints_by_container({recording, playback}))
                   .duplex == 0);
}

void test_21_one_active_end_stays_a_one_way_device() {
    const auto recording =
        make_cable_end("{cable-out}", EndpointDirection::capture, "CABLE Output");
    const auto playback =
        make_cable_end("{cable-in}", EndpointDirection::render, "CABLE Input");
    auto pairs = patchtray::pair_endpoints_by_container({recording});
    PT_REQUIRE(pairs.size() == 1 && pairs[0].kind == PairKind::capture_only);
    PT_REQUIRE(pairs[0].capture.virtual_cable);
    pairs = patchtray::pair_endpoints_by_container({playback});
    PT_REQUIRE(pairs.size() == 1 && pairs[0].kind == PairKind::render_only);
    PT_REQUIRE(pairs[0].render.virtual_cable);
    using patchtray::is_virtual_cable_loop;
    PT_REQUIRE(!is_virtual_cable_loop({recording}, "{cable-out}", "{cable-in}"));
    PT_REQUIRE(!is_virtual_cable_loop({playback}, "{cable-out}", "{cable-in}"));
}

void test_22_two_cables_only_feed_themselves() {
    const std::vector<EndpointIdentity> endpoints{
        make_cable_end("{out-a}", EndpointDirection::capture, "CABLE Output"),
        make_cable_end("{out-b}", EndpointDirection::capture, "2- CABLE Output",
                       "ROOT\\MEDIA\\0001"),
        make_cable_end("{in-a}", EndpointDirection::render, "CABLE Input",
                       " root\\media\\0000"),
        make_cable_end("{in-b}", EndpointDirection::render, "2- CABLE Input",
                       "ROOT\\MEDIA\\0001"),
    };
    PT_REQUIRE(tally(patchtray::pair_endpoints_by_container(endpoints)).duplex == 0);
    using patchtray::is_virtual_cable_loop;
    PT_REQUIRE(is_virtual_cable_loop(endpoints, "{out-a}", "{in-a}"));
    PT_REQUIRE(is_virtual_cable_loop(endpoints, "{out-b}", "{in-b}"));
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{out-a}", "{in-b}"));
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{out-b}", "{in-a}"));
}

void test_23_a_cable_that_is_not_known_keeps_the_usual_rules() {
    // The same shape, and even the same names, without the hardware ID.
    const std::vector<EndpointIdentity> endpoints{
        make_endpoint("{cable-out}", EndpointDirection::capture,
                      "CABLE Output (VB-Audio Virtual Cable)", kGenericContainer,
                      "", "ROOT\\MEDIA\\0000", 2),
        make_endpoint("{cable-in}", EndpointDirection::render,
                      "CABLE Input (VB-Audio Virtual Cable)", kGenericContainer,
                      "", "ROOT\\MEDIA\\0000", 2),
    };
    PT_REQUIRE(has_duplex(patchtray::pair_endpoints_by_container(endpoints),
                          "{cable-out}", "{cable-in}"));
    using patchtray::is_virtual_cable_loop;
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{cable-out}", "{cable-in}"));
    PT_REQUIRE(!is_virtual_cable_loop({}, "{cable-out}", "{cable-in}"));
}

void test_24_the_loop_is_found_by_endpoint_id() {
    const auto recording =
        make_cable_end("{cable-out}", EndpointDirection::capture, "CABLE Output");
    const auto playback =
        make_cable_end("{cable-in}", EndpointDirection::render, "CABLE Input");
    const auto usb = make_endpoint("{usb}", EndpointDirection::capture, "USB mic",
                                   "{11111111-1111-1111-1111-111111111111}", "",
                                   "USB\\VID_1\\7");
    const auto phones = make_endpoint(
        "{phones}", EndpointDirection::render, "Headphones",
        "{22222222-2222-2222-2222-222222222222}", "", "USB\\VID_2\\8");
    const std::vector<EndpointIdentity> endpoints{recording, usb, playback, phones};
    using patchtray::is_virtual_cable_loop;
    // The render end can be the main output or the extra output.
    PT_REQUIRE(is_virtual_cable_loop(endpoints, "{cable-out}", "{cable-in}"));
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{usb}", "{cable-in}"));
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{cable-out}", "{phones}"));
    // An ASIO route has no input endpoint.
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "", "{cable-in}"));
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{cable-out}", ""));
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{cable-in}", "{cable-out}"));
    PT_REQUIRE(!is_virtual_cable_loop(endpoints, "{cable-out}", "{gone}"));

    // Which device they belong to could not be read: take the careful side.
    auto lost = recording;
    lost.device_parent.clear();
    PT_REQUIRE(is_virtual_cable_loop(lost, playback));
    PT_REQUIRE(!is_virtual_cable_loop(lost, phones));
    PT_REQUIRE(!is_virtual_cable_loop(usb, phones));
    // The hardware ID of one end could not be read, but its parent could.
    auto unread = playback;
    unread.virtual_cable = false;
    PT_REQUIRE(is_virtual_cable_loop(recording, unread));
    PT_REQUIRE(tally(patchtray::pair_endpoints_by_container({recording, unread}))
                   .duplex == 0);
}

void test_25_hardware_ids_are_read_from_the_device_tree() {
    PT_REQUIRE(patchtray::read_hardware_ids("").empty());
    PT_REQUIRE(patchtray::read_hardware_ids("ROOT\\PATCHTRAY_NO_SUCH\\0000").empty());
    // The volume manager is root-enumerated like a virtual cable, and every
    // Windows has it. This reads its entry in the device tree and nothing else.
    const auto ids = patchtray::read_hardware_ids("ROOT\\VOLMGR\\0000");
#if defined(_WIN32)
    // Skipped only where that device is not there. Where it is and nothing was
    // read, no cable would be known either, and its two ends would be one device
    // again.
    DEVINST node = 0;
    wchar_t path[] = L"ROOT\\VOLMGR\\0000";
    if (CM_Locate_DevNodeW(&node, path, CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS) {
        throw TestSkip("no volume manager in the device tree");
    }
    PT_REQUIRE_DETAIL(!ids.empty(),
                      "the hardware IDs of ROOT\\VOLMGR\\0000 were not read");
#else
    if (ids.empty()) throw TestSkip("no device tree on this platform");
#endif
    PT_REQUIRE_DETAIL(ids.front() == "ROOT\\VOLMGR", ids.front());
    PT_REQUIRE(!patchtray::is_virtual_cable(ids));
}

// For the computer that has VB-CABLE. Its ends are looked for by the name that its
// driver gives them, which nothing else in the engine reads, and then the scan has
// to know them by their hardware ID: all under one parent, and never as one device.
// Skipped where there is no such name. Reads only.
void test_26_an_installed_cable_is_known_by_the_scan() {
    const EndpointScanResult scan = patchtray::scan_active_endpoints();
    if (!scan.ok) throw TestSkip("scan unavailable: " + scan.error);
    const auto by_name = [](const EndpointIdentity& endpoint) {
        return endpoint.friendly_name.find("(VB-Audio Virtual Cable)") !=
               std::string::npos;
    };
    std::vector<const EndpointIdentity*> captures;
    std::vector<const EndpointIdentity*> renders;
    for (const auto& endpoint : scan.endpoints) {
        if (!by_name(endpoint) && !endpoint.virtual_cable) continue;
        std::cout << "  "
                  << patchtray::endpoint_scan_line(
                         endpoint,
                         patchtray::read_hardware_ids(endpoint.device_parent))
                  << '\n';
        (endpoint.direction == EndpointDirection::capture ? captures : renders)
            .push_back(&endpoint);
    }
    if (captures.empty() && renders.empty()) {
        throw TestSkip("no VB-CABLE on this computer");
    }
    for (const auto& endpoint : scan.endpoints) {
        // An end that somebody renamed is still known. One that has the name
        // and is not known is what this is here to find.
        PT_REQUIRE_DETAIL(!by_name(endpoint) || endpoint.virtual_cable,
                          endpoint.friendly_name);
    }
    // With more than one such device, the lines above are all there is to see.
    if (captures.size() != 1) return;
    const auto pairs = patchtray::pair_endpoints_by_container(scan.endpoints);
    PT_REQUIRE(is_directional(pairs, captures[0]->endpoint_id));
    for (const auto* render : renders) {
        PT_REQUIRE_DETAIL(!render->device_parent.empty() &&
                              captures[0]->device_parent == render->device_parent,
                          captures[0]->device_parent + " / " +
                              render->device_parent);
        PT_REQUIRE(patchtray::is_virtual_cable_loop(
            scan.endpoints, captures[0]->endpoint_id, render->endpoint_id));
        PT_REQUIRE(is_directional(pairs, render->endpoint_id));
    }
}

// The line of the log is how a cable is proved to be known on a computer that has
// it, and where the ID of another one is read off.
void test_27_the_log_shows_the_hardware_ids_themselves() {
    using patchtray::endpoint_scan_line;
    using patchtray::kLoggedHardwareIdLength;
    using patchtray::kLoggedHardwareIds;
    const auto cable = make_cable_end("{cable-out}", EndpointDirection::capture,
                                      "CABLE Output (VB-Audio Virtual Cable)",
                                      "ROOT\\MEDIA\\0002");
    const std::string start =
        "endpoint scan: name=\"CABLE Output (VB-Audio Virtual Cable)\" "
        "flow=capture container={00000000-0000-0000-FFFF-FFFFFFFFFFFF} "
        "parent=ROOT\\MEDIA\\0002 channels=2 ";
    auto line = endpoint_scan_line(cable, {"VBAudioVACWDM"});
    PT_REQUIRE_DETAIL(
        line == start + "virtual_cable=1 hardware_ids=[VBAudioVACWDM]", line);

    // Not known, and nothing that could be read.
    line = endpoint_scan_line(
        make_endpoint("{x}", EndpointDirection::render, "Speakers", ""), {});
    PT_REQUIRE_DETAIL(line ==
                          "endpoint scan: name=\"Speakers\" flow=render "
                          "container=<none> parent=<none> channels=0 "
                          "virtual_cable=0 hardware_ids=<none>",
                      line);

    // Bounded in length and count, and says when something was left out.
    std::vector<std::string> many{std::string(kLoggedHardwareIdLength, 'A'),
                                  std::string(5000, 'B'), "C\r\n\t\"\xC3\xA9"};
    many.resize(kLoggedHardwareIds + 3, "D");
    line = endpoint_scan_line(cable, many);
    std::string expected = start + "virtual_cable=1 hardware_ids=[" +
                           std::string(kLoggedHardwareIdLength, 'A') + "][" +
                           std::string(kLoggedHardwareIdLength, 'B') +
                           "...][C???\"\?\?]";
    for (std::size_t i = 3; i < kLoggedHardwareIds; ++i) expected += "[D]";
    PT_REQUIRE_DETAIL(line == expected + "+3", line);
    PT_REQUIRE(endpoint_scan_line(cable, {""}).ends_with("hardware_ids=[]"));
}

struct NamedTest {
    const char* name;
    void (*function)();
};

}  // namespace

int patchtray_run_endpoint_identity_tests() {
    const std::array<NamedTest, 27> tests{{
        {"01 VT_CLSID byte fixtures parse to canonical GUID strings",
         test_01_vt_clsid_fixtures},
        {"02 GUID text normalization accepts/rejects the right forms",
         test_02_guid_text_normalization},
        {"03 USB-style shared container produces one duplex row",
         test_03_usb_style_duplex_pair},
        {"04 HDA-style pair feeds the section 5.1 identity fields",
         test_04_hda_style_pair_fields},
        {"05 Bluetooth-style MAC-derived shared container pairs",
         test_05_bluetooth_style_pair},
        {"06 VB-Cable/VAIO containers never pair with physical hardware",
         test_06_virtual_driver_container_isolation},
        {"07 duplicate friendly names never affect pairing",
         test_07_duplicate_names_are_pairing_blind},
        {"08 directional rows and the empty-container rule",
         test_08_directional_rows_and_empty_container},
        {"09 greedy first-match within one shared container",
         test_09_greedy_match_within_shared_container},
        {"10 DirectSound GUID correlation incl. unmatched case",
         test_10_direct_sound_guid_correlation},
        {"11 byte fixture / text normalization round-trip",
         test_11_guid_round_trip},
        {"12 live enumeration smoke check (skips without hardware)",
         test_12_live_enumeration_smoke},
        {"13 full live-rig integration (Scarlett/VB-Cable/VAC/Steam/VM)",
         test_13_real_rig_integration},
        {"14 generic 1:N / N:1 pairs on a unique channel-count match",
         test_14_generic_one_to_many_channel_match},
        {"15 generic 1:N with ambiguous channel counts stays directional",
         test_15_generic_one_to_many_ambiguous_channels},
        {"16 generic N:M parent group is entirely directional",
         test_16_generic_many_to_many_all_directional},
        {"17 non-generic containers pair regardless of differing parents",
         test_17_non_generic_container_ignores_parents},
        {"18 empty/failed parent under the generic container never pairs",
         test_18_generic_empty_parent_never_pairs},
        {"19 a virtual cable is known by its hardware ID only",
         test_19_a_cable_is_known_by_its_hardware_id_only},
        {"20 the two ends of a virtual cable never pair",
         test_20_the_two_ends_never_pair},
        {"21 one active end stays a one-way device",
         test_21_one_active_end_stays_a_one_way_device},
        {"22 two virtual cables only feed themselves",
         test_22_two_cables_only_feed_themselves},
        {"23 a cable that is not known keeps the usual rules",
         test_23_a_cable_that_is_not_known_keeps_the_usual_rules},
        {"24 the loop is found by endpoint ID",
         test_24_the_loop_is_found_by_endpoint_id},
        {"25 hardware IDs are read from the device tree",
         test_25_hardware_ids_are_read_from_the_device_tree},
        {"26 an installed VB-CABLE is known by the scan (skips without it)",
         test_26_an_installed_cable_is_known_by_the_scan},
        {"27 the log shows the hardware IDs themselves",
         test_27_the_log_shows_the_hardware_ids_themselves},
    }};

    int passed = 0;
    int failed = 0;
    int skipped = 0;
    for (const auto& test : tests) {
        std::cout << "[ RUN      ] " << test.name << '\n';
        try {
            test.function();
            ++passed;
            std::cout << "[       OK ] " << test.name << '\n';
        } catch (const TestSkip& reason) {
            ++skipped;
            std::cout << "[  SKIPPED ] " << test.name << "\n  "
                      << reason.what() << '\n';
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
    std::cout << "[==========] " << tests.size() << " endpoint identity cases: "
              << passed << " passed, " << failed << " failed, "
              << skipped << " skipped\n";
    return failed == 0 ? 0 : 1;
}
