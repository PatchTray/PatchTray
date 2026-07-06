#pragma once

#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>

#include "ParameterTypes.h"

namespace patchtray {

// Discovers all parameters of a hosted VST3 plugin and builds host-friendly
// descriptors. MUST be called on the JUCE message thread (it queries
// IEditController::getParameterInfo / getParamStringByValue, which are
// UI-thread & connected APIs per the VST3 spec).
juce::Array<ParamDescriptor> discoverParameters(juce::AudioPluginInstance* plugin);

// Serializes a parameter descriptor list to the JSON shape consumed by the
// PatchTray frontend:
//   { "node_id": "...", "params": [ { id, title, shortTitle, units,
//     defaultValueNormalized, currentValueNormalized, stepCount, unitId,
//     unitName, flags, widgetType, taper, discreteOptions, currentValuePlain,
//     isModulated, modDepth }, ... ] }
juce::String serializeParamDescriptors(const juce::String& nodeId,
                                       const juce::Array<ParamDescriptor>& descriptors);

}  // namespace patchtray