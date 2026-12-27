/* Copyright (c) 2008-2011 Octasic Inc.
 * Copyright (c) 2012-2017 Jean-Marc Valin
 * Copyright (c) 2024 Jean-Marc Valin
 * Copyright (c) 2018 Gregor Richards
 * Copyright (c) 2017 Mozilla */
/*
   Redistribution and use in source and binary forms, with or without
   modification, are permitted provided that the following conditions
   are met:

   - Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.

   - Redistributions in binary form must reproduce the above copyright
   notice, this list of conditions and the following disclaimer in the
   documentation and/or other materials provided with the distribution.

   THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
   ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
   LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
   A PARTICULAR PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION OR
   CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
   EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
   PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
   PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
   LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
   NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
   SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
*/

// Adapted from rnnoise_process_frame (denoise.c), compute_rnn (rnn.c)
// and compute_generic_gru (nnet.c).
// Compile denoise.c here exactly once for its private analysis, pitch and synthesis
// functions. The pinned model and CPU dispatch are shared with RNNoise.
#include "RNNoiseBridge.h"

#include <intrin.h>
#include <immintrin.h>
#include <string.h>
#include "denoise.c"
#include "RNNoiseConv.h"

_Static_assert(FRAME_SIZE == voice_hop, "Voice needs the 48 kHz, 10 ms RNNoise hop");

// Indices in x86_dnn_map.c. AVX instructions also need OS context support, even with AVX2
// advertised by a hypervisor. Only rnnoise_init on the setup thread calls this selector.
enum { voice_avx2 = 2 };
int rnn_select_arch(void) {
    int cpu[4];
    __cpuid(cpu, 0);
    const int highest = cpu[0];
    if (highest < 1) return 0;
    __cpuidex(cpu, 1, 0);
    if ((cpu[2] & (1 << 19)) == 0) return 0; // SSE4.1
    const int required = (1 << 12) | (1 << 27) | (1 << 28); // FMA, OSXSAVE, AVX
    if (highest < 7 || (cpu[2] & required) != required || (_xgetbv(0) & 6) != 6) return 1;
    __cpuidex(cpu, 7, 0);
    return (cpu[1] & (1 << 5)) ? voice_avx2 : 1;
}

// Both sets of partial products remain valid until an active hop updates
// the history. Silence can reuse them, even on just one side of a pair.
typedef struct {
    float first[3 * GRU1_OUT_SIZE], second[3 * GRU2_OUT_SIZE], third[3 * GRU3_OUT_SIZE];
    VoiceConvHistory convolution;
    int recurrent_ready, convolution_ready;
} History;

typedef struct {
    History history;
    kiss_fft_cpx spectrum[FREQ_SIZE];
    float energy[NB_BANDS];
    float features[NB_FEATURES], gain[NB_BANDS];
    float context[CONV2_OUT_SIZE + GRU1_OUT_SIZE + GRU2_OUT_SIZE + GRU3_OUT_SIZE];
    int active;
} Analysis;

struct VoiceNetwork {
    DenoiseState initial, state[2];
    Analysis analysis[2];
    // Only mono needs pitch history after analysis. Stereo shares this scratch space.
    kiss_fft_cpx pitch[FREQ_SIZE];
    float pitch_energy[NB_BANDS], correlation[NB_BANDS];
    int channels, split_convolution;
};

void voice_network_reset(VoiceNetwork* network) {
    // The model holds only pointers into the read-only embedded arrays. No heap ownership.
    network->state[0] = network->initial;
    network->analysis[0].history.recurrent_ready = 0;
    network->analysis[0].history.convolution_ready = 0;
    network->channels = 1;
}

// The split kernels require the Little model's dense float and byte layers.
// Other layouts and CPU paths keep all of RNNoise's original operators.
static int supports_dense_kernels(const RNNoise* model) {
    const LinearLayer* a = &model->conv1;
    const LinearLayer* b = &model->conv2;
    const LinearLayer* gain = &model->dense_out;
    return a->nb_inputs == CONV1_STATE_SIZE + CONV1_IN_SIZE && a->nb_outputs == CONV1_OUT_SIZE &&
           a->float_weights && a->bias && !a->weights_idx && !a->diag &&
           b->nb_inputs == CONV2_STATE_SIZE + CONV2_IN_SIZE && b->nb_outputs == CONV2_OUT_SIZE &&
           b->weights && b->scale && b->subias && !b->float_weights && !b->weights_idx && !b->diag &&
           gain->nb_inputs == CONV2_OUT_SIZE + GRU1_OUT_SIZE + GRU2_OUT_SIZE + GRU3_OUT_SIZE &&
           gain->nb_outputs == NB_BANDS && NB_BANDS == voice_gain_width && gain->float_weights && gain->bias &&
           !gain->weights_idx && !gain->diag;
}

VoiceNetwork* voice_network_create(void) {
    VoiceNetwork* network = malloc(sizeof(*network));
    if (network == NULL) return NULL;
    memset(network, 0, sizeof(*network));
    if (rnnoise_init(&network->initial, NULL) != 0) {
        free(network);
        return NULL;
    }
    network->split_convolution = supports_dense_kernels(&network->initial.model);
    voice_network_reset(network);
    // Warm the selected kernels, workspace and weights, then discard both channels' history.
    float frames[2][FRAME_SIZE] = {0};
    for (int pass = 0; pass < 2; ++pass) {
        frames[0][0] = 8192.f;
        frames[1][0] = pass == 0 ? 8192.f : -4096.f;
        voice_network_prepare_convolution(network);
        voice_network_prepare_recurrent(network);
        voice_network_analyze(network, frames);
        voice_network_convolve(network);
        voice_network_detect(network);
        voice_network_synthesize(network, frames);
    }
    voice_network_reset(network);
    return network;
}

void voice_network_destroy(VoiceNetwork* network) { free(network); }

void voice_network_prepare_convolution(VoiceNetwork* network) {
    if (!network->split_convolution || network->initial.arch != voice_avx2) return;
    for (int c = 0; c < network->channels; ++c) {
        History* cache = &network->analysis[c].history;
        if (cache->convolution_ready) continue;
        const DenoiseState* state = &network->state[c];
        voice_conv_prepare_avx2(&state->model, &state->rnn, &cache->convolution);
        cache->convolution_ready = 1;
    }
}

void voice_network_prepare_recurrent(VoiceNetwork* network) {
    for (int c = 0; c < network->channels; ++c) {
        History* cache = &network->analysis[c].history;
        if (cache->recurrent_ready) continue; // No update to the hidden state during silence.
        const DenoiseState* state = &network->state[c];
        const RNNoise* model = &state->model;
        const RNNState* rnn = &state->rnn;
        compute_linear(&model->gru1_recurrent, cache->first, rnn->gru1_state, state->arch);
        compute_linear(&model->gru2_recurrent, cache->second, rnn->gru2_state, state->arch);
        compute_linear(&model->gru3_recurrent, cache->third, rnn->gru3_state, state->arch);
        cache->recurrent_ready = 1;
    }
}

// The input contribution and gate math follow Xiph's compute_generic_gru
// in the same order. All three layers of the pinned model have equal width.
_Static_assert(GRU1_OUT_SIZE == GRU2_OUT_SIZE && GRU1_OUT_SIZE == GRU3_OUT_SIZE, "GRU width");
static void finish_gru(const LinearLayer* input, const float* previous, float* state,
                       const float* features, int arch) {
    enum { width = GRU1_OUT_SIZE };
    float gates[3 * width];
    float* reset = gates + width;
    float* output = gates + 2 * width;
    compute_linear(input, gates, features, arch);
    for (int i = 0; i < 2 * width; ++i) gates[i] += previous[i];
    compute_activation(gates, gates, 2 * width, ACTIVATION_SIGMOID, arch);
    for (int i = 0; i < width; ++i) output[i] += previous[2 * width + i] * reset[i];
    compute_activation(output, output, width, ACTIVATION_TANH, arch);
    for (int i = 0; i < width; ++i)
        state[i] = gates[i] * state[i] + (1 - gates[i]) * output[i];
}

void voice_network_analyze(VoiceNetwork* network, const float samples[2][voice_hop]) {
    // One detector until the first unequal hop. Copy the entire history before
    // either side advances so a silent lead-in cannot discard right-only speech.
    if (network->channels == 1 && memcmp(samples[0], samples[1], sizeof(samples[0])) != 0) {
        network->state[1] = network->state[0];
        network->analysis[1].history = network->analysis[0].history;
        network->channels = 2;
    }
    static const float a[2] = {-1.99599f, .99600f}, b[2] = {-2.f, 1.f};
    for (int c = 0; c < network->channels; ++c) {
        DenoiseState* state = &network->state[c];
        Analysis* frame = &network->analysis[c];
        float filtered[FRAME_SIZE];
        rnn_biquad(filtered, state->mem_hp_x, samples[c], b, a, FRAME_SIZE);
        frame->active = !rnn_compute_frame_features(state, frame->spectrum, network->pitch,
            frame->energy, network->pitch_energy, network->correlation, frame->features, filtered);
    }
}

// As in compute_generic_conv1d, keep the last two inputs for the next hop.
static void advance_conv(float* history, const float* input, int width) {
    memcpy(history, history + width, width * sizeof(float));
    memcpy(history + width, input, width * sizeof(float));
}

// Split compute_rnn between the convolution layers. The second convolution
// and first two GRUs run together. The third GRU and gain output stay with
// synthesis. Voice does not use the VAD.
void voice_network_convolve(VoiceNetwork* network) {
    for (int c = 0; c < network->channels; ++c) {
        DenoiseState* state = &network->state[c];
        Analysis* frame = &network->analysis[c];
        if (!frame->active) continue;
        const RNNoise* model = &state->model;
        RNNState* rnn = &state->rnn;
        // The context tail is not needed for the GRU outputs until synthesis.
        _Static_assert(CONV1_OUT_SIZE <= GRU1_OUT_SIZE, "Convolution scratch");
        float* y = frame->context + CONV2_OUT_SIZE;
        if (frame->history.convolution_ready) {
            voice_conv1_finish_avx2(&model->conv1, &frame->history.convolution, frame->features, y);
            compute_activation(y, y, CONV1_OUT_SIZE, ACTIVATION_TANH, state->arch);
            advance_conv(rnn->conv1_state, frame->features, CONV1_IN_SIZE);
        } else {
            compute_generic_conv1d(&model->conv1, y, rnn->conv1_state, frame->features, CONV1_IN_SIZE,
                                   ACTIVATION_TANH, state->arch);
        }
    }
}

void voice_network_detect(VoiceNetwork* network) {
    for (int c = 0; c < network->channels; ++c) {
        DenoiseState* state = &network->state[c];
        Analysis* frame = &network->analysis[c];
        if (!frame->active) continue;
        const RNNoise* model = &state->model;
        RNNState* rnn = &state->rnn;
        const float* x = frame->context + CONV2_OUT_SIZE;
        if (frame->history.convolution_ready) {
            voice_conv2_finish_avx2(&model->conv2, &frame->history.convolution, x, frame->context);
            compute_activation(frame->context, frame->context, CONV2_OUT_SIZE, ACTIVATION_TANH, state->arch);
            advance_conv(rnn->conv2_state, x, CONV2_IN_SIZE);
        } else {
            compute_generic_conv1d(&model->conv2, frame->context, rnn->conv2_state, x, CONV2_IN_SIZE,
                                   ACTIVATION_TANH, state->arch);
        }
        finish_gru(&model->gru1_input, frame->history.first, rnn->gru1_state,
                   frame->context, state->arch);
        finish_gru(&model->gru2_input, frame->history.second, rnn->gru2_state,
                   rnn->gru1_state, state->arch);
    }
}

static void estimate_gain(DenoiseState* state, Analysis* frame, int linked) {
    const RNNoise* model = &state->model;
    RNNState* rnn = &state->rnn;
    finish_gru(&model->gru3_input, frame->history.third, rnn->gru3_state,
               rnn->gru2_state, state->arch);
    float* states = frame->context + CONV2_OUT_SIZE;
    memcpy(states, rnn->gru1_state, sizeof(rnn->gru1_state));
    memcpy(states + GRU1_OUT_SIZE, rnn->gru2_state, sizeof(rnn->gru2_state));
    memcpy(states + GRU1_OUT_SIZE + GRU2_OUT_SIZE, rnn->gru3_state, sizeof(rnn->gru3_state));
    // The early pass requires the AVX2 gain layout too. Omitting that
    // pass keeps all three dense layers on the reference path.
    if (frame->history.convolution_ready) {
        voice_gain_avx2(&model->dense_out, frame->context, frame->gain);
        compute_activation(frame->gain, frame->gain, NB_BANDS, ACTIVATION_SIGMOID, state->arch);
    } else {
        compute_generic_dense(&model->dense_out, frame->gain, frame->context,
                              ACTIVATION_SIGMOID, state->arch);
    }
    frame->history.recurrent_ready = 0;
    frame->history.convolution_ready = 0;

    // Independent pitch reinforcement would change the stereo image.
    if (!linked)
        rnn_pitch_filter(state->delayed_X, state->delayed_P, state->delayed_Ex,
                         state->delayed_Ep, state->delayed_Exp, frame->gain);
    for (int i = 0; i < NB_BANDS; ++i) {
        frame->gain[i] = MAX16(frame->gain[i], .6f * state->lastg[i]);
        state->lastg[i] = MIN16(1.f, frame->gain[i] * (state->delayed_Ex[i] + 1e-3) /
                                (frame->energy[i] + 1e-3));
    }
}

void voice_network_synthesize(VoiceNetwork* network, float samples[2][voice_hop]) {
    DenoiseState* state = network->state;
    Analysis* frame = network->analysis;
    const int linked = network->channels == 2;
    if (frame[0].active || (linked && frame[1].active)) {
        // Share the stronger gain across both channels. An empty side never
        // overrides the other detector and its recurrent state stays untouched.
        for (int c = 0; c < network->channels; ++c) {
            if (frame[c].active) estimate_gain(&state[c], &frame[c], linked);
            else memset(frame[c].gain, 0, sizeof(frame[c].gain));
        }
        if (linked) {
            for (int i = 0; i < NB_BANDS; ++i)
                frame[0].gain[i] = MAX16(frame[0].gain[i], frame[1].gain[i]);
        }
        float mask[FREQ_SIZE] = {0};
        interp_band_gain(mask, frame[0].gain);
        for (int c = 0; c < network->channels; ++c) {
            for (int i = 0; i < FREQ_SIZE; ++i) {
                state[c].delayed_X[i].r *= mask[i];
                state[c].delayed_X[i].i *= mask[i];
            }
        }
    }
    for (int c = 0; c < network->channels; ++c) {
        frame_synthesis(&state[c], samples[c], state[c].delayed_X);
        memcpy(state[c].delayed_X, frame[c].spectrum, sizeof(frame[c].spectrum));
        memcpy(state[c].delayed_Ex, frame[c].energy, sizeof(frame[c].energy));
    }
    if (!linked) {
        memcpy(state[0].delayed_P, network->pitch, sizeof(network->pitch));
        memcpy(state[0].delayed_Ep, network->pitch_energy, sizeof(network->pitch_energy));
        memcpy(state[0].delayed_Exp, network->correlation, sizeof(network->correlation));
        memcpy(samples[1], samples[0], sizeof(samples[0]));
    }
}
