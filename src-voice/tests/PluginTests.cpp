// usage: patchtray_voice_plugin_tests <"PatchTray Voice.vst3">
//
// Drives the plug-in through its VST3 interfaces, as a host does, without a host application or
// an audio device.

#include "Checks.h"
#include "VoiceDsp.h"

#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "public.sdk/source/common/memorystream.h"

#include <windows.h>

#include <array>
#include <cmath>
#include <cstring>
#include <limits>
#include <string>
#include <vector>

using namespace Steinberg;
using namespace Steinberg::Vst;
namespace voice = patchtray::voice;

extern "C" IPluginFactory* PLUGIN_API GetPluginFactory();

namespace {

// Host-side parameter changes on the stack, so they never allocate during process().
template <class Interface>
class Stub : public Interface {
public:
    tresult PLUGIN_API queryInterface(const TUID, void** object) override {
        *object = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
};

struct Point {
    int32 offset;
    ParamValue value;
};

class Queue final : public Stub<IParamValueQueue> {
public:
    ParamID id = 0;
    std::array<Point, 8> points{};
    int32 count = 0;

    ParamID PLUGIN_API getParameterId() override { return id; }
    int32 PLUGIN_API getPointCount() override { return count; }
    tresult PLUGIN_API getPoint(int32 index, int32& offset, ParamValue& value) override {
        if (index < 0 || index >= count) return kResultFalse;
        offset = points[static_cast<std::size_t>(index)].offset;
        value = points[static_cast<std::size_t>(index)].value;
        return kResultTrue;
    }
    tresult PLUGIN_API addPoint(int32, ParamValue, int32&) override { return kResultFalse; }
};

class Changes final : public Stub<IParameterChanges> {
public:
    std::array<Queue, 8> queues{};
    int32 count = 0;

    void add(ParamID id, std::initializer_list<Point> points) {
        auto& queue = queues[static_cast<std::size_t>(count++)];
        queue.id = id;
        for (const auto& point : points) queue.points[static_cast<std::size_t>(queue.count++)] = point;
    }
    int32 PLUGIN_API getParameterCount() override { return count; }
    IParamValueQueue* PLUGIN_API getParameterData(int32 index) override {
        return index >= 0 && index < count ? &queues[static_cast<std::size_t>(index)] : nullptr;
    }
    IParamValueQueue* PLUGIN_API addParameterData(const ParamID&, int32&) override { return nullptr; }
};

struct Plugin {
    IComponent* component = nullptr;
    IAudioProcessor* processor = nullptr;
    IEditController* controller = nullptr;

    explicit Plugin(IPluginFactory* factory) {
        PClassInfo info{};
        factory->getClassInfo(0, &info);
        factory->createInstance(info.cid, IComponent::iid, reinterpret_cast<void**>(&component));
        component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor));
        component->queryInterface(IEditController::iid, reinterpret_cast<void**>(&controller));
        component->initialize(nullptr);
    }

    // Returns the number of references left behind.
    uint32 close() {
        component->setActive(false);
        component->terminate();
        controller->release();
        processor->release();
        return component->release();
    }

    tresult start(double rate = 48000.0, int32 size = kSample32) {
        ProcessSetup setup{kRealtime, size, 512, rate};
        const auto result = processor->setupProcessing(setup);
        component->setActive(true);
        processor->setProcessing(true);
        return result;
    }

    std::vector<char> save() {
        MemoryStream stream;
        component->getState(&stream);
        return {stream.getData(), stream.getData() + stream.getSize()};
    }

    tresult restore(std::vector<char> bytes) {
        MemoryStream stream(bytes.data(), static_cast<TSize>(bytes.size()));
        return component->setState(&stream);
    }
};

using Audio = std::vector<float>;

struct Block {
    Audio left, right;
    uint64 silence = 0;
    long allocated = 0;
};

Audio test_signal(std::size_t frames, float amplitude = 0.4f) {
    Audio audio(frames);
    for (std::size_t i = 0; i < frames; ++i)
        audio[i] = amplitude * static_cast<float>(std::sin(0.05 * static_cast<double>(i)) + std::sin(0.31 * static_cast<double>(i))) / 2.0f;
    return audio;
}

Block process(Plugin& plugin, const Audio& left, const Audio& right, Changes* changes = nullptr) {
    Block block{Audio(left.size(), 9.0f), Audio(left.size(), 9.0f)};
    float* in[] = {const_cast<float*>(left.data()), const_cast<float*>(right.data())};
    float* out[] = {block.left.data(), block.right.data()};
    AudioBusBuffers input, output;
    input.numChannels = output.numChannels = 2;
    input.channelBuffers32 = in;
    output.channelBuffers32 = out;
    ProcessData data;
    data.numSamples = static_cast<int32>(left.size());
    data.numInputs = data.numOutputs = 1;
    data.inputs = &input;
    data.outputs = &output;
    data.inputParameterChanges = changes;
    const long before = allocations;
    plugin.processor->process(data);
    block.allocated = allocations - before;
    block.silence = output.silenceFlags;
    return block;
}

std::string text(const TChar* source) {
    std::string result;
    for (; *source != 0; ++source) result += static_cast<char>(*source);
    return result;
}

void test_factory(Checks& checks, IPluginFactory* factory) {
    checks.section("  Factory");
    PFactoryInfo vendor{};
    PClassInfo2 info{};
    IPluginFactory2* factory2 = nullptr;
    factory->getFactoryInfo(&vendor);
    checks.expect(factory->queryInterface(IPluginFactory2::iid, reinterpret_cast<void**>(&factory2)) == kResultOk, "factory 2");
    checks.expect(factory->countClasses() == 1 && factory2->getClassInfo2(0, &info) == kResultOk, "one class");
    checks.expect(std::string(vendor.vendor) == "PatchTray" && std::string(info.vendor) == "PatchTray" &&
                      std::string(info.name) == "PatchTray Voice" && std::string(info.category) == kVstAudioEffectClass &&
                      std::string(info.subCategories) == "Fx|Vocals" && std::string(info.version) == "1.0.0",
                  "names, vendor, category and version");
    const FUID saved(0x4E871BA1, 0xC261454E, 0x8910A0A4, 0x7E314350);
    checks.expect(FUID::fromTUID(info.cid) == saved, "the class ID in users' sessions has not changed");
    void* object = &checks;
    checks.expect(factory->createInstance(IComponent::iid, IComponent::iid, &object) != kResultOk && object == nullptr,
                  "an unknown class is refused");
}

void test_parameters(Checks& checks, IPluginFactory* factory) {
    checks.section("  Parameters");
    Plugin plugin(factory);
    const struct {
        const char* title;
        const char* units;
        double normalized;
        const char* text;
    } expected[] = {{"Low cut", "Hz", 0.3, "80"},   {"Gate", "dB", 0.4, "-60"}, {"Compress", "%", 0.25, "25"},
                    {"Presence", "dB", 0.5, "0.0"}, {"Mix", "%", 1.0, "100"},   {"Output", "dB", 0.8, "0.0"},
                    {"Bypass", "", 0.0, "Off"}};
    checks.expect(plugin.controller->getParameterCount() == 7, "seven parameters");
    for (int32 i = 0; i < 7; ++i) {
        const auto& e = expected[i];
        ParameterInfo info{};
        String128 string{};
        plugin.controller->getParameterInfo(i, info);
        plugin.controller->getParamStringByValue(info.id, info.defaultNormalizedValue, string);
        checks.expect(info.id == static_cast<ParamID>(i + 1) && text(info.title) == e.title &&
                          text(info.shortTitle) == e.title && text(info.units) == e.units &&
                          info.defaultNormalizedValue == e.normalized && text(string) == e.text &&
                          plugin.controller->getParamNormalized(info.id) == e.normalized,
                      "%s has its documented ID, unit, default and text", e.title);
        checks.expect(info.flags == (i == 6 ? ParameterInfo::kCanAutomate | ParameterInfo::kIsBypass : ParameterInfo::kCanAutomate) &&
                          info.stepCount == (i == 6 ? 1 : 0),
                      "%s has the right flags", e.title);
    }
    ParamValue value = -1.0;
    char16 typed[] = u"-12 dB";
    checks.expect(plugin.controller->getParamValueByString(6, typed, value) == kResultTrue && value == 0.4, "typed values");
    checks.expect(plugin.controller->normalizedParamToPlain(1, 0.3) == 80.0 &&
                      plugin.controller->plainParamToNormalized(6, 0.0) == 0.8,
                  "plain values");
    checks.expect(plugin.controller->setParamNormalized(6, std::nan("")) != kResultTrue &&
                      plugin.controller->setParamNormalized(99, 0.5) != kResultTrue &&
                      plugin.controller->getParamNormalized(6) == 0.8,
                  "broken values are refused");
    checks.expect(plugin.controller->createView(ViewType::kEditor) == nullptr, "no custom editor");
    checks.expect(plugin.close() == 0, "nothing holds on to the instance");
}

void test_buses(Checks& checks, IPluginFactory* factory) {
    checks.section("  Buses and setup");
    Plugin plugin(factory);
    const auto channels = [&](BusDirection direction) {
        BusInfo info{};
        plugin.component->getBusInfo(kAudio, direction, 0, info);
        return info.channelCount;
    };
    checks.expect(plugin.component->getBusCount(kAudio, kInput) == 1 && plugin.component->getBusCount(kAudio, kOutput) == 1 &&
                      plugin.component->getBusCount(kEvent, kInput) == 0,
                  "one input, one output, no MIDI");
    checks.expect(channels(kInput) == 2 && channels(kOutput) == 2, "stereo by default");
    const struct {
        SpeakerArrangement in, out;
        bool supported;
    } layouts[] = {{SpeakerArr::kMono, SpeakerArr::kMono, true},   {SpeakerArr::kMono, SpeakerArr::kStereo, true},
                   {SpeakerArr::kStereo, SpeakerArr::kStereo, true}, {SpeakerArr::kStereo, SpeakerArr::kMono, false},
                   {SpeakerArr::k51, SpeakerArr::k51, false}};
    for (auto layout : layouts) {
        const bool accepted = plugin.processor->setBusArrangements(&layout.in, 1, &layout.out, 1) == kResultTrue;
        checks.expect(accepted == layout.supported, "layout %d in, %d out", SpeakerArr::getChannelCount(layout.in),
                      SpeakerArr::getChannelCount(layout.out));
        if (accepted)
            checks.expect(channels(kInput) == SpeakerArr::getChannelCount(layout.in) &&
                              channels(kOutput) == SpeakerArr::getChannelCount(layout.out),
                          "bus info follows the layout");
    }
    checks.expect(plugin.processor->getLatencySamples() == 0, "zero latency");
    checks.expect(plugin.start(0.0) != kResultOk && plugin.start(std::nan("")) != kResultOk, "bad rates are refused");
    for (const double rate : {8000.0, 44100.0, 768000.0})
        checks.expect(plugin.start(rate) == kResultOk, "rate %.0f", rate);
    plugin.close();
}

void test_state(Checks& checks, IPluginFactory* factory) {
    checks.section("  State");
    Plugin plugin(factory);
    const auto defaults = plugin.save();
    checks.expect(defaults.size() == 64 && std::memcmp(defaults.data(), "PTV1\1\0\0\0", 8) == 0, "version 1, 64 bytes");

    const double values[] = {1.0 / 3.0, 0.7, 0.123456789012345678, 0.9999999999999999, 5.0e-324, 0.1 + 0.2, 1.0};
    auto custom = defaults;
    std::memcpy(custom.data() + 8, values, sizeof(values));
    checks.expect(plugin.restore(custom) == kResultOk && plugin.save() == custom, "restores every bit");
    bool match = true;
    for (int i = 0; i < 7; ++i) match &= plugin.controller->getParamNormalized(static_cast<ParamID>(i + 1)) == values[i];
    checks.expect(match, "the controls follow a restore");

    // What a host does with one object that is both component and controller.
    MemoryStream controller_state;
    checks.expect(plugin.controller->getState(&controller_state) == kResultOk && controller_state.getSize() == 64, "controller state");
    controller_state.seek(0, IBStream::kIBSeekSet, nullptr);
    checks.expect(plugin.controller->setComponentState(&controller_state) == kResultOk && plugin.save() == custom,
                  "restoring it again changes nothing");

    const auto broken = [&](std::size_t at, const void* bytes, std::size_t size) {
        auto state = custom;
        std::memcpy(state.data() + at, bytes, size);
        return state;
    };
    const double nan = std::nan(""), high = 1.5, low = -0.1;
    const int32 newer = 2;
    checks.expect(plugin.restore({}) != kResultOk && plugin.restore({custom.begin(), custom.end() - 1}) != kResultOk &&
                      plugin.restore(broken(0, "XXXX", 4)) != kResultOk && plugin.restore(broken(4, &newer, 4)) != kResultOk &&
                      plugin.restore(broken(56, &nan, 8)) != kResultOk && plugin.restore(broken(56, &high, 8)) != kResultOk &&
                      plugin.restore(broken(8, &low, 8)) != kResultOk,
                  "damaged and newer state is refused");
    checks.expect(plugin.save() == custom, "a refused restore changes nothing");
    checks.expect(plugin.component->setState(nullptr) != kResultOk && plugin.component->getState(nullptr) != kResultOk, "null streams");

    // An edit made while audio is stopped reaches only the controller.
    plugin.restore(defaults);
    plugin.controller->setParamNormalized(6, 0.5);
    Plugin copy(factory);
    copy.restore(plugin.save());
    checks.expect(copy.controller->getParamNormalized(6) == 0.5, "edits made while stopped are saved");
    copy.close();
    plugin.close();
}

void test_processing(Checks& checks, IPluginFactory* factory, bool count_allocations) {
    checks.section("  Processing");
    const auto left = test_signal(512), right = test_signal(512, 0.1f);

    // The plug-in must match the DSP on its own, with each change on its exact sample.
    Plugin plugin(factory);
    plugin.start();
    voice::VoiceDsp dsp;
    dsp.prepare(48000.0, voice::default_values());
    long allocated = 0;
    for (int block = 0; block < 20; ++block) {
        Changes changes;
        Audio expected_left(512), expected_right(512);
        const auto render = [&](int from, int to) {
            const float* in[] = {left.data() + from, right.data() + from};
            float* out[] = {expected_left.data() + from, expected_right.data() + from};
            dsp.process(in, 2, out, 2, to - from);
        };
        if (block % 3 == 1) {
            changes.add(6, {{100, 0.2}, {300, 0.9}});
            changes.add(77, {{5, 0.5}});  // not ours
            changes.add(3, {{100, 1.0}});
            render(0, 100);
            dsp.set(voice::kOutputLevel, 0.2);
            dsp.set(voice::kCompress, 1.0);
            render(100, 300);
            dsp.set(voice::kOutputLevel, 0.9);
            render(300, 512);
        } else {
            render(0, 512);
        }
        const auto result = process(plugin, left, right, &changes);
        allocated += result.allocated;
        checks.expect(result.left == expected_left && result.right == expected_right && result.silence == 0,
                      "block %d matches the DSP exactly", block);
    }
    if (count_allocations) checks.expect(allocated == 0, "process() never allocates");

    // Automation reaches saved state, also when a host flushes it without audio.
    Changes flush;
    flush.add(5, {{0, 0.25}});
    flush.add(6, {{0, std::nan("")}, {-7, 0.75}, {4000, 0.6}});
    ProcessData empty;
    empty.inputParameterChanges = &flush;
    plugin.processor->process(empty);
    const auto state = plugin.save();
    double saved[7]{};
    std::memcpy(saved, state.data() + 8, sizeof(saved));
    checks.expect(saved[4] == 0.25 && saved[5] == 0.6, "changes without audio are kept");

    // Restore during playback, then bypass.
    auto loud = plugin.save();
    const double settings[] = {0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 0.0};
    std::memcpy(loud.data() + 8, settings, sizeof(settings));
    plugin.restore(loud);
    for (int i = 0; i < 400; ++i) process(plugin, left, right);
    const auto restored = process(plugin, left, right);
    checks.expect(std::abs(restored.left[200] / left[200] - 1.99526f) < 1.0e-4f, "a restore reaches the sound");

    Changes bypass;
    bypass.add(7, {{0, 1.0}});
    process(plugin, left, right, &bypass);
    process(plugin, left, right);
    Audio extreme = left;
    extreme[3] = std::numeric_limits<float>::max();
    extreme[4] = -extreme[3];
    const auto bypassed = process(plugin, extreme, right);
    checks.expect(bypassed.left == extreme && bypassed.right == right, "bypass returns the input exactly");

    const Audio silence(512, 0.0f);
    checks.expect(process(plugin, silence, silence).silence == 3 && process(plugin, silence, right).silence == 1,
                  "silent channels are flagged");
    plugin.close();

    // A plug-in saved while bypassed starts bypassed, without a fade.
    Plugin starts_bypassed(factory);
    auto state_bypassed = loud;
    const double on = 1.0;
    std::memcpy(state_bypassed.data() + 56, &on, sizeof(on));
    starts_bypassed.restore(state_bypassed);
    starts_bypassed.start();
    checks.expect(process(starts_bypassed, left, right).left == left, "bypass holds from the first sample");
    starts_bypassed.close();
}

void test_buffers(Checks& checks, IPluginFactory* factory) {
    checks.section("  Mono, 64-bit and missing buffers");
    const auto input = test_signal(256);
    Plugin plugin(factory);
    SpeakerArrangement mono = SpeakerArr::kMono, stereo = SpeakerArr::kStereo;
    plugin.processor->setBusArrangements(&mono, 1, &stereo, 1);
    plugin.start();
    Audio left = input, right(256, 9.0f);  // the first channel in place
    float* in[] = {left.data()};
    float* out[] = {left.data(), right.data()};
    AudioBusBuffers source, target;
    source.numChannels = 1;
    source.channelBuffers32 = in;
    target.numChannels = 2;
    target.channelBuffers32 = out;
    ProcessData data;
    data.numSamples = 256;
    data.numInputs = data.numOutputs = 1;
    data.inputs = &source;
    data.outputs = &target;
    plugin.processor->process(data);
    checks.expect(left == right && left != input, "mono in, stereo out, in place");

    data.numInputs = 0;
    data.inputs = nullptr;
    plugin.processor->process(data);
    checks.expect(left == Audio(256, 0.0f) && left == right && target.silenceFlags == 3, "no input gives silence");
    data.numOutputs = 0;
    data.outputs = nullptr;
    checks.expect(plugin.processor->process(data) == kResultOk, "no buses at all");
    float* missing[] = {nullptr, nullptr};
    target.channelBuffers32 = missing;
    data.numOutputs = 1;
    data.outputs = &target;
    checks.expect(plugin.processor->process(data) == kResultOk, "missing channels");
    plugin.close();

    Plugin wide(factory);
    wide.processor->setBusArrangements(&mono, 1, &mono, 1);
    checks.expect(wide.start(48000.0, kSample64) == kResultOk, "64-bit setup");
    std::vector<double> samples(input.begin(), input.end()), output(256);
    double* in64[] = {samples.data()};
    double* out64[] = {output.data()};
    source.channelBuffers64 = in64;
    target.numChannels = 1;
    target.channelBuffers64 = out64;
    data.symbolicSampleSize = kSample64;
    data.numInputs = 1;
    data.inputs = &source;
    wide.processor->process(data);
    const auto narrow = [&] {
        voice::VoiceDsp dsp;
        Audio result(256);
        const float* from[] = {input.data()};
        float* to[] = {result.data()};
        dsp.process(from, 1, to, 1, 256);
        return result;
    }();
    double error = 0.0;
    for (std::size_t i = 0; i < 256; ++i) error = std::max(error, std::abs(output[i] - narrow[i]));
    checks.expect(error < 1.0e-7 && error > 0.0, "64-bit audio matches 32-bit audio: %g", error);
    wide.close();
}

// Acts like JUCE: passes only the buses the plug-in declares, and processes in place. If the output
// bus goes missing, the input stays in the buffer and sounds like a plug-in stuck at unity gain.
// The expected gains are worked out here, not with VoiceDsp.
void test_output_gain(Checks& checks, IPluginFactory* factory) {
    checks.section("  Output gain through the declared buses");
    constexpr double kMinus6Db = 0.5011872336272722;  // 10^(-6/20)
    struct {
        SpeakerArrangement layout;
        int32 channels, frames;
    } inputs[] = {{SpeakerArr::kMono, 1, 128}, {SpeakerArr::kStereo, 2, 256}};
    for (auto& input : inputs) {
        Plugin plugin(factory);
        SpeakerArrangement stereo = SpeakerArr::kStereo;
        plugin.processor->setBusArrangements(&input.layout, 1, &stereo, 1);
        plugin.start();

        const auto declared = [&](BusDirection direction) {
            BusInfo info{};
            const bool exists = plugin.component->getBusCount(kAudio, direction) == 1 &&
                                plugin.component->getBusInfo(kAudio, direction, 0, info) == kResultTrue;
            return exists ? info.channelCount : 0;
        };
        AudioBusBuffers source, target;
        source.numChannels = declared(kInput);
        target.numChannels = declared(kOutput);
        checks.expect(source.numChannels == input.channels && target.numChannels == 2, "declares %d in, 2 out", input.channels);

        const auto frames = static_cast<std::size_t>(input.frames);
        const auto left = test_signal(frames), right = input.channels == 2 ? test_signal(frames, 0.1f) : left;
        Audio first, second;
        const auto block = [&](Changes* changes) {
            first = left;
            second = input.channels == 2 ? right : Audio(frames, 9.0f);
            float* buffers[] = {first.data(), second.data()};
            source.channelBuffers32 = target.channelBuffers32 = buffers;
            ProcessData data;
            data.numSamples = input.frames;
            data.numInputs = source.numChannels > 0 ? 1 : 0;
            data.numOutputs = target.numChannels > 0 ? 1 : 0;
            data.inputs = &source;
            data.outputs = &target;
            data.inputParameterChanges = changes;
            plugin.processor->process(data);
        };
        const auto send = [&](ParamID id, ParamValue value) {
            Changes changes;
            changes.add(id, {{0, value}});
            block(&changes);
        };
        const auto expect_gain = [&](double gain, const char* when) {
            for (int i = 0; i < 10; ++i) block(nullptr);  // at least 1280 samples; changes fade over 960
            bool match = true;
            for (std::size_t i = 0; i < frames; ++i)
                match &= std::abs(first[i] - gain * left[i]) < 1.0e-6 && std::abs(second[i] - gain * right[i]) < 1.0e-6;
            checks.expect(match, "%d in, 2 out, %s: gain %.6f and %.6f, expected %.6f", input.channels, when,
                          first[30] / left[30], second[30] / right[30], gain);
        };

        send(5, 0.0);  // Mix 0%, then Output -6 dB in the next block
        send(6, 0.6);
        expect_gain(kMinus6Db, "Mix 0%, Output -6 dB");
        const auto quiet = plugin.save();
        send(7, 1.0);
        expect_gain(1.0, "bypassed");
        send(7, 0.0);
        expect_gain(kMinus6Db, "bypass off again");
        send(6, 0.8);
        expect_gain(1.0, "Output 0 dB");
        plugin.restore(quiet);
        expect_gain(kMinus6Db, "-6 dB state restored");
        send(6, 0.8);
        expect_gain(1.0, "Output 0 dB after the restore");
        plugin.close();
    }
}

void test_all(Checks& checks, IPluginFactory* factory, bool count_allocations) {
    test_factory(checks, factory);
    test_parameters(checks, factory);
    test_buses(checks, factory);
    test_state(checks, factory);
    test_processing(checks, factory, count_allocations);
    test_buffers(checks, factory);
    test_output_gain(checks, factory);
}

}  // namespace

int wmain(int argc, wchar_t** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: patchtray_voice_plugin_tests <PatchTray Voice.vst3>\n");
        return 64;
    }
    Checks checks;
    checks.section("Compiled into this test");
    test_all(checks, GetPluginFactory(), true);

    checks.section("The built .vst3 file");
    const auto module = LoadLibraryW(argv[1]);
    if (checks.expect(module != nullptr, "the file loads (error %lu)", GetLastError())) {
        const auto find = [&](const char* name) { return reinterpret_cast<void*>(GetProcAddress(module, name)); };
        using Entry = bool(PLUGIN_API*)();
        using GetFactory = IPluginFactory*(PLUGIN_API*)();
        const auto init = reinterpret_cast<Entry>(find("InitDll"));
        const auto exit = reinterpret_cast<Entry>(find("ExitDll"));
        const auto get = reinterpret_cast<GetFactory>(find("GetPluginFactory"));
        if (checks.expect(init && exit && get && init(), "the standard entry points work")) {
            test_all(checks, get(), false);
            checks.expect(exit(), "the module closes");
        }
        FreeLibrary(module);
    }
    return checks.finish();
}
