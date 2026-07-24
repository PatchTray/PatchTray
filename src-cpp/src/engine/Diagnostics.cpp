#include "Diagnostics.h"

#include <chrono>
#include <cstdarg>
#include <cstdio>

#include <juce_events/juce_events.h>

namespace patchtray::engine_detail {

std::int64_t dbg_now_ms() noexcept {
    static const auto engine_start = std::chrono::steady_clock::now();
    return std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::steady_clock::now() - engine_start)
        .count();
}

const char* dbg_thread_tag() {
    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm != nullptr && mm->isThisTheMessageThread()) {
        return "MSG";
    }
    return "CTL";
}

void dbg_log(const char* msg) {
    std::fprintf(stderr, "[PatchTray DBG] t=%lldms [%s] %s\n",
                 static_cast<long long>(dbg_now_ms()), dbg_thread_tag(), msg);
    std::fflush(stderr);
}

void dbg_log(const std::string& msg) {
    dbg_log(msg.c_str());
}

// snprintf-based logger for formatted diagnostic lines.
void dbg_logf(const char* fmt, ...) {
    char buf[512];
    va_list args;
    va_start(args, fmt);
    std::vsnprintf(buf, sizeof(buf), fmt, args);
    va_end(args);
    dbg_log(buf);
}

}  // namespace patchtray::engine_detail
