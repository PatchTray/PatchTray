#pragma once

// C boundary for the pinned Xiph implementation. All storage belongs to one activation.
#ifdef __cplusplus
extern "C" {
#endif

enum { voice_hop = 480 };
typedef struct VoiceNetwork VoiceNetwork;
VoiceNetwork* voice_network_create(void);
void voice_network_destroy(VoiceNetwork* network);
void voice_network_reset(VoiceNetwork* network);

// Call in order, once per hop. The optional convolution preparation and the
// recurrent products use only prior state. Analyze consumes both channels.
// Synthesize writes one complete output hop. Both buffers use PCM16 scale floats.
// Reset may discard an unfinished hop at any point.
void voice_network_prepare_convolution(VoiceNetwork* network);
void voice_network_prepare_recurrent(VoiceNetwork* network);
void voice_network_analyze(VoiceNetwork* network, const float samples[2][voice_hop]);
void voice_network_convolve(VoiceNetwork* network);
void voice_network_detect(VoiceNetwork* network);
void voice_network_synthesize(VoiceNetwork* network, float samples[2][voice_hop]);

#ifdef __cplusplus
}
#endif
