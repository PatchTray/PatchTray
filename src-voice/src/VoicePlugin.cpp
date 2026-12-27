// The VST3 side of PatchTray Voice: parameters, state, buses and the module's entry points.
//
// Processor and controller are one object, the SDK's "single component" pattern. PatchTray then
// sees the units, the "Off" texts and the bypass flag, which it only reads from a controller it
// can reach through the component. There is no custom editor.

#include "VoiceDsp.h"
#include "VoiceRouting.h"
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

// MSVC includes the source path in anonymous-namespace RTTI names. A named
// namespace keeps the host's companion hash reproducible across build roots.
namespace patchtray::voice::detail {

// Identifies the plug-in in saved sessions. Never change it.
const FUID kClassId(0x4E871BA1, 0xC261454E, 0x8910A0A4, 0x7E314350);

// Saved state: magic, version, then normalized values as doubles in Param order. All
// little-endian.
constexpr uint32 kStateMagic = 0x31565450;  // "PTV1"
constexpr uint32 kStateVersion = kExposedCount == kVersion1Count ? 1 : 2;

template <std::size_t Size>
void copy_text(char16 (&destination)[Size], const char16_t* source) noexcept {
    std::size_t i = 0;
    for (; i + 1 < Size && source[i] != 0; ++i) destination[i] = source[i];
    destination[i] = 0;
}

struct SavedState {
    uint32 version;
    Values values;
};

std::optional<SavedState> read_state(IBStream* stream) {
    if (stream == nullptr) return std::nullopt;
    IBStreamer reader(stream, kLittleEndian);
    uint32 magic = 0;
    uint32 version = 0;
    if (!reader.readInt32u(magic) || magic != kStateMagic || !reader.readInt32u(version) ||
        version < 1 || version > kStateVersion) {
        return std::nullopt;
    }
    // No opt-in was stored in v1. Preserve the timing and sound of existing sessions.
    auto values = legacy_values();
    const auto count = version == 1 ? kVersion1Count : kParamCount;
    for (std::size_t i = 0; i < count; ++i) {
        auto& value = values[i];
        if (!reader.readDouble(value) || !(value >= 0.0 && value <= 1.0)) return std::nullopt;
    }
    if (values[kNoiseReduction] != 0.0 && values[kNoiseReduction] != 1.0) return std::nullopt;
    return SavedState{version, values};
}

class VoiceParameter final : public Parameter {
public:
    explicit VoiceParameter(Param param) : param_(param) {
        const auto& spec = kSpecs[param];
        info.id = spec.id;
        copy_text(info.title, spec.title);
        copy_text(info.shortTitle, spec.title);
        copy_text(info.units, spec.units);
        info.stepCount = is_switch(param) ? 1 : 0;
        info.defaultNormalizedValue = valueNormalized = spec.default_normalized;
        info.unitId = kRootUnitId;
        info.flags = param == kNoiseReduction ? 0 : ParameterInfo::kCanAutomate;
        if (param == kBypass) info.flags |= ParameterInfo::kIsBypass;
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

// setState may run on the control thread while process is still finishing the
// previous block. Publish a complete bank at once. Until the next block, the
// previous queue can only update the previous bank. Single edits within one
// bank can arrive from either side, so its individual values are atomic too.
class ParameterState {
public:
    ParameterState() noexcept { banks_[0].store(default_values()); }

    struct Bank {
        std::array<std::atomic<double>, kParamCount> values{};
        static_assert(std::atomic<double>::is_always_lock_free);

        double get(Param p) const noexcept { return values[p].load(std::memory_order_relaxed); }
        void set(Param p, double v) noexcept { values[p].store(v, std::memory_order_relaxed); }
        Values load() const noexcept {
            Values result{};
            for (std::size_t i = 0; i < kParamCount; ++i) result[i] = get(static_cast<Param>(i));
            return result;
        }
        void store(const Values& v) noexcept {
            for (std::size_t i = 0; i < kParamCount; ++i) set(static_cast<Param>(i), v[i]);
        }
    };

    // Control thread. A new restore replaces any unconsumed one.
    Bank& current() noexcept { return banks_[current_]; }
    const Bank& current() const noexcept { return banks_[current_]; }
    void restore(const Values& values) noexcept {
        banks_[spare_].store(values);
        current_ = spare_;
        spare_ = exchange_.exchange(current_ | kPending, std::memory_order_acq_rel) & ~kPending;
    }

    // Audio thread, or activation while processing is stopped. Hand the old
    // bank back only after its last use. Never retry or wait for the writer.
    Bank& playing() noexcept { return banks_[playing_]; }
    bool adopt() noexcept {
        if (!(exchange_.load(std::memory_order_acquire) & kPending)) return false;
        playing_ = exchange_.exchange(playing_, std::memory_order_acq_rel) & ~kPending;
        return true;
    }

private:
    static constexpr uint32 kPending = 4;
    std::array<Bank, 3> banks_{};
    uint32 current_ = 0, spare_ = 2, playing_ = 0;
    std::atomic<uint32> exchange_{1};
};

class VoicePlugin final : public EditController,
                          public IComponent,
                          public IAudioProcessor,
                          public IVoiceRouting,
                          public IProcessContextRequirements {
public:
    static FUnknown* create() { return static_cast<IComponent*>(new VoicePlugin); }

    // --- IPluginBase -----------------------------------------------------------------------------
    tresult PLUGIN_API initialize(FUnknown* context) override {
        const auto result = EditController::initialize(context);
        if (result != kResultOk) return result;
        for (std::size_t i = 0; i < kExposedCount; ++i)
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
                                   TBool enabled) override {
        if (!is_bus(type, direction, index)) return kInvalidArgument;
        (direction == kInput ? input_enabled_ : output_enabled_) = enabled != 0;
        return kResultTrue;
    }

    tresult PLUGIN_API setActive(TBool active) override {
        if (active) {
            if (!prepare(state_.current().load())) return kResultFalse;
            state_.adopt();
            restart_notified_ = false;
            canvas_bypass_ = false;
            routed_ = false;
            reset_pending_ = false;
        }
        active_ = active != 0;
        return kResultOk;
    }

    // IComponent and IEditController declare these two identically, so both share them. Restoring
    // the same state through each in turn is harmless.
    tresult PLUGIN_API setState(IBStream* stream) override {
        const auto state = read_state(stream);
        if (!state) return kResultFalse;  // and keep the current settings
        const auto& values = state->values;
        if (!active_ && configured_ && !prepare(values)) return kResultFalse;
        for (std::size_t i = 0; i < kExposedCount; ++i)
            EditController::setParamNormalized(kSpecs[i].id, values[i]);
        state_.restore(values);
        loaded_v1_ = state->version == 1;
        notify_latency();
        return kResultOk;
    }

    tresult PLUGIN_API getState(IBStream* stream) override {
        if (stream == nullptr) return kInvalidArgument;
        IBStreamer writer(stream, kLittleEndian);
        const auto values = state_.current().load();
        // PatchTray compares captures byte for byte before closing a preset. Keep a v1
        // capture in its original format as long as both new settings are representable.
        // New instances and v2 restores always use the current format, even with AI off.
        const bool legacy = loaded_v1_ && values[kNoiseReduction] == 0.0 &&
                            values[kNoiseAmount] == kSpecs[kNoiseAmount].default_normalized;
        const auto count = legacy ? kVersion1Count : kExposedCount;
        bool written = writer.writeInt32u(kStateMagic) && writer.writeInt32u(legacy ? 1 : kStateVersion);
        for (std::size_t i = 0; i < count; ++i)
            written = written && writer.writeDouble(values[i]);
        return written ? kResultOk : kResultFalse;
    }

    // --- IEditController -------------------------------------------------------------------------
    tresult PLUGIN_API setComponentState(IBStream* stream) override { return setState(stream); }

    ParamValue PLUGIN_API getParamNormalized(ParamID id) override {
        if (const auto param = param_for_id(id)) return state_.current().get(*param);
        return EditController::getParamNormalized(id);
    }

    // Hosts send an edit here and, with timing, to process(). Recording it here as well means a
    // setting changed while audio is stopped is still saved.
    tresult PLUGIN_API setParamNormalized(ParamID id, ParamValue value) override {
        const auto param = param_for_id(id);
        if (!param || !std::isfinite(value)) return kInvalidArgument;
        if (is_switch(*param)) value = to_plain(*param, value);
        if (!active_ && configured_ && *param == kNoiseReduction) {
            auto next = state_.current().load();
            next[kNoiseReduction] = value;
            if (!prepare(next)) return kResultFalse;
        }
        const auto result = EditController::setParamNormalized(id, value);
        if (result == kResultTrue) {
            state_.current().set(*param, clamp_normalized(value));
            if (*param == kNoiseReduction) notify_latency();
        }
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
        if (active_ && (input_layout_ != inputs[0] || output_layout_ != outputs[0]))
            return kResultFalse;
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

    uint32 PLUGIN_API getLatencySamples() override { return latency_.load(std::memory_order_relaxed); }
    uint32 PLUGIN_API getTailSamples() override {
        // Synthesis, filtering and pitch memory can outlast the emitted delay.
        return getLatencySamples() ? kInfiniteTail : kNoTail;
    }
    uint32 PLUGIN_API getProcessContextRequirements() override { return 0; }
    tresult PLUGIN_API setProcessing(TBool processing) override {
        if (!processing) reset_pending_ = true;
        return kResultOk;
    }

    TBool PLUGIN_API routeBlock(TBool bypass, TBool muted, uint64 stream) noexcept override {
        const bool delayed = dsp_.latency() != 0;
        // Mute and device restarts discard both buffered speech and filter history.
        // The host skips an undelayed bypass. A delayed graph loaded bypassed starts dry.
        if (muted || (routed_ && stream_ != stream) || (bypass && (!delayed || !routed_)))
            reset_pending_ = true;
        stream_ = stream;
        routed_ = true;
        if (!delayed) return false;
        if (canvas_bypass_ != (bypass != 0)) {
            canvas_bypass_ = bypass != 0;
            apply_target(kBypass, state_.playing().get(kBypass));
        }
        return true;
    }

    TBool PLUGIN_API needsRestart() const noexcept override {
#if PATCHTRAY_VOICE_AI
        return (requested() && NoiseReduction::latency(sample_rate_) != 0) !=
               (latency_.load(std::memory_order_relaxed) != 0);
#else
        return false;
#endif
    }

    TBool PLUGIN_API noiseFault() const noexcept override {
        return fault_.load(std::memory_order_relaxed);
    }

    tresult PLUGIN_API setupProcessing(ProcessSetup& setup) override {
        if (!(setup.sampleRate >= 1000.0 && setup.sampleRate <= 1.0e6) ||
            canProcessSampleSize(setup.symbolicSampleSize) != kResultTrue) {
            return kResultFalse;
        }
        // JUCE reads the latency after setup and bus negotiation, before setActive.
        // Every accepted layout has the same delay. No layout probing reads samples.
        if (active_)
            return setup.sampleRate == sample_rate_ && setup.symbolicSampleSize == sample_size_
                       ? kResultOk : kResultFalse;
        const double previous = sample_rate_;
        sample_rate_ = setup.sampleRate;
        if (!prepare(state_.current().load())) {
            sample_rate_ = previous;
            return kResultFalse;
        }
        sample_size_ = setup.symbolicSampleSize;
        configured_ = true;
        return kResultOk;
    }

    tresult PLUGIN_API process(ProcessData& data) override {
        // A parameter-only flush may leave the sample format unspecified.
        if (data.numSamples < 0 || (data.numSamples && data.symbolicSampleSize != sample_size_))
            return kInvalidArgument;
        if (data.symbolicSampleSize == kSample64) {
            run<Sample64>(data, [](auto& bus) { return bus.channelBuffers64; });
        } else {
            run<Sample32>(data, [](auto& bus) { return bus.channelBuffers32; });
        }
        fault_.store(dsp_.faulted(), std::memory_order_relaxed);
        return kResultOk;
    }

    OBJ_METHODS(VoicePlugin, EditController)
    DEFINE_INTERFACES
        DEF_INTERFACE(IComponent)
        DEF_INTERFACE(IAudioProcessor)
        DEF_INTERFACE(IProcessContextRequirements)
        DEF_INTERFACE(IVoiceRouting)
    END_DEFINE_INTERFACES(EditController)
    REFCOUNT_METHODS(EditController)

private:
    bool requested() const noexcept {
        return state_.current().get(kNoiseReduction) >= 0.5;
    }

    bool prepare(const Values& values) noexcept {
        if (!dsp_.prepare(sample_rate_, values)) return false;
        latency_.store(static_cast<uint32>(dsp_.latency()), std::memory_order_relaxed);
        fault_.store(false, std::memory_order_relaxed);
        return true;
    }

    // Main thread only. An active processor keeps its prepared latency until the host
    // deactivates it and negotiates a new timeline. A queue alone never calls the host.
    void notify_latency() {
        // Some hosts deliver the queue before the controller edit. Compare the
        // request with the active delay, independently of which arrived first.
        if (!active_ || !needsRestart()) {
            restart_notified_ = false;
        } else if (!restart_notified_ && getComponentHandler()) {
            restart_notified_ = true;
            getComponentHandler()->restartComponent(kLatencyChanged);
        }
    }

    void apply_target(Param param, double value) noexcept {
        dsp_.set(param, param == kBypass && canvas_bypass_ ? 1.0 : value);
    }

    // The changes a host sent for one parameter in this block.
    struct Automation {
        IParamValueQueue* queue = nullptr;
        int32 next = 0;
        int32 count = 0;
        ParamValue last = -1.0;  // no valid point in this block yet
    };

    static bool is_bus(MediaType type, BusDirection direction, int32 index) noexcept {
        return type == kAudio && (direction == kInput || direction == kOutput) && index == 0;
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
                const auto param = static_cast<Param>(i);
                value = is_switch(param) ? to_plain(param, value) : clamp_normalized(value);
                change.last = value;
                apply_target(param, value);
            }
        }
        return until;
    }

    template <class Sample, class Buffers>
    void run(ProcessData& data, Buffers buffers) noexcept {
        const bool restored = state_.adopt();
        auto& bank = state_.playing();
        std::array<Automation, kParamCount> changes{};
        Values before{};
        if (auto* all = data.inputParameterChanges) {
            before = bank.load();
            const auto queues = all->getParameterCount();
            for (int32 i = 0; i < queues; ++i) {
                auto* queue = all->getParameterData(i);
                if (queue == nullptr) continue;
                if (const auto param = param_for_id(queue->getParameterId()))
                    changes[*param] = {queue, 0, queue->getPointCount()};
            }
        }

        auto* input = input_enabled_ && data.numInputs > 0 ? data.inputs : nullptr;
        auto* output = output_enabled_ && data.numOutputs > 0 ? data.outputs : nullptr;
        // VST3 also permits a host to flush parameters by specifying zero
        // channels on both buses while keeping its normal block length.
        const bool flush = data.inputParameterChanges && (!input || !input->numChannels) &&
                           (!output || !output->numChannels);
        const int32 frames = flush ? 0 : data.numSamples;
        const auto connected = [&](AudioBusBuffers* bus, SpeakerArrangement layout) {
            if (!bus || bus->numChannels != SpeakerArr::getChannelCount(layout) || !buffers(*bus))
                return false;
            for (int32 c = 0; c < bus->numChannels; ++c)
                if (!buffers(*bus)[c]) return false;
            return true;
        };
        const bool can_run = frames > 0 && connected(input, input_layout_) && connected(output, output_layout_);
        if (frames > 0 && !can_run) {
            // A disconnected audio block is a break in the stream. Never replay
            // microphone audio after reconnecting. A zero-frame flush is not a gap.
            reset_pending_ = true;
        } else if (can_run && reset_pending_) {
            auto values = bank.load();
            if (canvas_bypass_) values[kBypass] = 1.0;
            dsp_.reset(sample_rate_, values);
            reset_pending_ = false;
        } else if (restored && !reset_pending_) {
            const auto values = bank.load();
            for (std::size_t i = 0; i < kExposedCount; ++i) apply_target(static_cast<Param>(i), values[i]);
        }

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
                    if (!(input->silenceFlags & (uint64{1} << c)))
                        in[static_cast<std::size_t>(c)] = buffers(*input)[c] + position;
                for (int32 c = 0; c < outs; ++c)
                    out[static_cast<std::size_t>(c)] = buffers(*output)[c] + position;
                audible |= dsp_.process<Sample>(in.data(), ins, out.data(), outs, until - position);
            }
            position = until;
        }

        // Apply points at their sample offsets, but save only the final one.
        // An edit made by the controller during this block takes precedence.
        // One lock-free attempt per changed parameter, never a retry loop.
        if (data.inputParameterChanges) {
            for (std::size_t i = 0; i < kExposedCount; ++i) {
                if (changes[i].last >= 0)
                    bank.values[i].compare_exchange_strong(before[i], changes[i].last,
                                                           std::memory_order_relaxed);
            }
        }
        if (!output || !frames || output->numChannels < 1) return;
        // Never walk more channels than we negotiated. A partially missing
        // output can still have valid in-place buffers holding the dry input.
        const int32 outs = std::min<int32>(output->numChannels, SpeakerArr::getChannelCount(output_layout_));
        if (!can_run && buffers(*output)) {
            for (int32 c = 0; c < outs; ++c)
                if (auto* channel = buffers(*output)[c]) std::fill_n(channel, frames, Sample{0});
        }
        output->silenceFlags = ((uint64{1} << outs) - 1) & ~static_cast<uint64>(audible);
    }

    ParameterState state_;
    bool loaded_v1_ = false, restart_notified_ = false;
    bool input_enabled_ = true, output_enabled_ = true;
    int32 sample_size_ = kSample32;
    static_assert(std::atomic<uint32>::is_always_lock_free && std::atomic<bool>::is_always_lock_free);
    std::atomic<uint32> latency_{0};
    std::atomic<bool> fault_{false};
    bool configured_ = false, active_ = false;
    bool canvas_bypass_ = false, reset_pending_ = false, routed_ = false;
    uint64 stream_ = 0;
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

}  // namespace patchtray::voice::detail

extern "C" {

__declspec(dllexport) bool PLUGIN_API InitDll() { return true; }
__declspec(dllexport) bool PLUGIN_API ExitDll() { return true; }

__declspec(dllexport) IPluginFactory* PLUGIN_API GetPluginFactory() {
    static patchtray::voice::detail::Factory factory;
    return &factory;
}
}
