// "PatchTray Test Gain": a real, minimal stereo VST3 effect used only by tests.
//
// One parameter, output = input * gain, gain 0..2 (normalized 0..1, default 0.5 = unity).
// No editor, threads, network, registry or settings. The only file it can touch is the trace
// below, and only when PATCHTRAY_FIXTURE_TRACE names one.

#include "base/source/fstreamer.h"
#include "pluginterfaces/base/ibstream.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/gui/iplugview.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "public.sdk/source/vst/vstcomponent.h"
#include "public.sdk/source/vst/vsteditcontroller.h"

#include <windows.h>

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <cwchar>
#include <iterator>

// The SDK sources bundled with JUCE refer to this ID but do not define it.
namespace Steinberg {
DEF_CLASS_IID(IPlugView)
}

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace {

const FUID kProcessorId(0x50545247, 0x41494E50, 0x9C1E4B62, 0x7D3A0001);
const FUID kControllerId(0x50545247, 0x41494E43, 0x9C1E4B62, 0x7D3A0002);
constexpr char kName[] = "PatchTray Test Gain";
constexpr char kVendor[] = "PatchTray Tests";
constexpr char kVersion[] = "1.0.0";
constexpr char kUrl[] = "";
constexpr char kEmail[] = "";

constexpr ParamID kGainId = 1;
constexpr double kDefaultGain = 0.5;
constexpr double kMaxGain = 2.0;

constexpr uint32 kStateMagic = 0x31475450;  // "PTG1"
constexpr uint32 kStateVersion = 1;

// Appends "<pid> <host exe> <event>" so a test can prove which process really ran this code.
// Never called from process().
void trace(const char* event) noexcept {
    wchar_t path[MAX_PATH];
    const auto length = GetEnvironmentVariableW(L"PATCHTRAY_FIXTURE_TRACE", path, MAX_PATH);
    if (length == 0 || length >= MAX_PATH) return;

    wchar_t host[MAX_PATH] = L"?";
    GetModuleFileNameW(nullptr, host, MAX_PATH);
    host[MAX_PATH - 1] = L'\0';
    const auto* slash = std::wcsrchr(host, L'\\');

    char line[512];
    const int count = std::snprintf(line, sizeof(line), "%lu %ls %s\n", GetCurrentProcessId(),
                                    slash != nullptr ? slash + 1 : host, event);
    if (count <= 0 || count >= static_cast<int>(sizeof(line))) return;

    const auto file = CreateFileW(path, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                  nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE) return;
    DWORD written = 0;
    WriteFile(file, line, static_cast<DWORD>(count), &written, nullptr);
    CloseHandle(file);
}

bool read_state(IBStream* stream, double& gain) {
    if (stream == nullptr) return false;
    IBStreamer reader(stream, kLittleEndian);
    uint32 magic = 0;
    uint32 version = 0;
    double value = 0.0;
    if (!reader.readInt32u(magic) || magic != kStateMagic || !reader.readInt32u(version) ||
        version != kStateVersion || !reader.readDouble(value) || !std::isfinite(value) ||
        value < 0.0 || value > 1.0) {
        return false;
    }
    gain = value;
    return true;
}

class Processor final : public Component, public IAudioProcessor {
public:
    Processor() { setControllerClass(kControllerId); }

    static FUnknown* create() { return static_cast<IAudioProcessor*>(new Processor); }

    tresult PLUGIN_API initialize(FUnknown* context) override {
        const auto result = Component::initialize(context);
        if (result != kResultOk) return result;
        audioInputs.push_back(owned<Bus>(
            new AudioBus(STR16("Input"), kMain, BusInfo::kDefaultActive, SpeakerArr::kStereo)));
        audioOutputs.push_back(owned<Bus>(
            new AudioBus(STR16("Output"), kMain, BusInfo::kDefaultActive, SpeakerArr::kStereo)));
        trace("initialize");
        return kResultOk;
    }

    tresult PLUGIN_API terminate() override {
        trace("terminate");
        return Component::terminate();
    }

    tresult PLUGIN_API setBusArrangements(SpeakerArrangement* inputs, int32 num_inputs,
                                          SpeakerArrangement* outputs, int32 num_outputs) override {
        return num_inputs == 1 && num_outputs == 1 && inputs != nullptr && outputs != nullptr &&
                       inputs[0] == SpeakerArr::kStereo && outputs[0] == SpeakerArr::kStereo
                   ? kResultTrue
                   : kResultFalse;
    }

    tresult PLUGIN_API getBusArrangement(BusDirection direction, int32 index,
                                         SpeakerArrangement& arrangement) override {
        if ((direction != kInput && direction != kOutput) || index != 0) return kInvalidArgument;
        arrangement = SpeakerArr::kStereo;
        return kResultTrue;
    }

    tresult PLUGIN_API canProcessSampleSize(int32 size) override {
        return size == kSample32 ? kResultTrue : kResultFalse;
    }

    uint32 PLUGIN_API getLatencySamples() override { return 0; }
    uint32 PLUGIN_API getTailSamples() override { return kNoTail; }

    tresult PLUGIN_API setupProcessing(ProcessSetup& setup) override {
        if (setup.symbolicSampleSize != kSample32) return kResultFalse;
        char event[64];
        std::snprintf(event, sizeof(event), "setup %.0f %d", setup.sampleRate,
                      static_cast<int>(setup.maxSamplesPerBlock));
        trace(event);
        return kResultOk;
    }

    tresult PLUGIN_API setActive(TBool state) override {
        trace(state ? "active 1" : "active 0");
        return Component::setActive(state);
    }

    tresult PLUGIN_API setProcessing(TBool) override { return kResultOk; }

    tresult PLUGIN_API process(ProcessData& data) override {
        // The last point in a block applies to the whole block.
        if (auto* changes = data.inputParameterChanges) {
            for (int32 i = 0; i < changes->getParameterCount(); ++i) {
                auto* queue = changes->getParameterData(i);
                if (queue == nullptr || queue->getParameterId() != kGainId) continue;
                int32 offset = 0;
                ParamValue value = 0.0;
                const auto points = queue->getPointCount();
                if (points > 0 && queue->getPoint(points - 1, offset, value) == kResultTrue)
                    gain_.store(std::clamp(value, 0.0, 1.0), std::memory_order_relaxed);
            }
        }
        if (data.numSamples <= 0 || data.numInputs < 1 || data.numOutputs < 1) return kResultOk;
        if (data.symbolicSampleSize != kSample32) return kResultFalse;

        auto& in = data.inputs[0];
        auto& out = data.outputs[0];
        if (in.channelBuffers32 == nullptr || out.channelBuffers32 == nullptr) return kResultOk;
        const auto gain = static_cast<float>(gain_.load(std::memory_order_relaxed) * kMaxGain);
        const auto channels = std::min(in.numChannels, out.numChannels);
        for (int32 channel = 0; channel < channels; ++channel) {
            const auto* source = in.channelBuffers32[channel];
            auto* destination = out.channelBuffers32[channel];
            if (source == nullptr || destination == nullptr) continue;
            for (int32 sample = 0; sample < data.numSamples; ++sample)
                destination[sample] = source[sample] * gain;
        }
        out.silenceFlags = in.silenceFlags;
        return kResultOk;
    }

    tresult PLUGIN_API setState(IBStream* stream) override {
        double gain = 0.0;
        if (!read_state(stream, gain)) return kResultFalse;
        gain_.store(gain, std::memory_order_relaxed);
        return kResultOk;
    }

    tresult PLUGIN_API getState(IBStream* stream) override {
        if (stream == nullptr) return kInvalidArgument;
        IBStreamer writer(stream, kLittleEndian);
        return writer.writeInt32u(kStateMagic) && writer.writeInt32u(kStateVersion) &&
                       writer.writeDouble(gain_.load(std::memory_order_relaxed))
                   ? kResultOk
                   : kResultFalse;
    }

    OBJ_METHODS(Processor, Component)
    DEFINE_INTERFACES
        DEF_INTERFACE(IAudioProcessor)
    END_DEFINE_INTERFACES(Component)
    REFCOUNT_METHODS(Component)

private:
    std::atomic<double> gain_{kDefaultGain};
};

class Controller final : public EditController {
public:
    static FUnknown* create() { return static_cast<IEditController*>(new Controller); }

    tresult PLUGIN_API initialize(FUnknown* context) override {
        const auto result = EditController::initialize(context);
        if (result != kResultOk) return result;
        parameters.addParameter(new RangeParameter(STR16("Gain"), kGainId, STR16("x"), 0.0, kMaxGain,
                                                   kDefaultGain * kMaxGain));
        return kResultOk;
    }

    tresult PLUGIN_API setComponentState(IBStream* stream) override {
        double gain = 0.0;
        return read_state(stream, gain) ? setParamNormalized(kGainId, gain) : kResultFalse;
    }

    // createView is inherited and returns nullptr: there is no editor.
};

struct ClassEntry {
    const FUID& id;
    const char* category;
    const char* sub_categories;
    FUnknown* (*create)();
};

const ClassEntry kClasses[] = {
    {kProcessorId, kVstAudioEffectClass, PlugType::kFx, &Processor::create},
    {kControllerId, kVstComponentControllerClass, "", &Controller::create},
};

// JUCE's copy of the SDK leaves out its factory helper, so this is the whole factory.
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
        *info = PFactoryInfo(kVendor, kUrl, kEmail, PFactoryInfo::kUnicode);
        return kResultOk;
    }

    int32 PLUGIN_API countClasses() override { return static_cast<int32>(std::size(kClasses)); }

    tresult PLUGIN_API getClassInfo(int32 index, PClassInfo* info) override {
        if (info == nullptr || index < 0 || index >= countClasses()) return kInvalidArgument;
        const auto& entry = kClasses[index];
        *info = PClassInfo(entry.id.toTUID(), PClassInfo::kManyInstances, entry.category, kName);
        return kResultOk;
    }

    tresult PLUGIN_API getClassInfo2(int32 index, PClassInfo2* info) override {
        if (info == nullptr || index < 0 || index >= countClasses()) return kInvalidArgument;
        const auto& entry = kClasses[index];
        *info = PClassInfo2(entry.id.toTUID(), PClassInfo::kManyInstances, entry.category, kName, 0,
                            entry.sub_categories, kVendor, kVersion, kVstVersionString);
        return kResultOk;
    }

    tresult PLUGIN_API createInstance(FIDString class_id, FIDString interface_id,
                                      void** object) override {
        if (object == nullptr || class_id == nullptr || interface_id == nullptr)
            return kInvalidArgument;
        *object = nullptr;
        for (const auto& entry : kClasses) {
            if (std::memcmp(class_id, entry.id.toTUID(), sizeof(TUID)) != 0) continue;
            auto* instance = entry.create();
            const auto result = instance->queryInterface(interface_id, object);
            instance->release();
            return result;
        }
        return kNoInterface;
    }
};

}  // namespace

extern "C" {

__declspec(dllexport) bool PLUGIN_API InitDll() {
    trace("load");
    return true;
}

__declspec(dllexport) bool PLUGIN_API ExitDll() {
    trace("unload");
    return true;
}

__declspec(dllexport) IPluginFactory* PLUGIN_API GetPluginFactory() {
    static Factory factory;
    return &factory;
}
}
