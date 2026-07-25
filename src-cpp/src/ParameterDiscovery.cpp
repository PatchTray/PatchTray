#include "ParameterDiscovery.h"
#include "JsonUtils.h"

#include <algorithm>
#include <unordered_set>

#include <juce_core/juce_core.h>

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

}  // namespace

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
        // stepCount is the number of steps (max-min); option count is stepCount+1.
        const auto optionCount = static_cast<int>(stepCount) + 1;
        if (optionCount >= 2 && optionCount <= 7) return WidgetType::Segmented;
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
    return TaperType::Linear;  // midpoint probe applied in discovery if controller available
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

juce::Array<ParamDescriptor> discoverParameters(juce::AudioPluginInstance* plugin) {
    juce::Array<ParamDescriptor> result;
    if (plugin == nullptr) {
        return result;
    }

    auto& params = plugin->getParameters();
    auto controller = getEditController(plugin);
    const int paramCount = controller != nullptr ? controller->getParameterCount() : params.size();

    for (int index = 0; index < paramCount; ++index) {
        ParamDescriptor d{};

        // --- JUCE-side data (always available) ---
        auto* param = (index < params.size()) ? params[index] : nullptr;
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
                d.stepCount = info.stepCount;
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
                d.stepCount = steps > 0 ? steps - 1 : 0;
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

        // --- Widget + taper inference ---
        d.widgetType = widgetTypeFromMetadata(d.flags, d.stepCount, d.units);
        d.taper = taperTypeFromMetadata(d.units, d.stepCount, d.flags);

        // --- Discrete option enumeration ---
        if (controller != nullptr && d.stepCount > 1) {
            const auto steps = static_cast<int>(d.stepCount);
            for (int i = 0; i <= steps; ++i) {
                const double v = static_cast<double>(i) / static_cast<double>(steps);
                Steinberg::Vst::String128 buf{};
                if (controller->getParamStringByValue(static_cast<Steinberg::Vst::ParamID>(d.id), v, buf) == Steinberg::kResultOk) {
                    d.discreteOptions.add(fromString128(buf));
                } else {
                    d.discreteOptions.add(juce::String(i));
                }
            }
        } else if (controller != nullptr && d.stepCount == 0 && d.widgetType == WidgetType::Knob) {
            // "Lying discrete" probe: continuous param that actually has a
            // small fixed set of display strings.
            bool isDiscrete = false;
            auto options = probeLyingDiscrete(controller, static_cast<Steinberg::Vst::ParamID>(d.id), isDiscrete);
            if (isDiscrete) {
                d.discreteOptions = options;
                const auto optionCount = options.size();
                if (optionCount >= 2 && optionCount <= 7) {
                    d.widgetType = WidgetType::Segmented;
                } else if (optionCount > 7) {
                    d.widgetType = WidgetType::Dropdown;
                }
                // stepCount stays 0; the UI uses discreteOptions for rendering.
            }
        }

        // --- Taper midpoint probe (only when units unknown and continuous) ---
        if (controller != nullptr && d.stepCount == 0 && d.taper == TaperType::Linear) {
            const auto u = d.units.toLowerCase();
            const bool unitsKnown = u.contains("hz") || u.contains("khz") || u.contains("ms") ||
                                     u.contains("db") || u.contains("%") || u == "s";
            if (!unitsKnown) {
                d.taper = probeTaperMidpoint(controller, static_cast<Steinberg::Vst::ParamID>(d.id));
            }
        }

        // --- Current plain value (best-effort) ---
        if (controller != nullptr) {
            const auto plain = controller->normalizedParamToPlain(static_cast<Steinberg::Vst::ParamID>(d.id), d.currentValueNormalized);
            d.currentValuePlain = juce::String(plain);
        } else if (param != nullptr) {
            d.currentValuePlain = param->getText(static_cast<float>(d.currentValueNormalized), 1024);
        }

        // --- Unit name via IUnitInfo (optional; stubbed for MVP) ---
        // TODO(Phase 7+): resolve unitId → unitName via IUnitInfo::getUnitInfo.
        // For now unitName is left empty; the frontend can fall back to "Main".
        d.unitName = {};

        result.add(std::move(d));
    }

    return result;
}

juce::String serializeParamDescriptors(const juce::String& nodeId,
                                       const juce::Array<ParamDescriptor>& descriptors) {
    juce::var root(new juce::DynamicObject());
    auto* root_object = root.getDynamicObject();
    root_object->setProperty("node_id", nodeId);

    juce::Array<juce::var> serialized_descriptors;
    serialized_descriptors.ensureStorageAllocated(descriptors.size());

    for (int i = 0; i < descriptors.size(); ++i) {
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
        discrete_options.ensureStorageAllocated(d.discreteOptions.size());
        for (int j = 0; j < d.discreteOptions.size(); ++j) {
            discrete_options.add(d.discreteOptions[j]);
        }
        object->setProperty("discreteOptions", juce::var(std::move(discrete_options)));
        object->setProperty("currentValuePlain", d.currentValuePlain);
        object->setProperty("isModulated", d.isModulated);
        object->setProperty("modDepth", d.modDepth);

        serialized_descriptors.add(std::move(serialized));
    }

    root_object->setProperty("params", juce::var(std::move(serialized_descriptors)));
    return juce::String(json_to_string(root));
}

}  // namespace patchtray
