#include "ParameterMetadataWorker.h"

#include "ParameterTypes.h"
#include "SafetyLimits.h"

#if JUCE_DEBUG || defined(PATCHTRAY_NATIVE_TESTS)
#include "engine/Diagnostics.h"
#define PATCHTRAY_METADATA_WORKER_DIAGNOSTICS 1
#else
#define PATCHTRAY_METADATA_WORKER_DIAGNOSTICS 0
#endif

#include <algorithm>
#include <array>
#include <charconv>
#include <chrono>
#include <cmath>
#include <limits>
#include <stdexcept>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <variant>

namespace patchtray {

namespace {

constexpr std::uint64_t kMaximumExactJsonInteger = 9'007'199'254'740'991ull;
constexpr std::int32_t kMaximumSafeStepCount =
    static_cast<std::int32_t>(safety_limits::kPluginDiscreteOptions - 1u);

#if PATCHTRAY_METADATA_WORKER_DIAGNOSTICS
double elapsedMilliseconds(std::chrono::steady_clock::duration duration) noexcept {
    return std::chrono::duration<double, std::milli>(duration).count();
}

void logWorkerRun(const char* kind, std::uint64_t request_id,
                  std::chrono::steady_clock::duration queue_wait,
                  std::chrono::steady_clock::duration execution,
                  std::size_t queue_depth, std::size_t first_payload_bytes,
                  std::size_t second_payload_bytes, bool succeeded,
                  bool cancelled) {
    engine_detail::dbg_logf(
        "parameter-metadata-worker kind=%s request_id=%llu queue_wait_ms=%.3f "
        "execution_ms=%.3f queue_depth=%zu payload_bytes=%zu+%zu success=%d "
        "cancelled=%d",
        kind, static_cast<unsigned long long>(request_id),
        elapsedMilliseconds(queue_wait), elapsedMilliseconds(execution),
        queue_depth, first_payload_bytes, second_payload_bytes,
        succeeded ? 1 : 0, cancelled ? 1 : 0);
}
#endif

std::string utf8(const juce::String& value) {
    const auto encoded = value.toUTF8();
    return {encoded.getAddress(), encoded.sizeInBytes() - 1u};
}

juce::String fromUtf8(const std::string& value) {
    return juce::String::fromUTF8(value.data(), static_cast<int>(value.size()));
}

bool isWidgetType(std::string_view value) noexcept {
    return value == "Knob" || value == "Toggle" || value == "Segmented" ||
           value == "Dropdown" || value == "Meter" || value == "Hidden" ||
           value == "Bypass" || value == "Preset";
}

bool isTaper(std::string_view value) noexcept {
    return value == "Linear" || value == "Log" || value == "Bipolar";
}

WidgetType widgetFromString(std::string_view value) noexcept {
    if (value == "Toggle") return WidgetType::Toggle;
    if (value == "Segmented") return WidgetType::Segmented;
    if (value == "Dropdown") return WidgetType::Dropdown;
    if (value == "Meter") return WidgetType::Meter;
    if (value == "Hidden") return WidgetType::Hidden;
    if (value == "Bypass") return WidgetType::Bypass;
    if (value == "Preset") return WidgetType::Preset;
    return WidgetType::Knob;
}

TaperType taperFromString(std::string_view value) noexcept {
    if (value == "Log") return TaperType::Log;
    if (value == "Bipolar") return TaperType::Bipolar;
    return TaperType::Linear;
}

double finiteNormalized(double value) noexcept {
    if (!std::isfinite(value)) return 0.0;
    return std::clamp(value, 0.0, 1.0);
}

double finiteModDepth(double value) noexcept {
    if (!std::isfinite(value)) return 0.0;
    return std::clamp(value, -1.0, 1.0);
}

std::int32_t boundedStepCount(std::int32_t value) noexcept {
    return value >= 0 && value <= kMaximumSafeStepCount ? value : 0;
}

std::string asciiLower(std::string_view value) {
    std::string result;
    result.reserve(value.size());
    for (const auto byte : value) {
        const auto ch = static_cast<unsigned char>(byte);
        result.push_back(ch >= 'A' && ch <= 'Z'
                             ? static_cast<char>(ch + ('a' - 'A'))
                             : static_cast<char>(ch));
    }
    return result;
}

bool contains(std::string_view text, std::string_view needle) noexcept {
    return text.find(needle) != std::string_view::npos;
}

bool asciiAlphaNumeric(unsigned char byte) noexcept {
    return (byte >= 'a' && byte <= 'z') || (byte >= '0' && byte <= '9');
}

template <typename Visitor>
bool visitAsciiTokens(std::string_view lower, Visitor&& visitor) {
    std::size_t start = 0;
    while (start < lower.size()) {
        while (start < lower.size() &&
               !asciiAlphaNumeric(static_cast<unsigned char>(lower[start]))) {
            ++start;
        }
        auto end = start;
        while (end < lower.size() &&
               asciiAlphaNumeric(static_cast<unsigned char>(lower[end]))) {
            ++end;
        }
        if (end > start && visitor(lower.substr(start, end - start))) return true;
        start = end;
    }
    return false;
}

bool isMidiCcHelperTitle(std::string_view title) {
    const auto lower = asciiLower(title);
    if (contains(lower, "midi") || contains(lower, "learn") ||
        contains(lower, "cc#") || contains(lower, "cc ") ||
        contains(lower, "mod wheel") || contains(lower, "pitch bend") ||
        contains(lower, "sustain pedal") ||
        contains(lower, "expression pedal")) {
        return true;
    }
    return visitAsciiTokens(lower, [](std::string_view token) {
        if (token.size() <= 2u || token.substr(0, 2) != "cc") return false;
        return std::all_of(token.begin() + 2, token.end(), [](char byte) {
            return byte >= '0' && byte <= '9';
        });
    });
}

bool isBoostedName(std::string_view title) {
    static constexpr std::array<std::string_view, 16> kBoostedNames{{
        "macro", "gain", "output", "mix", "drive", "cutoff", "frequency",
        "resonance", "threshold", "ratio", "attack", "decay", "sustain",
        "release", "volume", "pan",
    }};
    const auto lower = asciiLower(title);
    return visitAsciiTokens(lower, [](std::string_view token) {
        return std::find(kBoostedNames.begin(), kBoostedNames.end(), token) !=
               kBoostedNames.end();
    });
}

bool isCuratable(const ParameterCatalogValue& value) {
    using namespace vst3_param_flags;
    if ((value.flags & kIsHidden) != 0 || (value.flags & kIsReadOnly) != 0 ||
        (value.flags & kIsBypass) != 0 ||
        (value.flags & kIsProgramChange) != 0) {
        return false;
    }
    if (value.widget_type == "Meter" || value.widget_type == "Hidden" ||
        value.widget_type == "Bypass" || value.widget_type == "Preset") {
        return false;
    }
    const auto lower = asciiLower(value.title);
    return !contains(lower, "bypass") && !isMidiCcHelperTitle(lower);
}

struct CurationCandidate {
    std::size_t index{};
    int score{};
    std::uint32_t unit_id{};
};

bool candidateBetter(const CurationCandidate& left,
                     const CurationCandidate& right) noexcept {
    return left.score != right.score ? left.score > right.score
                                     : left.index < right.index;
}

void normalizeCatalog(std::vector<ParameterCatalogValue>& catalog) {
    if (catalog.size() > safety_limits::kPluginParameters) {
        catalog.resize(safety_limits::kPluginParameters);
    }
    for (auto& value : catalog) {
        value.default_value_normalized =
            finiteNormalized(value.default_value_normalized);
        value.current_value_normalized =
            finiteNormalized(value.current_value_normalized);
        value.mod_depth = finiteModDepth(value.mod_depth);
        const auto normalized_step_count = boundedStepCount(value.step_count);
        if (normalized_step_count != value.step_count) {
            value.discrete_options.clear();
        }
        value.step_count = normalized_step_count;
        if (value.discrete_options.size() > safety_limits::kPluginDiscreteOptions) {
            value.discrete_options.resize(safety_limits::kPluginDiscreteOptions);
        }
        if (!isWidgetType(value.widget_type)) value.widget_type = "Knob";
        if (!isTaper(value.taper)) value.taper = "Linear";
        value.is_curated = false;
    }
}

void curate(std::vector<ParameterCatalogValue>& catalog) {
    normalizeCatalog(catalog);

    std::vector<CurationCandidate> eligible;
    eligible.reserve(catalog.size());
    std::unordered_map<std::uint32_t, std::size_t> unit_order;
    unit_order.reserve(catalog.size());
    for (std::size_t index = 0; index < catalog.size(); ++index) {
        const auto& value = catalog[index];
        if (!isCuratable(value)) continue;
        int score = 0;
        if ((value.flags & vst3_param_flags::kCanAutomate) != 0 ||
            (value.flags & vst3_param_flags::kIsReadOnly) == 0) {
            score += 10;
        }
        if (isBoostedName(value.title)) score += 1000;
        if (unit_order.find(value.unit_id) == unit_order.end()) {
            unit_order.emplace(value.unit_id, unit_order.size());
        }
        eligible.push_back({index, score, value.unit_id});
    }

    const auto selection_limit = std::min<std::size_t>(30u, catalog.size());
    std::vector<bool> selected(catalog.size(), false);
    std::size_t selected_count = 0;

    std::unordered_map<std::uint32_t, const CurationCandidate*> best_per_unit;
    best_per_unit.reserve(unit_order.size());
    for (const auto& candidate : eligible) {
        const auto found = best_per_unit.find(candidate.unit_id);
        if (found == best_per_unit.end() ||
            candidateBetter(candidate, *found->second)) {
            best_per_unit[candidate.unit_id] = &candidate;
        }
    }
    std::vector<const CurationCandidate*> in_unit_order(unit_order.size(), nullptr);
    for (const auto& entry : unit_order) {
        in_unit_order[entry.second] = best_per_unit.at(entry.first);
    }
    for (const auto* candidate : in_unit_order) {
        if (selected_count >= selection_limit) break;
        selected[candidate->index] = true;
        ++selected_count;
    }

    if (selected_count < selection_limit) {
        std::vector<const CurationCandidate*> remaining;
        remaining.reserve(eligible.size());
        for (const auto& candidate : eligible) {
            if (!selected[candidate.index]) remaining.push_back(&candidate);
        }
        std::sort(remaining.begin(), remaining.end(),
                  [](const auto* left, const auto* right) {
                      return candidateBetter(*left, *right);
                  });
        for (const auto* candidate : remaining) {
            if (selected_count >= selection_limit) break;
            selected[candidate->index] = true;
            ++selected_count;
        }
    }

    for (std::size_t index = 0; index < catalog.size(); ++index) {
        catalog[index].is_curated = selected[index];
    }
}

class JsonWriter {
public:
    JsonWriter() { output_.reserve(4096); }

    void character(char value) {
        ensure(1);
        output_.push_back(value);
    }

    void literal(std::string_view value) {
        ensure(value.size());
        output_.append(value);
    }

    void key(std::string_view value) {
        string(value);
        character(':');
    }

    void boolean(bool value) { literal(value ? "true" : "false"); }

    void uint64(std::uint64_t value) {
        char buffer[32]{};
        const auto converted = std::to_chars(std::begin(buffer), std::end(buffer), value);
        if (converted.ec != std::errc{}) {
            throw std::runtime_error("failed to serialize JSON integer");
        }
        literal({buffer, static_cast<std::size_t>(converted.ptr - buffer)});
    }

    void int64(std::int64_t value) {
        char buffer[32]{};
        const auto converted = std::to_chars(std::begin(buffer), std::end(buffer), value);
        if (converted.ec != std::errc{}) {
            throw std::runtime_error("failed to serialize JSON integer");
        }
        literal({buffer, static_cast<std::size_t>(converted.ptr - buffer)});
    }

    void number(double value) {
        if (!std::isfinite(value) || value == 0.0) {
            literal("0");
            return;
        }
        char buffer[64]{};
        const auto converted = std::to_chars(
            std::begin(buffer), std::end(buffer), value,
            std::chars_format::general, std::numeric_limits<double>::max_digits10);
        if (converted.ec != std::errc{}) {
            throw std::runtime_error("failed to serialize JSON number");
        }
        literal({buffer, static_cast<std::size_t>(converted.ptr - buffer)});
    }

    void string(std::string_view value) {
        character('"');
        for (std::size_t index = 0; index < value.size();) {
            const auto byte = static_cast<unsigned char>(value[index]);
            switch (byte) {
                case '"': literal("\\\""); ++index; continue;
                case '\\': literal("\\\\"); ++index; continue;
                case '\b': literal("\\b"); ++index; continue;
                case '\f': literal("\\f"); ++index; continue;
                case '\n': literal("\\n"); ++index; continue;
                case '\r': literal("\\r"); ++index; continue;
                case '\t': literal("\\t"); ++index; continue;
                default: break;
            }
            if (byte < 0x20u) {
                static constexpr char kHex[] = "0123456789abcdef";
                const char escaped[]{'\\', 'u', '0', '0',
                                     kHex[(byte >> 4u) & 0x0fu],
                                     kHex[byte & 0x0fu]};
                literal({escaped, sizeof(escaped)});
                ++index;
                continue;
            }
            const auto sequence_length = validUtf8Sequence(value, index);
            if (sequence_length == 0u) {
                literal("\\ufffd");
                ++index;
                continue;
            }
            literal(value.substr(index, sequence_length));
            index += sequence_length;
        }
        character('"');
    }

    std::string take() && { return std::move(output_); }

private:
    static bool continuation(unsigned char value) noexcept {
        return value >= 0x80u && value <= 0xbfu;
    }

    static std::size_t validUtf8Sequence(std::string_view value,
                                         std::size_t index) noexcept {
        const auto first = static_cast<unsigned char>(value[index]);
        if (first <= 0x7fu) return 1u;
        const auto remaining = value.size() - index;
        if (first >= 0xc2u && first <= 0xdfu) {
            return remaining >= 2u &&
                           continuation(static_cast<unsigned char>(value[index + 1]))
                       ? 2u
                       : 0u;
        }
        if (first >= 0xe0u && first <= 0xefu) {
            if (remaining < 3u) return 0u;
            const auto second = static_cast<unsigned char>(value[index + 1]);
            const auto third = static_cast<unsigned char>(value[index + 2]);
            const bool second_valid =
                first == 0xe0u ? second >= 0xa0u && second <= 0xbfu
                : first == 0xedu ? second >= 0x80u && second <= 0x9fu
                                 : continuation(second);
            return second_valid && continuation(third) ? 3u : 0u;
        }
        if (first >= 0xf0u && first <= 0xf4u) {
            if (remaining < 4u) return 0u;
            const auto second = static_cast<unsigned char>(value[index + 1]);
            const auto third = static_cast<unsigned char>(value[index + 2]);
            const auto fourth = static_cast<unsigned char>(value[index + 3]);
            const bool second_valid =
                first == 0xf0u ? second >= 0x90u && second <= 0xbfu
                : first == 0xf4u ? second >= 0x80u && second <= 0x8fu
                                 : continuation(second);
            return second_valid && continuation(third) && continuation(fourth)
                       ? 4u
                       : 0u;
        }
        return 0u;
    }

    void ensure(std::size_t bytes) const {
        if (bytes > safety_limits::kEventPayloadBytes - output_.size()) {
            throw std::length_error("parameter metadata JSON exceeds event payload limit");
        }
    }

    std::string output_;
};

void validateIdentity(const ParameterCatalogIdentity& identity) {
    if (identity.node_id.empty() ||
        identity.node_id.size() > safety_limits::kNodeIdBytes) {
        throw std::invalid_argument("parameter metadata identity has invalid node_id");
    }
    if (identity.plugin_generation == 0u) {
        throw std::invalid_argument("parameter metadata identity has zero generation");
    }
    if (identity.catalog_revision == 0u ||
        identity.catalog_revision > kMaximumExactJsonInteger) {
        throw std::invalid_argument("parameter metadata identity has invalid catalog revision");
    }
}

void writeIdentity(JsonWriter& writer, const ParameterCatalogIdentity& identity) {
    validateIdentity(identity);
    writer.key("node_id");
    writer.string(identity.node_id);
    writer.literal(",\"plugin_generation\":\"");
    writer.uint64(identity.plugin_generation);
    writer.literal("\",\"catalog_revision\":");
    writer.uint64(identity.catalog_revision);
}

template <typename Values, typename WriteValue>
void writeArray(JsonWriter& writer, const Values& values, std::size_t limit,
                WriteValue&& write_value) {
    writer.character('[');
    const auto count = std::min<std::size_t>(values.size(), limit);
    for (std::size_t index = 0; index < count; ++index) {
        if (index != 0u) writer.character(',');
        write_value(values[index]);
    }
    writer.character(']');
}

void writeIdArray(JsonWriter& writer, const std::vector<std::uint32_t>& ids) {
    std::unordered_set<std::uint32_t> seen;
    seen.reserve(std::min(ids.size(), safety_limits::kPluginHydrateParamIds));
    writer.character('[');
    std::size_t written = 0;
    for (const auto id : ids) {
        if (!seen.insert(id).second) continue;
        if (written != 0u) writer.character(',');
        writer.uint64(id);
        if (++written >= safety_limits::kPluginHydrateParamIds) break;
    }
    writer.character(']');
}

void writeCatalogValue(JsonWriter& writer, const ParameterCatalogValue& raw) {
    const auto step_count = boundedStepCount(raw.step_count);
    const auto widget = isWidgetType(raw.widget_type)
                            ? std::string_view(raw.widget_type)
                            : std::string_view("Knob");
    const auto taper = isTaper(raw.taper) ? std::string_view(raw.taper)
                                          : std::string_view("Linear");
    writer.character('{');
    writer.key("id"); writer.uint64(raw.id);
    writer.literal(",\"title\":"); writer.string(raw.title);
    writer.literal(",\"shortTitle\":"); writer.string(raw.short_title);
    writer.literal(",\"units\":"); writer.string(raw.units);
    writer.literal(",\"defaultValueNormalized\":");
    writer.number(finiteNormalized(raw.default_value_normalized));
    writer.literal(",\"currentValueNormalized\":");
    writer.number(finiteNormalized(raw.current_value_normalized));
    writer.literal(",\"currentValuePlain\":"); writer.string(raw.current_value_plain);
    writer.literal(",\"plainMinimum\":"); writer.string(raw.plain_minimum);
    writer.literal(",\"plainMaximum\":"); writer.string(raw.plain_maximum);
    writer.literal(",\"stepCount\":"); writer.int64(step_count);
    writer.literal(",\"unitId\":"); writer.uint64(raw.unit_id);
    writer.literal(",\"unitName\":"); writer.string(raw.unit_name);
    writer.literal(",\"flags\":"); writer.uint64(raw.flags);
    writer.literal(",\"widgetType\":"); writer.string(widget);
    writer.literal(",\"taper\":"); writer.string(taper);
    writer.literal(",\"discreteOptions\":");
    const auto option_limit = step_count == raw.step_count
                                  ? safety_limits::kPluginDiscreteOptions
                                  : 0u;
    writeArray(writer, raw.discrete_options, option_limit,
               [&writer](const auto& option) { writer.string(option); });
    writer.literal(",\"isModulated\":"); writer.boolean(raw.is_modulated);
    writer.literal(",\"modDepth\":"); writer.number(finiteModDepth(raw.mod_depth));
    writer.literal(",\"isCurated\":"); writer.boolean(raw.is_curated);
    writer.literal(",\"isHydrated\":"); writer.boolean(raw.is_hydrated);
    writer.character('}');
}

void writePatch(JsonWriter& writer, const ParameterMetadataPatch& patch) {
    const auto widget = isWidgetType(patch.widget_type)
                            ? std::string_view(patch.widget_type)
                            : std::string_view("Knob");
    const auto taper = isTaper(patch.taper) ? std::string_view(patch.taper)
                                            : std::string_view("Linear");
    writer.character('{');
    writer.key("id"); writer.uint64(patch.id);
    writer.literal(",\"widgetType\":"); writer.string(widget);
    writer.literal(",\"taper\":"); writer.string(taper);
    writer.literal(",\"discreteOptions\":");
    writeArray(writer, patch.discrete_options,
               safety_limits::kPluginDiscreteOptions,
               [&writer](const auto& option) { writer.string(option); });
    writer.literal(",\"plainMinimum\":"); writer.string(patch.plain_minimum);
    writer.literal(",\"plainMaximum\":"); writer.string(patch.plain_maximum);
    writer.literal(",\"isHydrated\":"); writer.boolean(patch.is_hydrated);
    if (patch.has_value_seed) {
        writer.literal(",\"valueSeed\":{\"normalized\":");
        writer.number(finiteNormalized(patch.value_seed.normalized));
        writer.literal(",\"plain\":"); writer.string(patch.value_seed.plain);
        writer.character('}');
    }
    writer.character('}');
}

const char* statusName(ParameterLifecycleStatus status) noexcept {
    switch (status) {
        case ParameterLifecycleStatus::Discovering: return "discovering";
        case ParameterLifecycleStatus::Settled: return "settled";
        case ParameterLifecycleStatus::Error: return "error";
        case ParameterLifecycleStatus::Invalidated: return "invalidated";
    }
    return "error";
}

const char* phaseName(ParameterLifecyclePhase phase) noexcept {
    return phase == ParameterLifecyclePhase::Catalog ? "catalog" : "enrichment";
}

ParameterCatalogResult processCatalog(ParameterCatalogTask task) {
    ParameterCatalogResult result;
    result.request_id = task.request_id;
    result.identity = task.identity;
    try {
        curate(task.catalog);
        result.capabilities_json =
            serializeParameterCapabilities(task.identity, task.capabilities);
        result.snapshot_json =
            serializeParameterCatalogSnapshot(task.identity, task.catalog);
        result.catalog = std::move(task.catalog);
    } catch (const std::exception& error) {
        result.error = error.what();
    } catch (...) {
        result.error = "unknown parameter catalog worker failure";
    }
    return result;
}

ParameterMetadataResult processMetadata(ParameterMetadataTask task) {
    ParameterMetadataResult result;
    result.request_id = task.request_id;
    result.identity = task.identity;
    try {
        result.delta_json =
            serializeParameterMetadataDelta(task.identity, task.patches);
        ParameterLifecycleValue lifecycle;
        lifecycle.identity = task.identity;
        lifecycle.request_token = std::move(task.request_token);
        lifecycle.status = ParameterLifecycleStatus::Settled;
        lifecycle.phase = ParameterLifecyclePhase::Enrichment;
        lifecycle.settled_param_ids =
            std::move(task.settlement.settled_param_ids);
        lifecycle.unknown_param_ids =
            std::move(task.settlement.unknown_param_ids);
        lifecycle.failed_param_ids =
            std::move(task.settlement.failed_param_ids);
        lifecycle.error = std::move(task.settlement.error);
        result.settlement_json = serializeParameterLifecycle(lifecycle);
    } catch (const std::exception& error) {
        result.error = error.what();
    } catch (...) {
        result.error = "unknown parameter metadata worker failure";
    }
    return result;
}

}  // namespace

ParameterCatalogValue::ParameterCatalogValue(const ParamDescriptor& descriptor)
    : id(descriptor.id),
      title(utf8(descriptor.title)),
      short_title(utf8(descriptor.shortTitle)),
      units(utf8(descriptor.units)),
      unit_name(utf8(descriptor.unitName)),
      current_value_plain(utf8(descriptor.currentValuePlain)),
      plain_minimum(utf8(descriptor.plainMinimum)),
      plain_maximum(utf8(descriptor.plainMaximum)),
      default_value_normalized(descriptor.defaultValueNormalized),
      current_value_normalized(descriptor.currentValueNormalized),
      mod_depth(descriptor.modDepth),
      step_count(descriptor.stepCount),
      unit_id(descriptor.unitId),
      flags(descriptor.flags),
      widget_type(widgetTypeToString(descriptor.widgetType)),
      taper(taperTypeToString(descriptor.taper)),
      is_modulated(descriptor.isModulated),
      is_curated(descriptor.isCurated),
      is_hydrated(descriptor.isHydrated) {
    discrete_options.reserve(
        static_cast<std::size_t>(descriptor.discreteOptions.size()));
    for (const auto& option : descriptor.discreteOptions) {
        discrete_options.push_back(utf8(option));
    }
}

void ParameterCatalogValue::applyTo(ParamDescriptor& descriptor) const {
    descriptor.id = id;
    descriptor.title = fromUtf8(title);
    descriptor.shortTitle = fromUtf8(short_title);
    descriptor.units = fromUtf8(units);
    descriptor.unitName = fromUtf8(unit_name);
    descriptor.currentValuePlain = fromUtf8(current_value_plain);
    descriptor.plainMinimum = fromUtf8(plain_minimum);
    descriptor.plainMaximum = fromUtf8(plain_maximum);
    descriptor.defaultValueNormalized = default_value_normalized;
    descriptor.currentValueNormalized = current_value_normalized;
    descriptor.modDepth = mod_depth;
    descriptor.stepCount = step_count;
    descriptor.unitId = unit_id;
    descriptor.flags = flags;
    descriptor.widgetType = widgetFromString(widget_type);
    descriptor.taper = taperFromString(taper);
    descriptor.discreteOptions.clear();
    for (const auto& option : discrete_options) {
        descriptor.discreteOptions.add(fromUtf8(option));
    }
    descriptor.isModulated = is_modulated;
    descriptor.isCurated = is_curated;
    descriptor.isHydrated = is_hydrated;
}

ParameterMetadataPatch::ParameterMetadataPatch(
    const ParamDescriptor& descriptor, bool include_value_seed)
    : id(descriptor.id),
      widget_type(widgetTypeToString(descriptor.widgetType)),
      taper(taperTypeToString(descriptor.taper)),
      plain_minimum(utf8(descriptor.plainMinimum)),
      plain_maximum(utf8(descriptor.plainMaximum)),
      is_hydrated(descriptor.isHydrated),
      has_value_seed(include_value_seed),
      value_seed{descriptor.currentValueNormalized,
                 utf8(descriptor.currentValuePlain)} {
    discrete_options.reserve(
        static_cast<std::size_t>(descriptor.discreteOptions.size()));
    for (const auto& option : descriptor.discreteOptions) {
        discrete_options.push_back(utf8(option));
    }
}

std::string serializeParameterCapabilities(
    const ParameterCatalogIdentity& identity,
    const ParameterCapabilityValue& capabilities) {
    JsonWriter writer;
    writer.literal("{\"schema_version\":1,");
    writeIdentity(writer, identity);
    writer.literal(",\"accepts_midi\":"); writer.boolean(capabilities.accepts_midi);
    writer.literal(",\"produces_midi\":"); writer.boolean(capabilities.produces_midi);
    writer.literal(",\"is_midi_effect\":"); writer.boolean(capabilities.is_midi_effect);
    writer.literal(",\"supports_mpe\":"); writer.boolean(capabilities.supports_mpe);
    writer.literal(",\"audio_inputs\":");
    writer.int64(std::clamp<std::int32_t>(capabilities.audio_inputs, 0,
                                         safety_limits::kChannelsPerNode));
    writer.literal(",\"audio_outputs\":");
    writer.int64(std::clamp<std::int32_t>(capabilities.audio_outputs, 0,
                                         safety_limits::kChannelsPerNode));
    writer.character('}');
    return std::move(writer).take();
}

std::string serializeParameterCatalogSnapshot(
    const ParameterCatalogIdentity& identity,
    const std::vector<ParameterCatalogValue>& catalog) {
    JsonWriter writer;
    writer.literal("{\"schema_version\":2,");
    writeIdentity(writer, identity);
    writer.literal(",\"params\":");
    writeArray(writer, catalog, safety_limits::kPluginParameters,
               [&writer](const auto& value) { writeCatalogValue(writer, value); });
    writer.character('}');
    return std::move(writer).take();
}

std::string serializeParameterMetadataDelta(
    const ParameterCatalogIdentity& identity,
    const std::vector<ParameterMetadataPatch>& patches) {
    JsonWriter writer;
    writer.literal("{\"schema_version\":1,");
    writeIdentity(writer, identity);
    writer.literal(",\"patches\":");
    writeArray(writer, patches, safety_limits::kPluginHydrateParamIds,
               [&writer](const auto& patch) { writePatch(writer, patch); });
    writer.character('}');
    return std::move(writer).take();
}

std::string serializeParameterLifecycle(const ParameterLifecycleValue& lifecycle) {
    JsonWriter writer;
    writer.character('{');
    writeIdentity(writer, lifecycle.identity);
    if (!lifecycle.request_token.empty()) {
        writer.literal(",\"request_token\":");
        writer.string(lifecycle.request_token);
    }
    writer.literal(",\"status\":"); writer.string(statusName(lifecycle.status));
    if (lifecycle.status == ParameterLifecycleStatus::Discovering ||
        lifecycle.status == ParameterLifecycleStatus::Settled) {
        writer.literal(",\"phase\":"); writer.string(phaseName(lifecycle.phase));
    } else if (lifecycle.status == ParameterLifecycleStatus::Error) {
        writer.literal(",\"scope\":"); writer.string(phaseName(lifecycle.phase));
    }
    if (lifecycle.status == ParameterLifecycleStatus::Settled) {
        writer.literal(",\"settled_param_ids\":");
        writeIdArray(writer, lifecycle.settled_param_ids);
        writer.literal(",\"unknown_param_ids\":");
        writeIdArray(writer, lifecycle.unknown_param_ids);
        writer.literal(",\"failed_param_ids\":");
        writeIdArray(writer, lifecycle.failed_param_ids);
    } else if (lifecycle.status == ParameterLifecycleStatus::Error &&
               !lifecycle.failed_param_ids.empty()) {
        writer.literal(",\"failed_param_ids\":");
        writeIdArray(writer, lifecycle.failed_param_ids);
    }
    if (!lifecycle.error.empty()) {
        writer.literal(",\"error\":"); writer.string(lifecycle.error);
    }
    writer.character('}');
    return std::move(writer).take();
}

struct ParameterMetadataCancellation::State {
    std::atomic<bool> cancelled{false};
};

ParameterMetadataCancellation::ParameterMetadataCancellation()
    : state_(std::make_shared<State>()) {}

ParameterMetadataCancellation::ParameterMetadataCancellation(
    std::shared_ptr<State> state)
    : state_(std::move(state)) {}

void ParameterMetadataCancellation::cancel() const noexcept {
    if (state_) state_->cancelled.store(true, std::memory_order_release);
}

bool ParameterMetadataCancellation::cancelled() const noexcept {
    return !state_ || state_->cancelled.load(std::memory_order_acquire);
}

struct ParameterMetadataWorker::WorkItem {
    using CatalogWork = std::pair<ParameterCatalogTask, CatalogCompletion>;
    using MetadataWork = std::pair<ParameterMetadataTask, MetadataCompletion>;
    std::variant<CatalogWork, MetadataWork> work;
    std::chrono::steady_clock::time_point enqueued_at{};
    std::size_t queue_depth_at_enqueue{};

    ParameterMetadataCancellation cancellation() const {
        return std::visit([](const auto& value) { return value.first.cancellation; },
                          work);
    }

    std::uint64_t requestId() const noexcept {
        return std::visit([](const auto& value) { return value.first.request_id; },
                          work);
    }

    const char* kind() const noexcept {
        return std::holds_alternative<CatalogWork>(work) ? "catalog" : "metadata";
    }
};

ParameterMetadataWorker::ParameterMetadataWorker(std::size_t queue_capacity)
    : queue_capacity_(queue_capacity == 0u ? safety_limits::kGraphNodes
                                           : queue_capacity),
      thread_([this] { run(); }) {}

ParameterMetadataWorker::~ParameterMetadataWorker() {
    shutdown();
}

bool ParameterMetadataWorker::enqueueCatalog(ParameterCatalogTask task,
                                             CatalogCompletion completion) {
    if (!completion || task.cancellation.cancelled()) return false;
    auto item = std::make_unique<WorkItem>();
    item->work.emplace<WorkItem::CatalogWork>(std::move(task),
                                              std::move(completion));
    return enqueue(std::move(item));
}

bool ParameterMetadataWorker::enqueueMetadata(ParameterMetadataTask task,
                                              MetadataCompletion completion) {
    if (!completion || task.cancellation.cancelled()) return false;
    auto item = std::make_unique<WorkItem>();
    item->work.emplace<WorkItem::MetadataWork>(std::move(task),
                                               std::move(completion));
    return enqueue(std::move(item));
}

bool ParameterMetadataWorker::enqueue(std::unique_ptr<WorkItem> item) {
    std::lock_guard<std::mutex> lock(mutex_);
    if (stopping_ || queue_.size() >= queue_capacity_) return false;
    item->enqueued_at = std::chrono::steady_clock::now();
    item->queue_depth_at_enqueue = queue_.size() + 1u;
    queue_.push_back(std::move(item));
    condition_.notify_one();
    return true;
}

void ParameterMetadataWorker::shutdown() noexcept {
    std::size_t queued_cancelled = 0;
    bool active_cancelled = false;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        if (!stopping_) {
            stopping_ = true;
            if (active_cancellation_) {
                active_cancellation_->cancelled.store(true,
                                                      std::memory_order_release);
                active_cancelled = true;
            }
            queued_cancelled = queue_.size();
            for (const auto& item : queue_) item->cancellation().cancel();
            queue_.clear();
        }
    }
#if PATCHTRAY_METADATA_WORKER_DIAGNOSTICS
    if (queued_cancelled != 0u || active_cancelled) {
        engine_detail::dbg_logf(
            "parameter-metadata-worker shutdown queued_cancelled=%zu "
            "active_cancelled=%d",
            queued_cancelled, active_cancelled ? 1 : 0);
    }
#endif
    condition_.notify_all();
    if (thread_.joinable()) thread_.join();
}

bool ParameterMetadataWorker::accepting() const noexcept {
    std::lock_guard<std::mutex> lock(mutex_);
    return !stopping_;
}

std::size_t ParameterMetadataWorker::pending() const noexcept {
    std::lock_guard<std::mutex> lock(mutex_);
    return queue_.size();
}

void ParameterMetadataWorker::run() noexcept {
    for (;;) {
        std::unique_ptr<WorkItem> item;
        ParameterMetadataCancellation cancellation;
        {
            std::unique_lock<std::mutex> lock(mutex_);
            condition_.wait(lock, [this] { return stopping_ || !queue_.empty(); });
            if (stopping_) return;
            item = std::move(queue_.front());
            queue_.pop_front();
            cancellation = item->cancellation();
            active_cancellation_ = cancellation.state_;
        }

        const auto started_at = std::chrono::steady_clock::now();
        const auto queue_wait = started_at - item->enqueued_at;
#if defined(PATCHTRAY_NATIVE_TESTS)
        if (before_process_for_test_) {
            try { before_process_for_test_(); } catch (...) {}
        }
#endif
        if (!cancellation.cancelled()) {
            std::visit(
                [&cancellation, &item, queue_wait, started_at](auto& work) {
                    using Work = std::decay_t<decltype(work)>;
                    if constexpr (std::is_same_v<Work, WorkItem::CatalogWork>) {
                        auto result = processCatalog(std::move(work.first));
                        const auto execution =
                            std::chrono::steady_clock::now() - started_at;
#if PATCHTRAY_METADATA_WORKER_DIAGNOSTICS
                        logWorkerRun(
                            item->kind(), result.request_id, queue_wait, execution,
                            item->queue_depth_at_enqueue,
                            result.capabilities_json.size(),
                            result.snapshot_json.size(), result.succeeded(),
                            cancellation.cancelled());
#endif
                        if (!cancellation.cancelled()) {
                            try { work.second(std::move(result)); } catch (...) {}
                        }
                    } else {
                        auto result = processMetadata(std::move(work.first));
                        const auto execution =
                            std::chrono::steady_clock::now() - started_at;
#if PATCHTRAY_METADATA_WORKER_DIAGNOSTICS
                        logWorkerRun(
                            item->kind(), result.request_id, queue_wait, execution,
                            item->queue_depth_at_enqueue, result.delta_json.size(),
                            result.settlement_json.size(), result.succeeded(),
                            cancellation.cancelled());
#endif
                        if (!cancellation.cancelled()) {
                            try { work.second(std::move(result)); } catch (...) {}
                        }
                    }
                },
                item->work);
        }
#if PATCHTRAY_METADATA_WORKER_DIAGNOSTICS
        else {
            logWorkerRun(item->kind(), item->requestId(), queue_wait,
                         std::chrono::steady_clock::duration{},
                         item->queue_depth_at_enqueue, 0u, 0u, false, true);
        }
#endif

        std::lock_guard<std::mutex> lock(mutex_);
        active_cancellation_.reset();
    }
}

}  // namespace patchtray
