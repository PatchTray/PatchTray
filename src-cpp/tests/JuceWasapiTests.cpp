// Runs the copy of JUCE's WASAPI code that PatchJuceWasapi.cmake generates for
// the engine, on Windows audio objects that exist only in this file. It covers
// the way from a device scan to the endpoints that are really opened.
//
// CoCreateInstance is renamed before any JUCE header is read, so this code has no
// way to reach a real endpoint. The JUCE classes are compiled under another name,
// so they cannot replace the engine's own copy when both are linked.
//
// The cases are listed and run by DeviceCatalogTests.cpp.

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef UNICODE
#define UNICODE 1
#endif
#ifndef _UNICODE
#define _UNICODE 1
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <objbase.h>
#include <mmreg.h>

static HRESULT patchtray_fake_co_create(REFCLSID, LPUNKNOWN, DWORD, REFIID,
                                        void** out);
#define CoCreateInstance patchtray_fake_co_create

#define JUCE_CORE_INCLUDE_COM_SMART_PTR 1
#define JUCE_CORE_INCLUDE_NATIVE_HEADERS 1
#define JUCE_EVENTS_INCLUDE_WIN32_MESSAGE_WINDOW 1
#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_devices/audio_io/juce_SampleRateHelpers.cpp>

namespace juce {
// Takes the place of juce::SystemAudioVolume, which the file also defines.
struct PatchTrayTestVolume {
    static float getGain();
    static bool setGain(float);
    static bool isMuted();
    static bool setMuted(bool);
};
}  // namespace juce

#define WasapiClasses PatchTrayTestWasapiClasses
#define SystemAudioVolume PatchTrayTestVolume
#include "patchtray_WASAPI_windows.cpp"
#undef SystemAudioVolume
#define patchtray patchtray_test_copy
#include "../src/juce/WasapiEndpointIds.inl"
#undef patchtray

#include "../src/engine/HeadphoneMonitor.h"
#include "../src/engine/IndependentDuplexDevice.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <iterator>
#include <memory>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <vector>

namespace patchtray::engine_device {
std::unordered_map<std::string, juce::String> wasapi_creation_tokens(
    const juce::StringArray& names, const juce::StringArray& ids);
}  // namespace patchtray::engine_device

namespace {

using juce::ComBaseClassHelper;
using WasapiType = juce::WasapiClasses::WASAPIAudioIODeviceType;
using Ids = std::vector<std::string>;

#define PT_REQUIRE(expression)                                              \
    do {                                                                    \
        if (!(expression))                                                  \
            throw std::runtime_error(std::string(__FILE__) + ':' +          \
                                     std::to_string(__LINE__) +             \
                                     ": requirement failed: " #expression); \
    } while (false)

// --- The fake machine --------------------------------------------------------

constexpr UINT32 kBufferFrames = 1056;

struct Endpoint {
    std::string id;
    std::string name;
    bool input = false;
    bool has_name = true;  // false: Windows cannot supply it
};

struct Machine {
    std::vector<Endpoint> endpoints;
    std::string default_output;
    std::string default_input;
    // By endpoint ID, sorted: whose audio client was created, and which of them
    // was prepared for streaming.
    Ids touched;
    Ids streaming;
};
Machine machine;

void note(Ids& ids, const std::string& id) {
    const auto place = std::lower_bound(ids.begin(), ids.end(), id);
    if (place == ids.end() || *place != id) ids.insert(place, id);
}

LPWSTR com_string(const std::string& text) {
    const std::wstring wide(text.begin(), text.end());  // ASCII only
    const auto bytes = (wide.size() + 1) * sizeof(wchar_t);
    auto* copy = static_cast<LPWSTR>(CoTaskMemAlloc(bytes));
    std::memcpy(copy, wide.c_str(), bytes);
    return copy;
}

struct RenderClient final : ComBaseClassHelper<juce::IAudioRenderClient> {
    JUCE_COMRESULT GetBuffer(UINT32, BYTE** data) override {
        *data = reinterpret_cast<BYTE*>(samples.data());
        return S_OK;
    }
    JUCE_COMRESULT ReleaseBuffer(UINT32, DWORD) override { return S_OK; }
    std::vector<float> samples = std::vector<float>(kBufferFrames * 2);
};

struct CaptureClient final : ComBaseClassHelper<juce::IAudioCaptureClient> {
    JUCE_COMRESULT GetBuffer(BYTE**, UINT32* frames, DWORD*, UINT64*,
                             UINT64*) override {
        *frames = 0;
        return MAKE_HRESULT(0, 0x889, 0x001);  // AUDCLNT_S_BUFFER_EMPTY
    }
    JUCE_COMRESULT ReleaseBuffer(UINT32) override { return S_OK; }
    JUCE_COMRESULT GetNextPacketSize(UINT32* frames) override {
        *frames = 0;
        return S_OK;
    }
};

// Two channels of 32-bit float at 48 kHz, 10 ms per block.
struct AudioClient final : ComBaseClassHelper<juce::IAudioClient> {
    explicit AudioClient(std::string endpoint_id) : id(std::move(endpoint_id)) {}

    JUCE_COMRESULT Initialize(juce::AUDCLNT_SHAREMODE, DWORD,
                              juce::REFERENCE_TIME, juce::REFERENCE_TIME,
                              const WAVEFORMATEX*, LPCGUID) override {
        note(machine.streaming, id);
        return S_OK;
    }
    JUCE_COMRESULT GetBufferSize(UINT32* frames) override {
        *frames = kBufferFrames;
        return S_OK;
    }
    JUCE_COMRESULT GetStreamLatency(juce::REFERENCE_TIME* latency) override {
        *latency = 0;
        return S_OK;
    }
    JUCE_COMRESULT GetCurrentPadding(UINT32* frames) override {
        *frames = kBufferFrames;
        return S_OK;
    }
    JUCE_COMRESULT IsFormatSupported(juce::AUDCLNT_SHAREMODE,
                                     const WAVEFORMATEX* format,
                                     WAVEFORMATEX** closest) override {
        if (closest != nullptr) *closest = nullptr;
        const bool supported = format->nChannels == 2 &&
                               format->nSamplesPerSec == 48000 &&
                               format->wBitsPerSample == 32;
        return supported ? S_OK : MAKE_HRESULT(1, 0x889, 0x008);
    }
    JUCE_COMRESULT GetMixFormat(WAVEFORMATEX** format) override {
        auto* mix = static_cast<WAVEFORMATEX*>(CoTaskMemAlloc(sizeof(WAVEFORMATEX)));
        *mix = {WAVE_FORMAT_IEEE_FLOAT, 2, 48000, 384000, 8, 32, 0};
        *format = mix;
        return S_OK;
    }
    JUCE_COMRESULT GetDevicePeriod(juce::REFERENCE_TIME* usual,
                                   juce::REFERENCE_TIME* least) override {
        *usual = 100000;
        *least = 30000;
        return S_OK;
    }
    JUCE_COMRESULT Start() override { return S_OK; }
    JUCE_COMRESULT Stop() override { return S_OK; }
    JUCE_COMRESULT Reset() override { return S_OK; }
    JUCE_COMRESULT SetEventHandle(HANDLE) override { return S_OK; }
    JUCE_COMRESULT GetService(REFIID wanted, void** service) override {
        *service = nullptr;
        if (wanted == __uuidof(juce::IAudioRenderClient)) {
            *service = static_cast<juce::IAudioRenderClient*>(new RenderClient);
        } else if (wanted == __uuidof(juce::IAudioCaptureClient)) {
            *service = static_cast<juce::IAudioCaptureClient*>(new CaptureClient);
        }
        return *service != nullptr ? S_OK : E_NOINTERFACE;
    }

    const std::string id;
};

struct PropertyStore final : ComBaseClassHelper<juce::IPropertyStore> {
    explicit PropertyStore(Endpoint source) : endpoint(std::move(source)) {}
    JUCE_COMRESULT GetCount(DWORD*) override { return E_NOTIMPL; }
    JUCE_COMRESULT GetAt(DWORD, PROPERTYKEY*) override { return E_NOTIMPL; }
    JUCE_COMRESULT GetValue(const PROPERTYKEY&, PROPVARIANT* value) override {
        if (!endpoint.has_name) return E_ACCESSDENIED;
        value->vt = VT_LPWSTR;
        value->pwszVal = com_string(endpoint.name);
        return S_OK;
    }
    JUCE_COMRESULT SetValue(const PROPERTYKEY&, const PROPVARIANT&) override {
        return E_NOTIMPL;
    }
    JUCE_COMRESULT Commit() override { return E_NOTIMPL; }
    const Endpoint endpoint;
};

struct Device final : ComBaseClassHelper<juce::IMMDevice, juce::IMMEndpoint> {
    explicit Device(Endpoint source) : endpoint(std::move(source)) {}
    JUCE_COMRESULT Activate(REFIID wanted, DWORD, PROPVARIANT*,
                            void** client) override {
        *client = nullptr;
        if (wanted != __uuidof(juce::IAudioClient)) return E_NOINTERFACE;
        note(machine.touched, endpoint.id);
        *client = static_cast<juce::IAudioClient*>(new AudioClient(endpoint.id));
        return S_OK;
    }
    JUCE_COMRESULT OpenPropertyStore(DWORD, juce::IPropertyStore** store) override {
        *store = new PropertyStore(endpoint);
        return S_OK;
    }
    JUCE_COMRESULT GetId(LPWSTR* id) override {
        *id = com_string(endpoint.id);
        return S_OK;
    }
    JUCE_COMRESULT GetState(DWORD* state) override {
        *state = juce::DEVICE_STATE_ACTIVE;
        return S_OK;
    }
    JUCE_COMRESULT GetDataFlow(juce::EDataFlow* flow) override {
        *flow = endpoint.input ? juce::eCapture : juce::eRender;
        return S_OK;
    }
    const Endpoint endpoint;
};

// JUCE declares this interface without an ID, so the helper does not fit.
struct DeviceCollection final : juce::IMMDeviceCollection {
    virtual ~DeviceCollection() = default;
    JUCE_COMRESULT QueryInterface(REFIID, void**) override { return E_NOINTERFACE; }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++references; }
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG left = --references;
        if (left == 0) delete this;
        return left;
    }
    JUCE_COMRESULT GetCount(UINT* count) override {
        *count = static_cast<UINT>(endpoints.size());
        return S_OK;
    }
    JUCE_COMRESULT Item(UINT index, juce::IMMDevice** device) override {
        *device = new Device(endpoints.at(index));
        return S_OK;
    }
    const std::vector<Endpoint> endpoints = machine.endpoints;
    ULONG references = 1;
};

struct Enumerator final : ComBaseClassHelper<juce::IMMDeviceEnumerator> {
    JUCE_COMRESULT EnumAudioEndpoints(juce::EDataFlow, DWORD,
                                      juce::IMMDeviceCollection** all) override {
        *all = new DeviceCollection;
        return S_OK;
    }
    JUCE_COMRESULT GetDefaultAudioEndpoint(juce::EDataFlow flow, juce::ERole,
                                           juce::IMMDevice** device) override {
        *device = nullptr;
        const auto& wanted = flow == juce::eCapture ? machine.default_input
                                                    : machine.default_output;
        for (const auto& endpoint : machine.endpoints) {
            if (endpoint.id == wanted) *device = new Device(endpoint);
        }
        return *device != nullptr ? S_OK : E_FAIL;
    }
    JUCE_COMRESULT GetDevice(LPCWSTR, juce::IMMDevice**) override { return E_FAIL; }
    JUCE_COMRESULT RegisterEndpointNotificationCallback(
        juce::IMMNotificationClient*) override {
        return S_OK;
    }
    JUCE_COMRESULT UnregisterEndpointNotificationCallback(
        juce::IMMNotificationClient*) override {
        return S_OK;
    }
};

// --- Helpers -----------------------------------------------------------------

struct Table {
    juce::StringArray names;
    juce::StringArray ids;
    std::unordered_map<std::string, juce::String> tokens;
};

// What the engine knows about one direction after a scan.
Table table_of(const WasapiType& type, bool input) {
    Table table;
    table.names = type.getDeviceNames(input);
    PT_REQUIRE(patchtray_test_copy::juce_wasapi_endpoint_ids(type, input,
                                                             table.ids));
    table.tokens =
        patchtray::engine_device::wasapi_creation_tokens(table.names, table.ids);
    return table;
}

// Creates a device and returns the endpoints it took hold of.
Ids created_with(WasapiType& type, const juce::String& output,
                 const juce::String& input) {
    machine.touched.clear();
    const std::unique_ptr<juce::AudioIODevice> device(
        type.createDevice(output, input));
    PT_REQUIRE((device != nullptr) == !machine.touched.empty());
    return machine.touched;
}

// One usable endpoint per direction, each next to one without a name.
void add_nameless_neighbours(bool nameless_first) {
    machine = {};
    const std::vector<Endpoint> usable{{"headphones", "Headphones", false},
                                       {"mic", "Mic", true}};
    const std::vector<Endpoint> nameless{{"secret-out", "", false, false},
                                         {"secret-mic", "", true, true}};
    const auto& first = nameless_first ? nameless : usable;
    const auto& second = nameless_first ? usable : nameless;
    machine.endpoints = first;
    machine.endpoints.insert(machine.endpoints.end(), second.begin(),
                             second.end());
    if (nameless_first) {
        machine.default_output = "secret-out";
        machine.default_input = "secret-mic";
    }
}

}  // namespace

static HRESULT patchtray_fake_co_create(REFCLSID, LPUNKNOWN, DWORD, REFIID,
                                        void** out) {
    *out = static_cast<juce::IMMDeviceEnumerator*>(new Enumerator);
    return S_OK;
}

// --- An empty name leaves that direction out -------------------------------------
void patchtray_test_juce_wasapi_omitted_direction() {
    for (const bool nameless_first : {false, true}) {
        add_nameless_neighbours(nameless_first);
        WasapiType type(juce::WASAPIDeviceMode::shared);
        type.scanForDevices();
        // Both lists contain an empty name, so an empty request could match it.
        PT_REQUIRE(type.getDeviceNames(false).contains(""));
        PT_REQUIRE(type.getDeviceNames(true).contains(""));

        PT_REQUIRE(created_with(type, "Headphones", {}) == Ids{"headphones"});
        PT_REQUIRE(created_with(type, {}, "Mic") == Ids{"mic"});
        PT_REQUIRE((created_with(type, "Headphones", "Mic") ==
                    Ids{"headphones", "mic"}));
        PT_REQUIRE(created_with(type, {}, {}).empty());

        const std::unique_ptr<juce::AudioIODevice> playback(
            type.createDevice("Headphones", {}));
        PT_REQUIRE(playback->getOutputChannelNames().size() == 2);
        PT_REQUIRE(playback->getInputChannelNames().isEmpty());

        // The nameless endpoints get no token, so they are never requested.
        for (const bool input : {false, true}) {
            const auto table = table_of(type, input);
            PT_REQUIRE(table.tokens.size() == 1);
            PT_REQUIRE(table.tokens.contains(input ? "mic" : "headphones"));
        }
    }
}

// --- The engine's own single-direction devices -------------------------------------
void patchtray_test_juce_wasapi_engine_devices() {
    for (const bool nameless_first : {false, true}) {
        add_nameless_neighbours(nameless_first);
        WasapiType type(juce::WASAPIDeviceMode::shared);
        type.scanForDevices();
        {
            // The headphone copy only plays.
            patchtray::HeadphoneMonitorRequest request;
            request.enabled = true;
            request.token = "1";
            request.output_endpoint_id = "headphones";
            request.source_channels = {0, 1};
            const std::atomic<std::uint64_t> epoch{0};
            patchtray::HeadphoneMonitor monitor(request, epoch, 0);
            machine.touched.clear();
            machine.streaming.clear();
            PT_REQUIRE(monitor.open(type, "Headphones", 48000.0, 480));
            PT_REQUIRE(machine.touched == Ids{"headphones"});
            PT_REQUIRE(machine.streaming == Ids{"headphones"});
        }
        {
            // An independent route opens one device per direction.
            patchtray::IndependentRouteStats stats;
            juce::String error;
            machine.touched.clear();
            machine.streaming.clear();
            const auto route = patchtray::IndependentDuplexDevice::create(
                type, "Mic", "Headphones",
                patchtray::BridgeLatencyProfile::balanced, stats, error);
            PT_REQUIRE(route != nullptr);
            juce::BigInteger stereo;
            stereo.setRange(0, 2, true);
            PT_REQUIRE(route->open(stereo, stereo, 48000.0, 0).isEmpty());
            PT_REQUIRE((machine.touched == Ids{"headphones", "mic"}));
            PT_REQUIRE((machine.streaming == Ids{"headphones", "mic"}));
            route->close();
        }
    }
}

// --- Names that already look numbered ------------------------------------------------
void patchtray_test_juce_wasapi_colliding_numbers() {
    for (const bool input : {false, true}) {
        machine = {};
        machine.endpoints = {{"own", "HDMI (2)", input},
                             {"a", "HDMI", input},
                             {"b", "HDMI", input}};
        WasapiType type(juce::WASAPIDeviceMode::shared);
        type.scanForDevices();
        const auto table = table_of(type, input);
        PT_REQUIRE((table.names ==
                    juce::StringArray{"HDMI (2)", "HDMI", "HDMI (2) (2)"}));
        PT_REQUIRE(table.tokens.size() == 3);
        for (const auto& [id, token] : table.tokens) {
            PT_REQUIRE((input ? created_with(type, {}, token)
                              : created_with(type, token, {})) == Ids{id});
        }

        // A device that left after the scan is not replaced by its namesake.
        machine.endpoints.pop_back();
        const auto& gone = table.tokens.at("b");
        PT_REQUIRE((input ? created_with(type, {}, gone)
                          : created_with(type, gone, {}))
                       .empty());
        machine.endpoints.push_back({"replacement", "HDMI", input});
        PT_REQUIRE((input ? created_with(type, {}, gone)
                          : created_with(type, gone, {}))
                       .empty());
    }
}

// --- Every list of up to four outputs, through JUCE's scan -----------------------------
void patchtray_test_juce_wasapi_every_small_list() {
    const std::array<std::string, 4> names{"HDMI", "HDMI (2)", "HDMI (2) (2)",
                                           ""};
    WasapiType type(juce::WASAPIDeviceMode::shared);
    int lists = 0;
    int renumbered = 0;
    for (int count = 0; count <= 4; ++count) {
        for (int code = 0; code < 1 << (2 * count); ++code) {
            for (int standard = -1; standard < count; ++standard) {
                machine = {};
                for (int i = 0; i < count; ++i) {
                    const auto& name =
                        names[static_cast<std::size_t>(code >> (2 * i) & 3)];
                    machine.endpoints.push_back(
                        {"id" + std::to_string(i), name, false, !name.empty()});
                }
                machine.default_output = "id" + std::to_string(standard);
                type.scanForDevices();
                const auto table = table_of(type, false);
                ++lists;

                // Every name leads to its own endpoint, so only an endpoint
                // without a name can be missing.
                for (const auto& endpoint : machine.endpoints) {
                    const auto token = table.tokens.find(endpoint.id);
                    if (token == table.tokens.end()) {
                        PT_REQUIRE(!endpoint.has_name);
                        continue;
                    }
                    const int found = table.names.indexOf(token->second);
                    PT_REQUIRE(table.ids[found] == juce::String(endpoint.id));
                }

                // Only names that JUCE leaves repeated are changed.
                juce::StringArray shipped;
                for (const auto& id : table.ids) {
                    const auto endpoint = std::find_if(
                        machine.endpoints.begin(), machine.endpoints.end(),
                        [&id](const auto& e) { return id == juce::String(e.id); });
                    shipped.add(endpoint->name);
                }
                shipped.appendNumbersToDuplicates(false, false);
                for (int i = 0; i < shipped.size(); ++i) {
                    if (shipped.indexOf(shipped[i]) == i) {
                        PT_REQUIRE(table.names[i] == shipped[i]);
                    } else {
                        PT_REQUIRE(!shipped.contains(table.names[i]));
                        ++renumbered;
                    }
                }
            }
        }
    }
    PT_REQUIRE(lists == 1 + 4 * 2 + 16 * 3 + 64 * 4 + 256 * 5);
    PT_REQUIRE(renumbered > 0);
}
