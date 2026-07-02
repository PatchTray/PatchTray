#pragma once

#include <string>

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef UNICODE
#define UNICODE
#endif
#ifndef _UNICODE
#define _UNICODE
#endif
#include <windows.h>
#endif

namespace patchtray {

#if defined(_WIN32)
std::wstring widen(const std::string& text);
std::wstring crash_directory();
LONG WINAPI patchtray_exception_filter(EXCEPTION_POINTERS* exception_pointers);
#endif

void install_crash_handler_once();

}  // namespace patchtray
