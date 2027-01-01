#pragma once

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

// Native Windows Core Audio endpoint identity helper (general-device-io plan
// section 3.1). Owns IMMDeviceEnumerator scans and the property-store reads
// that establish endpoint identity BEFORE any name reaches JUCE:
//
//   - PKEY_Device_ContainerId  fmtid {8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c}
//                              pid 2, value type VT_CLSID. A capture and a
//                              render endpoint are offered as one duplex
//                              descriptor ONLY when their container IDs are
//                              equal and non-empty. Virtual drivers (VB-Cable,
//                              VoiceMeeter VAIO) get their own per-driver
//                              container IDs, so they can never pair with
//                              physical hardware.
//   - PKEY_AudioEndpoint_GUID  fmtid {1da5d803-d492-4edd-8c23-e0c0ffee7f0e}
//                              pid 4, string value. Its stringified value is
//                              the DirectSound device GUID, giving
//                              deterministic Core Audio endpoint -> JUCE
//                              DirectSound device correlation without name
//                              heuristics.
//
// Friendly names are presentation ONLY. They never participate in pairing or
// identity; duplicate names, localization, and "(2- ...)" reinstall prefixes
// cannot affect results. The durable runtime correlation key is the WASAPI
// endpoint ID string (IMMDevice::GetId).
//
// Canonical GUID text form used everywhere in this layer: uppercase hex,
// braced, hyphenated 8-4-4-4-12, e.g. "{8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}".
// All GUID strings produced or accepted by this header are normalized to that
// form so equality is a plain byte-exact string compare.
//
// THREADING: scan_active_endpoints() sets up a COM apartment and talks to
// driver/OS services. It MUST be called from a worker/control thread and NEVER
// from an audio callback thread (render or capture). The pure parsing/pairing
// functions below are allocation-only, stateless, and safe on any thread.
//
// This header is platform-neutral and depends only on the C++ standard
// library (no JUCE, no Windows headers); the COM implementation lives in
// src/engine/WindowsEndpointIdentity.cpp behind #if defined(_WIN32).

namespace patchtray {

enum class EndpointDirection : std::uint8_t {
    capture,
    render,
};

// One active Core Audio endpoint. All strings are UTF-8.
struct EndpointIdentity {
    // IMMDevice::GetId, wide -> UTF-8. Durable identity key; never display.
    std::string endpoint_id;
    EndpointDirection direction = EndpointDirection::capture;
    // PKEY_Device_FriendlyName. Presentation ONLY — never identity/pairing.
    std::string friendly_name;
    // Canonical GUID string from PKEY_Device_ContainerId, or "" when the
    // property is absent/unreadable. Empty never pairs.
    std::string container_id;
    // Parent DEVNODE instance path (e.g. "ROOT\MEDIA\0002"), resolved via
    // cfgmgr32 from the endpoint's device node — NOT from the endpoint
    // IPropertyStore, which does not expose DEVPKEY_Device_Parent. Pairing
    // discriminator within the generic software container only; "" when the
    // devnode walk fails, and an empty parent never pairs.
    std::string device_parent;
    // Canonical GUID string from PKEY_AudioEndpoint_GUID (the DirectSound
    // device GUID), or "" when the property is absent.
    std::string direct_sound_guid;
    // Mix-format channel count (WAVEFORMATEX nChannels) parsed from
    // PKEY_AudioEngine_DeviceFormat, or 0 when absent/unreadable. Consulted
    // ONLY to disambiguate 1:N / N:1 parent groups under the generic software
    // container; 0 never matches and degrades such a group to directional.
    int mix_format_channels = 0;
    // An end of a virtual cable that is known: is_virtual_cable() over the
    // hardware IDs of the parent devnode. Never derived from a name.
    bool virtual_cable = false;
};

enum class PairKind : std::uint8_t {
    duplex,
    capture_only,
    render_only,
};

// One catalog row after container-equality pairing. Feeds the section 5.1
// fields: input/output_endpoint_id, container_id, input/output_direct_sound_
// guid, duplex, unavailable_reason.
struct EndpointPair {
    PairKind kind = PairKind::capture_only;
    // For capture_only rows, render.endpoint_id is empty; for render_only
    // rows, capture.endpoint_id is empty. Both are populated for duplex.
    EndpointIdentity capture;
    EndpointIdentity render;
    // Shared canonical container ID for duplex rows; "" for directional rows.
    std::string container_id;
};

// Result of a live IMMDeviceEnumerator scan (active endpoints only).
struct EndpointScanResult {
    std::vector<EndpointIdentity> endpoints;
    bool ok = false;
    // Populated when !ok (COM unavailable, enumeration failed, or the
    // platform is unsupported). Empty endpoints with ok==true is a valid
    // "machine has no active audio endpoints" result, not an error.
    std::string error;
};

// --- Pure parsing (no hardware, no COM) -------------------------------------

// Converts the 16 in-memory bytes of a GUID — exactly the layout a VT_CLSID
// PROPVARIANT carries in puuid (Data1/Data2/Data3 little-endian, Data4 raw) —
// into the canonical string form. Returns "" unless count == 16 and bytes is
// non-null.
[[nodiscard]] std::string guid_from_memory_bytes(const std::uint8_t* bytes,
                                                 std::size_t count);

// Normalizes GUID text to the canonical form. Accepts braced or unbraced,
// any case, with optional surrounding whitespace. Returns "" for anything
// that is not exactly 8-4-4-4-12 hex digits with hyphens.
[[nodiscard]] std::string normalize_guid_string(const std::string& raw);

// --- Virtual cables (no hardware, no COM) -------------------------------------
//
// One device with two sides. What is played into a render end comes out of its
// capture end, where other programs record it.

// The hardware IDs of the cables that are known, one line each. Such a device is
// root-enumerated, so its instance path (ROOT\MEDIA\0002) does not contain the ID,
// and its names say nothing: one driver is sold under several of them. The line
// that scan_active_endpoints() logs for each endpoint shows the ID to add here.
// Each has its own case in test 19 of EndpointIdentityTests.cpp.
inline constexpr const char* kVirtualCableHardwareIds[] = {
    "VBAudioVACWDM",  // VB-CABLE by VB-Audio. From driver databases (2026-12).
};

// True when one of a device's hardware IDs is exactly one of those, ignoring
// ASCII case. Nothing looser counts, and no name is ever read.
[[nodiscard]] bool is_virtual_cable(
    const std::vector<std::string>& hardware_ids);

// True when `capture` records what is played into `render`, because both are
// ends of one virtual cable. A route over both would howl. The ends of two cables
// do not feed each other. When both are known to be such ends and it is unknown
// which device one of them belongs to, they are taken for the same one. An end
// that was not recognised and has no known parent counts as another device:
// taking it for the cable would refuse every route between the cable and a device
// that Windows does not place.
[[nodiscard]] bool is_virtual_cable_loop(const EndpointIdentity& capture,
                                         const EndpointIdentity& render);

// The same for two endpoint IDs of one scan. An ID that is empty or is not in
// the scan makes no loop.
[[nodiscard]] bool is_virtual_cable_loop(
    const std::vector<EndpointIdentity>& endpoints,
    const std::string& capture_id, const std::string& render_id);

// What the log says about one endpoint of a scan. The hardware IDs of its parent
// are there themselves, at most kLoggedHardwareIds of them and at most
// kLoggedHardwareIdLength characters of each. They come last, so that a log that
// cuts its lines keeps what was made of them.
inline constexpr std::size_t kLoggedHardwareIds = 6;
inline constexpr std::size_t kLoggedHardwareIdLength = 128;
[[nodiscard]] std::string endpoint_scan_line(
    const EndpointIdentity& endpoint,
    const std::vector<std::string>& hardware_ids);

// --- Pure pairing/correlation decisions (no hardware, no COM) ----------------

// Container-equality pairing over one scan.
//
// The ends of a known virtual cable never pair, with each other or with anything
// else, whatever the rules below say: they are one-way devices. A cable that is not
// in the table above still follows the rules.
//
// NON-GENERIC containers: a capture and a render endpoint form a duplex pair
// iff their NORMALIZED container IDs are equal and non-empty; container IDs
// that fail normalization behave as empty. Pairing is greedy first-match in
// encounter order per direction; surplus endpoints in a shared container
// (e.g. a second microphone) surface as directional rows. device_parent is
// IGNORED here, so endpoints under one real container pair even when their
// parent devnodes differ (Bluetooth A2DP+HFP, multi-interface USB).
//
// GENERIC software container {00000000-0000-0000-FFFF-FFFFFFFFFFFF} (shared
// by every software/virtual driver): endpoints are grouped by non-empty
// device_parent and paired per group (WIN-07):
//   - empty parent            -> never pairs (directional);
//   - 1 capture + 1 render    -> pair;
//   - 1 capture + N renders   -> pair with the single render whose
//     mix_format_channels uniquely equals the capture's (exactly one match),
//     otherwise all directional; symmetric for N captures + 1 render;
//   - N captures + M renders (N,M > 1) -> all directional (no greedy pairing,
//     e.g. VoiceMeeter's 8x9 shared-parent bus).
// A channel count of 0 (unknown) never matches. Friendly names are never read.
//
// Output order: rows in capture-side encounter order, then unmatched renders
// in encounter order. Records embedded in the returned pairs carry canonical
// (normalized) container IDs even if the input did not.
[[nodiscard]] std::vector<EndpointPair> pair_endpoints_by_container(
    const std::vector<EndpointIdentity>& endpoints);

// DirectSound correlation: returns the first endpoint whose normalized
// PKEY_AudioEndpoint_GUID equals the normalized query, or nullptr when there
// is no match. An empty/unparseable query never matches. The returned pointer
// borrows from `endpoints` and is invalidated with it.
[[nodiscard]] const EndpointIdentity* find_endpoint_by_direct_sound_guid(
    const std::vector<EndpointIdentity>& endpoints,
    const std::string& direct_sound_guid);

// "capture" / "render" for logging and diagnostics.
[[nodiscard]] const char* endpoint_direction_name(EndpointDirection direction);

// Maps a pair kind onto the section 5.1 unavailable_reason vocabulary:
// "capture_only" / "render_only", or nullptr for duplex (JSON null).
[[nodiscard]] const char* unavailable_reason_for(PairKind kind);

// --- Live enumeration ---------------------------------------------------------

// Scans active capture and render endpoints via IMMDeviceEnumerator. COM is
// initialized/uninitialized per call (CoInitializeEx COINIT_MULTITHREADED,
// tolerating RPC_E_CHANGED_MODE when the caller already owns an apartment),
// so this may be called from arbitrary worker threads.
//
// NEVER call from an audio callback thread.
//
// On non-Windows platforms this is a stub: it returns ok == false with an
// explanatory error and no endpoints.
[[nodiscard]] EndpointScanResult scan_active_endpoints();

// The hardware IDs that Windows keeps for one device instance path, such as
// ROOT\MEDIA\0000, most specific first. Reads the device tree and opens nothing.
// Empty when there is no such device or on any failure. The scan above uses the
// same reading for the parent of each endpoint.
[[nodiscard]] std::vector<std::string> read_hardware_ids(
    const std::string& device_instance_path);

}  // namespace patchtray
