/* Copyright (c) 2018 Mozilla
                 2012-2017 Jean-Marc Valin */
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

// Adapted from RNNoise's vec_avx.h (sgemv and cgemv8x4). The two old
// inputs are available early. Pause each dot product at that boundary,
// preserving the order of additions, rounding and byte-pair saturation.
#include "x86/x86_arch_macros.h"
#include "RNNoiseConv.h"
#include "vec.h"

_Static_assert(voice_gain_width == 32, "gain output layout");
_Static_assert(CONV1_STATE_SIZE == 2 * CONV1_IN_SIZE && CONV1_OUT_SIZE % 32 == 0, "conv1 layout");
_Static_assert(CONV2_STATE_SIZE == 2 * CONV2_IN_SIZE && CONV2_IN_SIZE == CONV1_OUT_SIZE &&
               CONV2_OUT_SIZE % 16 == 0, "conv2 layout");

// Dense signed bytes are packed in tiles of eight outputs by four inputs.
// Each group of eight outputs spans the full weight matrix width, even
// when this pass reads only the first two or the last input vectors.
static inline void conv2(const LinearLayer* layer, const float* input, int32_t* save,
                         const int32_t* previous, float* output) {
    enum { stride = CONV2_STATE_SIZE + CONV2_IN_SIZE };
    const int start = previous ? CONV2_STATE_SIZE : 0;
    const int count = previous ? CONV2_IN_SIZE : CONV2_STATE_SIZE;
    // RNNoise's AVX2 packer writes 32 bytes for each eight it consumes.
    unsigned char packed[CONV2_STATE_SIZE + 24];
    vector_ps_to_epi8(packed, input, count);
    for (int i = 0; i < CONV2_OUT_SIZE; i += 16) {
        __m256i a = previous ? _mm256_loadu_si256((const __m256i*)(previous + i)) : _mm256_setzero_si256();
        __m256i b = previous ? _mm256_loadu_si256((const __m256i*)(previous + i + 8)) : _mm256_setzero_si256();
        for (int j = 0; j < count; j += 4) {
            const opus_int8* w = layer->weights + i * stride + (start + j) * 8;
            const __m256i x = _mm256_broadcastd_epi32(_mm_loadu_si32(packed + j));
            a = opus_mm256_dpbusds_epi32(a, x, _mm256_loadu_si256((const __m256i*)w));
            b = opus_mm256_dpbusds_epi32(b, x, _mm256_loadu_si256((const __m256i*)(w + 8 * stride)));
        }
        if (save) {
            _mm256_storeu_si256((__m256i*)(save + i), a);
            _mm256_storeu_si256((__m256i*)(save + i + 8), b);
        } else {
            const __m256 x = _mm256_mul_ps(_mm256_cvtepi32_ps(a), _mm256_loadu_ps(layer->scale + i));
            const __m256 y = _mm256_mul_ps(_mm256_cvtepi32_ps(b), _mm256_loadu_ps(layer->scale + i + 8));
            _mm256_storeu_ps(output + i, _mm256_add_ps(x, _mm256_loadu_ps(layer->subias + i)));
            _mm256_storeu_ps(output + i + 8, _mm256_add_ps(y, _mm256_loadu_ps(layer->subias + i + 8)));
        }
    }
}

void voice_conv_prepare_avx2(const RNNoise* model, const RNNState* rnn, VoiceConvHistory* history) {
    sgemv(history->first, model->conv1.float_weights, CONV1_OUT_SIZE, CONV1_STATE_SIZE,
          CONV1_OUT_SIZE, rnn->conv1_state);
    conv2(&model->conv2, rnn->conv2_state, history->second, NULL, NULL);
}

// The first and last float layers are both multiples of 32 outputs.
// Use each broadcast for all 32 lanes before reading the next row.
static inline void finish_dense(const LinearLayer* layer, const float* previous, int start, int length,
                                int width, const float* input, float* output) {
    for (int i = 0; i < width; i += 32) {
        __m256 a = previous ? _mm256_loadu_ps(previous + i) : _mm256_setzero_ps();
        __m256 b = previous ? _mm256_loadu_ps(previous + i + 8) : _mm256_setzero_ps();
        __m256 c = previous ? _mm256_loadu_ps(previous + i + 16) : _mm256_setzero_ps();
        __m256 d = previous ? _mm256_loadu_ps(previous + i + 24) : _mm256_setzero_ps();
        for (int j = 0; j < length; ++j) {
            const float* w = layer->float_weights + (start + j) * width + i;
            const __m256 x = _mm256_broadcast_ss(input + j);
            a = _mm256_fmadd_ps(_mm256_loadu_ps(w), x, a);
            b = _mm256_fmadd_ps(_mm256_loadu_ps(w + 8), x, b);
            c = _mm256_fmadd_ps(_mm256_loadu_ps(w + 16), x, c);
            d = _mm256_fmadd_ps(_mm256_loadu_ps(w + 24), x, d);
        }
        _mm256_storeu_ps(output + i, _mm256_add_ps(a, _mm256_loadu_ps(layer->bias + i)));
        _mm256_storeu_ps(output + i + 8, _mm256_add_ps(b, _mm256_loadu_ps(layer->bias + i + 8)));
        _mm256_storeu_ps(output + i + 16, _mm256_add_ps(c, _mm256_loadu_ps(layer->bias + i + 16)));
        _mm256_storeu_ps(output + i + 24, _mm256_add_ps(d, _mm256_loadu_ps(layer->bias + i + 24)));
    }
}

void voice_conv1_finish_avx2(const LinearLayer* layer, const VoiceConvHistory* history,
                            const float* input, float* output) {
    finish_dense(layer, history->first, CONV1_STATE_SIZE, CONV1_IN_SIZE, CONV1_OUT_SIZE, input, output);
}

void voice_gain_avx2(const LinearLayer* layer, const float* input, float* output) {
    finish_dense(layer, NULL, 0, layer->nb_inputs, voice_gain_width, input, output);
}

void voice_conv2_finish_avx2(const LinearLayer* layer, const VoiceConvHistory* history,
                            const float* input, float* output) {
    conv2(layer, input, NULL, history->second, output);
}
