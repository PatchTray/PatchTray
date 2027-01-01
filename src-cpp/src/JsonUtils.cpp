#include "JsonUtils.h"

#include "AudioEngine.h"

#include <cmath>
#include <cstdint>
#include <cstring>
#include <stdexcept>
#include <utility>

namespace patchtray {

namespace {

void reject_non_finite_numbers(const juce::var& value) {
    if (value.isDouble()) {
        if (!std::isfinite(static_cast<double>(value))) {
            throw std::invalid_argument("JSON value contains a non-finite number");
        }
        return;
    }

    if (const auto* array = value.getArray()) {
        for (const auto& element : *array) {
            reject_non_finite_numbers(element);
        }
        return;
    }

    if (const auto* object = value.getDynamicObject()) {
        const auto& properties = object->getProperties();
        for (int i = 0; i < properties.size(); ++i) {
            reject_non_finite_numbers(properties.getValueAt(i));
        }
    }
}

juce::var make_object() {
    return juce::var(new juce::DynamicObject());
}

// UTF-8 std::string -> juce::String (identity for valid UTF-8).
juce::String jstr(const std::string& value) {
    return juce::String::fromUTF8(value.data(),
                                  static_cast<int>(value.size()));
}

// Nullable string field: empty std::string serializes as JSON null.
juce::var nullable_string(const std::string& value) {
    if (value.empty()) {
        return juce::var();
    }
    return juce::var(jstr(value));
}

// --- Embedded SHA-256 (FIPS 180-4) ------------------------------------------
// JUCE 8 no longer ships juce::SHA256, so the catalog-id scheme embeds this
// compact implementation. It must produce byte-identical digests to Rust's
// sha2 crate (see src-tauri/src/audio_config.rs) — parity is pinned by the
// hardcoded fixtures in tests/DeviceCatalogTests.cpp.

class Sha256 {
public:
    Sha256() { reset(); }

    void reset() {
        total_len_ = 0;
        block_len_ = 0;
        static constexpr std::uint32_t kInitial[8] = {
            0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au,
            0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u,
        };
        std::memcpy(h_, kInitial, sizeof(h_));
    }

    void update(const std::uint8_t* data, std::size_t len) {
        total_len_ += len;
        while (len > 0) {
            const std::size_t take =
                (std::min)(len, sizeof(block_) - block_len_);
            std::memcpy(block_ + block_len_, data, take);
            block_len_ += take;
            data += take;
            len -= take;
            if (block_len_ == sizeof(block_)) {
                transform(block_);
                block_len_ = 0;
            }
        }
    }

    void final(std::uint8_t out[32]) {
        const std::uint64_t bit_len = total_len_ * 8u;
        std::uint8_t pad = 0x80;
        update(&pad, 1);
        std::uint8_t zero = 0;
        while (block_len_ != 56) {
            update(&zero, 1);
        }
        std::uint8_t len_bytes[8];
        for (int i = 0; i < 8; ++i) {
            len_bytes[7 - i] = static_cast<std::uint8_t>(bit_len >> (i * 8));
        }
        update(len_bytes, sizeof(len_bytes));
        for (int i = 0; i < 8; ++i) {
            out[i * 4] = static_cast<std::uint8_t>(h_[i] >> 24);
            out[i * 4 + 1] = static_cast<std::uint8_t>(h_[i] >> 16);
            out[i * 4 + 2] = static_cast<std::uint8_t>(h_[i] >> 8);
            out[i * 4 + 3] = static_cast<std::uint8_t>(h_[i]);
        }
        reset();
    }

private:
    static std::uint32_t rotr(std::uint32_t x, int n) {
        return (x >> n) | (x << (32 - n));
    }

    void transform(const std::uint8_t* block) {
        static constexpr std::uint32_t k[64] = {
            0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u,
            0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
            0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u,
            0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
            0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu,
            0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
            0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u,
            0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
            0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u,
            0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
            0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u,
            0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
            0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u,
            0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
            0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u,
            0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u,
        };
        std::uint32_t w[64];
        for (int i = 0; i < 16; ++i) {
            w[i] = (static_cast<std::uint32_t>(block[i * 4]) << 24) |
                   (static_cast<std::uint32_t>(block[i * 4 + 1]) << 16) |
                   (static_cast<std::uint32_t>(block[i * 4 + 2]) << 8) |
                   (static_cast<std::uint32_t>(block[i * 4 + 3]));
        }
        for (int i = 16; i < 64; ++i) {
            const std::uint32_t s0 =
                rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
            const std::uint32_t s1 =
                rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16] + s0 + w[i - 7] + s1;
        }
        std::uint32_t a = h_[0], b = h_[1], c = h_[2], d = h_[3];
        std::uint32_t e = h_[4], f = h_[5], g = h_[6], h = h_[7];
        for (int i = 0; i < 64; ++i) {
            const std::uint32_t s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
            const std::uint32_t ch = (e & f) ^ (~e & g);
            const std::uint32_t t1 = h + s1 + ch + k[i] + w[i];
            const std::uint32_t s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
            const std::uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
            const std::uint32_t t2 = s0 + maj;
            h = g;
            g = f;
            f = e;
            e = d + t1;
            d = c;
            c = b;
            b = a;
            a = t1 + t2;
        }
        h_[0] += a; h_[1] += b; h_[2] += c; h_[3] += d;
        h_[4] += e; h_[5] += f; h_[6] += g; h_[7] += h;
    }

    std::uint32_t h_[8];
    std::uint64_t total_len_{};
    std::uint8_t block_[64]{};
    std::size_t block_len_{};
};

// --- Catalog-id preimage scheme (mirrors audio_config.rs exactly) ------------
// Each field is appended as "<utf8-byte-len>:<field>\n". Length prefixing
// makes concatenation unambiguous regardless of field content. The ID is
// "sha256:" + lowercase hex of the preimage digest.

void push_preimage_field(std::string& preimage, const std::string& field) {
    preimage += std::to_string(field.size());
    preimage += ':';
    preimage += field;
    preimage += '\n';
}

std::string sha256_prefixed(const std::string& preimage) {
    Sha256 sha;
    sha.update(reinterpret_cast<const std::uint8_t*>(preimage.data()),
               preimage.size());
    std::uint8_t digest[32];
    sha.final(digest);
    static constexpr char kHex[] = "0123456789abcdef";
    std::string out;
    out.reserve(7 + 64);
    out = "sha256:";
    for (const std::uint8_t byte : digest) {
        out.push_back(kHex[byte >> 4]);
        out.push_back(kHex[byte & 0x0f]);
    }
    return out;
}

// Trims ASCII/Unicode whitespace at both ends (layout fingerprint
// normalization; the fingerprint is affinity metadata, not identity).
std::string normalized_channel_name(const std::string& name) {
    return jstr(name).trim().toStdString();
}

// --- RFC 4648 base64 (standard alphabet, '=' padding) ------------------------
// Both helpers below are UTF-8-native: no 16-bit intermediate String. The
// encoder output is byte-identical to juce::Base64::toBase64.

constexpr char kBase64Alphabet[] =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

int base64_value(char c) noexcept {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    if (c == '+') return 62;
    if (c == '/') return 63;
    return -1;
}

}  // namespace

std::string base64_encode_utf8(const void* data, std::size_t size) {
    std::string out;
    out.reserve(((size + 2) / 3) * 4);
    const auto* bytes = static_cast<const std::uint8_t*>(data);
    std::size_t i = 0;
    for (; i + 3 <= size; i += 3) {
        const std::uint32_t triple =
            (static_cast<std::uint32_t>(bytes[i]) << 16) |
            (static_cast<std::uint32_t>(bytes[i + 1]) << 8) |
            static_cast<std::uint32_t>(bytes[i + 2]);
        out.push_back(kBase64Alphabet[(triple >> 18) & 0x3f]);
        out.push_back(kBase64Alphabet[(triple >> 12) & 0x3f]);
        out.push_back(kBase64Alphabet[(triple >> 6) & 0x3f]);
        out.push_back(kBase64Alphabet[triple & 0x3f]);
    }
    const std::size_t remaining = size - i;
    if (remaining == 1) {
        // Two sextets + "=="; the unused low 12 bits are zero (canonical).
        const std::uint32_t triple = static_cast<std::uint32_t>(bytes[i]) << 16;
        out.push_back(kBase64Alphabet[(triple >> 18) & 0x3f]);
        out.push_back(kBase64Alphabet[(triple >> 12) & 0x3f]);
        out += "==";
    } else if (remaining == 2) {
        // Three sextets + "="; the unused low 6 bits are zero (canonical).
        const std::uint32_t triple =
            (static_cast<std::uint32_t>(bytes[i]) << 16) |
            (static_cast<std::uint32_t>(bytes[i + 1]) << 8);
        out.push_back(kBase64Alphabet[(triple >> 18) & 0x3f]);
        out.push_back(kBase64Alphabet[(triple >> 12) & 0x3f]);
        out.push_back(kBase64Alphabet[(triple >> 6) & 0x3f]);
        out += '=';
    }
    return out;
}

bool base64_decode_utf8(std::string_view encoded, void* out,
                        std::size_t out_capacity, std::size_t& decoded_size) {
    decoded_size = 0;
    const std::size_t length = encoded.size();
    if (length == 0) {
        return out_capacity == 0;
    }
    if (length % 4 != 0) {
        return false;
    }
    // '=' is canonical only as a trailing run of one or two characters.
    std::size_t padding = 0;
    while (padding < length && encoded[length - 1 - padding] == '=') {
        ++padding;
    }
    if (padding > 2) {
        return false;
    }
    const std::size_t data_chars = length - padding;
    for (std::size_t i = 0; i < data_chars; ++i) {
        if (encoded[i] == '=') {
            return false;  // '=' appears before the end
        }
    }
    const std::size_t computed =
        (data_chars / 4) * 3 + (padding == 1 ? 2u : padding == 2 ? 1u : 0u);
    if (computed != out_capacity) {
        return false;
    }

    auto* out_bytes = static_cast<std::uint8_t*>(out);
    std::size_t out_pos = 0;
    const std::size_t full_groups = data_chars / 4;
    for (std::size_t group = 0; group < full_groups; ++group) {
        const std::size_t base = group * 4;
        const int v0 = base64_value(encoded[base]);
        const int v1 = base64_value(encoded[base + 1]);
        const int v2 = base64_value(encoded[base + 2]);
        const int v3 = base64_value(encoded[base + 3]);
        if (v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0) {
            return false;
        }
        const std::uint32_t quad =
            (static_cast<std::uint32_t>(v0) << 18) |
            (static_cast<std::uint32_t>(v1) << 12) |
            (static_cast<std::uint32_t>(v2) << 6) |
            static_cast<std::uint32_t>(v3);
        out_bytes[out_pos++] = static_cast<std::uint8_t>(quad >> 16);
        out_bytes[out_pos++] = static_cast<std::uint8_t>(quad >> 8);
        out_bytes[out_pos++] = static_cast<std::uint8_t>(quad);
    }
    if (padding == 2) {
        // Two data chars -> one byte; the final sextet's unused low 4 bits
        // must be clear (canonical padding).
        const int v0 = base64_value(encoded[data_chars - 2]);
        const int v1 = base64_value(encoded[data_chars - 1]);
        if (v0 < 0 || v1 < 0 || (v1 & 0x0f) != 0) {
            return false;
        }
        out_bytes[out_pos++] =
            static_cast<std::uint8_t>((v0 << 2) | (v1 >> 4));
    } else if (padding == 1) {
        // Three data chars -> two bytes; the final sextet's unused low 2
        // bits must be clear (canonical padding).
        const int v0 = base64_value(encoded[data_chars - 3]);
        const int v1 = base64_value(encoded[data_chars - 2]);
        const int v2 = base64_value(encoded[data_chars - 1]);
        if (v0 < 0 || v1 < 0 || v2 < 0 || (v2 & 0x03) != 0) {
            return false;
        }
        out_bytes[out_pos++] =
            static_cast<std::uint8_t>((v0 << 2) | (v1 >> 4));
        out_bytes[out_pos++] =
            static_cast<std::uint8_t>((v1 << 4) | (v2 >> 2));
    }
    decoded_size = out_pos;
    return true;
}

std::string json_to_string(const juce::var& value) {
    reject_non_finite_numbers(value);
    return juce::JSON::toString(value, true).toStdString();
}

// --- Backend mapping (spec section 3.1 table; mirrors audio_config.rs) -------

const char* device_backend_wire_name(DeviceBackend backend) noexcept {
    switch (backend) {
        case DeviceBackend::asio: return "asio";
        case DeviceBackend::wasapi_shared: return "wasapi_shared";
        case DeviceBackend::wasapi_exclusive: return "wasapi_exclusive";
        case DeviceBackend::wasapi_low_latency: return "wasapi_low_latency";
        case DeviceBackend::direct_sound: return "direct_sound";
        case DeviceBackend::unknown: break;
    }
    return "";
}

const char* device_backend_juce_type_name(DeviceBackend backend) noexcept {
    switch (backend) {
        case DeviceBackend::asio: return "ASIO";
        case DeviceBackend::wasapi_shared: return "Windows Audio";
        case DeviceBackend::wasapi_exclusive:
            return "Windows Audio (Exclusive Mode)";
        case DeviceBackend::wasapi_low_latency:
            return "Windows Audio (Low Latency Mode)";
        case DeviceBackend::direct_sound: return "DirectSound";
        case DeviceBackend::unknown: break;
    }
    return "";
}

DeviceBackend device_backend_from_juce_type_name(
    const std::string& type_name) noexcept {
    // Exact match on the five supported type names; everything else
    // (including Kernel Streaming) is unknown and never exposed (V2).
    if (type_name == "ASIO") return DeviceBackend::asio;
    if (type_name == "Windows Audio") return DeviceBackend::wasapi_shared;
    if (type_name == "Windows Audio (Exclusive Mode)") {
        return DeviceBackend::wasapi_exclusive;
    }
    if (type_name == "Windows Audio (Low Latency Mode)") {
        return DeviceBackend::wasapi_low_latency;
    }
    if (type_name == "DirectSound") return DeviceBackend::direct_sound;
    return DeviceBackend::unknown;
}

bool device_backend_is_split(DeviceBackend backend) noexcept {
    return backend != DeviceBackend::unknown &&
           backend != DeviceBackend::asio;
}

// --- Catalog identity hashing (spec section 5.1) -----------------------------

std::string asio_catalog_id(const std::string& driver_name_utf8) {
    std::string preimage;
    push_preimage_field(preimage,
                        device_backend_wire_name(DeviceBackend::asio));
    push_preimage_field(preimage,
                        device_backend_juce_type_name(DeviceBackend::asio));
    push_preimage_field(preimage, driver_name_utf8);
    return sha256_prefixed(preimage);
}

std::string split_catalog_id(const std::string& backend_wire_name,
                             const std::string& juce_type_name,
                             const std::string& input_endpoint_id,
                             const std::string& output_endpoint_id,
                             const std::string& container_id) {
    std::string preimage;
    push_preimage_field(preimage, backend_wire_name);
    push_preimage_field(preimage, juce_type_name);
    push_preimage_field(preimage, input_endpoint_id);
    push_preimage_field(preimage, output_endpoint_id);
    push_preimage_field(preimage, container_id);
    return sha256_prefixed(preimage);
}

namespace {
constexpr char kIndependentRoutePrefix[] = "independent-route-v1:";
}  // namespace

std::string independent_route_container_id(
    const std::string& input_endpoint_id,
    const std::string& output_endpoint_id) {
    std::string preimage;
    push_preimage_field(preimage, "patchtray-independent-route-v1");
    push_preimage_field(preimage, input_endpoint_id);
    push_preimage_field(preimage, output_endpoint_id);
    return kIndependentRoutePrefix + sha256_prefixed(preimage);
}

EndpointRoute classify_endpoint_route(DeviceBackend backend,
                                      const std::string& input_endpoint_id,
                                      const std::string& output_endpoint_id,
                                      const std::string& container_id) {
    if (container_id.rfind(kIndependentRoutePrefix, 0) != 0) {
        return EndpointRoute::paired;
    }
    if (backend != DeviceBackend::wasapi_shared || input_endpoint_id.empty() ||
        output_endpoint_id.empty() ||
        container_id != independent_route_container_id(input_endpoint_id,
                                                       output_endpoint_id)) {
        return EndpointRoute::invalid;
    }
    return EndpointRoute::independent;
}

std::string device_layout_fingerprint(
    const std::vector<std::string>& input_channel_names,
    const std::vector<std::string>& output_channel_names) {
    // Native-owned affinity scheme (Rust stores the value opaquely):
    // "patchtray-layout-v1", directional counts, then each normalized
    // channel name, all length-prefixed like the catalog-id preimage.
    std::string preimage;
    push_preimage_field(preimage, "patchtray-layout-v1");
    push_preimage_field(preimage,
                        std::to_string(input_channel_names.size()));
    push_preimage_field(preimage,
                        std::to_string(output_channel_names.size()));
    for (const auto& name : input_channel_names) {
        push_preimage_field(preimage, normalized_channel_name(name));
    }
    for (const auto& name : output_channel_names) {
        push_preimage_field(preimage, normalized_channel_name(name));
    }
    return sha256_prefixed(preimage);
}

const char* vm_profile_for_asio_driver(const std::string& driver_name) noexcept {
    // Exact case-insensitive driver-name match (spec section 3.6 table).
    const auto ascii_iequals = [](const std::string& a,
                                  const char* b) noexcept {
        const std::size_t n = std::strlen(b);
        if (a.size() != n) {
            return false;
        }
        for (std::size_t i = 0; i < n; ++i) {
            char x = a[i];
            char y = b[i];
            if (x >= 'A' && x <= 'Z') x = static_cast<char>(x - 'A' + 'a');
            if (y >= 'A' && y <= 'Z') y = static_cast<char>(y - 'A' + 'a');
            if (x != y) {
                return false;
            }
        }
        return true;
    };
    if (ascii_iequals(driver_name, "Voicemeeter Insert Virtual ASIO")) {
        return "banana_insert";
    }
    if (ascii_iequals(driver_name, "Voicemeeter Potato Insert Virtual ASIO")) {
        return "potato_insert";
    }
    return "";
}

// --- Structured serializers (spec sections 4.1 item 13, 5.1) -----------------

std::string device_catalog_json(
    std::uint64_t revision,
    const std::vector<DeviceDescriptor>& descriptors) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("revision", static_cast<juce::int64>(revision));
    juce::Array<juce::var> rows;
    rows.ensureStorageAllocated(static_cast<int>(descriptors.size()));
    for (const auto& descriptor : descriptors) {
        auto row = make_object();
        auto* d = row.getDynamicObject();
        d->setProperty("catalog_id", jstr(descriptor.catalog_id));
        d->setProperty("backend",
                       juce::String(device_backend_wire_name(descriptor.backend)));
        d->setProperty("juce_type_name", jstr(descriptor.juce_type_name));
        d->setProperty("display_name", jstr(descriptor.display_name));
        d->setProperty("input_endpoint_id",
                       nullable_string(descriptor.input_endpoint_id));
        d->setProperty("output_endpoint_id",
                       nullable_string(descriptor.output_endpoint_id));
        d->setProperty("container_id",
                       nullable_string(descriptor.container_id));
        d->setProperty("input_endpoint_name",
                       nullable_string(descriptor.input_endpoint_name));
        d->setProperty("output_endpoint_name",
                       nullable_string(descriptor.output_endpoint_name));
        d->setProperty("input_direct_sound_guid",
                       nullable_string(descriptor.input_direct_sound_guid));
        d->setProperty("output_direct_sound_guid",
                       nullable_string(descriptor.output_direct_sound_guid));
        d->setProperty("input_virtual_cable", descriptor.input_virtual_cable);
        d->setProperty("output_virtual_cable", descriptor.output_virtual_cable);
        d->setProperty("duplex", descriptor.duplex);
        d->setProperty("unavailable_reason",
                       nullable_string(descriptor.unavailable_reason));
        rows.add(std::move(row));
    }
    object->setProperty("descriptors", juce::var(std::move(rows)));
    return json_to_string(root);
}

std::string device_capabilities_json(const AudioDeviceCapabilities& capabilities) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("catalog_id", jstr(capabilities.catalog_id));
    object->setProperty("capability_revision",
                        static_cast<juce::int64>(capabilities.capability_revision));

    const auto strings_to_var = [](const std::vector<std::string>& strings) {
        juce::Array<juce::var> array;
        array.ensureStorageAllocated(static_cast<int>(strings.size()));
        for (const auto& value : strings) {
            array.add(jstr(value));
        }
        return juce::var(std::move(array));
    };
    const auto uints_to_var = [](const std::vector<std::uint32_t>& values) {
        juce::Array<juce::var> array;
        array.ensureStorageAllocated(static_cast<int>(values.size()));
        for (const auto value : values) {
            array.add(static_cast<juce::int64>(value));
        }
        return juce::var(std::move(array));
    };

    object->setProperty("input_channel_names",
                        strings_to_var(capabilities.input_channel_names));
    object->setProperty("output_channel_names",
                        strings_to_var(capabilities.output_channel_names));
    object->setProperty("sample_rates_hz",
                        uints_to_var(capabilities.sample_rates_hz));
    object->setProperty("buffer_sizes_samples",
                        uints_to_var(capabilities.buffer_sizes_samples));
    object->setProperty("default_sample_rate_hz",
                        capabilities.default_sample_rate_hz != 0
                            ? juce::var(static_cast<juce::int64>(
                                  capabilities.default_sample_rate_hz))
                            : juce::var());
    object->setProperty("default_buffer_size_samples",
                        capabilities.default_buffer_size_samples != 0
                            ? juce::var(static_cast<juce::int64>(
                                  capabilities.default_buffer_size_samples))
                            : juce::var());
    object->setProperty("has_control_panel", capabilities.has_control_panel);
    object->setProperty("vm_profile", nullable_string(capabilities.vm_profile));
    object->setProperty("vm_observability",
                        jstr(capabilities.vm_observability.empty()
                                 ? "unavailable"
                                 : capabilities.vm_observability));
    object->setProperty("layout_fingerprint",
                        jstr(capabilities.layout_fingerprint));
    return json_to_string(root);
}

std::string device_state_json_ex(const DeviceSessionState& state) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    // --- legacy shape (unchanged fields the frontend already reads) ---
    object->setProperty("status", jstr(state.status));
    object->setProperty("driver_name", jstr(state.driver_name));
    object->setProperty("sample_rate", state.sample_rate);
    object->setProperty("buffer_size", state.buffer_size);
    object->setProperty("input_latency", state.input_latency);
    object->setProperty("output_latency", state.output_latency);
    if (!state.error_message.empty()) {
        object->setProperty("error_message", jstr(state.error_message));
    }
    // --- additive structured identity/state (spec section 4.1 item 13) ---
    if (state.backend != DeviceBackend::unknown) {
        object->setProperty(
            "backend", juce::String(device_backend_wire_name(state.backend)));
    } else {
        object->setProperty("backend", juce::var());
    }
    object->setProperty("juce_type_name", nullable_string(state.juce_type_name));
    object->setProperty("display_name", nullable_string(state.display_name));
    object->setProperty("input_endpoint_id",
                        nullable_string(state.input_endpoint_id));
    object->setProperty("output_endpoint_id",
                        nullable_string(state.output_endpoint_id));
    object->setProperty("container_id", nullable_string(state.container_id));
    object->setProperty("input_endpoint_name",
                        nullable_string(state.input_endpoint_name));
    object->setProperty("output_endpoint_name",
                        nullable_string(state.output_endpoint_name));
    object->setProperty("session_generation",
                        static_cast<juce::int64>(state.session_generation));
    const auto channels_to_var = [](const std::vector<int>& channels) {
        juce::Array<juce::var> array;
        array.ensureStorageAllocated(static_cast<int>(channels.size()));
        for (const int channel : channels) {
            array.add(channel);
        }
        return juce::var(std::move(array));
    };
    object->setProperty("active_input_channels",
                        channels_to_var(state.active_input_channels));
    object->setProperty("active_output_channels",
                        channels_to_var(state.active_output_channels));
    if (!state.error_code.empty()) {
        object->setProperty("error_code", jstr(state.error_code));
    }
    object->setProperty("retry_delay_ms",
                        state.retry_delay_ms >= 0
                            ? juce::var(state.retry_delay_ms)
                            : juce::var());
    // --- split-session bridge telemetry (V33 observability) ---
    if (state.split) {
        object->setProperty("split", true);
        object->setProperty(
            "split_fifo_fill_frames",
            static_cast<juce::int64>(state.split_fifo_fill_frames));
        object->setProperty(
            "split_fifo_capacity_frames",
            static_cast<juce::int64>(state.split_fifo_capacity_frames));
        object->setProperty(
            "split_bridge_xrun_count",
            static_cast<juce::int64>(state.split_bridge_xrun_count));
        object->setProperty(
            "split_bridge_underflow_count",
            static_cast<juce::int64>(state.split_bridge_underflow_count));
        object->setProperty(
            "split_bridge_overflow_count",
            static_cast<juce::int64>(state.split_bridge_overflow_count));
    }
    return json_to_string(root);
}

// --- legacy producers ---------------------------------------------------------

std::string device_state_json(const char* status,
                              const juce::String& driver_name,
                              double sample_rate,
                              int buffer_size,
                              int input_latency_samples,
                              int output_latency_samples,
                              const juce::String& error) {
    DeviceSessionState state;
    state.status = status != nullptr ? status : "";
    state.driver_name = driver_name.toStdString();
    state.sample_rate = sample_rate;
    state.buffer_size = buffer_size;
    state.input_latency = input_latency_samples;
    state.output_latency = output_latency_samples;
    state.error_message = error.toStdString();
    return device_state_json_ex(state);
}

std::string plugin_status_json(const char* status,
                               const juce::String& path,
                               const juce::String& error,
                               bool editor_open) {
    auto root = make_object();
    auto* object = root.getDynamicObject();
    object->setProperty("status", juce::String(status != nullptr ? status : ""));
    object->setProperty("path", path);
    object->setProperty("editor_open", editor_open);
    if (error.isNotEmpty()) {
        object->setProperty("error_message", error);
    }
    return json_to_string(root);
}

int json_int(const juce::var& obj, const char* key, int fallback) {
    if (auto* dyn = obj.getDynamicObject()) {
        const auto value = dyn->getProperty(key);
        if (!value.isVoid()) {
            return static_cast<int>(value);
        }
    }
    return fallback;
}

juce::String json_string(const juce::var& obj, const char* key, const juce::String& fallback) {
    if (auto* dyn = obj.getDynamicObject()) {
        const auto value = dyn->getProperty(key);
        if (!value.isVoid()) {
            return value.toString();
        }
    }
    return fallback;
}

bool json_bool(const juce::var& obj, const char* key, bool fallback) {
    if (auto* dyn = obj.getDynamicObject()) {
        const auto value = dyn->getProperty(key);
        if (!value.isVoid()) {
            return static_cast<bool>(value);
        }
    }
    return fallback;
}

}  // namespace patchtray
