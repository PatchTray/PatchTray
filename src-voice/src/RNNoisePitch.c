/* Copyright (c) 2007-2008 CSIRO
   Copyright (c) 2007-2009 Xiph.Org Foundation
   Written by Jean-Marc Valin */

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
   A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER
   OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
   EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
   PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
   PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
   LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
   NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
   SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
*/


// Floating-point pitch search adapted from the pinned RNNoise pitch.c.
// Retain the reference search for the tests and any other frame shape.
// The other pitch operations, including candidate ranking, stay upstream.
#define rnn_pitch_search voice_reference_pitch_search
#include "pitch.c"
#undef rnn_pitch_search
#include <string.h>
#include <xmmintrin.h>

// Compute neighbouring lags together. One sample is broadcast into
// sixteen independent sums. Use separate multiply and add operations
// and visit each lag's samples in Xiph's order, including at the tail.
static void correlate(const float* x, const float* y, float* result, int len, int lags) {
    int i = 0;
    for (; i + 16 <= lags; i += 16) {
        __m128 a = _mm_setzero_ps(), b = a, c = a, d = a;
        for (int j = 0; j < len; ++j) {
            const __m128 v = _mm_set1_ps(x[j]);
            const float* z = y + i + j;
            a = _mm_add_ps(a, _mm_mul_ps(v, _mm_loadu_ps(z)));
            b = _mm_add_ps(b, _mm_mul_ps(v, _mm_loadu_ps(z + 4)));
            c = _mm_add_ps(c, _mm_mul_ps(v, _mm_loadu_ps(z + 8)));
            d = _mm_add_ps(d, _mm_mul_ps(v, _mm_loadu_ps(z + 12)));
        }
        _mm_storeu_ps(result + i, a);
        _mm_storeu_ps(result + i + 4, b);
        _mm_storeu_ps(result + i + 8, c);
        _mm_storeu_ps(result + i + 12, d);
    }
    for (; i + 4 <= lags; i += 4) {
        __m128 a = _mm_setzero_ps();
        for (int j = 0; j < len; ++j)
            a = _mm_add_ps(a, _mm_mul_ps(_mm_set1_ps(x[j]), _mm_loadu_ps(y + i + j)));
        _mm_storeu_ps(result + i, a);
    }
    for (; i < lags; ++i) result[i] = celt_inner_prod(x, y + i, len);
}

void rnn_pitch_search(const float* x, float* y, int length, int range, int* pitch) {
    if (length != PITCH_FRAME_SIZE || range != PITCH_MAX_PERIOD - 3 * PITCH_MIN_PERIOD) {
        voice_reference_pitch_search(x, y, length, range, pitch);
        return;
    }
    enum { size = PITCH_FRAME_SIZE, lags = PITCH_MAX_PERIOD - 3 * PITCH_MIN_PERIOD };
    float low[size / 4], history[(size + lags) / 4], scores[lags / 2];
    int best[2] = {0, 0};
    for (int j = 0; j < size / 4; ++j) low[j] = x[2 * j];
    for (int j = 0; j < (size + lags) / 4; ++j) history[j] = y[2 * j];

    correlate(low, history, scores, size / 4, lags / 4);
    find_best_pitch(scores, history, size / 4, lags / 4, best);

    // Only the five lags around each coarse winner enter the finer
    // search. The two ranges can overlap or meet either boundary.
    memset(scores, 0, sizeof(scores));
    for (int k = 0; k < 2; ++k) {
        const int begin = MAX32(0, 2 * best[k] - 2);
        const int end = MIN32(lags / 2, 2 * best[k] + 3);
        correlate(x, y + begin, scores + begin, size / 2, end - begin);
        for (int i = begin; i < end; ++i) scores[i] = MAX32(-1, scores[i]);
    }
    find_best_pitch(scores, y, size / 2, lags / 2, best);
    const int lag = best[0];
    int offset = 0;
    if (lag > 0 && lag < lags / 2 - 1) {
        const float a = scores[lag - 1], b = scores[lag], c = scores[lag + 1];
        if (c - a > .7f * (b - a)) offset = 1;
        else if (a - c > .7f * (b - c)) offset = -1;
    }
    *pitch = 2 * lag - offset;
}
