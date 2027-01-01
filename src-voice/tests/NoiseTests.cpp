// Synthetic buffers only. These tests exercise the same model and CPU dispatch as the DLL.
#include "Checks.h"
#include "RNNoiseBridge.h"
#include "VoiceDsp.h"

#include <rnnoise.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <limits>
#include <memory>
#include <numbers>
#include <random>
#include <vector>

#include <xmmintrin.h>

using namespace patchtray::voice;

// Count direct C calls in the network objects, including the very first non-silent hop.
// C++ allocations are counted separately by Checks.h. No system-wide interception.
static unsigned direct_calls = 0;
static unsigned history_calls = 0, recurrent_calls = 0, analyze_calls = 0, convolve_calls = 0;
static unsigned detect_calls = 0, synthesize_calls = 0;
extern "C" {
void rnn_pitch_search(const float*, float*, int, int, int*);
decltype(rnn_pitch_search) voice_reference_pitch_search;
decltype(voice_network_prepare_convolution) voice_checked_prepare_convolution;
decltype(voice_network_prepare_recurrent) voice_checked_prepare_recurrent;
decltype(voice_network_analyze) voice_checked_analyze;
decltype(voice_network_convolve) voice_checked_convolve;
decltype(voice_network_detect) voice_checked_detect;
decltype(voice_network_synthesize) voice_checked_synthesize;
void voice_network_prepare_convolution(VoiceNetwork* network) {
    history_calls++;
    voice_checked_prepare_convolution(network);
}
void voice_network_prepare_recurrent(VoiceNetwork* network) {
    recurrent_calls++;
    voice_checked_prepare_recurrent(network);
}
void voice_network_analyze(VoiceNetwork* network, const float samples[2][voice_hop]) {
    analyze_calls++;
    voice_checked_analyze(network, samples);
}
void voice_network_convolve(VoiceNetwork* network) {
    convolve_calls++;
    voice_checked_convolve(network);
}
void voice_network_detect(VoiceNetwork* network) {
    detect_calls++;
    voice_checked_detect(network);
}
void voice_network_synthesize(VoiceNetwork* network, float samples[2][voice_hop]) {
    synthesize_calls++;
    voice_checked_synthesize(network, samples);
}

void* voice_test_malloc(std::size_t n) { ++direct_calls; return std::malloc(n); }
void* voice_test_calloc(std::size_t n, std::size_t size) { ++direct_calls; return std::calloc(n, size); }
void* voice_test_realloc(void* p, std::size_t n) { ++direct_calls; return std::realloc(p, n); }
void voice_test_free(void* p) { ++direct_calls; std::free(p); }
int voice_test_printf(const char*, ...) { ++direct_calls; return -1; }
int voice_test_fprintf(FILE*, const char*, ...) { ++direct_calls; return -1; }
}

namespace {
using Audio = std::vector<float>;
using Stereo = std::array<Audio, 2>;
struct Format { int rate, delay; };
constexpr Format formats[] = {{44100, 1457}, {48000, 1440}, {96000, 3168}};

Values neutral() {
    auto v = default_values();
    v[kLowCut] = v[kGate] = v[kCompress] = 0.0;
    return v;
}

Audio noise(int size) {
    std::mt19937 rng(8935);
    Audio result(size);
    for (auto& sample : result) sample = static_cast<float>(rng() % 65536) / 131072.0f - 0.25f;
    return result;
}

double power(const Audio& x, int start, int end) {
    double energy = 0;
    for (int i = start; i < end; ++i) energy += static_cast<double>(x[i]) * x[i];
    return energy / (end - start);
}

struct Edit { int offset; Param param; double value; };
constexpr Edit edits[] = {
    {0, kGate, 0.3}, {1, kLowCut, 0.9}, {7, kLowCut, 0.0}, {479, kNoiseAmount, 0.2},
    {480, kOutputLevel, 0.2}, {480, kOutputLevel, 0.7}, {480, kPresence, 1.0},
    {481, kMix, 0.3}, {711, kBypass, 1.0}, {980, kBypass, 0.0}, {2021, kCompress, 1.0},
    {3311, kMix, 0.8}, {3455, kGate, 1.0}, {3456, kLowCut, 0.6}, {3839, kOutputLevel, 0.95},
    {4121, kNoiseAmount, 0.9}, {5380, kPresence, 0.1}, {8900, kMix, 1.0},
    {9091, kNoiseReduction, 0.0} // the running timeline must not change
};

Stereo render(Checks& checks, Format format, const Values& values, const Stereo& input,
              int block, int channels = 2, bool automate = false, bool in_place = false) {
    const int size = static_cast<int>(input[0].size());
    Stereo output{Audio(size), Audio(size)};
    if (in_place) output = input;
    VoiceDsp dsp;
    checks.expect(dsp.prepare(format.rate, values), "prepare at %d", format.rate);
    const int latency = dsp.latency();
    std::mt19937 rng(51);
    std::size_t event = 0;
    const auto before = allocations.load();
    const auto c_before = direct_calls;
    const auto mxcsr = _mm_getcsr();
    for (int pos = 0; pos < size;) {
        int n = std::min(size - pos, block == 0 ? 1 + static_cast<int>(rng() % 1701) : block);
        if (automate) {
            while (event < std::size(edits) && edits[event].offset == pos) {
                const auto& e = edits[event++];
                if (e.param != kNoiseAmount || values[kNoiseAmount] != 0.0) dsp.set(e.param, e.value);
            }
            if (event < std::size(edits)) n = std::min(n, edits[event].offset - pos);
        }
        const auto& source = in_place ? output : input;
        const float* from[] = {source[0].data() + pos, source[1].data() + pos};
        float* to[] = {output[0].data() + pos, output[1].data() + pos};
        dsp.process(from, channels, to, 2, n);
        pos += n;
    }
    checks.expect(c_before == direct_calls, "no direct C heap or logging calls at %d", format.rate);
    checks.expect(allocations == before && !dsp.faulted() && mxcsr == _mm_getcsr(),
                  "no C++ allocation or fault, host FP mode restored at %d", format.rate);
    checks.expect(dsp.latency() == latency, "latency is immutable during rendering");
    return output;
}

void timeline(Checks& checks, Format f) {
    const auto [rate, delay] = f;
    const int count = rate / 2;
    const auto signal = noise(count);
    Stereo input{signal, signal};
    for (int i = 2 * delay + 7; i < count; ++i) input[1][i] *= -0.25f;
    const auto reference = render(checks, f, default_values(), input, count, 2, true);
    for (const int n : {0, 1, 7, 32, 64, 128, 256, 441, 479, 480, 481, 3249}) {
        const auto partitioned = render(checks, f, default_values(), input, n, 2, true, n % 2 == 0);
        checks.expect(reference == partitioned, "same samples, block %d at %d", n, rate);
    }
    // Amount zero uses the aligned post-cut signal. A running copy with AI disabled is
    // an exact oracle for every delayed target, ramp, detector and filter history.
    auto v = default_values();
    v[kNoiseAmount] = 0;
    const auto delayed = render(checks, f, v, input, 0, 2, true);
    v[kNoiseReduction] = 0;
    const auto legacy = render(checks, f, v, input, 37, 2, true);
    for (int c = 0; c < 2; ++c) {
        checks.expect(std::all_of(delayed[c].begin(), delayed[c].begin() + delay, [](float x) { return x == 0; }) &&
                      std::memcmp(delayed[c].data() + delay, legacy[c].data(), (count - delay) * sizeof(float)) == 0,
                      "exact delayed automation including interrupted fades, %d Hz ch %d", rate, c);
    }

    auto dry = default_values();
    dry[kMix] = 0;
    const auto mix = render(checks, f, dry, input, 0);
    checks.expect(std::equal(signal.begin(), signal.end() - delay, mix[0].begin() + delay),
                  "Mix zero at %d samples", delay);
    auto wet = neutral();
    wet[kNoiseAmount] = 1.0;
    for (const int phase : {0, 1, 13, 36, 93, 135, 189, 213}) {
        Stereo impulses{Audio(rate / 5), Audio(rate / 5)};
        const int at = rate / 10 + phase;
        impulses[0][at] = impulses[1][at] = .75f;
        const auto result = render(checks, f, wet, impulses, 256, 1);
        const auto peak = std::max_element(result[0].begin(), result[0].end(),
                                            [](float a, float b) { return std::abs(a) < std::abs(b); });
        checks.expect(peak - result[0].begin() == at + delay, "model impulse at %d phase %d, lag %td",
                      rate, phase, peak - result[0].begin() - at);
    }
}

template <class Sample>
void bypass(Checks& checks, Format f) {
    auto v = neutral();
    v[kMix] = 0.0;
    v[kOutputLevel] = 0.0;
    const int fade = f.rate / 50, offset = 483;
    const int end = fade + offset;
    std::vector<Sample> x(end + f.delay + 12, Sample{0.5});
    x[end] = std::numeric_limits<Sample>::max();
    x[end + 1] = -x[end];
    x[end + 2] = std::numeric_limits<Sample>::denorm_min();
    x[end + 3] = -Sample{0};
    x[end + 4] = std::numeric_limits<Sample>::quiet_NaN();
    x[end + 5] = std::numeric_limits<Sample>::infinity();
    auto y = x;
    VoiceDsp dsp;
    checks.expect(dsp.prepare(f.rate, v) && dsp.latency() == f.delay, "bypass delay");
    const Sample* input[] = {y.data()};
    Sample* output[] = {y.data()};
    dsp.process(input, 1, output, 1, offset);
    dsp.set(kBypass, 1.0);
    input[0] += offset;
    output[0] += offset;
    dsp.process(input, 1, output, 1, static_cast<int>(x.size()) - offset);
    checks.expect(y[f.delay + end - 2] < Sample{0.5} && y[f.delay + end - 1] == Sample{0.5},
                  "exact 20 ms bypass fade at %d", f.rate);
    checks.expect(std::memcmp(y.data() + f.delay + end, x.data() + end, 4 * sizeof(Sample)) == 0 &&
                  y[f.delay + end + 4] == 0 && y[f.delay + end + 5] == 0,
                  "unclamped finite %zu-bit delayed bypass and invalid samples", 8 * sizeof(Sample));
    dsp.reset(f.rate, v);
    std::fill(y.begin(), y.end(), Sample{0});
    checks.expect(dsp.process(input, 1, output, 1, static_cast<int>(x.size()) - offset) == 0,
                  "a reset cannot leak a prior stream");
}

void channels(Checks& checks, Format f) {
    Audio signal = noise(f.rate);
    std::fill_n(signal.begin(), f.rate / 10, 0.f);
    Stereo x{signal, signal};
    const auto mono = render(checks, f, default_values(), x, 127, 1);
    const auto both = render(checks, f, default_values(), x, 509);
    checks.expect(mono == both && mono[0] == mono[1], "mono, dual mono and 1 to 2 at %d", f.rate);
    for (float ratio : {0.0f, 0.25f, -1.0f}) {
        for (int i = 0; i < f.rate; ++i) x[1][i] = signal[i] * ratio;
        const auto linked = render(checks, f, default_values(), x, 0);
        double worst = 0;
        for (int i = 0; i < f.rate; ++i)
            worst = std::max(worst, std::abs(static_cast<double>(linked[1][i] - ratio * linked[0][i])));
        checks.expect(worst < 1.e-6 && power(linked[0], f.rate / 2, f.rate) > 1.e-6,
                      "linked stereo at %d, ratio %.2f error %g", f.rate, ratio, worst);
    }
    x[0].assign(f.rate, 0);
    x[1] = signal;
    const auto panned = render(checks, f, default_values(), x, 191);
    checks.expect(power(panned[0], 0, f.rate) == 0 && power(panned[1], f.rate / 2, f.rate) > 1.e-6,
                  "a silent lead-in cannot discard right-only speech");
    auto v = neutral();
    const auto partial = render(checks, f, v, x, 0, 2);
    v[kNoiseAmount] = 1;
    const auto full = render(checks, f, v, x, 0, 2);
    const auto attenuation = [&](const Stereo& y) {
        return 10 * std::log10(power(y[1], f.rate / 2, f.rate) / power(signal, f.rate / 2, f.rate));
    };
    const double db75 = attenuation(partial), db100 = attenuation(full);
    std::printf("  %d Hz stationary noise, right-only: %.2f dB at 75%%, %.2f dB at 100%%\n", f.rate, db75, db100);
    checks.expect(db75 < -5.0 && db100 < db75 - 3, "suppression is working with gate and compressor off");
}

// Compare the staged mono path with the pinned library's full-frame entry
// point. Both use the same CPU dispatch and weights. Include a long pause so
// that cached recurrent products survive several hops with no state updates.
void reference_network(Checks& checks) {
    std::unique_ptr<VoiceNetwork, decltype(&voice_network_destroy)> network{
        voice_network_create(), voice_network_destroy};
    std::unique_ptr<DenoiseState, decltype(&rnnoise_destroy)> reference{
        rnnoise_create(nullptr), rnnoise_destroy};
    if (!checks.expect(network && reference, "prepare reference and staged networks")) return;
    constexpr int hops = 64;
    const auto source = noise(hops * voice_hop);
    float input[2][voice_hop]{}, output[2][voice_hop]{}, expected[voice_hop]{};
    float peak = 0, error = 0;
    bool finite = true;
    for (int hop = 0; hop < hops; ++hop) {
        voice_network_prepare_convolution(network.get());
        voice_network_prepare_recurrent(network.get());
        for (int i = 0; i < voice_hop; ++i) {
            const int pos = hop * voice_hop + i;
            const double phase = 2 * std::numbers::pi * 153.0 * pos / 48000;
            const float sample = 4000.f * static_cast<float>(std::sin(phase)) + 500.f * source[pos];
            input[0][i] = input[1][i] = hop < 4 || (hop >= 20 && hop < 40) ? 0.f : sample;
        }
        rnnoise_process_frame(reference.get(), expected, input[0]);
        voice_network_analyze(network.get(), input);
        voice_network_convolve(network.get());
        voice_network_detect(network.get());
        voice_network_synthesize(network.get(), output);
        for (int i = 0; i < voice_hop; ++i) {
            finite &= std::isfinite(expected[i]) && std::isfinite(output[0][i]);
            peak = std::max(peak, std::abs(expected[i]));
            error = std::max(error, std::abs(expected[i] - output[0][i]));
        }
    }
    // PCM16 scale. The original gain decay uses a double-precision epsilon.
    checks.expect(finite && peak > 1.0f && error < 0.02f,
                  "staged vs. original RNNoise, peak %g, error %g", peak, error);
}

// Compare with the unmodified Xiph pitch search built into the same test
// library. Low amplitudes and nearly tied, repeating peaks are sensitive
// to changing the order of the floating-point operations.
void pitch_search(Checks& checks) {
    constexpr int frame = 960, max_period = 768, range = max_period - 3 * 60;
    constexpr int size = (frame + max_period) / 2;
    const auto samples = noise(size * 192);
    std::array<float, size> input{};
    for (int trial = 0; trial < 192; ++trial) {
        const int period = 3 + (trial * 43) % (range / 2 - 3);
        for (int i = 0; i < size; ++i) {
            const float x = samples[trial * size + i];
            switch (trial % 6) {
                case 0: input[i] = trial ? x : 0.f; break;
                case 1: input[i] = i % period == 0 ? 1.f : 0.f; break;
                case 2: input[i] = x * 1.e-12f; break;
                case 3: input[i] = i < period ? x : input[i - period]; break;
                case 4: input[i] = i < period ? x : input[i - period] + x * 1.e-7f; break;
                default: input[i] = i < trial ? x : 0.f; break;
            }
        }
        auto copy = input;
        int expected = -1, actual = -1;
        voice_reference_pitch_search(copy.data() + max_period / 2, copy.data(), frame, range, &expected);
        rnn_pitch_search(input.data() + max_period / 2, input.data(), frame, range, &actual);
        checks.expect(expected == actual && input == copy,
                      "pitch search trial %d, expected %d, got %d", trial, expected, actual);
    }
}

// Omitting the optional early pass uses the original full convolutions.
// Compare both paths exactly, including a linked channel that has never
// heard sound, a mono-to-stereo transition, and a reset after preparation.
void convolution_history(Checks& checks) {
    std::unique_ptr<VoiceNetwork, decltype(&voice_network_destroy)> full{
        voice_network_create(), voice_network_destroy};
    std::unique_ptr<VoiceNetwork, decltype(&voice_network_destroy)> split{
        voice_network_create(), voice_network_destroy};
    if (!checks.expect(full && split, "prepare convolution reference")) return;
    constexpr int hops = 96;
    const auto source = noise(hops * voice_hop);
    float input[2][voice_hop]{}, early[2][voice_hop]{}, expected[2][voice_hop]{};
    auto render_hop = [&](VoiceNetwork* network, float out[2][voice_hop]) {
        voice_network_prepare_recurrent(network);
        voice_network_analyze(network, input);
        voice_network_convolve(network);
        voice_network_detect(network);
        voice_network_synthesize(network, out);
    };
    for (int hop = 0; hop < hops; ++hop) {
        if (hop == 48) {
            voice_network_prepare_convolution(split.get());
            voice_network_reset(split.get());
            voice_network_reset(full.get());
        }
        for (int i = 0; i < voice_hop; ++i) {
            const int pos = hop * voice_hop + i;
            const float sample = 6000.f * source[pos];
            input[0][i] = hop < 4 || (hop >= 48 && hop < 76) ? 0.f : sample;
            if (hop < 16) input[1][i] = input[0][i];
            else if (hop < 36) input[1][i] = 0.f;
            else input[1][i] = 3000.f * source[source.size() - 1 - pos];
        }
        voice_network_prepare_convolution(split.get());
        render_hop(split.get(), early);
        render_hop(full.get(), expected);
        checks.expect(std::memcmp(early, expected, sizeof(early)) == 0,
                      "exact convolution history at hop %d", hop);
    }
}

void staged_hops(Checks& checks) {
    constexpr Format f{96000, 3168};
    constexpr int size = 9600;
    auto values = neutral();
    values[kNoiseAmount] = 1.0;
    VoiceDsp dsp;
    if (!checks.expect(dsp.prepare(f.rate, values), "prepare staged stream")) return;
    Stereo input{noise(size), noise(size)}, output{Audio(size), Audio(size)};
    std::reverse(input[1].begin(), input[1].end());

    // Sweep every alignment, including boundaries inside the detector. Analysis
    // must never share a 64-sample callback with the GRUs, nor the first convolution
    // with synthesis. Count the calls on the real network without a wall clock.
    for (int offset = 0; offset < 64; ++offset) {
        dsp.reset(f.rate, values);
        history_calls = recurrent_calls = analyze_calls = convolve_calls = detect_calls = synthesize_calls = 0;
        const auto process = [&](int start, int count) {
            const float* from[] = {input[0].data() + start, input[1].data() + start};
            float* to[] = {output[0].data() + start, output[1].data() + start};
            dsp.process(from, 2, to, 2, count);
        };
        if (offset != 0) process(0, offset);
        for (int start = offset; start < 3 * 960 + 128; start += 64) {
            const auto analysis_and_detection = analyze_calls + detect_calls;
            const auto convolution_and_synthesis = convolve_calls + synthesize_calls;
            process(start, 64);
            const auto expected = [end = start + 64](int first) {
                return end <= first ? 0u : 1u + (end - first - 1) / 960;
            };
            checks.expect(history_calls == expected(238) && recurrent_calls == expected(478) &&
                          analyze_calls == expected(958) && convolve_calls == expected(962) &&
                          detect_calls == expected(1022) && synthesize_calls == expected(1026) &&
                          analyze_calls + detect_calls <= analysis_and_detection + 1 &&
                          convolve_calls + synthesize_calls <= convolution_and_synthesis + 1,
                          "96 kHz network stages in 64 samples at %d", start);
        }
    }

    // Stop a linked stereo stream on either side of each stage. Restart with
    // fresh input and compare the complete result, including the first wet hop.
    const float* from[] = {input[0].data(), input[1].data()};
    float* to[] = {output[0].data(), output[1].data()};
    for (const int channels : {1, 2}) {
        const auto fresh = render(checks, f, values, input, 64, channels);
        for (const int cut : {238, 239, 478, 479, 958, 959, 960, 962, 963,
                              1022, 1023, 1024, 1026, 1027}) {
            const auto before = allocations.load();
            const auto calls = direct_calls;
            dsp.reset(f.rate, values);
            dsp.process(from, 2, to, 2, 4 * 960 + cut);
            dsp.reset(f.rate, values);
            dsp.process(from, channels, to, 2, size);
            checks.expect(output == fresh && !dsp.faulted() && dsp.latency() == f.delay,
                          "96 kHz restart at offset %d, %d channels", cut, channels);
            checks.expect(allocations == before && direct_calls == calls,
                          "no heap or logging during staged reset at offset %d", cut);
        }
    }
}

void guards(Checks& checks) {
    for (double rate : {8000., 16000., 47999.99, 88200., 192000., 768000.}) {
        VoiceDsp dsp;
        checks.expect(dsp.prepare(rate, default_values()) && dsp.latency() == 0, "fallback at %g", rate);
    }
    auto input = noise(72000);
    for (int i = 0; i < 4800; i += 4) {
        input[i] = std::numeric_limits<float>::max();
        input[i + 1] = std::numeric_limits<float>::lowest();
        input[i + 2] = std::numeric_limits<float>::infinity();
        input[i + 3] = std::numeric_limits<float>::quiet_NaN();
    }
    const auto y = render(checks, formats[1], default_values(), {input, input}, 1);
    checks.expect(std::all_of(y[0].begin(), y[0].end(), [](float x) { return std::isfinite(x) && std::abs(x) <= kLimit; }),
                  "bounded and finite above full scale");
    checks.expect(power(y[0], 48000, 72000) > 1.e-6, "live audio recovers");
}
}  // namespace

int main() {
    Checks checks;
    checks.section("RNNoise Little, real streaming model");
    for (const auto format : formats) {
        timeline(checks, format);
        bypass<float>(checks, format);
        bypass<double>(checks, format);
        channels(checks, format);
    }
    reference_network(checks);
    pitch_search(checks);
    convolution_history(checks);
    staged_hops(checks);
    guards(checks);
    checks.expect(direct_calls > 0, "C call counter saw setup and teardown");
    return checks.finish();
}
