// Tests of the signal path alone. No VST3, no audio device: every signal is computed here.

#include "Checks.h"
#include "VoiceDsp.h"

#include <bit>
#include <cmath>
#include <cstring>
#include <limits>
#include <numbers>
#include <random>
#include <vector>

#include <xmmintrin.h>

using namespace patchtray::voice;

namespace {

using Audio = std::vector<float>;

constexpr double kRates[] = {8000.0, 16000.0, 44100.0, 48000.0, 96000.0, 192000.0, 768000.0};

double db(double gain) { return 20.0 * std::log10(gain); }
double from_db(double value) { return std::pow(10.0, value / 20.0); }

// Every control set so that it does nothing.
Values neutral() {
    Values values = legacy_values();
    values[kLowCut] = values[kGate] = values[kCompress] = 0.0;
    return values;
}

Values with(Values values, Param param, double plain) {
    values[param] = to_normalized(param, plain);
    return values;
}

Audio tone(double rate, double hz, double amplitude, double seconds) {
    Audio audio(static_cast<std::size_t>(rate * seconds));
    for (std::size_t i = 0; i < audio.size(); ++i)
        audio[i] = static_cast<float>(
            amplitude * std::sin(2.0 * std::numbers::pi * hz * static_cast<double>(i) / rate));
    return audio;
}

Audio noise(std::size_t frames, float amplitude, unsigned seed) {
    std::mt19937 random(seed);
    Audio audio(frames);
    for (auto& sample : audio)
        sample = amplitude * (static_cast<float>(random() >> 8) / 8388608.0f - 1.0f);
    return audio;
}

Audio run(VoiceDsp& dsp, const Audio& input) {
    Audio output(input.size());
    const float* in[] = {input.data()};
    float* out[] = {output.data()};
    dsp.process(in, 1, out, 1, static_cast<int>(input.size()));
    return output;
}

Audio run(double rate, const Values& values, const Audio& input) {
    VoiceDsp dsp;
    dsp.prepare(rate, values);
    return run(dsp, input);
}

// Size of the `hz` component in `seconds` of audio from `start`, relative to `amplitude`, in dB.
double level(const Audio& audio, double rate, double hz, double amplitude, double start, double seconds) {
    const auto first = static_cast<std::size_t>(start * rate);
    const auto count = static_cast<std::size_t>(seconds * rate);
    double sine = 0.0, cosine = 0.0;
    for (std::size_t i = first; i < first + count; ++i) {
        const double phase = 2.0 * std::numbers::pi * hz * static_cast<double>(i) / rate;
        sine += audio[i] * std::sin(phase);
        cosine += audio[i] * std::cos(phase);
    }
    return db(2.0 * std::hypot(sine, cosine) / static_cast<double>(count) / amplitude);
}

// Settled gain for a tone, in dB.
double tone_gain(double rate, const Values& values, double hz, double amplitude) {
    const auto output = run(rate, values, tone(rate, hz, amplitude, 1.5));
    return level(output, rate, hz, amplitude, 1.0, 0.5);
}

bool near(double value, double expected, double tolerance) {
    return std::abs(value - expected) <= tolerance;
}

double peak(const Audio& audio) {
    double result = 0.0;
    for (const float sample : audio) result = std::max(result, std::abs(static_cast<double>(sample)));
    return result;
}

bool same_bits(const Audio& a, const Audio& b) {
    return a.size() == b.size() && std::memcmp(a.data(), b.data(), a.size() * sizeof(float)) == 0;
}

void test_parameters(Checks& checks) {
    checks.section("Parameters: ranges, defaults and text");
    const struct {
        Param param;
        double plain;
        const char* text;
        const char* low;
        const char* high;
    } expected[] = {
        {kLowCut, 80.0, "80", "Off", "220"},  {kGate, -60.0, "-60", "Off", "-30"},
        {kCompress, 25.0, "25", "0", "100"},  {kPresence, 0.0, "0.0", "-6.0", "6.0"},
        {kMix, 100.0, "100", "0", "100"},     {kOutputLevel, 0.0, "0.0", "-24.0", "6.0"},
        {kBypass, 0.0, "Off", "Off", "On"},
        {kNoiseReduction, 1.0, "On", "Off", "On"}, {kNoiseAmount, 75.0, "75", "0", "100"},
    };
    for (const auto& e : expected) {
        const double normalized = kSpecs[e.param].default_normalized;
        checks.expect(to_plain(e.param, normalized) == e.plain, "default of %d", int(e.param));
        // Hosts such as JUCE store float.
        checks.expect(to_plain(e.param, static_cast<float>(normalized)) == e.plain,
                      "float default of %d is exact", int(e.param));
        checks.expect(to_text(e.param, normalized) == e.text && to_text(e.param, 0.0) == e.low &&
                          to_text(e.param, 1.0) == e.high,
                      "text of %d", int(e.param));
        for (int i = 0; i <= 100; ++i) {
            const auto text = to_text(e.param, i / 100.0);
            const auto parsed = from_text(e.param, text);
            // The gate's lowest threshold is its Off position.
            const auto same = text == "-80" ? std::string("Off") : text;
            checks.expect(parsed && to_text(e.param, *parsed) == same, "text of %d survives a round trip at %d",
                          int(e.param), i);
        }
    }
    const auto minimum = from_text(kLowCut, "20 Hz");
    checks.expect(minimum && *minimum > 0 && to_text(kLowCut, *minimum) == "20" &&
                  to_plain(kLowCut, static_cast<float>(*minimum)) == 20.0 &&
                  to_normalized(kLowCut, 0) == 0, "20 Hz selects the lowest cutoff and Off remains distinct");
    for (const auto control : {kBypass, kNoiseReduction}) {
        checks.expect(to_plain(control, 0.4999) == 0 && to_plain(control, 0.5) == 1 &&
                      to_normalized(control, 0.49) == 0 && to_normalized(control, 0.51) == 1,
                      "host, text and DSP agree at switch %d's midpoint", int(control));
    }
    checks.expect(from_text(kLowCut, " 120 hz ") == to_normalized(kLowCut, 120.0), "unit is accepted");
    checks.expect(from_text(kOutputLevel, "+3dB") == to_normalized(kOutputLevel, 3.0), "plus sign is accepted");
    checks.expect(from_text(kOutputLevel, "900") == 1.0, "text is limited to the range");
    checks.expect(from_text(kGate, "OFF") == 0.0, "Off is accepted");
    for (const char* bad : {"", "abc", "3 Hz", "nan", "inf", "off", "+-2", "++1"})
        checks.expect(!from_text(kOutputLevel, bad), "'%s' is refused", bad);
    checks.expect(clamp_normalized(std::nan("")) == 0.0 && clamp_normalized(7.0) == 1.0, "clamping");
}

void test_neutral(Checks& checks) {
    checks.section("Neutral settings, 0% mix and silence");
    const auto input = noise(48000, 0.9f, 1);
    checks.expect(same_bits(run(48000.0, neutral(), input), input), "neutral settings change nothing");

    Values extreme = neutral();
    extreme[kLowCut] = extreme[kGate] = extreme[kCompress] = extreme[kPresence] = 1.0;
    checks.expect(same_bits(run(48000.0, with(extreme, kMix, 0.0), input), input),
                  "0%% mix returns the input");

    const Audio silence(4800, 0.0f);
    for (const auto& values : {legacy_values(), extreme}) {
        VoiceDsp dsp;
        dsp.prepare(48000.0, values);
        Audio output(silence.size(), 1.0f);
        const float* in[] = {silence.data()};
        float* out[] = {output.data()};
        checks.expect(dsp.process(in, 1, out, 1, 4800) == 0 && peak(output) == 0.0, "silence stays silent");
        run(dsp, tone(48000.0, 100.0, 0.8, 0.5));
        run(dsp, Audio(48000 * 2, 0.0f));
        checks.expect(peak(run(dsp, silence)) == 0.0, "sound decays to true silence");
    }
}

void test_low_cut(Checks& checks) {
    checks.section("Low cut");
    for (const double rate : kRates) {
        for (const double hz : {40.0, 80.0, 220.0}) {
            const auto values = with(neutral(), kLowCut, hz);
            const double gain = tone_gain(rate, values, hz, 0.25);
            checks.expect(near(gain, -3.01, 0.05), "%.0f Hz at rate %.0f: %.2f dB", hz, rate, gain);
        }
        const auto values = with(neutral(), kLowCut, 80.0);
        const double rumble = tone_gain(rate, values, 20.0, 0.25);
        const double voice = tone_gain(rate, values, 1000.0, 0.25);
        checks.expect(near(rumble, -24.1, 0.2), "rumble at rate %.0f: %.2f dB", rate, rumble);
        checks.expect(near(voice, 0.0, 0.05), "voice at rate %.0f: %.2f dB", rate, voice);
    }
}

void test_gate(Checks& checks) {
    checks.section("Gate");
    const auto values = with(neutral(), kGate, -50.0);
    for (const double rate : kRates) {
        const double below = tone_gain(rate, values, 500.0, from_db(-60.0));
        const double far_below = tone_gain(rate, values, 500.0, from_db(-90.0));
        const double above = tone_gain(rate, values, 500.0, from_db(-40.0));
        checks.expect(near(below, -10.0, 0.5), "10 dB under at rate %.0f: %.2f dB", rate, below);
        checks.expect(near(far_below, -18.0, 0.1), "floor at rate %.0f: %.2f dB", rate, far_below);
        checks.expect(near(above, 0.0, 0.01), "10 dB over at rate %.0f: %.2f dB", rate, above);

        // A word, then room noise 20 dB under the threshold.
        VoiceDsp dsp;
        dsp.prepare(rate, values);
        run(dsp, tone(rate, 500.0, 0.25, 0.5));
        const double room = from_db(-70.0);
        const auto after = run(dsp, tone(rate, 500.0, room, 2.0));
        const double held = level(after, rate, 500.0, room, 0.10, 0.05);
        const double closing = level(after, rate, 500.0, room, 0.40, 0.05);
        const double closed = level(after, rate, 500.0, room, 1.90, 0.05);
        checks.expect(held > -0.1, "stays open between words at rate %.0f: %.2f dB", rate, held);
        checks.expect(closing < -2.0 && closing > -14.0, "closes gradually at rate %.0f: %.2f dB", rate, closing);
        checks.expect(near(closed, -18.0, 0.2), "closes fully at rate %.0f: %.2f dB", rate, closed);
        // A word only just over the threshold: without the hold this would already be closing.
        VoiceDsp soft;
        soft.prepare(rate, values);
        run(soft, tone(rate, 500.0, from_db(-45.0), 0.5));
        const double pause = level(run(soft, tone(rate, 500.0, room, 0.2)), rate, 500.0, room, 0.08, 0.04);
        checks.expect(pause > -0.1, "holds through a short pause at rate %.0f: %.2f dB", rate, pause);
        // The next word opens it within a few milliseconds.
        const auto word = run(dsp, tone(rate, 500.0, 0.25, 0.1));
        const double opened = level(word, rate, 500.0, 0.25, 0.02, 0.02);
        checks.expect(opened > -0.5, "opens quickly at rate %.0f: %.2f dB", rate, opened);
    }
    checks.expect(near(tone_gain(48000.0, legacy_values(), 500.0, from_db(-50.0)), 0.0, 0.1),
                  "the default leaves quiet speech alone");
}

void test_compressor(Checks& checks) {
    checks.section("Compress");
    for (const double rate : kRates) {
        const double full = tone_gain(rate, with(neutral(), kCompress, 100.0), 500.0, from_db(-8.0));
        checks.expect(near(full, -15.0, 0.4), "100%% at -8 dBFS, rate %.0f: %.2f dB", rate, full);
        const double gentle = tone_gain(rate, with(neutral(), kCompress, 25.0), 500.0, from_db(-8.0));
        checks.expect(near(gentle, -3.1, 0.2), "25%% at -8 dBFS, rate %.0f: %.2f dB", rate, gentle);
        const double quiet = tone_gain(rate, with(neutral(), kCompress, 100.0), 500.0, from_db(-40.0));
        checks.expect(near(quiet, 0.0, 0.001), "quiet speech at rate %.0f: %.3f dB", rate, quiet);

        // Recovery takes the same time at every rate.
        VoiceDsp dsp;
        dsp.prepare(rate, with(neutral(), kCompress, 100.0));
        run(dsp, tone(rate, 500.0, from_db(-8.0), 0.5));
        const auto after = run(dsp, tone(rate, 500.0, 0.01, 0.5));
        const double recovering = level(after, rate, 500.0, 0.01, 0.20, 0.02);
        // 20 dB over the threshold, falling through a 30 ms detector and a 120 ms release.
        checks.expect(near(recovering, -3.52, 0.05), "recovery at rate %.0f: %.2f dB", rate, recovering);
    }
    double previous = 0.0;
    for (int percent = 0; percent <= 100; percent += 10) {
        const double gain = tone_gain(48000.0, with(neutral(), kCompress, percent), 500.0, 0.5);
        checks.expect(percent == 0 ? gain > -0.001 : gain < previous - 0.2,
                      "%d%% compresses more: %.2f dB", percent, gain);
        previous = gain;
    }
    // Gate and compressor only ever turn down, sample by sample.
    const auto input = noise(96000, 1.0f, 2);
    for (const double amount : {0.1, 0.5, 1.0}) {
        Values values = neutral();
        values[kGate] = values[kCompress] = amount;
        values[kMix] = 0.7;
        const auto output = run(48000.0, values, input);
        bool louder = false;
        for (std::size_t i = 0; i < input.size(); ++i)
            louder |= std::abs(output[i]) > std::abs(input[i]);
        checks.expect(!louder, "dynamics never add level at %.1f", amount);
    }
}

void test_levels(Checks& checks) {
    checks.section("Presence, mix, output and starting sound");
    for (const double rate : {44100.0, 48000.0, 96000.0, 192000.0}) {
        for (const double amount : {-6.0, -2.0, 3.0, 6.0}) {
            const auto values = with(neutral(), kPresence, amount);
            const double centre = tone_gain(rate, values, 4000.0, 0.1);
            const double bass = tone_gain(rate, values, 150.0, 0.1);
            checks.expect(near(centre, amount, 0.05), "presence %+.0f at rate %.0f: %.2f dB", amount, rate, centre);
            checks.expect(near(bass, 0.0, 0.1), "presence leaves lows at rate %.0f: %.2f dB", rate, bass);
        }
    }
    for (const double amount : {-24.0, -6.0, 6.0})
        checks.expect(near(tone_gain(48000.0, with(neutral(), kOutputLevel, amount), 500.0, 0.1), amount, 0.001),
                      "output %+.0f dB", amount);
    // Half the signal at -15 dB, half untouched.
    const double half = tone_gain(48000.0, with(with(neutral(), kCompress, 100.0), kMix, 50.0), 500.0, from_db(-8.0));
    checks.expect(near(half, db(0.5 + 0.5 * from_db(-15.0)), 0.3), "50%% mix: %.2f dB", half);

    const double start = peak(run(48000.0, legacy_values(), tone(48000.0, 200.0, 0.5, 0.5)));
    checks.expect(start <= 0.5, "the default never starts louder than the input: %.3f", start);
    Values loudest = neutral();
    loudest[kLowCut] = loudest[kPresence] = loudest[kOutputLevel] = 1.0;
    Audio square = tone(48000.0, 90.0, 1.0, 1.0);
    for (auto& sample : square) sample = sample < 0.0f ? -1.0f : 1.0f;
    checks.expect(peak(run(48000.0, loudest, square)) < 0.75 * kLimit, "full scale never meets the limit");
}

template <class Sample>
void test_bypass_exact(Checks& checks) {
    std::vector<Sample> input{Sample{0}, -Sample{0}, std::numeric_limits<Sample>::max(),
                              std::numeric_limits<Sample>::lowest(), std::numeric_limits<Sample>::denorm_min(),
                              std::numeric_limits<Sample>::min(), Sample(1.0) / 3, Sample(-40)};
    std::mt19937 random(3);
    for (int i = 0; i < 5000; ++i) input.push_back(Sample(random()) / Sample(2147483648.0) - 1);
    Values values{};
    values.fill(1.0);  // original controls at maximum, including bypass
    values[kNoiseReduction] = 0.0;
    VoiceDsp dsp;
    dsp.prepare(48000.0, values);
    std::vector<Sample> output(input.size());
    const Sample* in[] = {input.data()};
    Sample* out[] = {output.data()};
    dsp.process(in, 1, out, 1, static_cast<int>(input.size()));
    checks.expect(std::memcmp(input.data(), output.data(), input.size() * sizeof(Sample)) == 0,
                  "bypassed audio is bit-identical (%zu-byte samples)", sizeof(Sample));
}

void test_bypass(Checks& checks) {
    checks.section("Bypass");
    test_bypass_exact<float>(checks);
    test_bypass_exact<double>(checks);

    VoiceDsp dsp;
    Values values = with(legacy_values(), kOutputLevel, -24.0);
    dsp.prepare(48000.0, values);
    const auto input = tone(48000.0, 100.0, 0.5, 0.5);
    const auto processed = run(dsp, input);
    dsp.set(kBypass, 1.0);
    const auto bypassed = run(dsp, input);
    checks.expect(std::memcmp(input.data() + 960, bypassed.data() + 960, (input.size() - 960) * sizeof(float)) == 0,
                  "bit-identical 20 ms after switching");
    dsp.set(kBypass, 0.0);
    const auto back = run(dsp, input);
    checks.expect(near(level(back, 48000.0, 100.0, 0.5, 0.1, 0.1), level(processed, 48000.0, 100.0, 0.5, 0.4, 0.1), 0.05),
                  "processing resumes where it was");
}

void test_smooth(Checks& checks) {
    checks.section("Smooth changes");
    // 100 Hz moves at most 1.3% of its peak per sample, 2.6% at +6 dB. A hard switch would be
    // many times that.
    for (const double amplitude : {0.25, 0.01}) {
        for (std::size_t p = 0; p < kParamCount; ++p) {
            VoiceDsp dsp;
            Values values = with(with(legacy_values(), kOutputLevel, -12.0), kGate, -30.0);
            if (p == kOutputLevel) values = legacy_values();
            values[p] = 0.0;
            dsp.prepare(48000.0, values);
            const auto input = tone(48000.0, 100.0, amplitude, 2.0);
            Audio output;
            for (std::size_t start = 0; start < input.size(); start += 4801) {
                dsp.set(static_cast<Param>(p), (start / 4801) % 2 == 0 ? 0.0 : 1.0);
                const auto end = std::min(input.size(), start + 4801);
                const auto part = run(dsp, Audio(input.begin() + static_cast<long long>(start),
                                                 input.begin() + static_cast<long long>(end)));
                output.insert(output.end(), part.begin(), part.end());
            }
            double step = 0.0;
            for (std::size_t i = 1; i < output.size(); ++i)
                step = std::max(step, std::abs(static_cast<double>(output[i]) - output[i - 1]));
            checks.expect(step < 0.035 * amplitude, "parameter %zu at %.2f: largest step %.4f of peak", p, amplitude,
                          step / amplitude);
        }
    }
}

void test_blocks_and_channels(Checks& checks) {
    checks.section("Block sizes, automation timing and channels");
    const std::size_t frames = 48000;
    const auto left = noise(frames, 0.5f, 4);
    const auto right = noise(frames, 0.2f, 5);
    // Moves a control every 1000 samples, whatever the block size.
    const auto render = [&](int block, bool in_place) {
        VoiceDsp dsp;
        dsp.prepare(48000.0, legacy_values());
        std::mt19937 random(6), sizes(static_cast<unsigned>(block) + 7);
        std::array<Audio, 2> output{in_place ? left : Audio(frames), in_place ? right : Audio(frames)};
        for (std::size_t position = 0; position < frames;) {
            if (position % 1000 == 0) dsp.set(static_cast<Param>(random() % kVersion1Count), (random() % 1001) / 1000.0);
            std::size_t count = block > 0 ? static_cast<std::size_t>(block) : 1 + sizes() % 700;
            count = std::min({count, frames - position, 1000 - position % 1000});
            const float* in[] = {in_place ? output[0].data() + position : left.data() + position,
                                 in_place ? output[1].data() + position : right.data() + position};
            float* out[] = {output[0].data() + position, output[1].data() + position};
            dsp.process(in, 2, out, 2, static_cast<int>(count));
            position += count;
        }
        return output;
    };
    const auto reference = render(1000, false);
    for (const int block : {1, 32, 441, 0}) {
        const auto other = render(block, false);
        checks.expect(same_bits(reference[0], other[0]) && same_bits(reference[1], other[1]),
                      "identical output with block size %d", block);
    }
    const auto shared = render(64, true);
    checks.expect(same_bits(reference[0], shared[0]) && same_bits(reference[1], shared[1]), "works in place");

    Values values = legacy_values();
    values[kCompress] = 1.0;
    const auto mono = run(48000.0, values, left);
    const auto stereo = [&](const Audio& second, int ins) {
        VoiceDsp dsp;
        dsp.prepare(48000.0, values);
        std::array<Audio, 2> output{Audio(frames), Audio(frames)};
        const float* in[] = {left.data(), second.data()};
        float* out[] = {output[0].data(), output[1].data()};
        dsp.process(in, ins, out, 2, static_cast<int>(frames));
        return output;
    };
    const auto twin = stereo(left, 2);
    checks.expect(same_bits(mono, twin[0]) && same_bits(mono, twin[1]), "stereo matches mono for equal channels");
    const auto spread = stereo(left, 1);
    checks.expect(same_bits(mono, spread[0]) && same_bits(mono, spread[1]), "mono feeds both stereo outputs");
    Audio quieter = left;
    for (auto& sample : quieter) sample *= 0.25f;
    const auto image = stereo(quieter, 2);
    double error = 0.0;
    for (std::size_t i = 0; i < frames; ++i)
        error = std::max(error, std::abs(0.25 * image[0][i] - image[1][i]));
    checks.expect(error < 1.0e-6, "the stereo balance does not move: %g", error);
}

void test_broken_input(Checks& checks) {
    checks.section("Broken and extreme input");
    // A partially faded path is still processed audio. Only complete bypass is raw.
    for (const double start : {0.0, 1.0}) {
        VoiceDsp fade;
        auto values = neutral();
        values[kBypass] = start;
        fade.prepare(48000.0, values);
        fade.set(kBypass, 1.0 - start);
        const Audio broken(961, std::numeric_limits<float>::max());
        const auto y = run(fade, broken);
        checks.expect(std::all_of(y.begin(), y.begin() + 959,
                                  [](float s) { return std::isfinite(s) && std::abs(s) <= kLimit; }),
                      "the bypass ramp from %.0f stays within the processed guard", start);
        checks.expect(start == 1.0 ? y[959] == kLimit : y[959] == broken[959],
                      "the guard ends at the exact bypass endpoint");
    }
    std::mt19937 random(8);
    for (const double rate : kRates) {
        Audio garbage(20000);
        for (auto& sample : garbage) sample = std::bit_cast<float>(static_cast<std::uint32_t>(random()));
        const float special[] = {std::numeric_limits<float>::quiet_NaN(), std::numeric_limits<float>::infinity(),
                                 -std::numeric_limits<float>::infinity(), std::numeric_limits<float>::max(),
                                 std::numeric_limits<float>::lowest(), std::numeric_limits<float>::denorm_min()};
        for (std::size_t i = 0; i < 6000; ++i) garbage[i] = special[(i / 100) % 6];
        for (const double bypass : {0.0, 1.0}) {
            Values values{};
            values.fill(1.0);
            values[kNoiseReduction] = 0.0;
            values[kBypass] = bypass;
            VoiceDsp dsp;
            dsp.prepare(rate, values);
            const auto output = run(dsp, garbage);
            bool finite = true;
            for (const float sample : output) finite &= std::isfinite(sample);
            checks.expect(finite, "output stays finite at rate %.0f, bypass %.0f", rate, bypass);
            if (bypass == 0.0) checks.expect(peak(output) <= kLimit, "output stays bounded at rate %.0f", rate);
            dsp.set(kBypass, 0.0);
            const double after = level(run(dsp, tone(rate, 1000.0, 0.1, 3.0)), rate, 1000.0, 0.1, 2.5, 0.5);
            const double clean = tone_gain(rate, [&] { values[kBypass] = 0.0; return values; }(), 1000.0, 0.1);
            checks.expect(near(after, clean, 0.05), "recovers at rate %.0f: %.2f and %.2f dB", rate, after, clean);
        }
    }
}

void test_real_time(Checks& checks) {
    checks.section("Real-time safety");
    VoiceDsp dsp;
    const auto input = noise(4800, 0.5f, 9);
    Audio output(input.size());
    const float* in[] = {input.data(), input.data()};
    float* out[] = {output.data(), output.data()};
    _mm_setcsr(0x1F80);  // the default: denormals are kept
    const long before = allocations;
    for (std::size_t p = 0; p < kParamCount; ++p) {
        dsp.set(static_cast<Param>(p), 0.37);
        dsp.process(in, 2, out, 1, 4800);
    }
    checks.expect(allocations == before, "processing never allocates");
    checks.expect((_mm_getcsr() & ~0x3Fu) == 0x1F80, "the host's floating-point mode is restored");
}

}  // namespace

int main() {
    Checks checks;
    test_parameters(checks);
    test_neutral(checks);
    test_low_cut(checks);
    test_gate(checks);
    test_compressor(checks);
    test_levels(checks);
    test_bypass(checks);
    test_smooth(checks);
    test_blocks_and_channels(checks);
    test_broken_input(checks);
    test_real_time(checks);
    return checks.finish();
}
