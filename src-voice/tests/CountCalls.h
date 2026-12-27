/* Forced include only in the network C translation units, only in the test build. */
#pragma once
#include <stdlib.h>
#include <stdio.h>
#include <malloc.h>
#include <string.h>
#include <stdint.h>
void *voice_test_malloc(size_t n);
void *voice_test_calloc(size_t n, size_t size);
void *voice_test_realloc(void *p, size_t n);
void voice_test_free(void *p);
int voice_test_printf(const char *format, ...);
int voice_test_fprintf(FILE *f, const char *format, ...);
#define malloc voice_test_malloc
#define calloc voice_test_calloc
#define realloc voice_test_realloc
#define free voice_test_free
#define printf voice_test_printf
#define fprintf voice_test_fprintf

// Route the real network stages through counters in NoiseTests.cpp.
#define voice_network_prepare_convolution voice_checked_prepare_convolution
#define voice_network_prepare_recurrent voice_checked_prepare_recurrent
#define voice_network_analyze voice_checked_analyze
#define voice_network_convolve voice_checked_convolve
#define voice_network_detect voice_checked_detect
#define voice_network_synthesize voice_checked_synthesize
