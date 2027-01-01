#include "WindowsEndpointIdentity.h"

#include <algorithm>
#include <cstdio>
#include <cwchar>
#include <map>
#include <set>
#include <string_view>
#include <utility>

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <cfgmgr32.h>
#include <combaseapi.h>
#include <mmdeviceapi.h>
#include <propvarutil.h>

#include "Diagnostics.h"

#if defined(_MSC_VER)
// CoInitializeEx/CoCreateInstance/PropVariantClear live in ole32. The engine
// archive normally resolves this through JUCE's autolink pragmas, but this TU
// must be self-sufficient.
#pragma comment(lib, "ole32.lib")
// CM_Locate_DevNodeW/CM_Get_Parent/CM_Get_Device_IDW (the parent-devnode walk
// for device_parent) live in cfgmgr32. The pragma rides the object into the
// engine archive, so the test runner that links the archive resolves it too.
#pragma comment(lib, "cfgmgr32.lib")
#endif
#endif

namespace patchtray {

namespace {

constexpr char kHexDigits[] = "0123456789ABCDEF";

void append_hex(std::string& out, std::uint32_t value, int digits) {
    for (int shift = (digits - 1) * 4; shift >= 0; shift -= 4) {
        out.push_back(kHexDigits[(value >> shift) & 0xFu]);
    }
}

int hex_value(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

}  // namespace

std::string guid_from_memory_bytes(const std::uint8_t* bytes, std::size_t count) {
    // A GUID in memory (and in a VT_CLSID PROPVARIANT's puuid) stores Data1 as
    // a little-endian u32, Data2/Data3 as little-endian u16s, and Data4 as 8
    // raw bytes. The text form renders Data1..Data3 numerically and Data4
    // byte-for-byte.
    if (bytes == nullptr || count != 16) {
        return {};
    }
    const auto read_le16 = [](const std::uint8_t* p) {
        return static_cast<std::uint32_t>(p[0]) |
               (static_cast<std::uint32_t>(p[1]) << 8);
    };
    const auto read_le32 = [](const std::uint8_t* p) {
        return static_cast<std::uint32_t>(p[0]) |
               (static_cast<std::uint32_t>(p[1]) << 8) |
               (static_cast<std::uint32_t>(p[2]) << 16) |
               (static_cast<std::uint32_t>(p[3]) << 24);
    };
    std::string out;
    out.reserve(38);
    out.push_back('{');
    append_hex(out, read_le32(bytes), 8);
    out.push_back('-');
    append_hex(out, read_le16(bytes + 4), 4);
    out.push_back('-');
    append_hex(out, read_le16(bytes + 6), 4);
    out.push_back('-');
    append_hex(out, bytes[8], 2);
    append_hex(out, bytes[9], 2);
    out.push_back('-');
    for (int i = 10; i < 16; ++i) {
        append_hex(out, bytes[static_cast<std::size_t>(i)], 2);
    }
    out.push_back('}');
    return out;
}

std::string normalize_guid_string(const std::string& raw) {
    const auto first = raw.find_first_not_of(" \t\r\n");
    if (first == std::string::npos) {
        return {};
    }
    const auto last = raw.find_last_not_of(" \t\r\n");
    std::string text = raw.substr(first, last - first + 1);
    if (text.size() >= 2 && text.front() == '{' && text.back() == '}') {
        text = text.substr(1, text.size() - 2);
    }
    // 8-4-4-4-12 hex digits with hyphens.
    if (text.size() != 36) {
        return {};
    }
    std::string out;
    out.reserve(38);
    out.push_back('{');
    for (std::size_t i = 0; i < text.size(); ++i) {
        const bool dash_position =
            i == 8 || i == 13 || i == 18 || i == 23;
        if (dash_position) {
            if (text[i] != '-') {
                return {};
            }
            out.push_back('-');
            continue;
        }
        const int v = hex_value(text[i]);
        if (v < 0) {
            return {};
        }
        out.push_back(kHexDigits[v]);
    }
    out.push_back('}');
    return out;
}

namespace {

// True when a NORMALIZED container ID is the generic Windows software
// container reported by all software/virtual audio drivers (VB-Cable,
// VoiceMeeter VAIO/AUX/VAIO3, Steam Streaming, VAC). The constant is run
// through normalize_guid_string so it always matches the canonical form
// this file produces (uppercase hex, braced, hyphenated 8-4-4-4-12).
bool is_generic_software_container(const std::string& normalized_container) {
    static const std::string kGenericSoftwareContainer =
        normalize_guid_string("{00000000-0000-0000-ffff-ffffffffffff}");
    return !normalized_container.empty() &&
           normalized_container == kGenericSoftwareContainer;
}

// Canonical grouping key for a device_parent instance path: trimmed and
// ASCII-uppercased, because PnP device instance paths compare
// case-insensitively (ROOT\media\0000 == ROOT\MEDIA\0000). Empty after
// trimming yields "" — such endpoints never pair under the generic container.
std::string parent_group_key(const std::string& device_parent) {
    const auto first = device_parent.find_first_not_of(" \t\r\n");
    if (first == std::string::npos) {
        return {};
    }
    const auto last = device_parent.find_last_not_of(" \t\r\n");
    std::string key;
    key.reserve(last - first + 1);
    for (std::size_t i = first; i <= last; ++i) {
        const char c = device_parent[i];
        key.push_back((c >= 'a' && c <= 'z')
                          ? static_cast<char>(c - 'a' + 'A')
                          : c);
    }
    return key;
}

bool equal_ignoring_ascii_case(std::string_view a, std::string_view b) {
    const auto upper = [](char c) {
        return c >= 'a' && c <= 'z' ? static_cast<char>(c - 'a' + 'A') : c;
    };
    return std::equal(a.begin(), a.end(), b.begin(), b.end(),
                      [&](char x, char y) { return upper(x) == upper(y); });
}

}  // namespace

bool is_virtual_cable(const std::vector<std::string>& hardware_ids) {
    return std::any_of(
        hardware_ids.begin(), hardware_ids.end(), [](const std::string& id) {
            return std::any_of(std::begin(kVirtualCableHardwareIds),
                               std::end(kVirtualCableHardwareIds),
                               [&id](const char* known) {
                                   return equal_ignoring_ascii_case(id, known);
                               });
        });
}

bool is_virtual_cable_loop(const EndpointIdentity& capture,
                           const EndpointIdentity& render) {
    if (!capture.virtual_cable && !render.virtual_cable) {
        return false;
    }
    const std::string from = parent_group_key(capture.device_parent);
    const std::string to = parent_group_key(render.device_parent);
    if (from.empty() || to.empty()) {
        return capture.virtual_cable && render.virtual_cable;
    }
    // One recognised end is enough: the other has the same parent, and only the
    // reading of its hardware IDs can have failed.
    return from == to;
}

bool is_virtual_cable_loop(const std::vector<EndpointIdentity>& endpoints,
                           const std::string& capture_id,
                           const std::string& render_id) {
    const auto find = [&endpoints](EndpointDirection direction,
                                   const std::string& id) {
        return std::find_if(endpoints.begin(), endpoints.end(),
                            [&](const EndpointIdentity& endpoint) {
                                return !id.empty() &&
                                       endpoint.direction == direction &&
                                       endpoint.endpoint_id == id;
                            });
    };
    const auto capture = find(EndpointDirection::capture, capture_id);
    const auto render = find(EndpointDirection::render, render_id);
    return capture != endpoints.end() && render != endpoints.end() &&
           is_virtual_cable_loop(*capture, *render);
}

std::string endpoint_scan_line(const EndpointIdentity& endpoint,
                               const std::vector<std::string>& hardware_ids) {
    const auto or_none = [](const std::string& text) {
        return text.empty() ? std::string("<none>") : text;
    };
    std::string line =
        "endpoint scan: name=\"" + endpoint.friendly_name +
        "\" flow=" + endpoint_direction_name(endpoint.direction) +
        " container=" + or_none(endpoint.container_id) +
        " parent=" + or_none(endpoint.device_parent) +
        " channels=" + std::to_string(endpoint.mix_format_channels) +
        " virtual_cable=" + (endpoint.virtual_cable ? "1" : "0") +
        " hardware_ids=";
    // None for a parent that was found means that they were not read.
    if (hardware_ids.empty()) return line + "<none>";
    const std::size_t shown = std::min(hardware_ids.size(), kLoggedHardwareIds);
    for (std::size_t i = 0; i < shown; ++i) {
        const std::string& id = hardware_ids[i];
        line += '[';
        for (const char c : id.substr(0, kLoggedHardwareIdLength)) {
            // They are plain text. Anything else must not break the line.
            line += c >= ' ' && c <= '~' ? c : '?';
        }
        line += id.size() > kLoggedHardwareIdLength ? "...]" : "]";
    }
    if (hardware_ids.size() > shown) {
        line += "+" + std::to_string(hardware_ids.size() - shown);
    }
    return line;
}

std::vector<EndpointPair> pair_endpoints_by_container(
    const std::vector<EndpointIdentity>& endpoints) {
    struct Entry {
        const EndpointIdentity* record;
        std::string container;  // normalized; "" never pairs
        // An end of a known virtual cable stays out of both rules below.
        [[nodiscard]] bool pairs() const {
            return !container.empty() && !record->virtual_cable;
        }
    };
    std::vector<Entry> captures;
    std::vector<Entry> renders;
    captures.reserve(endpoints.size());
    renders.reserve(endpoints.size());
    for (const auto& endpoint : endpoints) {
        Entry entry{&endpoint, normalize_guid_string(endpoint.container_id)};
        if (endpoint.direction == EndpointDirection::capture) {
            captures.push_back(entry);
        } else {
            renders.push_back(entry);
        }
    }

    const auto canonical_copy = [](const EndpointIdentity& source,
                                   const std::string& container) {
        EndpointIdentity copy = source;
        copy.container_id = container;
        return copy;
    };

    const std::size_t no_match = renders.size();
    std::vector<std::size_t> capture_match(captures.size(), no_match);
    std::vector<bool> render_matched(renders.size(), false);

    // --- Non-generic containers: pure container equality, greedy first match
    // in encounter order. device_parent is deliberately IGNORED here so
    // endpoints under one real container pair even across differing parent
    // devnodes (Bluetooth A2DP+HFP, multi-interface USB audio).
    for (std::size_t c = 0; c < captures.size(); ++c) {
        const std::string& container = captures[c].container;
        if (!captures[c].pairs() || is_generic_software_container(container)) {
            continue;  // empty never pairs; generic uses the group rule below
        }
        for (std::size_t r = 0; r < renders.size(); ++r) {
            if (!render_matched[r] && renders[r].pairs() &&
                renders[r].container == container) {
                capture_match[c] = r;
                render_matched[r] = true;
                break;
            }
        }
    }

    // --- Generic software container (WIN-07): every virtual driver shares
    // this one container ID, so group endpoints by parent devnode and apply
    // the per-group rule. Empty parents are excluded (they never pair).
    std::map<std::string, std::vector<std::size_t>> generic_captures;
    std::map<std::string, std::vector<std::size_t>> generic_renders;
    for (std::size_t c = 0; c < captures.size(); ++c) {
        if (!captures[c].pairs() ||
            !is_generic_software_container(captures[c].container)) {
            continue;
        }
        const std::string key =
            parent_group_key(captures[c].record->device_parent);
        if (!key.empty()) {
            generic_captures[key].push_back(c);
        }
    }
    for (std::size_t r = 0; r < renders.size(); ++r) {
        if (!renders[r].pairs() ||
            !is_generic_software_container(renders[r].container)) {
            continue;
        }
        const std::string key =
            parent_group_key(renders[r].record->device_parent);
        if (!key.empty()) {
            generic_renders[key].push_back(r);
        }
    }

    std::set<std::string> parent_keys;
    for (const auto& group : generic_captures) {
        parent_keys.insert(group.first);
    }
    for (const auto& group : generic_renders) {
        parent_keys.insert(group.first);
    }

    for (const std::string& key : parent_keys) {
        const std::vector<std::size_t>& caps = generic_captures[key];
        const std::vector<std::size_t>& rens = generic_renders[key];
        if (caps.empty() || rens.empty()) {
            continue;  // one-sided group: every member stays directional
        }
        if (caps.size() == 1 && rens.size() == 1) {
            capture_match[caps.front()] = rens.front();
            render_matched[rens.front()] = true;
            continue;
        }
        if (caps.size() > 1 && rens.size() > 1) {
            // N:M (e.g. VoiceMeeter's 8 capture x 9 render shared-parent bus):
            // user-approved outcome is ALL directional — no greedy pairing.
            continue;
        }
        // 1:N or N:1 — pair only on a UNIQUE mix-format channel-count match;
        // zero or multiple matches leave the whole group directional. A
        // channel count of 0 (unknown) never matches.
        if (caps.size() == 1) {
            const int want =
                captures[caps.front()].record->mix_format_channels;
            if (want <= 0) {
                continue;
            }
            std::size_t hits = 0;
            std::size_t pick = no_match;
            for (const std::size_t r : rens) {
                if (renders[r].record->mix_format_channels == want) {
                    ++hits;
                    pick = r;
                }
            }
            if (hits == 1) {
                capture_match[caps.front()] = pick;
                render_matched[pick] = true;
            }
        } else {  // rens.size() == 1, caps.size() > 1
            const int want =
                renders[rens.front()].record->mix_format_channels;
            if (want <= 0) {
                continue;
            }
            std::size_t hits = 0;
            std::size_t pick = no_match;
            for (const std::size_t c : caps) {
                if (captures[c].record->mix_format_channels == want) {
                    ++hits;
                    pick = c;
                }
            }
            if (hits == 1) {
                capture_match[pick] = rens.front();
                render_matched[rens.front()] = true;
            }
        }
    }

    // --- Emit rows: captures in encounter order, then unmatched renders.
    std::vector<EndpointPair> pairs;
    pairs.reserve(endpoints.size());
    for (std::size_t c = 0; c < captures.size(); ++c) {
        EndpointPair pair;
        pair.capture =
            canonical_copy(*captures[c].record, captures[c].container);
        if (capture_match[c] != no_match) {
            const std::size_t r = capture_match[c];
            pair.kind = PairKind::duplex;
            pair.render =
                canonical_copy(*renders[r].record, renders[r].container);
            pair.container_id = captures[c].container;
        } else {
            pair.kind = PairKind::capture_only;
        }
        pairs.push_back(std::move(pair));
    }
    for (std::size_t r = 0; r < renders.size(); ++r) {
        if (render_matched[r]) {
            continue;
        }
        EndpointPair pair;
        pair.kind = PairKind::render_only;
        pair.render =
            canonical_copy(*renders[r].record, renders[r].container);
        pairs.push_back(std::move(pair));
    }
    return pairs;
}

const EndpointIdentity* find_endpoint_by_direct_sound_guid(
    const std::vector<EndpointIdentity>& endpoints,
    const std::string& direct_sound_guid) {
    const std::string wanted = normalize_guid_string(direct_sound_guid);
    if (wanted.empty()) {
        return nullptr;
    }
    for (const auto& endpoint : endpoints) {
        if (normalize_guid_string(endpoint.direct_sound_guid) == wanted) {
            return &endpoint;
        }
    }
    return nullptr;
}

const char* endpoint_direction_name(EndpointDirection direction) {
    switch (direction) {
        case EndpointDirection::capture: return "capture";
        case EndpointDirection::render: return "render";
    }
    return "unknown";
}

const char* unavailable_reason_for(PairKind kind) {
    switch (kind) {
        case PairKind::duplex: return nullptr;
        case PairKind::capture_only: return "capture_only";
        case PairKind::render_only: return "render_only";
    }
    return nullptr;
}

#if PATCHTRAY_SESSION_FIXTURE
// tests/SessionFixtureDevice.cpp defines scan_active_endpoints().
#elif defined(_WIN32)

namespace {

// Property keys from the plan (section 3.1). Hand-defined (rather than pulled
// from functiondiscoverykeys_devpkey.h) so the exact contract fmtids are
// pinned in code and this TU needs no INITGUID setup.
//
// PKEY_Device_FriendlyName — presentation only, never identity.
constexpr PROPERTYKEY kPKeyDeviceFriendlyName = {
    {0xa45c254e, 0xdf1c, 0x4efd, {0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0}},
    14};
// PKEY_Device_ContainerId — VT_CLSID; the duplex pairing gate.
constexpr PROPERTYKEY kPKeyDeviceContainerId = {
    {0x8c7ed206, 0x3f8a, 0x4827, {0xb3, 0xab, 0xae, 0x9e, 0x1f, 0xae, 0xfc, 0x6c}},
    2};
// PKEY_AudioEndpoint_GUID — string; the DirectSound device GUID.
constexpr PROPERTYKEY kPKeyAudioEndpointGuid = {
    {0x1da5d803, 0xd492, 0x4edd, {0x8c, 0x23, 0xe0, 0xc0, 0xff, 0xee, 0x7f, 0x0e}},
    4};
// PKEY_Device_InstanceId — VT_LPWSTR PnP device instance path of the
// endpoint's own devnode (e.g. "SWD\MMDEVAPI\{...}"); the starting point for
// the cfgmgr32 walk to the parent node. Values verified against devpkey.h
// (DEFINE_DEVPROPKEY pid 256, DEVPROP_TYPE_STRING).
constexpr PROPERTYKEY kPKeyDeviceInstanceId = {
    {0x78c34fc8, 0x104a, 0x4aca, {0x9e, 0xa4, 0x52, 0x4d, 0x52, 0x99, 0x6e, 0x57}},
    256};
// PKEY_AudioEngine_DeviceFormat — VT_BLOB holding the WAVEFORMATEX (or
// WAVEFORMATEXTENSIBLE) mix format; nChannels (uint16 @ byte offset 2)
// disambiguates 1:N parent groups under the generic software container.
constexpr PROPERTYKEY kPKeyAudioEngineDeviceFormat = {
    {0xf19f064d, 0x082c, 0x4e27, {0xbc, 0x73, 0x68, 0x82, 0xa1, 0xbb, 0x8e, 0x4c}},
    0};
// NOTE: DEVPKEY_Device_Parent ({4340a6c5-93fa-4706-972c-7b648008a5a7} pid 8)
// is deliberately NOT read here. It is a DEVNODE property and the MMDevice
// endpoint IPropertyStore does not expose it (verified against the live
// registry), so a property-store read always yields "". The parent is instead
// resolved from the devnode tree via cfgmgr32 in read_device_parent below.

static_assert(sizeof(GUID) == 16);

// Minimal hand-rolled COM smart pointer (no wil dependency).
template <typename T>
class ComPtr {
public:
    ComPtr() = default;
    ~ComPtr() { reset(); }
    ComPtr(const ComPtr&) = delete;
    ComPtr& operator=(const ComPtr&) = delete;

    T* get() const { return ptr_; }
    T* operator->() const { return ptr_; }
    explicit operator bool() const { return ptr_ != nullptr; }

    // Address for COM out-params; releases any held pointer first.
    T** put() {
        reset();
        return &ptr_;
    }

    void reset(T* next = nullptr) {
        if (ptr_ != nullptr) {
            ptr_->Release();
        }
        ptr_ = next;
    }

private:
    T* ptr_ = nullptr;
};

// RAII for PROPVARIANT; PropVariantClear on a zeroed value is a no-op.
struct PropVariantGuard {
    PROPVARIANT value{};
    PropVariantGuard() = default;
    ~PropVariantGuard() { PropVariantClear(&value); }
    PropVariantGuard(const PropVariantGuard&) = delete;
    PropVariantGuard& operator=(const PropVariantGuard&) = delete;
};

// Per-scan COM apartment. Tolerates RPC_E_CHANGED_MODE: if the calling thread
// already owns an STA (e.g. a UI thread), enumeration still works from it and
// we must not uninitialize someone else's apartment.
class ComApartment {
public:
    ComApartment() {
        hr_ = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (hr_ == RPC_E_CHANGED_MODE) {
            hr_ = S_OK;  // proceed on the caller's existing apartment
            return;
        }
        needs_uninit_ = SUCCEEDED(hr_);
    }
    ~ComApartment() {
        if (needs_uninit_) {
            CoUninitialize();
        }
    }
    ComApartment(const ComApartment&) = delete;
    ComApartment& operator=(const ComApartment&) = delete;

    bool ok() const { return SUCCEEDED(hr_); }
    HRESULT hr() const { return hr_; }

private:
    HRESULT hr_ = E_FAIL;
    bool needs_uninit_ = false;
};

std::string hresult_hex(HRESULT hr) {
    char buf[11];
    std::snprintf(buf, sizeof(buf), "0x%08lX",
                  static_cast<unsigned long>(hr));
    return buf;
}

std::string wide_to_utf8(const wchar_t* wide) {
    if (wide == nullptr || wide[0] == L'\0') {
        return {};
    }
    const int required =
        WideCharToMultiByte(CP_UTF8, 0, wide, -1, nullptr, 0, nullptr, nullptr);
    if (required <= 1) {  // 1 would be just the NUL terminator
        return {};
    }
    std::string out(static_cast<std::size_t>(required) - 1, '\0');
    WideCharToMultiByte(CP_UTF8, 0, wide, -1, out.data(), required,
                        nullptr, nullptr);
    return out;
}

std::wstring utf8_to_wide(const std::string& utf8) {
    if (utf8.empty()) {
        return {};
    }
    const int required = MultiByteToWideChar(
        CP_UTF8, 0, utf8.data(), static_cast<int>(utf8.size()), nullptr, 0);
    if (required <= 0) {
        return {};
    }
    std::wstring out(static_cast<std::size_t>(required), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, utf8.data(),
                        static_cast<int>(utf8.size()), out.data(), required);
    return out;
}

// PKEY_Device_FriendlyName (VT_LPWSTR) -> UTF-8, "" on any mismatch.
std::string read_friendly_name(IPropertyStore* store) {
    PropVariantGuard prop;
    if (FAILED(store->GetValue(kPKeyDeviceFriendlyName, &prop.value))) {
        return {};
    }
    if (prop.value.vt != VT_LPWSTR) {
        return {};
    }
    return wide_to_utf8(prop.value.pwszVal);
}

// PKEY_Device_InstanceId (VT_LPWSTR) -> wide PnP device instance path of the
// endpoint's own devnode, "" on any mismatch.
std::wstring read_device_instance_id(IPropertyStore* store) {
    PropVariantGuard prop;
    if (FAILED(store->GetValue(kPKeyDeviceInstanceId, &prop.value))) {
        return {};
    }
    if (prop.value.vt != VT_LPWSTR || prop.value.pwszVal == nullptr) {
        return {};
    }
    return std::wstring(prop.value.pwszVal);
}

// The devnode of a present device by its instance path. False on any failure.
bool locate_devnode(const std::wstring& instance_id, DEVINST& devnode) {
    if (instance_id.empty()) {
        return false;
    }
    // CM_Locate_DevNodeW takes a non-const DEVINSTID_W.
    std::wstring mutable_id = instance_id;
    return CM_Locate_DevNodeW(&devnode, mutable_id.data(),
                              CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS;
}

// Instance path of a devnode (e.g. "ROOT\MEDIA\0002"). "" on any failure.
std::string read_instance_path(DEVINST devnode) {
    ULONG id_len = 0;  // characters, EXCLUDING the null terminator
    if (CM_Get_Device_ID_Size(&id_len, devnode, 0) != CR_SUCCESS) {
        return {};
    }
    std::wstring buffer(static_cast<std::size_t>(id_len) + 1, L'\0');
    if (CM_Get_Device_IDW(devnode, buffer.data(), id_len + 1, 0) !=
        CR_SUCCESS) {
        return {};
    }
    buffer.resize(id_len);  // drop the terminator wide_to_utf8 would skip
    return wide_to_utf8(buffer.c_str());
}

// Hardware IDs of a devnode (REG_MULTI_SZ). Empty on any failure.
std::vector<std::string> hardware_ids_of(DEVINST devnode) {
    ULONG type = 0;
    ULONG bytes = 0;
    // This call only asks for the size. The type is looked at after the call that
    // returns the data: a Windows that leaves it unset here must not lose the IDs.
    if (CM_Get_DevNode_Registry_PropertyW(devnode, CM_DRP_HARDWAREID, &type,
                                          nullptr, &bytes, 0) !=
        CR_BUFFER_SMALL) {
        return {};
    }
    // Two characters more than asked for end the list even when it was stored
    // without its terminators.
    std::vector<wchar_t> buffer(bytes / sizeof(wchar_t) + 3, L'\0');
    if (CM_Get_DevNode_Registry_PropertyW(devnode, CM_DRP_HARDWAREID, &type,
                                          buffer.data(), &bytes,
                                          0) != CR_SUCCESS ||
        type != REG_MULTI_SZ) {
        return {};
    }
    std::vector<std::string> ids;
    for (const wchar_t* id = buffer.data(); *id != L'\0';
         id += std::wcslen(id) + 1) {
        ids.push_back(wide_to_utf8(id));
    }
    return ids;
}

// What the device tree says about the device behind an endpoint.
struct ParentDevice {
    std::string instance_path;  // "" never pairs in the generic container
    std::vector<std::string> hardware_ids;
};

// Resolves the endpoint's PnP device instance ID (PKEY_Device_InstanceId,
// falling back to the "SWD\MMDEVAPI\<endpoint id>" devnode the MMDevice API
// registers) and walks to its PARENT devnode via cfgmgr32.
// DEVPKEY_Device_Parent is a devnode property the endpoint IPropertyStore does
// not expose, so the parent is recovered from the device tree instead. What
// cannot be read stays empty.
ParentDevice read_device_parent(IPropertyStore* store,
                                const std::string& endpoint_id) {
    std::wstring instance_id = read_device_instance_id(store);
    if (instance_id.empty() && !endpoint_id.empty()) {
        instance_id = L"SWD\\MMDEVAPI\\" + utf8_to_wide(endpoint_id);
    }
    DEVINST devnode = 0;
    DEVINST parent = 0;
    if (!locate_devnode(instance_id, devnode) ||
        CM_Get_Parent(&parent, devnode, 0) != CR_SUCCESS) {
        return {};
    }
    return {read_instance_path(parent), hardware_ids_of(parent)};
}

// PKEY_AudioEngine_DeviceFormat (VT_BLOB) -> mix-format channel count, parsed
// from the WAVEFORMATEX nChannels field (uint16, little-endian, byte offset
// 2). Returns 0 when the property is absent/unreadable or the blob is too
// small to hold nChannels; 0 is the "no match" sentinel for generic-container
// disambiguation.
int read_mix_format_channels(IPropertyStore* store) {
    PropVariantGuard prop;
    if (FAILED(store->GetValue(kPKeyAudioEngineDeviceFormat, &prop.value))) {
        return 0;
    }
    if (prop.value.vt != VT_BLOB || prop.value.blob.pBlobData == nullptr ||
        prop.value.blob.cbSize < 4) {
        return 0;
    }
    const std::uint8_t* bytes = prop.value.blob.pBlobData;
    return static_cast<int>(static_cast<std::uint16_t>(bytes[2]) |
                            (static_cast<std::uint16_t>(bytes[3]) << 8));
}

// PKEY_Device_ContainerId (VT_CLSID) -> canonical GUID string, "" on any
// mismatch. The property's puuid points at the 16-byte in-memory GUID layout
// that guid_from_memory_bytes parses.
std::string read_container_id(IPropertyStore* store) {
    PropVariantGuard prop;
    if (FAILED(store->GetValue(kPKeyDeviceContainerId, &prop.value))) {
        return {};
    }
    if (prop.value.vt != VT_CLSID || prop.value.puuid == nullptr) {
        return {};
    }
    return guid_from_memory_bytes(
        reinterpret_cast<const std::uint8_t*>(prop.value.puuid), sizeof(GUID));
}

// PKEY_AudioEndpoint_GUID (VT_LPWSTR) -> canonical GUID string (the
// DirectSound device GUID), "" on any mismatch.
std::string read_direct_sound_guid(IPropertyStore* store) {
    PropVariantGuard prop;
    if (FAILED(store->GetValue(kPKeyAudioEndpointGuid, &prop.value))) {
        return {};
    }
    if (prop.value.vt != VT_LPWSTR) {
        return {};
    }
    return normalize_guid_string(wide_to_utf8(prop.value.pwszVal));
}

bool scan_one_direction(IMMDeviceEnumerator* enumerator, EDataFlow flow,
                        EndpointScanResult& result) {
    ComPtr<IMMDeviceCollection> collection;
    const HRESULT enum_hr = enumerator->EnumAudioEndpoints(
        flow, DEVICE_STATE_ACTIVE, collection.put());
    if (FAILED(enum_hr)) {
        result.error = std::string("EnumAudioEndpoints failed: ") +
                       hresult_hex(enum_hr);
        return false;
    }
    UINT count = 0;
    if (FAILED(collection->GetCount(&count))) {
        result.error = "IMMDeviceCollection::GetCount failed";
        return false;
    }
    for (UINT i = 0; i < count; ++i) {
        ComPtr<IMMDevice> device;
        if (FAILED(collection->Item(i, device.put()))) {
            continue;  // skip endpoints that race-unplug mid-scan
        }
        EndpointIdentity record;
        record.direction = flow == eCapture ? EndpointDirection::capture
                                            : EndpointDirection::render;
        LPWSTR id = nullptr;
        if (SUCCEEDED(device->GetId(&id)) && id != nullptr) {
            record.endpoint_id = wide_to_utf8(id);
            CoTaskMemFree(id);
        }
        ComPtr<IPropertyStore> store;
        if (FAILED(device->OpenPropertyStore(STGM_READ, store.put()))) {
            continue;
        }
        record.friendly_name = read_friendly_name(store.get());
        record.container_id = read_container_id(store.get());
        auto parent = read_device_parent(store.get(), record.endpoint_id);
        record.device_parent = std::move(parent.instance_path);
        record.virtual_cable = is_virtual_cable(parent.hardware_ids);
        record.direct_sound_guid = read_direct_sound_guid(store.get());
        record.mix_format_channels = read_mix_format_channels(store.get());
        // One evidence line per endpoint so a live rescan is verifiable. Not
        // through dbg_logf, whose buffer can be too short for it.
        engine_detail::dbg_log(endpoint_scan_line(record, parent.hardware_ids));
        result.endpoints.push_back(std::move(record));
    }
    return true;
}

}  // namespace

EndpointScanResult scan_active_endpoints() {
    EndpointScanResult result;
    ComApartment apartment;
    if (!apartment.ok()) {
        result.error = "CoInitializeEx failed: " + hresult_hex(apartment.hr());
        return result;
    }
    ComPtr<IMMDeviceEnumerator> enumerator;
    const HRESULT create_hr = CoCreateInstance(
        __uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
        __uuidof(IMMDeviceEnumerator),
        reinterpret_cast<void**>(enumerator.put()));
    if (FAILED(create_hr)) {
        result.error =
            "CoCreateInstance(MMDeviceEnumerator) failed: " +
            hresult_hex(create_hr);
        return result;
    }
    // Capture first, then render: deterministic encounter order for the
    // greedy first-match pairing policy.
    if (!scan_one_direction(enumerator.get(), eCapture, result)) {
        return result;
    }
    if (!scan_one_direction(enumerator.get(), eRender, result)) {
        return result;
    }
    result.ok = true;
    return result;
}

std::vector<std::string> read_hardware_ids(
    const std::string& device_instance_path) {
    DEVINST devnode = 0;
    if (!locate_devnode(utf8_to_wide(device_instance_path), devnode)) {
        return {};
    }
    return hardware_ids_of(devnode);
}

#else  // !defined(_WIN32)

std::vector<std::string> read_hardware_ids(const std::string&) { return {}; }

EndpointScanResult scan_active_endpoints() {
    EndpointScanResult result;
    result.error = "Core Audio endpoint enumeration is only implemented on Windows";
    return result;
}

#endif

}  // namespace patchtray
