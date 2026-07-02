#include "CrashHandler.h"

#include <mutex>

#if defined(_WIN32)
#include <cstddef>
#include <cstdlib>
#include <iomanip>
#include <sstream>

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
#include <dbghelp.h>
#endif

namespace patchtray {

#if defined(_WIN32)
namespace {

using MiniDumpWriteDumpFn = BOOL(WINAPI*)(HANDLE,
                                         DWORD,
                                         HANDLE,
                                         MINIDUMP_TYPE,
                                         PMINIDUMP_EXCEPTION_INFORMATION,
                                         PMINIDUMP_USER_STREAM_INFORMATION,
                                         PMINIDUMP_CALLBACK_INFORMATION);

}  // namespace

std::wstring widen(const std::string& text) {
    if (text.empty()) {
        return {};
    }
    const int size = MultiByteToWideChar(CP_UTF8, 0, text.data(), static_cast<int>(text.size()), nullptr, 0);
    std::wstring wide(static_cast<std::size_t>(size), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, text.data(), static_cast<int>(text.size()), wide.data(), size);
    return wide;
}

std::wstring crash_directory() {
    if (const char* local = std::getenv("LOCALAPPDATA")) {
        return widen(local) + L"\\app.patchtray.desktop\\crashes";
    }
    return L".\\crashes";
}

LONG WINAPI patchtray_exception_filter(EXCEPTION_POINTERS* exception_pointers) {
    const auto dir = crash_directory();
    CreateDirectoryW(dir.c_str(), nullptr);

    SYSTEMTIME now{};
    GetLocalTime(&now);
    std::wstringstream filename;
    filename << dir << L"\\crash_"
             << now.wYear
             << std::setw(2) << std::setfill(L'0') << now.wMonth
             << std::setw(2) << std::setfill(L'0') << now.wDay << L"_"
             << std::setw(2) << std::setfill(L'0') << now.wHour
             << std::setw(2) << std::setfill(L'0') << now.wMinute
             << std::setw(2) << std::setfill(L'0') << now.wSecond << L".dmp";

    HMODULE dbghelp = LoadLibraryA("dbghelp.dll");
    if (dbghelp != nullptr) {
        auto* write_dump = reinterpret_cast<MiniDumpWriteDumpFn>(GetProcAddress(dbghelp, "MiniDumpWriteDump"));
        if (write_dump != nullptr) {
            HANDLE file = CreateFileW(filename.str().c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
            if (file != INVALID_HANDLE_VALUE) {
                MINIDUMP_EXCEPTION_INFORMATION info{};
                info.ThreadId = GetCurrentThreadId();
                info.ExceptionPointers = exception_pointers;
                info.ClientPointers = FALSE;
                write_dump(GetCurrentProcess(), GetCurrentProcessId(), file, MiniDumpNormal, &info, nullptr, nullptr);
                CloseHandle(file);
            }
        }
        FreeLibrary(dbghelp);
    }

    return EXCEPTION_EXECUTE_HANDLER;
}
#endif

void install_crash_handler_once() {
#if defined(_WIN32)
    static std::once_flag once;
    std::call_once(once, [] { SetUnhandledExceptionFilter(patchtray_exception_filter); });
#endif
}

}  // namespace patchtray
