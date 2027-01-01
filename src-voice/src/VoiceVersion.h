#pragma once

// Shared by the plug-in and its Windows version resource.
#define VOICE_NAME "PatchTray Voice"
#define VOICE_VENDOR "PatchTray"
#define VOICE_URL "https://patchtray.io"
#if PATCHTRAY_VOICE_AI
#define VOICE_VERSION "1.1.0"
#define VOICE_VERSION_NUMBERS 1, 1, 0, 0
#else
#define VOICE_VERSION "1.0.0"
#define VOICE_VERSION_NUMBERS 1, 0, 0, 0
#endif
