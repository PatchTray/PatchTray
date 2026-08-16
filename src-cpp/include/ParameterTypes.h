#pragma once

#include <cstdint>

#include <juce_core/juce_core.h>

namespace patchtray {

// ---------------------------------------------------------------------------
// Parameter descriptor types for the Parameter-Aware Node UI (Phase 7).
//
// These describe a single VST3 parameter in a host-friendly form: the widget
// type the UI should render, the value taper, discrete option strings, and the
// raw VST3 metadata (flags / stepCount / unitId) needed for advanced cases.
// ---------------------------------------------------------------------------

enum class WidgetType {
    Knob,      // continuous slider
    Toggle,    // on/off switch (stepCount == 1)
    Segmented, // small discrete choice (2-7 options) rendered as buttons
    Dropdown,  // larger discrete choice (8+ options) rendered as a menu
    Meter,     // read-only kIsReadOnly parameter (output meter / analyzer)
    Hidden,    // kIsHidden — not shown in the UI
    Bypass,    // kIsBypass — dedicated bypass control
    Preset     // kIsProgramChange — dedicated preset selector
};

enum class TaperType {
    Linear,
    Log,
    Bipolar
};

struct ParamDescriptor {
    std::uint32_t id{};
    // Internal controller-ID -> AudioProcessor parameter mapping. VST3 does
    // not guarantee those two index orders match. Omitted from serialization.
    std::uint16_t processorIndex{0xffffu};
    juce::String title;
    juce::String shortTitle;
    juce::String units;
    juce::String unitName;
    juce::String currentValuePlain;
    // Plain-domain values reported by the plug-in for normalized endpoints.
    // Automation remains normalized; these strings are display hints only.
    juce::String plainMinimum;
    juce::String plainMaximum;
    double defaultValueNormalized{};
    double currentValueNormalized{};
    double modDepth{};
    std::int32_t stepCount{};
    std::uint32_t unitId{};
    std::uint32_t flags{};
    WidgetType widgetType{WidgetType::Knob};
    TaperType taper{TaperType::Linear};
    juce::StringArray discreteOptions;
    bool isModulated{};
    // Two-stage catalog flags: `isCurated` marks the deterministic top-N
    // selection the UI should render by default; `isHydrated` marks
    // descriptors whose expensive detail work (discrete option enumeration,
    // lying-discrete/taper probes, current plain text) has been completed.
    bool isCurated{};
    bool isHydrated{};
};

// VST3 ParameterFlags bit values (mirrored from Steinberg::Vst::ParameterFlags
// so this header does not need to pull in the raw VST3 SDK).
namespace vst3_param_flags {
constexpr std::uint32_t kCanAutomate    = 1u << 0;
constexpr std::uint32_t kIsReadOnly    = 1u << 1;
constexpr std::uint32_t kIsWrapAround  = 1u << 2;
constexpr std::uint32_t kIsList        = 1u << 3;
constexpr std::uint32_t kIsHidden      = 1u << 4;
constexpr std::uint32_t kIsProgramChange = 1u << 15;
constexpr std::uint32_t kIsBypass       = 1u << 16;
}  // namespace vst3_param_flags

// Resolves a widget type from raw VST3 metadata. Implements the spec §3 table
// in priority order: bypass → preset → hidden → read-only → toggle → discrete
// (segmented/dropdown by option count) → wrap-around bipolar knob →
// units-based taper inference → default knob.
WidgetType widgetTypeFromMetadata(std::uint32_t flags,
                                 std::int32_t stepCount,
                                 const juce::String& units);

// Resolves a value taper from raw VST3 metadata. kIsWrapAround → Bipolar;
// Hz/kHz/ms/s/dB units → Log; % units → Linear; otherwise Linear. The midpoint
// probe (which needs the controller) is applied separately in discovery.
TaperType taperTypeFromMetadata(const juce::String& units,
                               std::int32_t stepCount,
                               std::uint32_t flags);

const char* widgetTypeToString(WidgetType w);
const char* taperTypeToString(TaperType t);

}  // namespace patchtray
