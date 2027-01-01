#pragma once

#include <atomic>
#include <cstdarg>
#include <cstdio>
#include <cstdlib>
#include <new>

// Prints failures and section totals. Include from one source file per test program: it also
// replaces operator new to count allocations.
struct Checks {
    int passed = 0;
    int failed = 0;

    void section(const char* name) { std::printf("%s\n", name); }

    bool expect(bool ok, const char* format, ...) {
        ok ? ++passed : ++failed;
        if (!ok) {
            std::printf("  FAIL  ");
            va_list arguments;
            va_start(arguments, format);
            std::vprintf(format, arguments);
            va_end(arguments);
            std::printf("\n");
        }
        return ok;
    }

    int finish() const {
        std::printf("%d checks passed, %d failed\n", passed, failed);
        return failed == 0 ? 0 : 1;
    }
};

inline std::atomic<long> allocations{0};

void* operator new(std::size_t size) {
    ++allocations;
    if (void* memory = std::malloc(size != 0 ? size : 1)) return memory;
    throw std::bad_alloc();
}
void operator delete(void* memory) noexcept { std::free(memory); }
void operator delete(void* memory, std::size_t) noexcept { std::free(memory); }
