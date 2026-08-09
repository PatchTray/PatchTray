#include "ParameterDiscovery.h"
#include "JsonUtils.h"
#include "SafetyLimits.h"

#include <algorithm>
#include <cctype>
#include <chrono>
#include <limits>
#include <unordered_map>
#include <unordered_set>
#include <utility>

#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

// Raw VST3 SDK headers (the JUCE headless module adds the VST3_SDK
// pluginterfaces directory to the include path).
#include <pluginterfaces/base/funknown.h>
#include <pluginterfaces/base/smartpointer.h>
#include <pluginterfaces/vst/ivstcomponent.h>
#include <pluginterfaces/vst/ivsteditcontroller.h>
#include <pluginterfaces/vst/ivstunits.h>

namespace patchtray {

namespace {

// Converts a VST3 String128 (UTF-16, 128 char16_t) to a juce::String.
juce::String fromString128(const Steinberg::Vst::String128& s) {
    // Find length (null-terminated within the 128-wide-char buffer).
    std::size_t len = 0;
    while (len < 128 && s[len] != 0) {
        ++len;
    }
    if (len == 0) {
        return {};
    }
    // JUCE's CharPointer_UTF16::CharType is wchar_t on Windows (16-bit, same
    // width as char16_t). Cast through the CharType pointer to satisfy the
    // constructor; the bit pattern is identical for UTF-16 data.
    using CharType = juce::CharPointer_UTF16::CharType;
    return juce::String(juce::CharPointer_UTF16(reinterpret_cast<const CharType*>(s)),
                         static_cast<size_t>(len));
}

using EditControllerPtr = Steinberg::OPtr<Steinberg::Vst::IEditController>;

constexpr std::int32_t kMaximumSafeStepCount =
    static_cast<std::int32_t>(safety_limits::kPluginDiscreteOptions - 1u);

std::int32_t normalizeStepCount(std::int32_t step_count) noexcept {
    // VST3 defines option count as stepCount + 1. Negative values are invalid,
    // and an excessive value is safer as a continuous control than as a
    // partially enumerated dropdown with misleading normalization.
    return step_count >= 0 && step_count <= kMaximumSafeStepCount
               ? step_count
               : 0;
}

std::size_t discreteOptionCount(std::int32_t step_count) noexcept {
    const auto normalized = normalizeStepCount(step_count);
    return normalized > 1 ? static_cast<std::size_t>(normalized) + 1u : 0u;
}

void normalizeDescriptorMetadata(ParamDescriptor& descriptor) {
    const auto normalized = normalizeStepCount(descriptor.stepCount);
    if (normalized != descriptor.stepCount) {
        descriptor.stepCount = normalized;
        descriptor.discreteOptions.clear();
        descriptor.widgetType = widgetTypeFromMetadata(
            descriptor.flags, normalized, descriptor.units);
        descriptor.taper = taperTypeFromMetadata(
            descriptor.units, normalized, descriptor.flags);
    }
    const auto option_limit =
        static_cast<int>(safety_limits::kPluginDiscreteOptions);
    if (descriptor.discreteOptions.size() > option_limit) {
        descriptor.discreteOptions.removeRange(
            option_limit, descriptor.discreteOptions.size() - option_limit);
    }
}

std::vector<std::uint32_t> boundedUniqueParamIds(
    const std::vector<std::uint32_t>& ids, std::size_t limit) {
    std::vector<std::uint32_t> bounded;
    bounded.reserve(std::min(ids.size(), limit));
    std::unordered_set<std::uint32_t> seen;
    seen.reserve(std::min(ids.size(), limit));
    for (const auto id : ids) {
        if (seen.insert(id).second) bounded.push_back(id);
        if (bounded.size() >= limit) break;
    }
    return bounded;
}

// Returns a scoped IEditController reference for a hosted VST3 plugin. VST3's
// queryInterface increments the reference count, so OPtr adopts that exact
// reference and releases it on every return path, including exceptions.
EditControllerPtr getEditController(juce::AudioPluginInstance* plugin) {
    auto* vst3Client = plugin->getVST3Client();
    if (vst3Client == nullptr) {
        return nullptr;
    }
    auto* component = vst3Client->getIComponentPtr();
    if (component == nullptr) {
        return nullptr;
    }
    void* obj = nullptr;
    if (component->queryInterface(Steinberg::Vst::IEditController::iid, &obj) != Steinberg::kResultOk || obj == nullptr) {
        return {};
    }
    return EditControllerPtr(static_cast<Steinberg::Vst::IEditController*>(obj));
}

// Parses a parameter ID string (from HostedAudioProcessorParameter::getParameterID)
// to a uint32. JUCE VST3 IDs are stable string identifiers; for VST3 they are
// typically the numeric ParamID rendered as a string. Returns false on parse
// failure (caller falls back to the parameter index).
bool parseParamId(const juce::String& idStr, std::uint32_t& out) {
    if (idStr.isEmpty()) {
        return false;
    }
    auto trimmed = idStr.trim();
    try {
        const auto v = std::stoul(trimmed.toStdString());
        out = static_cast<std::uint32_t>(v);
        return true;
    } catch (...) {
        return false;
    }
}

// Heuristic: search the title for a unit substring if the units field is empty.
juce::String inferUnitsFromTitle(const juce::String& title) {
    static const std::pair<const char*, const char*> kPatterns[] = {
        {"Hz", "Hz"}, {"hz", "Hz"}, {"kHz", "kHz"}, {"dB", "dB"}, {"ms", "ms"},
        {"%", "%"}, {"sec", "s"}, {"s ", "s"}
    };
    const auto t = title.toLowerCase();
    for (const auto& p : kPatterns) {
        if (t.containsIgnoreCase(juce::String(p.first))) {
            return juce::String(p.second);
        }
    }
    return {};
}

// "Lying discrete" probe: some plugins report stepCount==0 (continuous) but
// actually return a small set of distinct display strings. Probe 100 points
// across the normalized range; if the number of unique strings is small
// (<=20), treat the parameter as discrete with those options.
juce::StringArray probeLyingDiscrete(Steinberg::Vst::IEditController* controller,
                                     Steinberg::Vst::ParamID id,
                                     bool& outIsDiscrete) {
    outIsDiscrete = false;
    if (controller == nullptr) {
        return {};
    }
    std::unordered_set<juce::String> unique;
    juce::StringArray ordered;
    for (int i = 0; i <= 100; ++i) {
        const double v = static_cast<double>(i) / 100.0;
        Steinberg::Vst::String128 buf{};
        if (controller->getParamStringByValue(id, v, buf) != Steinberg::kResultOk) {
            return {};
        }
        const auto s = fromString128(buf);
        if (s.isEmpty()) {
            return {};
        }
        if (unique.insert(s).second) {
            ordered.add(s);
        }
        if (unique.size() > 20) {
            return {};  // genuinely continuous
        }
    }
    outIsDiscrete = true;
    return ordered;
}

// Taper midpoint probe: when units are unknown, compare plain(0.5) to the
// average of plain(0) and plain(1). If they're close, the taper is linear;
// otherwise it's log. Requires the controller.
TaperType probeTaperMidpoint(Steinberg::Vst::IEditController* controller,
                             Steinberg::Vst::ParamID id) {
    if (controller == nullptr) {
        return TaperType::Linear;
    }
    const auto mid = controller->normalizedParamToPlain(id, 0.5);
    const auto lo = controller->normalizedParamToPlain(id, 0.0);
    const auto hi = controller->normalizedParamToPlain(id, 1.0);
    const auto expectedLinear = (lo + hi) * 0.5;
    const double tol = std::max(1e-6, std::abs(expectedLinear) * 1e-3);
    return std::abs(mid - expectedLinear) <= tol ? TaperType::Linear : TaperType::Log;
}

// True when the (lowercased) title names a MIDI/CC helper control that must
// not be curated (e.g. "MIDI Learn", "CC 1", "CC#16", "Mod Wheel", "Sustain
// Pedal"). Bare common names like "Sustain" or "Expression" are real plugin
// parameters and stay curatable; only the multi-word pedal/wheel helpers and
// explicit MIDI/CC controls are excluded.
bool isMidiCcHelperTitle(const juce::String& lowerTitle) {
    if (lowerTitle.contains("midi") || lowerTitle.contains("learn") ||
        lowerTitle.contains("cc#") || lowerTitle.contains("cc ")) {
        return true;
    }
    if (lowerTitle.contains("mod wheel") || lowerTitle.contains("pitch bend") ||
        lowerTitle.contains("sustain pedal") || lowerTitle.contains("expression pedal")) {
        return true;
    }
    // Token scan: "cc1".."cc127" (no space, e.g. "CC1").
    int start = 0;
    while (start <= lowerTitle.length()) {
        int end = start;
        while (end < lowerTitle.length() &&
               (std::isalnum(static_cast<unsigned char>(lowerTitle[end])) != 0)) {
            ++end;
        }
        if (end > start) {
            const auto token = lowerTitle.substring(start, end);
            if (token.startsWith("cc") && token.length() > 2) {
                bool digitsOnly = true;
                for (int i = 2; i < token.length(); ++i) {
                    if (std::isdigit(static_cast<unsigned char>(token[i])) == 0) {
                        digitsOnly = false;
                        break;
                    }
                }
                if (digitsOnly) return true;
            }
        }
        start = end + 1;
    }
    return false;
}

// True when the title marks a parameter that must never be curated: bypass
// switches and MIDI/CC helper controls.
bool isExcludedTitle(const juce::String& title) {
    const auto lower = title.toLowerCase();
    if (lower.contains("bypass")) {
        return true;
    }
    return isMidiCcHelperTitle(lower);
}

// Eligibility for curation: not hidden, not read-only/meter, not bypass, not
// program/preset, and not excluded by title.
bool isCuratable(const ParamDescriptor& descriptor) {
    using namespace vst3_param_flags;
    if ((descriptor.flags & kIsHidden) != 0 ||
        (descriptor.flags & kIsReadOnly) != 0 ||
        (descriptor.flags & kIsBypass) != 0 ||
        (descriptor.flags & kIsProgramChange) != 0) {
        return false;
    }
    switch (descriptor.widgetType) {
        case WidgetType::Meter:
        case WidgetType::Hidden:
        case WidgetType::Bypass:
        case WidgetType::Preset:
            return false;
        default:
            break;
    }
    return !isExcludedTitle(descriptor.title);
}

// Common control names that receive a curation boost.
bool isBoostedName(const juce::String& title) {
    static const char* const kBoostedNames[] = {
        "macro", "gain", "output", "mix", "drive", "cutoff", "frequency",
        "resonance", "threshold", "ratio", "attack", "decay", "sustain",
        "release", "volume", "pan"};
    const auto lower = title.toLowerCase();
    int start = 0;
    while (start <= lower.length()) {
        int end = start;
        while (end < lower.length() &&
               (std::isalnum(static_cast<unsigned char>(lower[end])) != 0)) {
            ++end;
        }
        if (end > start) {
            const auto token = lower.substring(start, end);
            for (const char* name : kBoostedNames) {
                if (token == juce::String(name)) {
                    return true;
                }
            }
        }
        start = end + 1;
    }
    return false;
}

// Deterministic curation score: automatable preferred, boosted names boosted,
// original index as the final tie-break (lower index wins).
struct CurationCandidate {
    int index{};
    int score{};
    std::uint32_t unitId{};
};

bool candidateBetter(const CurationCandidate& left, const CurationCandidate& right) {
    if (left.score != right.score) return left.score > right.score;
    return left.index < right.index;
}

// Stage-1 per-entry core, shared by the synchronous buildCatalog and the
// sliced ParameterDiscoveryJob so both produce bit-identical descriptors.
void buildCatalogEntry(juce::AudioPluginInstance* plugin,
                       Steinberg::Vst::IEditController* controller,
                       int index, ParamDescriptor& out) {
    ParamDescriptor d{};

    // --- JUCE-side data (always available) ---
    auto* params = plugin != nullptr ? &plugin->getParameters() : nullptr;
    auto* param = (params != nullptr && index < params->size()) ? (*params)[index] : nullptr;
    if (param != nullptr) {
        d.currentValueNormalized = static_cast<double>(param->getValue());
        d.defaultValueNormalized = static_cast<double>(param->getDefaultValue());
        d.title = param->getName(1024);
    }

    // --- Raw VST3 metadata (flags / stepCount / titles / units) ---
    if (controller != nullptr) {
        Steinberg::Vst::ParameterInfo info{};
        if (controller->getParameterInfo(index, info) == Steinberg::kResultOk) {
            d.id = static_cast<std::uint32_t>(info.id);
            d.flags = static_cast<std::uint32_t>(info.flags);
            d.stepCount = normalizeStepCount(info.stepCount);
            d.unitId = static_cast<std::uint32_t>(info.unitId);
            d.defaultValueNormalized = static_cast<double>(info.defaultNormalizedValue);
            const auto titleStr = fromString128(info.title);
            if (titleStr.isNotEmpty()) d.title = titleStr;
            d.shortTitle = fromString128(info.shortTitle);
            d.units = fromString128(info.units);
        }
    } else if (param != nullptr) {
        // Fallback: no controller. Use the JUCE parameter index as the id.
        d.id = static_cast<std::uint32_t>(index);
        d.flags = 0;
        if (param->isAutomatable()) {
            d.flags |= vst3_param_flags::kCanAutomate;
        }
        if (param->isDiscrete()) {
            const auto steps = param->getNumSteps();
            d.stepCount = steps > 0 &&
                                  static_cast<std::size_t>(steps) <=
                                      safety_limits::kPluginDiscreteOptions
                              ? steps - 1
                              : 0;
        } else {
            d.stepCount = 0;
        }
        d.unitId = 0;
        // Try to get a stable ID from HostedAudioProcessorParameter.
        if (auto* hosted = dynamic_cast<juce::HostedAudioProcessorParameter*>(param)) {
            std::uint32_t parsed = 0;
            if (parseParamId(hosted->getParameterID(), parsed)) {
                d.id = parsed;
            }
        }
    }

    // --- Heuristics: fill gaps in display metadata ---
    if (d.shortTitle.isEmpty()) {
        d.shortTitle = d.title;
    }
    // Long shortTitle → first word.
    if (d.shortTitle.length() > 16) {
        const auto firstSpace = d.shortTitle.indexOfChar(' ');
        if (firstSpace > 0 && firstSpace < d.shortTitle.length()) {
            d.shortTitle = d.shortTitle.substring(0, firstSpace);
        }
    }
    if (d.units.isEmpty()) {
        d.units = inferUnitsFromTitle(d.title);
    }

    // --- Widget + taper inference (metadata only, never probed here) ---
    d.widgetType = widgetTypeFromMetadata(d.flags, d.stepCount, d.units);
    d.taper = taperTypeFromMetadata(d.units, d.stepCount, d.flags);

    // --- Unit name via IUnitInfo (optional; stubbed for MVP) ---
    // TODO(Phase 7+): resolve unitId → unitName via IUnitInfo::getUnitInfo.
    // For now unitName is left empty; the frontend can fall back to "Main".
    d.unitName = {};

    // NOTE: the basic pass intentionally leaves currentValuePlain empty
    // and performs NO discrete option enumeration, lying-discrete probe,
    // or taper midpoint probe. Those are hydration-only (stage 3).

    out = std::move(d);
}

// Stage-1 core shared by discoverParameterCatalog and discoverParameters so a
// full discovery acquires the IEditController reference exactly once. The
// caller owns the scoped controller reference for the duration of the call.
juce::Array<ParamDescriptor> buildCatalog(juce::AudioPluginInstance* plugin,
                                          Steinberg::Vst::IEditController* controller) {
    juce::Array<ParamDescriptor> result;
    if (plugin == nullptr) {
        return result;
    }

    auto& params = plugin->getParameters();
    const int reported_count =
        controller != nullptr ? controller->getParameterCount() : params.size();
    if (reported_count <= 0) return result;
    // This compatibility helper has no error channel. Production async
    // discovery rejects the same condition with a typed terminal error; keep
    // direct callers bounded by truncating to the first stable indices.
    const int paramCount = std::min(
        reported_count, static_cast<int>(safety_limits::kPluginParameters));

    result.ensureStorageAllocated(paramCount);
    for (int index = 0; index < paramCount; ++index) {
        ParamDescriptor d;
        buildCatalogEntry(plugin, controller, index, d);
        result.add(std::move(d));
    }

    return result;
}

// Stage-3 core shared by hydrateParameterDescriptors and discoverParameters.
// The caller owns the scoped controller reference (may be null in the JUCE
// fallback path). Appends the ParamIDs actually hydrated to `hydrated_out`.
void hydrateWithController(juce::AudioPluginInstance* plugin,
                           Steinberg::Vst::IEditController* controller,
                           juce::Array<ParamDescriptor>& descriptors,
                           const std::vector<std::uint32_t>& param_ids,
                           std::vector<std::uint32_t>& hydrated_out) {
    if (plugin == nullptr || param_ids.empty() || descriptors.isEmpty()) {
        return;
    }

    auto& params = plugin->getParameters();

    // Map ParamID -> descriptor index for fast matching. Duplicate IDs in the
    // request only ever match the first descriptor, like the original lookup.
    std::unordered_map<std::uint32_t, int> idToIndex;
    const int descriptor_count = std::min(
        descriptors.size(), static_cast<int>(safety_limits::kPluginParameters));
    idToIndex.reserve(static_cast<std::size_t>(descriptor_count));
    for (int i = 0; i < descriptor_count; ++i) {
        const auto& descriptor = descriptors.getReference(i);
        if (idToIndex.find(descriptor.id) == idToIndex.end()) {
            idToIndex.emplace(descriptor.id, i);
        }
    }

    const auto id_count = std::min(
        param_ids.size(), safety_limits::kPluginHydrateParamIds +
                              static_cast<std::size_t>(kMaxCuratedParameters));
    hydrated_out.reserve(hydrated_out.size() + id_count);
    for (std::size_t id_position = 0; id_position < id_count; ++id_position) {
        const auto id = param_ids[id_position];
        const auto found = idToIndex.find(id);
        if (found == idToIndex.end()) {
            continue;  // unknown IDs are tolerated
        }
        const int index = found->second;
        auto& descriptor = descriptors.getReference(index);
        normalizeDescriptorMetadata(descriptor);
        if (descriptor.isHydrated) {
            continue;
        }
        descriptor.discreteOptions.clear();

        auto* param = (index < params.size()) ? params[index] : nullptr;
        const auto vst3Id = static_cast<Steinberg::Vst::ParamID>(id);

        // Refresh the current value so the poll baseline stays current and
        // the first poll after hydration never emits a phantom change.
        if (param != nullptr) {
            descriptor.currentValueNormalized = static_cast<double>(param->getValue());
        } else if (controller != nullptr) {
            descriptor.currentValueNormalized =
                static_cast<double>(controller->getParamNormalized(vst3Id));
        }

        // --- Discrete option enumeration (hydration-only) ---
        const auto option_count = discreteOptionCount(descriptor.stepCount);
        if (controller != nullptr && option_count != 0u) {
            const auto steps = static_cast<double>(descriptor.stepCount);
            for (std::size_t option = 0; option < option_count; ++option) {
                const double v = static_cast<double>(option) / steps;
                Steinberg::Vst::String128 buf{};
                if (controller->getParamStringByValue(vst3Id, v, buf) == Steinberg::kResultOk) {
                    descriptor.discreteOptions.add(fromString128(buf));
                } else {
                    descriptor.discreteOptions.add(
                        juce::String(static_cast<juce::int64>(option)));
                }
            }
        } else if (controller != nullptr && descriptor.stepCount == 0 &&
                   descriptor.widgetType == WidgetType::Knob) {
            // "Lying discrete" probe: continuous param that actually has a
            // small fixed set of display strings.
            bool isDiscrete = false;
            auto options = probeLyingDiscrete(controller, vst3Id, isDiscrete);
            if (isDiscrete) {
                descriptor.discreteOptions = options;
                const auto optionCount = options.size();
                if (optionCount >= 2 && optionCount <= 7) {
                    descriptor.widgetType = WidgetType::Segmented;
                } else if (optionCount > 7) {
                    descriptor.widgetType = WidgetType::Dropdown;
                }
                // stepCount stays 0; the UI uses discreteOptions for rendering.
            }
        }

        // --- Taper midpoint probe (only when units unknown and continuous) ---
        if (controller != nullptr && descriptor.stepCount == 0 &&
            descriptor.taper == TaperType::Linear) {
            const auto u = descriptor.units.toLowerCase();
            const bool unitsKnown = u.contains("hz") || u.contains("khz") || u.contains("ms") ||
                                     u.contains("db") || u.contains("%") || u == "s";
            if (!unitsKnown) {
                descriptor.taper = probeTaperMidpoint(controller, vst3Id);
            }
        }

        // --- Current plain text (hydration-only) ---
        if (controller != nullptr) {
            const auto plain = controller->normalizedParamToPlain(
                vst3Id, descriptor.currentValueNormalized);
            descriptor.currentValuePlain = juce::String(plain);
        } else if (param != nullptr) {
            descriptor.currentValuePlain = param->getText(
                static_cast<float>(descriptor.currentValueNormalized), 1024);
        }

        descriptor.isHydrated = true;
        hydrated_out.push_back(id);
    }
}

}  // namespace

namespace {

// Slice budget for one cooperative message-loop turn: stops after
// kDiscoverySliceOpsCap operations and/or kDiscoverySliceBudgetMs of wall time,
// checked BETWEEN operations so a single slow plugin call can never extend a
// turn by more than itself.
class SliceBudget {
public:
    explicit SliceBudget(int cap = kDiscoverySliceOpsCap)
        : start_(std::chrono::steady_clock::now()), cap_(cap) {}
    void countOps(int n = 1) { ops_ += n; }
    bool exhausted() const {
        return ops_ >= cap_ ||
               std::chrono::steady_clock::now() - start_ >=
                   std::chrono::milliseconds(kDiscoverySliceBudgetMs);
    }

private:
    std::chrono::steady_clock::time_point start_;
    int ops_{};
    int cap_{};
};

}  // namespace

// ---------------------------------------------------------------------------
// ParameterDiscoveryJob — cooperative, message-loop-sliced discovery.
//
// All mutable state below is message-thread-only except pending_ids_ (guarded
// by ids_mutex_ against the engine's control thread appending late hydrate
// IDs) and cancelled_ (atomic). The engine's plugin mutex is never held while
// plugin/controller APIs are called: the engine-side callbacks guard identity
// checks and the commit, and this class never touches the engine directly.
// ---------------------------------------------------------------------------
ParameterDiscoveryJob::ParameterDiscoveryJob(
    std::string node_id, PluginHandle plugin, juce::AudioPluginInstance* instance,
    Mode mode, std::vector<std::uint32_t> initial_hydrate_ids,
    juce::Array<ParamDescriptor> cached_descriptors, Callbacks callbacks)
    : node_id_(std::move(node_id)),
      plugin_(std::move(plugin)),
      instance_(instance),
      mode_(mode),
      callbacks_(std::move(callbacks)),
      descriptors_(std::move(cached_descriptors)) {
    if (descriptors_.size() >
        static_cast<int>(safety_limits::kPluginParameters)) {
        descriptors_.removeRange(
            static_cast<int>(safety_limits::kPluginParameters),
            descriptors_.size() -
                static_cast<int>(safety_limits::kPluginParameters));
    }
    for (auto& descriptor : descriptors_) {
        normalizeDescriptorMetadata(descriptor);
    }
    if (mode_ == Mode::HydrateCached) {
        phase_ = Phase::Hydrate;
    }
    appendHydrateIds(std::move(initial_hydrate_ids));
}

ParameterDiscoveryJob::~ParameterDiscoveryJob() = default;

bool ParameterDiscoveryJob::appendHydrateIds(std::vector<std::uint32_t> ids) {
    std::lock_guard<std::mutex> lock(ids_mutex_);
    if (finished_.load(std::memory_order_acquire)) return false;
    for (const auto id : ids) {
        if (admitted_manual_ids_.find(id) != admitted_manual_ids_.end()) {
            continue;
        }
        if (admitted_manual_ids_.size() >=
            safety_limits::kPluginHydrateParamIds) {
            break;
        }
        if (admitted_manual_ids_.insert(id).second) {
            pending_ids_.push_back(id);
        }
    }
    return true;
}

void ParameterDiscoveryJob::cancel() noexcept {
    cancelled_.store(true, std::memory_order_release);
}

bool ParameterDiscoveryJob::cancelled() const noexcept {
    return cancelled_.load(std::memory_order_acquire);
}

bool ParameterDiscoveryJob::finished() const noexcept {
    return finished_.load(std::memory_order_acquire);
}

const PluginHandle& ParameterDiscoveryJob::plugin_handle() const noexcept {
    return plugin_;
}

void ParameterDiscoveryJob::start() {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        finish_error("message manager unavailable for parameter discovery");
        return;
    }
    if (mm->isThisTheMessageThread()) {
        run_slice();
    } else {
        post_next_slice();
    }
}

void ParameterDiscoveryJob::post_next_slice() {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        finish_error("message manager unavailable for parameter discovery");
        return;
    }
    auto self = shared_from_this();
    if (!mm->callAsync([self]() mutable { self->run_slice(); })) {
        finish_error("failed to post a parameter discovery slice to the message thread");
    }
}

void ParameterDiscoveryJob::post_delivery_retry() {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr) {
        finish_error("message manager unavailable while retrying parameter result delivery");
        return;
    }
    auto self = shared_from_this();
    juce::Timer::callAfterDelay(
        kDiscoveryDeliveryRetryDelayMs,
        [self]() mutable { self->run_slice(); });
}

void ParameterDiscoveryJob::run_slice() noexcept {
    try {
        if (finished_) return;
        if (cancelled_.load(std::memory_order_acquire)) {
            abort();
            return;
        }
        if (plugin_ == nullptr || instance_ == nullptr) {
            abort(true);
            return;
        }
        // Exact node_id + PluginHandle identity check on every turn: a
        // replaced/deleted/reloaded plugin suppresses this job on the next
        // pumped slice, and the engine's shutdown sets alive=false so this
        // callback returns false before touching engine members.
        if (callbacks_.is_current && !callbacks_.is_current()) {
            abort(true);
            return;
        }
        // Acquire the scoped IEditController reference on the message thread
        // (VST3 UI-thread contract), exactly once per job.
        if (controller_ == nullptr) {
            controller_ = getEditController(instance_);
        }
        switch (phase_) {
            case Phase::Catalog:
                run_catalog_slice();
                break;
            case Phase::Curate:
                run_curate_slice();
                break;
            case Phase::Hydrate:
                run_hydration_slice();
                break;
            case Phase::Done:
                if (drain_pending_ids()) phase_ = Phase::Hydrate;
                break;
        }
        if (finished_.load(std::memory_order_acquire)) return;
        if (phase_ == Phase::Done) {
            finish_commit();
            return;
        }
        post_next_slice();
    } catch (const std::exception& e) {
        finish_error(std::string("parameter discovery job exception: ") + e.what());
    } catch (...) {
        finish_error("parameter discovery job exception: unknown");
    }
}

void ParameterDiscoveryJob::run_catalog_slice() {
    auto* plugin = instance_;
    auto* controller = controller_.get();
    if (catalog_count_ < 0) {
        catalog_count_ = controller != nullptr
                             ? controller->getParameterCount()
                             : plugin->getParameters().size();
        if (catalog_count_ < 0) {
            finish_error("plugin reported a negative parameter count");
            return;
        }
        if (static_cast<std::size_t>(catalog_count_) >
            safety_limits::kPluginParameters) {
            finish_error("plugin parameter count exceeds safety limit of " +
                         std::to_string(safety_limits::kPluginParameters));
            return;
        }
    }
    // One catalog entry costs ~4 plugin/controller calls (getParameterInfo +
    // getValue/getDefaultValue/getName); account for all of them so the op
    // cap stays a cap on API calls, not entries.
    SliceBudget budget;
    while (catalog_index_ < catalog_count_ && !budget.exhausted()) {
        ParamDescriptor d;
        buildCatalogEntry(plugin, controller, catalog_index_, d);
        descriptors_.add(std::move(d));
        ++catalog_index_;
        budget.countOps(4);
    }
    if (catalog_index_ >= catalog_count_) {
        phase_ = Phase::Curate;
    }
}

void ParameterDiscoveryJob::run_curate_slice() {
    curateParameterDescriptors(descriptors_);
    ensure_id_map();
    // Manual hydrate IDs (arrival order) first, then curated IDs in exact
    // descriptor order — the same union the synchronous discoverParameters
    // hydrates, so the hydrated set and order never change.
    drain_pending_ids();
    for (int i = 0; i < descriptors_.size(); ++i) {
        const auto& descriptor = descriptors_.getReference(i);
        if (descriptor.isCurated && !descriptor.isHydrated &&
            queued_ids_.find(descriptor.id) == queued_ids_.end()) {
            hydration_queue_.push_back(descriptor.id);
            queued_ids_.insert(descriptor.id);
        }
    }
    phase_ = hydration_queue_.empty() ? Phase::Done : Phase::Hydrate;
}

void ParameterDiscoveryJob::run_hydration_slice() {
    ensure_id_map();
    auto* plugin = instance_;
    auto* controller = controller_.get();
    auto& parameters = plugin->getParameters();

    int ops = 0;
    const auto slice_start = std::chrono::steady_clock::now();
    const auto over_budget = [&]() {
        return ops >= kDiscoverySliceOpsCap ||
               std::chrono::steady_clock::now() - slice_start >=
                   std::chrono::milliseconds(kDiscoverySliceBudgetMs);
    };

    while (!over_budget()) {
        if (!have_current_) {
            while (hydration_cursor_ < hydration_queue_.size()) {
                const auto id = hydration_queue_[hydration_cursor_++];
                const auto found = id_to_index_.find(id);
                if (found == id_to_index_.end()) continue;  // unknown IDs tolerated
                auto& descriptor = descriptors_.getReference(found->second);
                normalizeDescriptorMetadata(descriptor);
                if (descriptor.isHydrated) continue;  // already hydrated
                descriptor.discreteOptions.clear();
                // Refresh the current value first so the poll baseline stays
                // current and the first poll after hydration never emits a
                // phantom change.
                auto* param = (found->second < parameters.size())
                                  ? parameters[found->second]
                                  : nullptr;
                if (param != nullptr) {
                    descriptor.currentValueNormalized =
                        static_cast<double>(param->getValue());
                } else if (controller != nullptr) {
                    descriptor.currentValueNormalized =
                        static_cast<double>(controller->getParamNormalized(id));
                }
                ++ops;
                current_ = HydrationCursor{};
                current_.id = id;
                current_.descriptor_index = found->second;
                if (controller != nullptr &&
                    discreteOptionCount(descriptor.stepCount) != 0u) {
                    current_.step = Step::Options;
                } else if (controller != nullptr && descriptor.stepCount == 0 &&
                           descriptor.widgetType == WidgetType::Knob) {
                    current_.step = Step::Probe;
                } else {
                    current_.step = Step::Taper;
                }
                have_current_ = true;
                break;
            }
            if (!have_current_) {
                phase_ = Phase::Done;
                return;
            }
        }
        if (!advance_current(plugin, controller, parameters, ops, over_budget)) {
            break;  // budget exhausted mid-parameter: resume on the next slice
        }
        if (current_.step == Step::Done) {
            auto& descriptor = descriptors_.getReference(current_.descriptor_index);
            descriptor.isHydrated = true;
            hydrated_ids_.push_back(current_.id);
            current_ = HydrationCursor{};
            have_current_ = false;
            continue;
        }
        break;
    }
}

bool ParameterDiscoveryJob::advance_current(
    juce::AudioPluginInstance* plugin,
    Steinberg::Vst::IEditController* controller,
    const juce::Array<juce::AudioProcessorParameter*>& parameters,
    int& ops, const std::function<bool()>& over_budget) {
    auto& descriptor = descriptors_.getReference(current_.descriptor_index);
    auto* param = (current_.descriptor_index < parameters.size())
                      ? parameters[current_.descriptor_index]
                      : nullptr;
    const auto vst3Id = static_cast<Steinberg::Vst::ParamID>(current_.id);
    switch (current_.step) {
        case Step::Options: {
            // Discrete option enumeration, resumable across slices.
            const auto option_count = discreteOptionCount(descriptor.stepCount);
            const auto steps = static_cast<double>(descriptor.stepCount);
            while (static_cast<std::size_t>(current_.sub_index) <
                   option_count) {
                if (over_budget()) return false;
                const double v = static_cast<double>(current_.sub_index) /
                                 steps;
                Steinberg::Vst::String128 buf{};
                if (controller->getParamStringByValue(vst3Id, v, buf) ==
                    Steinberg::kResultOk) {
                    descriptor.discreteOptions.add(fromString128(buf));
                } else {
                    descriptor.discreteOptions.add(juce::String(current_.sub_index));
                }
                ++current_.sub_index;
                ++ops;
            }
            current_.step = Step::Taper;
            current_.sub_index = 0;
            return true;
        }
        case Step::Probe: {
            // 101-point lying-discrete probe, resumable across slices; the
            // early exits (failure, empty string, >20 unique strings) match
            // probeLyingDiscrete exactly.
            while (current_.sub_index <= 100) {
                if (over_budget()) return false;
                const double v = static_cast<double>(current_.sub_index) / 100.0;
                Steinberg::Vst::String128 buf{};
                if (controller->getParamStringByValue(vst3Id, v, buf) !=
                    Steinberg::kResultOk) {
                    current_.probe_aborted = true;
                    break;
                }
                const auto s = fromString128(buf);
                if (s.isEmpty()) {
                    current_.probe_aborted = true;
                    break;
                }
                if (current_.probe_unique.insert(s).second) {
                    current_.probe_options.add(s);
                }
                if (current_.probe_unique.size() > 20) {
                    current_.probe_aborted = true;
                    break;
                }
                ++current_.sub_index;
                ++ops;
            }
            if (!current_.probe_aborted && current_.sub_index > 100) {
                // Complete 101-point pass with <=20 unique strings: the
                // parameter is genuinely discrete. stepCount stays 0; the UI
                // uses discreteOptions for rendering.
                descriptor.discreteOptions = current_.probe_options;
                const auto optionCount = descriptor.discreteOptions.size();
                if (optionCount >= 2 && optionCount <= 7) {
                    descriptor.widgetType = WidgetType::Segmented;
                } else if (optionCount > 7) {
                    descriptor.widgetType = WidgetType::Dropdown;
                }
            }
            current_.step = Step::Taper;
            current_.sub_index = 0;
            return true;
        }
        case Step::Taper: {
            if (controller != nullptr && descriptor.stepCount == 0 &&
                descriptor.taper == TaperType::Linear) {
                const auto u = descriptor.units.toLowerCase();
                const bool unitsKnown = u.contains("hz") || u.contains("khz") ||
                                        u.contains("ms") || u.contains("db") ||
                                        u.contains("%") || u == "s";
                if (!unitsKnown) {
                    descriptor.taper = probeTaperMidpoint(controller, vst3Id);
                    ops += 3;
                }
            }
            current_.step = Step::Text;
            return true;
        }
        case Step::Text: {
            if (controller != nullptr) {
                const auto plain = controller->normalizedParamToPlain(
                    vst3Id, descriptor.currentValueNormalized);
                descriptor.currentValuePlain = juce::String(plain);
            } else if (param != nullptr) {
                descriptor.currentValuePlain = param->getText(
                    static_cast<float>(descriptor.currentValueNormalized), 1024);
            }
            current_.step = Step::Done;
            return true;
        }
        case Step::Done:
            return true;
    }
    return true;
}

void ParameterDiscoveryJob::ensure_id_map() {
    if (id_map_ready_) return;
    id_to_index_.clear();
    id_to_index_.reserve(static_cast<std::size_t>(descriptors_.size()));
    for (int i = 0; i < descriptors_.size(); ++i) {
        const auto& descriptor = descriptors_.getReference(i);
        // Duplicate IDs in the request only ever match the first descriptor,
        // exactly like the synchronous hydrateWithController lookup.
        if (id_to_index_.find(descriptor.id) == id_to_index_.end()) {
            id_to_index_.emplace(descriptor.id, i);
        }
    }
    id_map_ready_ = true;
}

bool ParameterDiscoveryJob::drain_pending_ids() {
    std::vector<std::uint32_t> incoming;
    {
        std::lock_guard<std::mutex> lock(ids_mutex_);
        if (pending_ids_.empty()) return false;
        incoming.swap(pending_ids_);
    }
    return add_to_queue(incoming);
}

bool ParameterDiscoveryJob::add_to_queue(const std::vector<std::uint32_t>& ids) {
    ensure_id_map();
    bool added = false;
    for (const auto id : ids) {
        if (queued_ids_.find(id) != queued_ids_.end()) continue;
        const auto found = id_to_index_.find(id);
        if (found == id_to_index_.end()) continue;  // unknown IDs tolerated
        auto& descriptor = descriptors_.getReference(found->second);
        if (descriptor.isHydrated) continue;
        hydration_queue_.push_back(id);
        queued_ids_.insert(id);
        added = true;
    }
    return added;
}

bool ParameterDiscoveryJob::deferCommitForPendingIds() {
    std::vector<std::uint32_t> incoming;
    {
        std::lock_guard<std::mutex> lock(ids_mutex_);
        if (pending_ids_.empty()) return false;
        incoming.swap(pending_ids_);
    }
    const bool added = add_to_queue(incoming);
    if (added) phase_ = Phase::Hydrate;
    return added;
}

void ParameterDiscoveryJob::finish_commit() {
    if (finished_) return;
    CommitResult result;
    if (callbacks_.commit) {
        try {
            result = callbacks_.commit(this, descriptors_, hydrated_ids_,
                                       mode_ == Mode::Catalog);
        } catch (const std::exception& e) {
            // A throwing terminal commit must surface as the job's typed
            // error (and still clean up) rather than silently finishing with
            // neither params nor error.
            finish_error(std::string("parameter discovery commit exception: ") +
                         e.what());
            return;
        } catch (...) {
            finish_error("parameter discovery commit exception: unknown");
            return;
        }
    }
    switch (result.outcome) {
        case CommitOutcome::DeferredWork:
            // The commit callback moved late ids into the hydration queue
            // inside its plugin-mutex critical section, atomically with the
            // registry erase. Resume hydration so the request is not lost.
            delivery_retry_count_ = 0;
            post_next_slice();
            return;
        case CommitOutcome::RetryDelivery:
            if (++delivery_retry_count_ <= kDiscoveryDeliveryRetryLimit) {
                post_delivery_retry();
                return;
            }
            finish_error(
                "parameter result delivery remained blocked by event queue pressure");
            return;
        case CommitOutcome::Invalidated:
            // Identity can change after the slice's initial is_current check
            // but before the atomic engine commit/final emission.
            abort(true);
            return;
        case CommitOutcome::Failed:
            finish_error(result.error.empty()
                             ? "parameter result delivery failed"
                             : result.error);
            return;
        case CommitOutcome::Committed:
            break;
    }
    if (!mark_finished()) return;
    // Release the IEditController reference before any terminal callback
    // (on_error in finish_error releases first; here the release precedes
    // on_finished).
    release_controller();
    try {
        if (callbacks_.on_finished) callbacks_.on_finished(this);
    } catch (...) {
    }
}

void ParameterDiscoveryJob::finish_error(const std::string& error) {
    if (finished_) return;
    if (!mark_finished()) return;
    release_controller();
    try {
        if (callbacks_.on_error) callbacks_.on_error(this, error);
    } catch (...) {
    }
    try {
        if (callbacks_.on_finished) callbacks_.on_finished(this);
    } catch (...) {
    }
}

void ParameterDiscoveryJob::abort(bool notify_invalidated) {
    if (finished_) return;
    if (!mark_finished()) return;
    release_controller();
    if (notify_invalidated) {
        try {
            if (callbacks_.on_invalidated) callbacks_.on_invalidated();
        } catch (...) {
        }
    }
    try {
        if (callbacks_.on_finished) callbacks_.on_finished(this);
    } catch (...) {
    }
}

bool ParameterDiscoveryJob::mark_finished() noexcept {
    std::lock_guard<std::mutex> lock(ids_mutex_);
    if (finished_.load(std::memory_order_relaxed)) return false;
    finished_.store(true, std::memory_order_release);
    return true;
}

void ParameterDiscoveryJob::release_controller() noexcept {
    try {
        controller_ = nullptr;
    } catch (...) {
    }
}

WidgetType widgetTypeFromMetadata(std::uint32_t flags,
                                 std::int32_t stepCount,
                                 const juce::String& units) {
    using namespace vst3_param_flags;
    // Spec §3 priority order.
    if ((flags & kIsBypass) != 0)        return WidgetType::Bypass;
    if ((flags & kIsProgramChange) != 0) return WidgetType::Preset;
    if ((flags & kIsHidden) != 0)        return WidgetType::Hidden;
    if ((flags & kIsReadOnly) != 0)      return WidgetType::Meter;
    if (stepCount == 1)                  return WidgetType::Toggle;
    if (stepCount > 1) {
        // Discrete: segmented for small option counts, dropdown for large.
        // Avoid stepCount + 1 here: callers may pass hostile INT_MAX metadata
        // directly even though discovery normalizes it before storage.
        if (stepCount <= 6) return WidgetType::Segmented;
        return WidgetType::Dropdown;
    }
    if ((flags & kIsWrapAround) != 0)    return WidgetType::Knob;  // bipolar knob
    // stepCount == 0 (continuous): taper inferred from units, but widget is Knob.
    (void)units;  // units inform taper, not widget type for continuous params
    return WidgetType::Knob;
}

TaperType taperTypeFromMetadata(const juce::String& units,
                               std::int32_t stepCount,
                               std::uint32_t flags) {
    using namespace vst3_param_flags;
    if ((flags & kIsWrapAround) != 0) return TaperType::Bipolar;
    if (stepCount > 0)               return TaperType::Linear;  // discrete is linear
    const auto u = units.toLowerCase();
    if (u.contains("hz") || u.contains("khz") || u.contains("ms") || u.contains(" s") || u == "s" || u.contains("db")) {
        return TaperType::Log;
    }
    if (u.contains("%")) {
        return TaperType::Linear;
    }
    return TaperType::Linear;  // midpoint probe applied in hydration if controller available
}

const char* widgetTypeToString(WidgetType w) {
    switch (w) {
        case WidgetType::Knob:      return "Knob";
        case WidgetType::Toggle:    return "Toggle";
        case WidgetType::Segmented: return "Segmented";
        case WidgetType::Dropdown:  return "Dropdown";
        case WidgetType::Meter:     return "Meter";
        case WidgetType::Hidden:    return "Hidden";
        case WidgetType::Bypass:    return "Bypass";
        case WidgetType::Preset:    return "Preset";
    }
    return "Knob";
}

const char* taperTypeToString(TaperType t) {
    switch (t) {
        case TaperType::Linear:  return "Linear";
        case TaperType::Log:     return "Log";
        case TaperType::Bipolar: return "Bipolar";
    }
    return "Linear";
}

juce::Array<ParamDescriptor> discoverParameterCatalog(juce::AudioPluginInstance* plugin) {
    if (plugin == nullptr) {
        return {};
    }
    auto controller = getEditController(plugin);
    return buildCatalog(plugin, controller.get());
}

void curateParameterDescriptors(juce::Array<ParamDescriptor>& descriptors) {
    // Score every eligible descriptor; the array order is never changed.
    std::vector<CurationCandidate> eligible;
    eligible.reserve(static_cast<std::size_t>(descriptors.size()));
    std::unordered_map<std::uint32_t, int> unitOrder;
    for (int i = 0; i < descriptors.size(); ++i) {
        const auto& descriptor = descriptors.getReference(i);
        if (!isCuratable(descriptor)) {
            continue;
        }
        int score = 0;
        if ((descriptor.flags & vst3_param_flags::kCanAutomate) != 0 ||
            (descriptor.flags & vst3_param_flags::kIsReadOnly) == 0) {
            score += 10;  // prefer automatable
        }
        if (isBoostedName(descriptor.title)) {
            score += 1000;  // common control names win ties against plain names
        }
        if (unitOrder.find(descriptor.unitId) == unitOrder.end()) {
            unitOrder.emplace(descriptor.unitId, static_cast<int>(unitOrder.size()));
        }
        eligible.push_back(CurationCandidate{i, score, descriptor.unitId});
    }

    // Pass 1 — unit diversity: select the single best eligible item of each
    // distinct unitId first (deterministic: score, then original index).
    std::vector<bool> selected(descriptors.size(), false);
    std::vector<CurationCandidate> picks;
    picks.reserve(static_cast<std::size_t>(kMaxCuratedParameters));
    {
        std::unordered_map<std::uint32_t, const CurationCandidate*> bestPerUnit;
        for (const auto& candidate : eligible) {
            const auto found = bestPerUnit.find(candidate.unitId);
            if (found == bestPerUnit.end() || candidateBetter(candidate, *found->second)) {
                bestPerUnit[candidate.unitId] = &candidate;
            }
        }
        // Deterministic iteration: order by first appearance of each unitId.
        std::vector<const CurationCandidate*> byUnitOrder(unitOrder.size(), nullptr);
        for (const auto& [unitId, order] : unitOrder) {
            (void)unitId;
            byUnitOrder[static_cast<std::size_t>(order)] = bestPerUnit.at(unitId);
        }
        for (auto* candidate : byUnitOrder) {
            if (picks.size() >= static_cast<std::size_t>(kMaxCuratedParameters)) break;
            selected[static_cast<std::size_t>(candidate->index)] = true;
            picks.push_back(*candidate);
        }
    }

    // Pass 2 — fill the remaining slots by score (deterministic tie-break by
    // original index).
    if (picks.size() < static_cast<std::size_t>(kMaxCuratedParameters)) {
        std::vector<const CurationCandidate*> remaining;
        remaining.reserve(eligible.size());
        for (const auto& candidate : eligible) {
            if (!selected[static_cast<std::size_t>(candidate.index)]) {
                remaining.push_back(&candidate);
            }
        }
        std::sort(remaining.begin(), remaining.end(),
                  [](const CurationCandidate* left, const CurationCandidate* right) {
                      return candidateBetter(*left, *right);
                  });
        for (const auto* candidate : remaining) {
            if (picks.size() >= static_cast<std::size_t>(kMaxCuratedParameters)) break;
            selected[static_cast<std::size_t>(candidate->index)] = true;
            picks.push_back(*candidate);
        }
    }

    // Mark the selected descriptors; the array itself is untouched otherwise.
    for (int i = 0; i < descriptors.size(); ++i) {
        if (selected[static_cast<std::size_t>(i)]) {
            descriptors.getReference(i).isCurated = true;
        }
    }
}

std::vector<std::uint32_t> hydrateParameterDescriptors(
    juce::AudioPluginInstance* plugin, juce::Array<ParamDescriptor>& descriptors,
    const std::vector<std::uint32_t>& param_ids) {
    std::vector<std::uint32_t> hydrated;
    if (plugin == nullptr || param_ids.empty() || descriptors.isEmpty()) {
        return hydrated;
    }
    auto controller = getEditController(plugin);
    const auto bounded_ids = boundedUniqueParamIds(
        param_ids, safety_limits::kPluginHydrateParamIds);
    hydrateWithController(
        plugin, controller.get(), descriptors, bounded_ids, hydrated);
    return hydrated;
}

juce::Array<ParamDescriptor> discoverParameters(
    juce::AudioPluginInstance* plugin,
    const std::vector<std::uint32_t>& hydrate_ids) {
    if (plugin == nullptr) {
        return {};
    }
    // Acquire the IEditController reference exactly once for the whole
    // discovery so queryInterface/release stay balanced per public call.
    auto controller = getEditController(plugin);
    auto result = buildCatalog(plugin, controller.get());
    curateParameterDescriptors(result);

    // Hydrate the union of curated IDs and the manually requested IDs.
    std::vector<std::uint32_t> toHydrate = boundedUniqueParamIds(
        hydrate_ids, safety_limits::kPluginHydrateParamIds);
    std::unordered_set<std::uint32_t> queued(
        toHydrate.begin(), toHydrate.end());
    for (const auto& descriptor : result) {
        if (descriptor.isCurated && queued.insert(descriptor.id).second) {
            toHydrate.push_back(descriptor.id);
        }
    }
    std::vector<std::uint32_t> hydrated;
    hydrateWithController(plugin, controller.get(), result, toHydrate, hydrated);
    return result;
}

std::vector<std::uint32_t> parseHydrateParamIds(const juce::var& value) {
    std::vector<std::uint32_t> ids;
    if (!value.isArray()) {
        return ids;
    }
    auto* array = value.getArray();
    if (array == nullptr) {
        return ids;
    }
    std::unordered_set<std::uint32_t> seen;
    for (const auto& item : *array) {
        if (!(item.isInt() || item.isInt64())) {
            continue;  // malformed entry: ignore safely
        }
        const auto number = static_cast<juce::int64>(item);
        if (number < 0 || number > static_cast<juce::int64>(std::numeric_limits<std::uint32_t>::max())) {
            continue;  // out of range: ignore safely
        }
        const auto id = static_cast<std::uint32_t>(number);
        if (seen.insert(id).second) {
            ids.push_back(id);
            if (ids.size() >= safety_limits::kPluginHydrateParamIds) break;
        }
    }
    return ids;
}

juce::String serializeParamDescriptors(const juce::String& nodeId,
                                       const juce::Array<ParamDescriptor>& descriptors) {
    juce::var root(new juce::DynamicObject());
    auto* root_object = root.getDynamicObject();
    root_object->setProperty("node_id", nodeId);

    juce::Array<juce::var> serialized_descriptors;
    const int descriptor_count = std::min(
        descriptors.size(), static_cast<int>(safety_limits::kPluginParameters));
    serialized_descriptors.ensureStorageAllocated(descriptor_count);

    for (int i = 0; i < descriptor_count; ++i) {
        const auto& d = descriptors[i];
        juce::var serialized(new juce::DynamicObject());
        auto* object = serialized.getDynamicObject();
        object->setProperty("id", static_cast<juce::int64>(d.id));
        object->setProperty("title", d.title);
        object->setProperty("shortTitle", d.shortTitle);
        object->setProperty("units", d.units);
        object->setProperty("defaultValueNormalized", d.defaultValueNormalized);
        object->setProperty("currentValueNormalized", d.currentValueNormalized);
        object->setProperty("stepCount", d.stepCount);
        object->setProperty("unitId", static_cast<juce::int64>(d.unitId));
        object->setProperty("unitName", d.unitName);
        object->setProperty("flags", static_cast<juce::int64>(d.flags));
        object->setProperty("widgetType", widgetTypeToString(d.widgetType));
        object->setProperty("taper", taperTypeToString(d.taper));

        juce::Array<juce::var> discrete_options;
        const int option_count = std::min(
            d.discreteOptions.size(),
            static_cast<int>(safety_limits::kPluginDiscreteOptions));
        discrete_options.ensureStorageAllocated(option_count);
        for (int j = 0; j < option_count; ++j) {
            discrete_options.add(d.discreteOptions[j]);
        }
        object->setProperty("discreteOptions", juce::var(std::move(discrete_options)));
        object->setProperty("currentValuePlain", d.currentValuePlain);
        object->setProperty("isModulated", d.isModulated);
        object->setProperty("modDepth", d.modDepth);
        object->setProperty("isCurated", d.isCurated);
        object->setProperty("isHydrated", d.isHydrated);

        serialized_descriptors.add(std::move(serialized));
    }

    root_object->setProperty("params", juce::var(std::move(serialized_descriptors)));
    return juce::String(json_to_string(root));
}

}  // namespace patchtray
