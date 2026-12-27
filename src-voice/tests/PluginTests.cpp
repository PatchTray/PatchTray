// usage: patchtray_voice_plugin_tests <"PatchTray Voice.vst3">
//
// Drives the plug-in through its VST3 interfaces, as a host does, without a host application or
// an audio device.

#include "Checks.h"
#include "VoiceDsp.h"
#include "VoiceRouting.h"
#include "VoiceVersion.h"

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
#include <latch>
#include <limits>
#include <string>
#include <thread>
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

class Changes : public Stub<IParameterChanges> {
public:
    std::array<Queue, voice::kParamCount + 1> queues{};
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
        if (processor->setupProcessing(setup) != kResultOk || component->setActive(true) != kResultOk)
            return kResultFalse;
        return processor->setProcessing(true);
    }

    tresult start_legacy(double rate = 48000.0, int32 size = kSample32) {
        processor->setProcessing(false);
        component->setActive(false);
#if PATCHTRAY_VOICE_AI
        controller->setParamNormalized(8, 0.0);
#endif
        return start(rate, size);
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

Block process(Plugin& plugin, const Audio& left, const Audio& right, Changes* changes = nullptr,
              uint64 silent_inputs = 0) {
    Block block{Audio(left.size(), 9.0f), Audio(left.size(), 9.0f)};
    float* in[] = {const_cast<float*>(left.data()), const_cast<float*>(right.data())};
    float* out[] = {block.left.data(), block.right.data()};
    AudioBusBuffers input, output;
    input.numChannels = output.numChannels = 2;
    input.silenceFlags = silent_inputs;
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
                      std::string(info.subCategories) == "Fx|Vocals" && std::string(info.version) == VOICE_VERSION,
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
                    {"Bypass", "", 0.0, "Off"}, {"AI noise reduction", "", 1.0, "On"},
                    {"AI amount", "%", 0.75, "75"}};
    const auto count = static_cast<int32>(voice::kExposedCount);
    checks.expect(plugin.controller->getParameterCount() == count, "parameter count");
    for (int32 i = 0; i < count; ++i) {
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
        checks.expect(info.flags == (i == 6 ? ParameterInfo::kCanAutomate | ParameterInfo::kIsBypass :
                                      i == 7 ? 0 : ParameterInfo::kCanAutomate) &&
                          info.stepCount == (i == 6 || i == 7 ? 1 : 0),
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
    checks.expect(plugin.start_legacy(0.0) != kResultOk && plugin.start_legacy(std::nan("")) != kResultOk, "bad rates are refused");
    for (const double rate : {8000.0, 44100.0, 768000.0})
        checks.expect(plugin.start_legacy(rate) == kResultOk, "rate %.0f", rate);
    plugin.close();
}

void test_state(Checks& checks, IPluginFactory* factory) {
    checks.section("  State");
    Plugin plugin(factory);
    const auto defaults = plugin.save();
    constexpr auto bytes_expected = 8 + 8 * voice::kExposedCount;
    constexpr int version = PATCHTRAY_VOICE_AI ? 2 : 1;
    checks.expect(defaults.size() == bytes_expected && std::memcmp(defaults.data(), "PTV1", 4) == 0 &&
                      std::memcmp(defaults.data() + 4, &version, 4) == 0, "state magic, version and size");

    const double values[] = {1.0 / 3.0, 0.7, 0.123456789012345678, 0.9999999999999999, 5.0e-324, 0.1 + 0.2, 1.0};
    auto custom = defaults;
    std::memcpy(custom.data() + 8, values, sizeof(values));
    checks.expect(plugin.restore(custom) == kResultOk && plugin.save() == custom, "restores every bit");
    bool match = true;
    for (int i = 0; i < 7; ++i) match &= plugin.controller->getParamNormalized(static_cast<ParamID>(i + 1)) == values[i];
    checks.expect(match, "the controls follow a restore");

    // What a host does with one object that is both component and controller.
    MemoryStream controller_state;
    checks.expect(plugin.controller->getState(&controller_state) == kResultOk && controller_state.getSize() == bytes_expected, "controller state");
    controller_state.seek(0, IBStream::kIBSeekSet, nullptr);
    checks.expect(plugin.controller->setComponentState(&controller_state) == kResultOk && plugin.save() == custom,
                  "restoring it again changes nothing");

    const auto broken = [&](std::size_t at, const void* bytes, std::size_t size) {
        auto state = custom;
        std::memcpy(state.data() + at, bytes, size);
        return state;
    };
    const double nan = std::nan(""), high = 1.5, low = -0.1;
    const int32 newer = version + 1;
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

void test_restore_during_block(Checks& checks, IPluginFactory* factory) {
    checks.section("  Presets and an in-flight automation queue");
    Plugin plugin(factory);
    plugin.start();
    // The host may restore a preset on the UI thread while an older block is still
    // running. Only the test host waits, never the plug-in.
    struct PausedChanges final : Changes {
        std::latch entered{1}, resume{1};
        int32 PLUGIN_API getParameterCount() override {
            entered.count_down();
            resume.wait();
            return Changes::getParameterCount();
        }
    } old;
    old.add(6, {{17, 0.9}});
#if PATCHTRAY_VOICE_AI
    old.add(8, {{1, 1.0}});
    old.add(9, {{18, 0.08}});
#endif
    const auto signal = test_signal(256);
    const auto initial = plugin.save();
#if PATCHTRAY_VOICE_AI
    PausedChanges stale;
    stale.add(8, {{0, 1.0}});
    std::thread first([&] { process(plugin, signal, signal, &stale); });
    stale.entered.wait();
    plugin.controller->setParamNormalized(8, 0.0);
    stale.resume.count_down();
    first.join();
    const auto opted_out = plugin.save();
    double requested = 1.0;
    std::memcpy(&requested, opted_out.data() + 64, sizeof(requested));
    checks.expect(requested == 0.0 && plugin.controller->getParamNormalized(8) == requested,
                  "an in-flight queue cannot undo a newer controller opt-out");
    plugin.controller->setParamNormalized(8, 1.0);
#endif
    auto legacy = initial;
    legacy.resize(64);
    legacy[4] = 1;
    const double values[] = {0.0, 0.0, 0.0, 0.5, 0.0, 0.6, 0.0};
    std::memcpy(legacy.data() + 8, values, sizeof(values));
    std::thread audio([&] { process(plugin, signal, signal, &old); });
    old.entered.wait();
    // More than two restores also exercise reuse of the pending snapshot.
    const bool restored = plugin.restore(legacy) == kResultOk &&
                          plugin.restore(initial) == kResultOk &&
                          plugin.restore(legacy) == kResultOk;
    old.resume.count_down();
    audio.join();
    checks.expect(restored && plugin.save() == legacy, "old automation cannot rewrite a newer v1 restore");
    for (int i = 0; i < 14; ++i) process(plugin, signal, signal);
    const auto after = process(plugin, signal, signal);
    const auto offset = (256 - plugin.processor->getLatencySamples() % 256) % 256;
    checks.expect(std::abs(after.left[50] - signal[(50 + offset) % 256] * 0.50118723f) < 1.e-6f,
                  "the restored gain, not an earlier queue, reaches the sound");
    plugin.processor->setProcessing(false);
    plugin.component->setActive(false);
    checks.expect(plugin.start() == kResultOk && plugin.processor->getLatencySamples() == 0,
                  "v1 restored during processing stays opted out");
    Changes current;
    current.add(6, {{23, 0.2}});
    process(plugin, signal, signal, &current);
    const auto saved = plugin.save();
    double level = 0;
    std::memcpy(&level, saved.data() + 48, sizeof(level));
    checks.expect(level == 0.2 && plugin.controller->getParamNormalized(6) == level,
                  "the controller and saved state agree on subsequent automation");
    plugin.close();
}

void test_silence_flags(Checks& checks, IPluginFactory* factory) {
    checks.section("  Per-channel silence and exact bypass");
    Plugin plugin(factory);
    plugin.controller->setParamNormalized(7, 1.0);
    plugin.start();
    const auto input = test_signal(256);
    Block result;
    for (int i = 0; i < 9; ++i)
        result = process(plugin, input, input, nullptr, 1);
    checks.expect(result.silence == 1 && result.left == Audio(256) && result.right != Audio(256),
                  "a silent left channel cannot feed the delay or erase the right channel");

    // DAZ makes a floating-point comparison with zero miss these bits, even
    // though a fully bypassed host is entitled to the exact sample.
    const Audio tiny(256, std::numeric_limits<float>::denorm_min());
    const Audio zero(256, -0.0f);
    for (int i = 0; i < 9; ++i) result = process(plugin, tiny, zero);
    checks.expect(result.silence == 2 &&
                  std::memcmp(result.left.data(), tiny.data(), tiny.size() * sizeof(float)) == 0 &&
                  std::memcmp(result.right.data(), zero.data(), zero.size() * sizeof(float)) == 0,
                  "bypass flags match the actual buffer bits, including signed zero");
    plugin.close();
}

void test_host_boundaries(Checks& checks, IPluginFactory* factory) {
    checks.section("  Bus activation, signal gaps and sample formats");
    Plugin plugin(factory);
    ProcessSetup setup{kRealtime, kSample32, 256, 48000.0};
    auto activate = [&](bool in, bool out) {
        plugin.processor->setProcessing(false);
        plugin.component->setActive(false);
        checks.expect(plugin.processor->setupProcessing(setup) == kResultOk &&
                      plugin.component->activateBus(kAudio, kInput, 0, in) == kResultOk &&
                      plugin.component->activateBus(kAudio, kOutput, 0, out) == kResultOk &&
                      plugin.component->setActive(true) == kResultOk &&
                      plugin.processor->setProcessing(true) == kResultOk, "activate buses %d/%d", in, out);
    };
    const Audio zero(256), sentinel(256, 9.0f);
    const auto signal = test_signal(256);
    activate(false, true);
    auto block = process(plugin, signal, signal);
    for (int i = 0; i < 8; ++i) block = process(plugin, signal, signal);
    checks.expect(block.left == zero && block.right == zero && block.silence == 3,
                  "an inactive input is silent even with valid buffers");
    activate(true, false);
    block = process(plugin, signal, signal);
    checks.expect(block.left == sentinel && block.right == sentinel, "inactive output buffers are untouched");
    activate(true, true);
    SpeakerArrangement mono = SpeakerArr::kMono;
    checks.expect(plugin.processor->setBusArrangements(&mono, 1, &mono, 1) != kResultOk,
                  "the active channel layout stays fixed for the whole stream");
    SpeakerArrangement stereo = SpeakerArr::kStereo;
    plugin.processor->setBusArrangements(&stereo, 1, &stereo, 1);
    ProcessSetup wrong_width{kRealtime, kSample64, 256, 48000.0};
    checks.expect(plugin.processor->setupProcessing(wrong_width) != kResultOk,
                  "a running processor cannot change buffer precision");

    // An explicitly silent block is real input and must drain a buffered tail.
    // A missing channel instead disconnects the stream. Do not replay old speech later.
    const auto silent_after_gap = [&] {
        bool quiet = true;
        for (int i = 0; i < 9; ++i) {
            const auto b = process(plugin, zero, zero);
            quiet &= b.silence == 3 && b.left == zero && b.right == zero;
        }
        return quiet;
    };
    Audio first = sentinel, second = sentinel;
    float* channels[] = {first.data(), second.data()};
    AudioBusBuffers target;
    target.numChannels = 2;
    target.channelBuffers32 = channels;
    ProcessData data;
    data.numSamples = 256;
    data.numOutputs = 1;
    data.outputs = &target;
    process(plugin, signal, signal);
    plugin.processor->process(data);
    checks.expect(first == zero && second == zero && target.silenceFlags == 3 && silent_after_gap(),
                  "no input cannot replay the previous stream after reconnection");
    process(plugin, signal, signal);
    first = sentinel;
    channels[0] = first.data();
    channels[1] = nullptr;
    plugin.processor->process(data);
    checks.expect(first == zero && target.silenceFlags == 3 && silent_after_gap(),
                  "a partially disconnected output clears every writable channel and drops history");

    process(plugin, signal, signal);
    plugin.processor->setProcessing(false);
    plugin.processor->setProcessing(true);
    checks.expect(silent_after_gap(), "stopping clears delay and filter history even with AI disabled");

    // The canvas skips a zero-latency processor on bypass. It must not leave a
    // low-cut or presence filter ringing into the next live microphone block.
    plugin.start_legacy();
    void* routing = nullptr;
    if (checks.expect(plugin.component->queryInterface(voice::IVoiceRouting::iid, &routing) == kResultOk &&
                      routing, "host routing works with AI off")) {
        auto* route = static_cast<voice::IVoiceRouting*>(routing);
        route->routeBlock(false, false, 10);
        for (int gap = 0; gap < 3; ++gap) {
            process(plugin, signal, signal);
            const uint64 stream = gap == 2 ? 11 : 10;
            const auto render = route->routeBlock(gap == 0, gap == 1, stream);
            route->routeBlock(false, false, stream);
            checks.expect(!render && silent_after_gap(),
                          "no old filter audio after canvas bypass, mute or a stream change (%d)", gap);
        }
        route->release();
    }
    const auto saved = plugin.save();
    Changes change;
    change.add(6, {{0, 0.1}});
    data.numOutputs = 0;
    data.outputs = nullptr;
    data.inputParameterChanges = &change;
    data.symbolicSampleSize = -1;
    checks.expect(plugin.processor->process(data) != kResultOk && plugin.save() == saved,
                  "unknown sample type is refused before handling a queue");
    data.symbolicSampleSize = kSample64;
    checks.expect(plugin.processor->process(data) != kResultOk && plugin.save() == saved,
                  "buffers of a different width from setup are refused");
    data.numSamples = 0;
    checks.expect(plugin.processor->process(data) == kResultOk && plugin.save() != saved,
                  "a parameter-only flush needs no audio format");
    plugin.close();
}

void test_processing(Checks& checks, IPluginFactory* factory, bool count_allocations) {
    checks.section("  Processing");
    const auto left = test_signal(512), right = test_signal(512, 0.1f);

    // The plug-in must match the DSP on its own, with each change on its exact sample.
    Plugin plugin(factory);
    plugin.start_legacy();
    voice::VoiceDsp dsp;
    dsp.prepare(48000.0, voice::legacy_values());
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
    starts_bypassed.start_legacy();
    checks.expect(process(starts_bypassed, left, right).left == left, "bypass holds from the first sample");
    starts_bypassed.close();
}

void test_buffers(Checks& checks, IPluginFactory* factory) {
    checks.section("  Mono, 64-bit and missing buffers");
    const auto input = test_signal(256);
    Plugin plugin(factory);
    SpeakerArrangement mono = SpeakerArr::kMono, stereo = SpeakerArr::kStereo;
    plugin.processor->setBusArrangements(&mono, 1, &stereo, 1);
    plugin.start_legacy();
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
    checks.expect(wide.start_legacy(48000.0, kSample64) == kResultOk, "64-bit setup");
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
        plugin.start_legacy();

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

#if PATCHTRAY_VOICE_AI
class Handler final : public Stub<IComponentHandler> {
public:
    int changes = 0;
    tresult PLUGIN_API beginEdit(ParamID) override { return kResultOk; }
    tresult PLUGIN_API performEdit(ParamID, ParamValue) override { return kResultOk; }
    tresult PLUGIN_API endEdit(ParamID) override { return kResultOk; }
    tresult PLUGIN_API restartComponent(int32 flags) override {
        if (flags == kLatencyChanged) ++changes;
        return kResultOk;
    }
};

void test_ai(Checks& checks, IPluginFactory* factory, bool count_allocations) {
    checks.section("  AI setup, migration, delay and canvas routing");
    Handler handler;
    Plugin plugin(factory);
    plugin.controller->setComponentHandler(&handler);
    const auto initial = plugin.save();
    const auto latency = [&] { return plugin.processor->getLatencySamples(); };
    void* result = nullptr;
    if (!checks.expect(plugin.component->queryInterface(voice::IVoiceRouting::iid, &result) == kResultOk &&
                       result, "optional host routing interface")) {
        plugin.close();
        return;
    }
    auto* route = static_cast<voice::IVoiceRouting*>(result);
    auto legacy = initial;
    legacy.resize(64);
    legacy[4] = 1;
    const double saved_gain = 0.381;
    std::memcpy(legacy.data() + 48, &saved_gain, 8);
    checks.expect(plugin.restore(legacy) == kResultOk && plugin.controller->getParamNormalized(6) == saved_gain &&
                  plugin.controller->getParamNormalized(8) == 0 && plugin.controller->getParamNormalized(9) == .75 &&
                  plugin.save() == legacy, "unchanged v1 capture is byte-identical for unsaved checks");
    const auto current_format = [&] {
        const auto state = plugin.save();
        return state.size() == 80 && state[4] == 2;
    };
    checks.expect(plugin.restore({initial.begin(), initial.end() - 1}) == kResultFalse &&
                  plugin.save() == legacy, "invalid v2 does not change legacy capture format");
    plugin.controller->setParamNormalized(9, 0.35);
    const auto upgraded = plugin.save();
    checks.expect(current_format() && plugin.restore(upgraded) == kResultOk &&
                  plugin.controller->getParamNormalized(8) == 0 &&
                  plugin.controller->getParamNormalized(9) == 0.35, "v1 retains a new amount with AI off");
    plugin.controller->setParamNormalized(9, 0.75);
    checks.expect(current_format(), "v2 opt-out stays v2 at the default amount");
    plugin.restore(legacy);
    plugin.controller->setParamNormalized(8, 1);
    checks.expect(current_format() && plugin.restore(plugin.save()) == kResultOk &&
                  plugin.controller->getParamNormalized(8) == 1, "opting in from v1 stores the switch");
    plugin.restore(legacy);
    checks.expect(plugin.start() == kResultOk && latency() == 0 && plugin.processor->getTailSamples() == kNoTail,
                  "legacy uses no delay");
    const auto stop = [&] {
        plugin.processor->setProcessing(false);
        plugin.component->setActive(false);
    };
    stop();
    plugin.restore(initial);
    const auto invalid = [&](double number, std::size_t offset) {
        auto bad = initial;
        std::memcpy(bad.data() + offset, &number, 8);
        return plugin.restore(bad) == kResultFalse && plugin.save() == initial;
    };
    checks.expect(invalid(0.5, 64) && invalid(std::nan(""), 72) &&
                  invalid(std::numeric_limits<double>::infinity(), 64), "bad added fields change nothing");
    for (std::size_t n = 0; n < initial.size(); ++n)
        checks.expect(plugin.restore({initial.begin(), initial.begin() + n}) != kResultOk && plugin.save() == initial,
                      "truncated at %zu", n);

    const struct { int hz, delay; } formats[] = {
        {44100, 1457}, {96000, 3168}, {8000, 0}, {192000, 0}, {48000, 1440}};
    const auto audio = test_signal(512);
    const Audio zero(512);
    for (const auto [rate, delay] : formats) {
        ProcessSetup setup{kRealtime, kSample32, 512, static_cast<double>(rate)};
        const auto d = static_cast<uint32>(delay);
        checks.expect(plugin.processor->setupProcessing(setup) == kResultOk && latency() == d,
                      "latency ready before activation at %d", rate);
        SpeakerArrangement stereo = SpeakerArr::kStereo;
        checks.expect(plugin.processor->setBusArrangements(&stereo, 1, &stereo, 1) == kResultOk &&
                      plugin.component->setActive(true) == kResultOk &&
                      plugin.processor->setProcessing(true) == kResultOk && latency() == d &&
                      plugin.processor->getTailSamples() == (delay ? kInfiniteTail : kNoTail),
                      "frozen latency and separate tail at %d", rate);
        if (delay) {
            checks.expect(route->routeBlock(true, false, 1), "active canvas bypass still processes");
            Audio output;
            long allocated = 0;
            for (int n = 0; n < (delay + 1023) / 512; ++n) {
                const auto block = process(plugin, n ? zero : audio, zero);
                output.insert(output.end(), block.left.begin(), block.left.end());
                allocated += block.allocated;
                const bool emitted = 512 * (n + 1) > delay && 512 * n < delay + 512;
                checks.expect(block.silence == (emitted ? 2 : 3), "silence flags follow delayed sound");
            }
            checks.expect(std::equal(audio.begin(), audio.end(), output.begin() + delay) &&
                          std::all_of(output.begin(), output.begin() + delay, [](float s) { return s == 0; }),
                          "loaded bypass exactly delays the input by %d", delay);
            checks.expect(plugin.save() == initial && !route->noiseFault(), "canvas does not rewrite ID 7");
            if (count_allocations) checks.expect(allocated == 0, "no allocations in model process()");
        }
        stop();
    }

    plugin.start();
    route->routeBlock(true, false, 1);
    process(plugin, audio, audio);
    ProcessData empty;
    plugin.processor->process(empty);
    Changes parameters;
    parameters.add(9, {{0, 0.75}});
    empty.numSamples = 512;
    empty.inputParameterChanges = &parameters;
    plugin.processor->process(empty);  // no audio channels, only a parameter queue
    process(plugin, zero, zero);
    const auto drained = process(plugin, zero, zero);
    checks.expect(std::equal(audio.begin(), audio.begin() + 96, drained.left.begin() + 416),
                  "zero-frame and channel-free parameter flushes do not purge delayed signal");
    stop();
    plugin.start();
    route->routeBlock(false, false, 2);
    for (int i = 0; i < 7; ++i) process(plugin, audio, audio);
    route->routeBlock(true, false, 2);
    Block bypassed;
    for (int i = 0; i < 8; ++i) bypassed = process(plugin, audio, audio);
    checks.expect(bypassed.left[0] == audio[96] && bypassed.left[415] == audio[511] &&
                  bypassed.left[416] == audio[0] && plugin.save() == initial,
                  "live canvas bypass keeps the delay and the previous preset");
    route->routeBlock(true, true, 2);
    route->routeBlock(true, false, 2);
    checks.expect(process(plugin, zero, zero).silence == 3, "mute discards queued microphone audio");
    process(plugin, audio, audio);
    process(plugin, audio, audio);
    route->routeBlock(false, false, 3);
    checks.expect(process(plugin, zero, zero).silence == 3, "same-format restart cannot replay audio");
    plugin.controller->setParamNormalized(8, 0);
    checks.expect(handler.changes == 1 && route->needsRestart() && latency() == 1440,
                  "the main thread requests a restart without changing active delay");
    plugin.controller->setParamNormalized(8, 0);
    checks.expect(handler.changes == 1, "repeated request is idempotent");
    stop();
    checks.expect(plugin.start() == kResultOk && latency() == 0 && !route->needsRestart() &&
                  !route->routeBlock(true, false, 4), "opt-out removes the delay after restart");

    Changes changes;
    changes.add(8, {{0, 1.0}});
    changes.add(9, {{0, 0.12}});
    ProcessData flush;
    flush.inputParameterChanges = &changes;
    plugin.processor->process(flush);
    checks.expect(handler.changes == 1 && latency() == 0 && route->needsRestart(),
                  "a queue can only request a mode and never calls the controller");
    plugin.controller->setParamNormalized(8, 1.0);
    checks.expect(handler.changes == 2 && route->needsRestart(),
                  "a queue arriving before the controller cannot suppress the latency notification");
    plugin.controller->setParamNormalized(8, 1.0);
    checks.expect(handler.changes == 2, "queue-first request notifies once");
    const auto pending = plugin.save();
    stop();
    plugin.restore(pending);
    checks.expect(latency() == 1440,
                  "an inactive restore prepares the requested mode even after its queue arrived first");
    checks.expect(plugin.controller->getParamNormalized(9) == .12 && plugin.start() == kResultOk &&
                  latency() == 1440, "saved request and amount are restored");
    plugin.restore(legacy);
    checks.expect(route->needsRestart() && handler.changes == 3 && latency() == 1440,
                  "an active v1 restore requests a latency change");
    process(plugin, audio, audio);
    stop();
    checks.expect(plugin.start() == kResultOk && latency() == 0 && !route->needsRestart(),
                  "a restored opt-out takes effect on reactivation");
    stop();
    checks.expect(plugin.start(88200) == kResultOk, "unsupported rate setup");
    plugin.controller->setParamNormalized(8, 1.0);
    checks.expect(!route->needsRestart() && latency() == 0 && handler.changes == 3,
                  "changing the preference at an unsupported rate cannot request a spurious restart");
    route->release();
    plugin.controller->setComponentHandler(nullptr);
    checks.expect(plugin.close() == 0, "host route reference released");
}
#endif

void test_all(Checks& checks, IPluginFactory* factory, bool count_allocations) {
    test_factory(checks, factory);
    test_parameters(checks, factory);
    test_buses(checks, factory);
    test_state(checks, factory);
    test_restore_during_block(checks, factory);
    test_host_boundaries(checks, factory);
    test_silence_flags(checks, factory);
    test_processing(checks, factory, count_allocations);
    test_buffers(checks, factory);
    test_output_gain(checks, factory);
#if PATCHTRAY_VOICE_AI
    test_ai(checks, factory, count_allocations);
#endif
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
