#pragma once

#include "rnn.h"
#include <stdint.h>

enum { voice_gain_width = 32 };

// Partial sums in the same units as the pinned AVX2 kernels. The second
// layer's scale and bias must wait until all three input vectors are present.
typedef struct {
    float first[CONV1_OUT_SIZE];
    int32_t second[CONV2_OUT_SIZE];
} VoiceConvHistory;

// Call only after the bridge checks the model layout and CPU dispatch.
void voice_conv_prepare_avx2(const RNNoise* model, const RNNState* rnn, VoiceConvHistory* history);
void voice_conv1_finish_avx2(const LinearLayer* layer, const VoiceConvHistory* history,
                            const float* input, float* output);
void voice_conv2_finish_avx2(const LinearLayer* layer, const VoiceConvHistory* history,
                            const float* input, float* output);
void voice_gain_avx2(const LinearLayer* layer, const float* input, float* output);
