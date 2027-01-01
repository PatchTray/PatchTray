#pragma once

#include <pluginterfaces/base/funknown.h>

namespace patchtray::voice {

// Optional single-component extension. Standard VST3 hosts need only ID 7 and latency.
// PatchTray's graph owns a separate bypass switch (including MIDI), which must not
// rewrite the user's plug-in preset or invoke the JUCE controller from processBlock.
struct IVoiceRouting : Steinberg::FUnknown {
    static inline const Steinberg::FUID iid{0x9A2241E7, 0xC3AC4178, 0x89579970, 0x7B410BFA};

    // Audio thread, immediately before the block. Returns true for a delayed instance
    // that must keep rendering through bypass. A muted block is discarded by the host.
    virtual Steinberg::TBool PLUGIN_API routeBlock(Steinberg::TBool bypass,
                                                   Steinberg::TBool muted,
                                                   Steinberg::uint64 stream) noexcept = 0;
    // Control thread only. Reconfiguration must be done with the graph stopped.
    virtual Steinberg::TBool PLUGIN_API needsRestart() const noexcept = 0;
    virtual Steinberg::TBool PLUGIN_API noiseFault() const noexcept = 0;
};

}  // namespace patchtray::voice
