#pragma once

// The one description of PatchTray Voice's controls. The DSP, the host-facing parameters and the
// saved state all read it. No VST3 or Windows types here, so it can be tested on its own.
//
// IDs, order, ranges and defaults are saved in users' sessions and presets. Do not change them:
// add a new parameter with a new ID and a new state version instead.

#include <algorithm>
#include <array>
#include <charconv>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>
#include <string_view>

namespace patchtray::voice {

enum Param : std::size_t {
    kLowCut, kGate, kCompress, kPresence, kMix, kOutputLevel, kBypass,
    kNoiseReduction, kNoiseAmount, kParamCount
};

inline constexpr std::size_t kVersion1Count = 7;
#if PATCHTRAY_VOICE_AI
inline constexpr std::size_t kExposedCount = kParamCount;
#else
inline constexpr std::size_t kExposedCount = kVersion1Count;
#endif

// Normalized 0..1 values, indexed by Param.
using Values = std::array<double, kParamCount>;

struct ParamSpec {
    std::uint32_t id;
    const char16_t* title;
    const char16_t* units;
    double minimum;  // plain value just above normalized 0
    double maximum;  // plain value at normalized 1
    double default_normalized;
    int decimals;
    // For controls that are off at normalized 0: the plain number reported for "Off".
    std::optional<double> off_plain;
};

inline constexpr std::array<ParamSpec, kParamCount> kSpecs{{
    {1, u"Low cut", u"Hz", 20.0, 220.0, 0.3, 0, 0.0},      // 80 Hz
    {2, u"Gate", u"dB", -80.0, -30.0, 0.4, 0, -80.0},      // threshold, -60 dB
    {3, u"Compress", u"%", 0.0, 100.0, 0.25, 0, {}},       // 25 %
    {4, u"Presence", u"dB", -6.0, 6.0, 0.5, 1, {}},        // 0 dB
    {5, u"Mix", u"%", 0.0, 100.0, 1.0, 0, {}},             // 100 % processed
    {6, u"Output", u"dB", -24.0, 6.0, 0.8, 1, {}},         // 0 dB
    {7, u"Bypass", u"", 0.0, 1.0, 0.0, 0, {}},             // off
    {8, u"AI noise reduction", u"", 0.0, 1.0, 1.0, 0, {}}, // on for new instances
    {9, u"AI amount", u"%", 0.0, 100.0, 0.75, 0, {}},     // 75 %
}};

inline Values default_values() noexcept {
    Values values{};
    for (std::size_t i = 0; i < kParamCount; ++i) values[i] = kSpecs[i].default_normalized;
    if constexpr (kExposedCount == kVersion1Count) values[kNoiseReduction] = 0.0;
    return values;
}

inline Values legacy_values() noexcept {
    auto values = default_values();
    values[kNoiseReduction] = 0.0;
    return values;
}

inline constexpr bool is_switch(Param param) noexcept {
    return param == kBypass || param == kNoiseReduction;
}

inline std::optional<Param> param_for_id(std::uint32_t id) noexcept {
    if (id < 1 || id > kExposedCount) return std::nullopt;
    return static_cast<Param>(id - 1);
}

// NaN becomes 0.
inline double clamp_normalized(double value) noexcept {
    return value > 0.0 ? std::min(value, 1.0) : 0.0;
}

inline bool is_off(Param param, double normalized) noexcept {
    return kSpecs[param].off_plain.has_value() && !(normalized > 0.0);
}

// Rounds to 0.01 Hz, dB or %. Hosts often keep normalized values as float, and 0.8f must still
// mean exactly 0 dB.
inline double to_plain(Param param, double normalized) noexcept {
    if (is_switch(param)) return normalized >= 0.5 ? 1.0 : 0.0;
    const auto& spec = kSpecs[param];
    if (is_off(param, normalized)) return *spec.off_plain;
    const double plain = spec.minimum + clamp_normalized(normalized) * (spec.maximum - spec.minimum);
    return std::round(plain * 100.0) / 100.0;
}

inline double to_normalized(Param param, double plain) noexcept {
    if (is_switch(param)) return plain >= 0.5 ? 1.0 : 0.0;
    // Zero is Off. A small *normal* float survives host storage and rounds to
    // precisely 20 Hz at the DSP's 0.01 Hz resolution.
    if (param == kLowCut && plain == kSpecs[kLowCut].minimum) return 1.0e-6;
    const auto& spec = kSpecs[param];
    return clamp_normalized((plain - spec.minimum) / (spec.maximum - spec.minimum));
}

// Text without the unit, as VST3 hosts expect: they add ParameterInfo::units themselves.
inline std::string to_text(Param param, double normalized) {
    if (is_switch(param)) return normalized >= 0.5 ? "On" : "Off";
    if (is_off(param, normalized)) return "Off";
    const auto& spec = kSpecs[param];
    const double scale = spec.decimals == 0 ? 1.0 : 10.0;
    // Adding 0 turns -0 into 0.
    const double plain = std::round(to_plain(param, normalized) * scale) / scale + 0.0;
    std::array<char, 32> text{};
    const auto end = std::to_chars(text.data(), text.data() + text.size(), plain,
                                   std::chars_format::fixed, spec.decimals);
    return {text.data(), end.ptr};
}

// Accepts what a person would type: "80", "80 Hz", "-3.5dB", "+2", "off". Ignores the locale.
inline std::optional<double> from_text(Param param, std::string_view text) {
    const auto trim = [&text] {
        while (!text.empty() && text.front() == ' ') text.remove_prefix(1);
        while (!text.empty() && text.back() == ' ') text.remove_suffix(1);
    };
    const auto matches = [&text](std::string_view word) {
        return std::equal(text.begin(), text.end(), word.begin(), word.end(), [](char a, char b) {
            const auto lower = [](char c) { return c >= 'A' && c <= 'Z' ? static_cast<char>(c + 32) : c; };
            return lower(a) == lower(b);
        });
    };
    const auto& spec = kSpecs[param];
    trim();
    if (matches("off") && (is_switch(param) || spec.off_plain)) return 0.0;
    if (matches("on") && is_switch(param)) return 1.0;
    if (!text.empty() && text.front() == '+') {
        text.remove_prefix(1);
        if (!text.empty() && text.front() == '-') return std::nullopt;
    }
    if (text.empty()) return std::nullopt;
    double plain = 0.0;
    const auto parsed = std::from_chars(text.data(), text.data() + text.size(), plain);
    if (parsed.ec != std::errc{} || !std::isfinite(plain)) return std::nullopt;
    text.remove_prefix(static_cast<std::size_t>(parsed.ptr - text.data()));
    trim();
    std::string units;
    for (const auto* c = spec.units; *c != 0; ++c) units += static_cast<char>(*c);
    if (!text.empty() && !matches(units)) return std::nullopt;
    return to_normalized(param, plain);
}

}  // namespace patchtray::voice
