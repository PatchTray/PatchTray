#pragma once

#include <cstdint>
#include <string>

namespace patchtray::engine_detail {

std::int64_t dbg_now_ms() noexcept;
const char* dbg_thread_tag();
void dbg_log(const char* msg);
void dbg_log(const std::string& msg);
void dbg_logf(const char* fmt, ...);

}  // namespace patchtray::engine_detail
