// The VST3 side of PatchTray Voice: parameters, state, buses and the module's entry points.
//
// Processor and controller are one object, the SDK's "single component" pattern. PatchTray then
// sees the units, the "Off" texts and the bypass flag, which it only reads from a controller it
// can reach through the component. There is no custom editor.

#include "VoiceDsp.h"
#include "VoiceVersion.h"

#include "base/source/fstreamer.h"
#include "pluginterfaces/base/ibstream.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/gui/iplugview.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "public.sdk/source/vst/vsteditcontroller.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstring>
#include <optional>
#include <string>

// The SDK sources bundled with JUCE refer to this ID but do not define it.
namespace Steinberg {
DEF_CLASS_IID(IPlugView)
}

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace patchtray::voice {
namespace {

// Identifies the plug-in in saved sessions. Never change it.
const FUID kClassId(0x4E871BA1, 0xC261454E, 0x8910A0A4, 0x7E314350);

// Saved state: magic, version, then the seven normalized values as doubles in Param order. All
// little-endian.
constexpr uint32 kStateMagic = 0x31565450;  // "PTV1"
constexpr uint32 kStateVersion = 1;

template <std::size_t Size>
void copy_text(char16 (&destination)[Size], const char16_t* source) noexcept {
    std::size_t i = 0;
    for (; i + 1 < Size && source[i] != 0; ++i) destination[i] = source[i];
    destination[i] = 0;
}

std::optional<Values> read_state(IBStream* stream) {
    if (stream == nullptr) return std::nullopt;
    IBStreamer reader(stream, kLittleEndian);
    uint32 magic = 0;
    uint32 version = 0;
    if (!reader.readInt32u(magic) || magic != kStateMagic || !reader.readInt32u(version) ||
        version != kStateVersion) {
        return std::nullopt;
    }
    Values values{};
    for (auto& value : values)
        if (!reader.readDouble(value) || !(value >= 0.0 && value <= 1.0)) return std::nullopt;
    return values;
}

class VoiceParameter final : public Parameter {
public:
    explicit VoiceParameter(Param param) : param_(param) {
        const auto& spec = kSpecs[param];
        info.id = spec.id;
        copy_text(info.title, spec.title);
        copy_text(info.shortTitle, spec.title);
        copy_text(info.units, spec.units);
        info.stepCount = param == kBypass ? 1 : 0;
        info.defaultNormalizedValue = valueNormalized = spec.default_normalized;
        info.unitId = kRootUnitId;
        info.flags = ParameterInfo::kCanAutomate | (param == kBypass ? ParameterInfo::kIsBypass : 0);
    }

    void toString(ParamValue normalized, String128 string) const override {
        const auto text = to_text(param_, normalized);
        std::copy(text.begin(), text.end(), string);
        string[text.size()] = 0;
    }

    bool fromString(const TChar* string, ParamValue& normalized) const override {
        std::string text;
        for (; string != nullptr && *string != 0; ++string) {
            if (*string > 0x7E || text.size() == 64) return false;
            text += static_cast<char>(*string);
        }
        const auto value = from_text(param_, text);
        if (value) normalized = *value;
        return value.has_value();
    }

    ParamValue toPlain(ParamValue normalized) const override { return to_plain(param_, normalized); }
    ParamValue toNormalized(ParamValue plain) const override { return to_normalized(param_, plain); }

private:
    Param param_;
};

class VoicePlugin final : public EditController,
                          public IComponent,
                          public IAudioProcessor,
                          public IProcessContextRequirements {
public:
    VoicePlugin() { store(default_values()); }

    static FUnknown* create() { return static_cast<IComponent*>(new VoicePlugin); }

    // --- IPluginBase -----------------------------------------------------------------------------
    tresult PLUGIN_API initialize(FUnknown* context) override {
        const auto result = EditController::initialize(context);
        if (result != kResultOk) return result;
        for (std::size_t i = 0; i < kParamCount; ++i)
            parameters.addParameter(new VoiceParameter(static_cast<Param>(i)));
        return kResultOk;
    }

    tresult PLUGIN_API terminate() override { return EditController::terminate(); }

    // --- IComponent ------------------------------------------------------------------------------
    tresult PLUGIN_API getControllerClassId(TUID) override { return kNotImplemented; }
    tresult PLUGIN_API setIoMode(IoMode) override { return kNotImplemented; }
    tresult PLUGIN_API getRoutingInfo(RoutingInfo&, RoutingInfo&) override { return kNotImplemented; }

    int32 PLUGIN_API getBusCount(MediaType type, BusDirection direction) override {
        return is_bus(type, direction, 0) ? 1 : 0;
    }

    tresult PLUGIN_API getBusInfo(MediaType type, BusDirection direction, int32 index,
                                  BusInfo& info) override {
        if (!is_bus(type, direction, index)) return kInvalidArgument;
        info.mediaType = kAudio;
        info.direction = direction;
        info.channelCount =
            SpeakerArr::getChannelCount(direction == kInput ? input_layout_ : output_layout_);
        copy_text(info.name, direction == kInput ? u"Input" : u"Output");
        info.busType = kMain;
        info.flags = BusInfo::kDefaultActive;
        return kResultTrue;
    }

    tresult PLUGIN_API activateBus(MediaType type, BusDirection direction, int32 index,
                                   TBool) override {
        return is_bus(type, direction, index) ? kResultTrue : kInvalidArgument;
    }

    tresult PLUGIN_API setActive(TBool active) override {
        if (active) {
            restored_.store(false, std::memory_order_relaxed);
            dsp_.prepare(sample_rate_, load());
        }
        return kResultOk;
    }

    // IComponent and IEditController declare these two identically, so both share them. Restoring
    // the same state through each in turn is harmless.
    tresult PLUGIN_API setState(IBStream* stream) override {
        const auto values = read_state(stream);
        if (!values) return kResultFalse;  // and keep the current settings
        for (std::size_t i = 0; i < kParamCount; ++i)
            EditController::setParamNormalized(kSpecs[i].id, (*values)[i]);
        store(*values);
        restored_.store(true, std::memory_order_release);
        return kResultOk;
    }

    tresult PLUGIN_API getState(IBStream* stream) override {
        if (stream == nullptr) return kInvalidArgument;
        IBStreamer writer(stream, kLittleEndian);
        bool written = writer.writeInt32u(kStateMagic) && writer.writeInt32u(kStateVersion);
        for (const double value : load()) written = written && writer.writeDouble(value);
        return written ? kResultOk : kResultFalse;
    }

    // --- IEditController -------------------------------------------------------------------------
    tresult PLUGIN_API setComponentState(IBStream* stream) override { return setState(stream); }

    // Hosts send an edit here and, with timing, to process(). Recording it here as well means a
    // setting changed while audio is stopped is still saved.
    tresult PLUGIN_API setParamNormalized(ParamID id, ParamValue value) override {
        const auto param = param_for_id(id);
        if (!param || !std::isfinite(value)) return kInvalidArgument;
        const auto result = EditController::setParamNormalized(id, value);
        if (result == kResultTrue)
            values_[*param].store(clamp_normalized(value), std::memory_order_relaxed);
        return result;
    }

    // --- IAudioProcessor -------------------------------------------------------------------------
    tresult PLUGIN_API setBusArrangements(SpeakerArrangement* inputs, int32 input_count,
                                          SpeakerArrangement* outputs, int32 output_count) override {
        if (input_count != 1 || output_count != 1 || inputs == nullptr || outputs == nullptr)
            return kResultFalse;
        const auto mono = SpeakerArr::kMono;
        const auto stereo = SpeakerArr::kStereo;
        const bool supported = (inputs[0] == mono && (outputs[0] == mono || outputs[0] == stereo)) ||
                               (inputs[0] == stereo && outputs[0] == stereo);
        if (!supported) return kResultFalse;
        input_layout_ = inputs[0];
        output_layout_ = outputs[0];
        return kResultTrue;
    }

    tresult PLUGIN_API getBusArrangement(BusDirection direction, int32 index,
                                         SpeakerArrangement& layout) override {
        if (!is_bus(kAudio, direction, index)) return kInvalidArgument;
        layout = direction == kInput ? input_layout_ : output_layout_;
        return kResultTrue;
    }

    tresult PLUGIN_API canProcessSampleSize(int32 size) override {
        return size == kSample32 || size == kSample64 ? kResultTrue : kResultFalse;
    }

    uint32 PLUGIN_API getLatencySamples() override { return 0; }
    uint32 PLUGIN_API getTailSamples() override { return kNoTail; }
    uint32 PLUGIN_API getProcessContextRequirements() override { return 0; }
    tresult PLUGIN_API setProcessing(TBool) override { return kResultOk; }

    tresult PLUGIN_API setupProcessing(ProcessSetup& setup) override {
        if (!(setup.sampleRate >= 1000.0 && setup.sampleRate <= 1.0e6) ||
            canProcessSampleSize(setup.symbolicSampleSize) != kResultTrue) {
            return kResultFalse;
        }
        sample_rate_ = setup.sampleRate;
        return kResultOk;
    }

    tresult PLUGIN_API process(ProcessData& data) override {
        if (restored_.exchange(false, std::memory_order_acquire)) {
            const auto values = load();
            for (std::size_t i = 0; i < kParamCount; ++i) dsp_.set(static_cast<Param>(i), values[i]);
        }
        if (data.symbolicSampleSize == kSample64) {
            run<Sample64>(data, [](auto& bus) { return bus.channelBuffers64; });
        } else {
            run<Sample32>(data, [](auto& bus) { return bus.channelBuffers32; });
        }
        return kResultOk;
    }

    OBJ_METHODS(VoicePlugin, EditController)
    DEFINE_INTERFACES
        DEF_INTERFACE(IComponent)
        DEF_INTERFACE(IAudioProcessor)
        DEF_INTERFACE(IProcessContextRequirements)
    END_DEFINE_INTERFACES(EditController)
    REFCOUNT_METHODS(EditController)

private:
    // The changes a host sent for one parameter in this block.
    struct Automation {
        IParamValueQueue* queue = nullptr;
        int32 next = 0;
        int32 count = 0;
    };

    static bool is_bus(MediaType type, BusDirection direction, int32 index) noexcept {
        return type == kAudio && (direction == kInput || direction == kOutput) && index == 0;
    }

    void store(const Values& values) noexcept {
        for (std::size_t i = 0; i < kParamCount; ++i)
            values_[i].store(values[i], std::memory_order_relaxed);
    }

    Values load() const noexcept {
        Values values{};
        for (std::size_t i = 0; i < kParamCount; ++i)
            values[i] = values_[i].load(std::memory_order_relaxed);
        return values;
    }

    // Applies every change due at or before `position` and returns the time of the next one.
    int32 apply_changes(std::array<Automation, kParamCount>& changes, int32 position,
                        int32 frames) noexcept {
        int32 until = frames;
        for (std::size_t i = 0; i < kParamCount; ++i) {
            auto& change = changes[i];
            for (; change.next < change.count; ++change.next) {
                int32 offset = 0;
                ParamValue value = 0.0;
                if (change.queue->getPoint(change.next, offset, value) != kResultTrue ||
                    !std::isfinite(value)) {
                    continue;
                }
                if (offset > position && position < frames) {
                    until = std::min(until, offset);
                    break;
                }
                value = clamp_normalized(value);
                values_[i].store(value, std::memory_order_relaxed);
                dsp_.set(static_cast<Param>(i), value);
            }
        }
        return until;
    }

    template <class Sample, class Buffers>
    void run(ProcessData& data, Buffers buffers) noexcept {
        std::array<Automation, kParamCount> changes{};
        if (auto* all = data.inputParameterChanges) {
            const auto queues = all->getParameterCount();
            for (int32 i = 0; i < queues; ++i) {
                auto* queue = all->getParameterData(i);
                if (queue == nullptr) continue;
                if (const auto param = param_for_id(queue->getParameterId()))
                    changes[*param] = {queue, 0, queue->getPointCount()};
            }
        }

        const auto frames = std::max<int32>(data.numSamples, 0);
        auto* input = data.numInputs > 0 && data.inputs != nullptr ? &data.inputs[0] : nullptr;
        auto* output = data.numOutputs > 0 && data.outputs != nullptr ? &data.outputs[0] : nullptr;
        const auto has_buffers = [&](AudioBusBuffers* bus) {
            if (bus == nullptr || bus->numChannels < 1 || buffers(*bus) == nullptr) return false;
            for (int32 c = 0; c < bus->numChannels; ++c)
                if (buffers(*bus)[c] == nullptr) return false;
            return true;
        };
        const bool can_write = frames > 0 && has_buffers(output);
        const bool can_run = can_write && has_buffers(input);

        uint32 audible = 0;
        for (int32 position = 0;;) {
            // Changes still apply without audio: hosts flush them with an empty block.
            const auto until = apply_changes(changes, position, frames);
            if (position >= frames) break;
            if (can_run) {
                std::array<const Sample*, kMaxChannels> in{};
                std::array<Sample*, kMaxChannels> out{};
                const auto ins = std::min<int32>(input->numChannels, kMaxChannels);
                const auto outs = std::min<int32>(output->numChannels, kMaxChannels);
                for (int32 c = 0; c < ins; ++c)
                    in[static_cast<std::size_t>(c)] = buffers(*input)[c] + position;
                for (int32 c = 0; c < outs; ++c)
                    out[static_cast<std::size_t>(c)] = buffers(*output)[c] + position;
                audible |= dsp_.process<Sample>(in.data(), ins, out.data(), outs, until - position);
            }
            position = until;
        }

        if (output == nullptr) return;
        if (can_write) {
            for (int32 c = can_run ? kMaxChannels : 0; c < output->numChannels; ++c)
                std::fill_n(buffers(*output)[c], frames, Sample{0});
            const auto all = output->numChannels >= 64 ? ~uint64{0}
                                                       : (uint64{1} << output->numChannels) - 1;
            output->silenceFlags = all & ~static_cast<uint64>(audible);
        }
    }

    // The latest value of every parameter, for saving. Written by whichever side last heard of a
    // change: the audio thread from process(), or the host's main thread.
    std::array<std::atomic<double>, kParamCount> values_{};
    static_assert(std::atomic<double>::is_always_lock_free);
    // Set after a restore, so the audio thread picks up values_ at its next block.
    std::atomic<bool> restored_{false};

    VoiceDsp dsp_;
    double sample_rate_ = 48000.0;
    SpeakerArrangement input_layout_ = SpeakerArr::kStereo;
    SpeakerArrangement output_layout_ = SpeakerArr::kStereo;
};

// The bundled SDK leaves out its factory helper. One class needs no more than this.
class Factory final : public IPluginFactory2 {
public:
    tresult PLUGIN_API queryInterface(const TUID requested, void** object) override {
        if (object == nullptr) return kInvalidArgument;
        QUERY_INTERFACE(requested, object, IPluginFactory2::iid, IPluginFactory2)
        QUERY_INTERFACE(requested, object, IPluginFactory::iid, IPluginFactory)
        QUERY_INTERFACE(requested, object, FUnknown::iid, FUnknown)
        *object = nullptr;
        return kNoInterface;
    }
    // Lives as long as the module.
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }

    tresult PLUGIN_API getFactoryInfo(PFactoryInfo* info) override {
        if (info == nullptr) return kInvalidArgument;
        *info = PFactoryInfo(VOICE_VENDOR, VOICE_URL, "", PFactoryInfo::kUnicode);
        return kResultOk;
    }

    int32 PLUGIN_API countClasses() override { return 1; }

    tresult PLUGIN_API getClassInfo(int32 index, PClassInfo* info) override {
        if (info == nullptr || index != 0) return kInvalidArgument;
        *info = PClassInfo(kClassId.toTUID(), PClassInfo::kManyInstances, kVstAudioEffectClass,
                           VOICE_NAME);
        return kResultOk;
    }

    tresult PLUGIN_API getClassInfo2(int32 index, PClassInfo2* info) override {
        if (info == nullptr || index != 0) return kInvalidArgument;
        *info = PClassInfo2(kClassId.toTUID(), PClassInfo::kManyInstances, kVstAudioEffectClass,
                            VOICE_NAME, 0, PlugType::kFxVocals, VOICE_VENDOR, VOICE_VERSION,
                            kVstVersionString);
        return kResultOk;
    }

    tresult PLUGIN_API createInstance(FIDString class_id, FIDString interface_id,
                                      void** object) override {
        if (object == nullptr || class_id == nullptr || interface_id == nullptr)
            return kInvalidArgument;
        *object = nullptr;
        if (std::memcmp(class_id, kClassId.toTUID(), sizeof(TUID)) != 0) return kNoInterface;
        auto* instance = VoicePlugin::create();
        const auto result = instance->queryInterface(interface_id, object);
        instance->release();
        return result;
    }
};

}  // namespace
}  // namespace patchtray::voice

extern "C" {

__declspec(dllexport) bool PLUGIN_API InitDll() { return true; }
__declspec(dllexport) bool PLUGIN_API ExitDll() { return true; }

__declspec(dllexport) IPluginFactory* PLUGIN_API GetPluginFactory() {
    static patchtray::voice::Factory factory;
    return &factory;
}
}
